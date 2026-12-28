// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"context"
	"strconv"
	"time"

	"go.mau.fi/mautrix-meta/pkg/messagix/socket"
	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	waTypes "go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
)

// Caller holds w.mu. Only use aliases confirmed by the thread mapping.
func (w *worker) publicChatID(id string) string {
	meta := w.metadata[id]
	if !meta.route && meta.peerID != "" && w.metadata[meta.peerID].sourceID == id && w.metadata[meta.peerID].route {
		return meta.peerID
	}
	return id
}

func (w *worker) emitEncryptedReceipt(receipt *events.Receipt) {
	if receipt.Chat.User == "" || receipt.Sender.User == "" || receipt.IsFromMe ||
		len(receipt.MessageIDs) == 0 || receipt.Sender.User == strconv.FormatInt(w.getUserID(), 10) {
		return
	}
	if receipt.Chat.Server != waTypes.MessengerServer && receipt.Chat.Server != waTypes.GroupServer {
		return
	}
	if sender := receipt.MessageSender.User; sender != "" && sender != strconv.FormatInt(w.getUserID(), 10) {
		return
	}
	var status string
	switch receipt.Type {
	case waTypes.ReceiptTypeDelivered:
		status = "delivered"
	case waTypes.ReceiptTypeRead:
		status = "read"
	default:
		return
	}
	w.mu.RLock()
	threadID := w.publicChatID(receipt.Chat.User)
	w.mu.RUnlock()
	emit(map[string]any{"event": "receipt", "thread_id": threadID, "sender_id": receipt.Sender.User,
		"message_ids": receipt.MessageIDs, "status": status})
}

func (w *worker) sendReadReceipt(c command) {
	if !accountMatches(c.AccountID, w.getUserID()) || len(c.MessageIDs) == 0 || len(c.MessageIDs) > 50 {
		return
	}
	threadID, err := strconv.ParseInt(c.ThreadID, 10, 64)
	if err != nil || threadID <= 0 {
		return
	}
	w.mu.RLock()
	kind, known := w.kinds[c.ThreadID]
	route := w.metadata[c.ThreadID].route
	var watermark int64
	bySender := make(map[string][]waTypes.MessageID)
	for _, id := range c.MessageIDs {
		origin, ok := w.msgMeta[id]
		if ok && !origin.own && origin.threadID == c.ThreadID && origin.timestamp > 0 {
			watermark = max(watermark, origin.timestamp)
			bySender[origin.senderID] = append(bySender[origin.senderID], id)
		}
	}
	w.mu.RUnlock()
	if !known || watermark == 0 {
		return
	}
	ctx, cancel := context.WithTimeout(w.baseContext(), 8*time.Second)
	defer cancel()
	if !kind.IsWhatsApp() {
		if client := w.getClient(); client != nil && client.IsConnected() {
			_, _ = client.ExecuteTasks(ctx, &socket.ThreadMarkReadTask{
				ThreadId: threadID, LastReadWatermarkTs: watermark, SyncGroup: 1,
			})
		}
		return
	}
	client := w.getE2EE()
	if client == nil || !client.IsConnected() || !route {
		return
	}
	server := waTypes.MessengerServer
	if kind == table.ENCRYPTED_OVER_WA_GROUP {
		server = waTypes.GroupServer
	}
	chat := waTypes.NewJID(c.ThreadID, server)
	for user, ids := range bySender {
		sender := waTypes.EmptyJID
		if server == waTypes.GroupServer {
			if parsed, err := strconv.ParseInt(user, 10, 64); err != nil || parsed <= 0 {
				continue
			}
			sender = waTypes.NewJID(user, waTypes.MessengerServer)
		}
		_ = client.MarkRead(ctx, ids, time.Now(), chat, sender)
	}
}

// Messenger's encrypted transport delivers chat presence while this client is available.
func (w *worker) updateViewingPresence() {
	w.presenceMu.Lock()
	defer w.presenceMu.Unlock()
	client := w.getE2EE()
	if client == nil || !client.IsConnected() {
		return
	}
	presence := waTypes.PresenceUnavailable
	if w.viewingEncrypted.Load() {
		presence = waTypes.PresenceAvailable
	}
	ctx, cancel := context.WithTimeout(w.baseContext(), 3*time.Second)
	defer cancel()
	if err := client.SendPresence(ctx, presence); err != nil && w.viewingEncrypted.Load() {
		select {
		case <-time.After(time.Second):
		case <-w.baseContext().Done():
			return
		}
		if client == w.getE2EE() && client.IsConnected() && w.viewingEncrypted.Load() {
			retry, stop := context.WithTimeout(w.baseContext(), 3*time.Second)
			defer stop()
			_ = client.SendPresence(retry, waTypes.PresenceAvailable)
		}
	}
	if peer, _ := w.viewingPeer.Load().(string); peer != "" && w.viewingEncrypted.Load() &&
		client == w.getE2EE() && client.IsConnected() {
		subscribe, stop := context.WithTimeout(w.baseContext(), 3*time.Second)
		defer stop()
		_ = client.SubscribePresence(subscribe, waTypes.NewJID(peer, waTypes.MessengerServer))
	}
}

func (w *worker) muteTask(c command) *socket.MuteThreadTask {
	if c.Enabled == nil || !accountMatches(c.AccountID, w.getUserID()) {
		return nil
	}
	w.mu.RLock()
	defer w.mu.RUnlock()
	kind, known := w.kinds[c.ThreadID]
	if !known {
		return nil
	}
	id := c.ThreadID
	if kind.IsWhatsApp() {
		meta := w.metadata[id]
		if !meta.route {
			return nil
		}
		id = firstNonempty(meta.sourceID, id)
	}
	key, err := strconv.ParseInt(id, 10, 64)
	if err != nil || key <= 0 {
		return nil
	}
	task := &socket.MuteThreadTask{ThreadKey: key, SyncGroup: 1}
	if *c.Enabled {
		task.MuteExpireTimeMS = -1
	}
	return task
}

func (w *worker) setThreadMute(c command) {
	task := w.muteTask(c)
	client := w.getClient()
	if task != nil && client != nil && client.IsConnected() {
		ctx, cancel := context.WithTimeout(w.baseContext(), 12*time.Second)
		defer cancel()
		tbl, err := client.ExecuteTasks(ctx, task)
		if err == nil && tbl != nil {
			w.syncTable(ctx, tbl, false, true, false)
			// The service can deliver the result through a later push.
			w.mu.RLock()
			meta := w.metadata[strconv.FormatInt(task.ThreadKey, 10)]
			w.mu.RUnlock()
			if !meta.muteKnown || (meta.muteUntil < 0 || meta.muteUntil > time.Now().UnixMilli()) != *c.Enabled {
				w.scheduleMetadataSyncMode(nil, []int64{task.ThreadKey}, true, true)
			}
			return
		}
	}
	status("Messenger: chưa xác nhận được thay đổi thông báo của cuộc trò chuyện.")
}
