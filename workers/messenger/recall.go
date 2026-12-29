// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"context"
	"strconv"
	"strings"
	"time"

	"go.mau.fi/mautrix-meta/pkg/messagix/methods"
	"go.mau.fi/mautrix-meta/pkg/messagix/socket"
	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waCommon"
	app "go.mau.fi/whatsmeow/proto/waConsumerApplication"
	"go.mau.fi/whatsmeow/proto/waMsgApplication"
	waTypes "go.mau.fi/whatsmeow/types"
	"google.golang.org/protobuf/proto"
)

func ownRevoke(chat waTypes.JID, sender, id string) *app.ConsumerApplication {
	key := &waCommon.MessageKey{RemoteJID: proto.String(chat.String()), FromMe: proto.Bool(true), ID: proto.String(id)}
	if chat.Server == waTypes.GroupServer {
		key.Participant = proto.String(waTypes.NewJID(sender, waTypes.MessengerServer).String())
	}
	revoke := &app.ConsumerApplication_ApplicationData_Revoke{Revoke: &app.ConsumerApplication_RevokeMessage{Key: key}}
	data := &app.ConsumerApplication_ApplicationData{ApplicationContent: revoke}
	return &app.ConsumerApplication{Payload: &app.ConsumerApplication_Payload{Payload: &app.ConsumerApplication_Payload_ApplicationData{ApplicationData: data}}}
}

func (w *worker) recall(c command) {
	if !w.sendRevoke(c) {
		emit(map[string]any{"event": "recall_error", "text": "Messenger chưa xác nhận thu hồi. Kiểm tra kết nối và quyền thu hồi tin nhắn."})
	}
}

func (w *worker) sendRevoke(c command) bool {
	client := w.getClient()
	tid, err := strconv.ParseInt(c.ThreadID, 10, 64)
	if err != nil || tid <= 0 || client == nil || !accountMatches(c.AccountID, w.getUserID()) || strings.TrimSpace(c.MessageID) == "" || len(c.MessageID) > 512 {
		return false
	}
	w.mu.RLock()
	kind, known := w.kinds[c.ThreadID]
	routed := w.metadata[c.ThreadID].route
	origin, found := w.msgMeta[c.MessageID]
	w.mu.RUnlock()
	if !known || (found && (!origin.own || origin.threadID != c.ThreadID)) || int64(kind) != c.ThreadType {
		return false
	}
	ctx, cancel := context.WithTimeout(w.baseContext(), 45*time.Second)
	defer cancel()
	if !kind.IsWhatsApp() {
		if !client.IsConnected() {
			return false
		}
		resp, err := client.ExecuteTasks(ctx, &socket.DeleteMessageTask{MessageId: c.MessageID})
		if err != nil || resp == nil {
			return false
		}
		// The following sync or a later socket event carries the server's tombstone.
		w.syncTable(ctx, resp, false, true, false)
		return true
	}
	e2ee := w.getE2EE()
	if !routed || e2ee == nil || !e2ee.IsConnected() {
		return false
	}
	server := waTypes.MessengerServer
	if kind == table.ENCRYPTED_OVER_WA_GROUP {
		server = waTypes.GroupServer
	}
	chat := waTypes.NewJID(c.ThreadID, server)
	msg := ownRevoke(chat, c.AccountID, c.MessageID)
	meta := &waMsgApplication.MessageApplication_Metadata{}
	resp, err := e2ee.SendFBMessage(ctx, chat, msg, meta, whatsmeow.SendRequestExtra{ID: strconv.FormatInt(methods.GenerateEpochID(), 10)})
	if err != nil || resp.ID == "" || w.getE2EE() != e2ee {
		return false
	}
	w.uploadSentE2EEToHistory(chat, resp.ID, msg, meta)
	emit(map[string]any{"event": "message", "thread_id": c.ThreadID, "thread_type": c.ThreadType, "id": c.MessageID, "sender_id": c.AccountID, "own": true, "historical": true, "recalled": true, "recall_cached_only": true, "text": "[Tin nhắn đã được thu hồi]"})
	return true
}
