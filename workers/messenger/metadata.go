// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"context"
	"encoding/base64"
	"errors"
	"strconv"
	"strings"
	"time"

	"go.mau.fi/mautrix-meta/pkg/messagix/socket"
	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waArmadilloApplication"
	"go.mau.fi/whatsmeow/proto/waConsumerApplication"
	"go.mau.fi/whatsmeow/proto/waMediaTransport"
	waTypes "go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
)

type contactMetadata struct{ name, avatarURL string }
type threadMetadata struct {
	avatarURL        string
	snippet          string
	timestamp        int64
	peerID, sourceID string
	route            bool
}

func firstNonempty(values ...string) string {
	for _, value := range values {
		if strings.TrimSpace(value) != "" {
			return value
		}
	}
	return ""
}

func builtinContactName(id string) string {
	if id == "156025504001094" {
		return "Meta AI"
	}
	return ""
}

func isThumbsUpSticker(stickerID int64) bool {
	return stickerID == 369239263222822 || stickerID == 369239343222814 || stickerID == 369239383222810
}

// Caller holds w.mu. Partial contact rows must not erase an already known name/photo.
func (w *worker) updateContact(id int64, name, avatar string) bool {
	if id <= 0 {
		return false
	}
	key := strconv.FormatInt(id, 10)
	old := w.contacts[key]
	next := contactMetadata{
		name:      firstNonempty(name, old.name, builtinContactName(key)),
		avatarURL: firstNonempty(avatar, old.avatarURL),
	}
	if next == old {
		return false
	}
	w.contacts[key] = next
	emit(map[string]any{
		"event":      "contact",
		"id":         key,
		"user_id":    key,
		"name":       next.name,
		"avatar_url": next.avatarURL,
	})
	return true
}

// Caller holds w.mu.
func (w *worker) addGroupParticipant(threadID int64, contactID int64) {
	if threadID <= 0 || contactID <= 0 {
		return
	}
	if w.participants == nil {
		w.participants = make(map[string][]string)
	}
	tKey := strconv.FormatInt(threadID, 10)
	cKey := strconv.FormatInt(contactID, 10)
	for _, existing := range w.participants[tKey] {
		if existing == cKey {
			return
		}
	}
	w.participants[tKey] = append(w.participants[tKey], cKey)
}

// Caller holds w.mu. Contact identity applies to one-to-one threads; unnamed groups use participant names.
func (w *worker) threadDisplay(id string, kind table.ThreadType) (string, string, int64) {
	ownMeta := w.metadata[id]
	source := id
	if kind.IsWhatsApp() && ownMeta.sourceID != "" && w.kinds[ownMeta.sourceID] == kind {
		source = ownMeta.sourceID
	}
	meta := w.metadata[source]
	title, avatar := w.titles[source], firstNonempty(meta.avatarURL, ownMeta.avatarURL)
	if kind.IsOneToOne() {
		peer := firstNonempty(meta.peerID, id)
		contact := w.contacts[peer]
		title = firstNonempty(title, contact.name, builtinContactName(peer))
		avatar = firstNonempty(contact.avatarURL, avatar)
	} else if title == "" {
		members := w.participants[source]
		if len(members) == 0 {
			members = w.participants[id]
		}
		selfKey := strconv.FormatInt(w.userID, 10)
		var names []string
		for _, pid := range members {
			if pid == selfKey && len(members) > 1 {
				continue
			}
			if cName := firstNonempty(w.contacts[pid].name, builtinContactName(pid)); cName != "" {
				names = append(names, cName)
				if len(names) >= 4 {
					break
				}
			}
		}
		if len(names) > 0 {
			title = strings.Join(names, ", ")
		}
	}
	return title, avatar, max(meta.timestamp, ownMeta.timestamp)
}

func (w *worker) handleTable(t *table.LSTable) { w.handleTableHistory(t, false) }

func classifyAttachmentKind(attType table.AttachmentType, mimeType, filename, url, previewURL string) string {
	switch attType {
	case table.AttachmentTypeSticker:
		return "sticker"
	case table.AttachmentTypeImage, table.AttachmentTypeAnimatedImage:
		return "image"
	case table.AttachmentTypeVideo:
		return "video"
	case table.AttachmentTypeAudio:
		return "audio"
	case table.AttachmentTypeFile:
		return "file"
	}
	lowerMime := strings.ToLower(mimeType)
	switch {
	case strings.HasPrefix(lowerMime, "image/"):
		return "image"
	case strings.HasPrefix(lowerMime, "video/"):
		return "video"
	case strings.HasPrefix(lowerMime, "audio/"):
		return "audio"
	}
	lowerName := strings.ToLower(firstNonempty(filename, url, previewURL))
	if strings.Contains(lowerName, ".jpg") || strings.Contains(lowerName, ".jpeg") ||
		strings.Contains(lowerName, ".png") || strings.Contains(lowerName, ".gif") ||
		strings.Contains(lowerName, ".webp") || previewURL != "" {
		return "image"
	}
	return "file"
}

func fallbackLabelForKind(kind, name string) string {
	switch kind {
	case "sticker":
		if name != "" {
			return name
		}
		return "[Nhãn dán]"
	case "image":
		return "[Hình ảnh]"
	case "video":
		return "[Video]"
	case "audio":
		return "[Tin nhắn thoại]"
	case "link":
		if name != "" {
			return name
		}
		return "[Liên kết]"
	default:
		if name != "" {
			return "[Tệp] " + name
		}
		return "[Tệp đính kèm]"
	}
}

func (w *worker) handleTableHistory(t *table.LSTable, historical bool) {
	if t == nil {
		return
	}
	w.mu.Lock()
	if w.contacts == nil {
		w.contacts = make(map[string]contactMetadata)
	}
	if w.metadata == nil {
		w.metadata = make(map[string]threadMetadata)
	}
	if w.participants == nil {
		w.participants = make(map[string][]string)
	}
	changedContacts := make(map[string]bool)
	var missingContacts []int64
	var missingThreads []int64

	for _, contact := range t.LSDeleteThenInsertContact {
		name := firstNonempty(contact.Name, contact.FirstName, contact.SecondaryName, contact.Username)
		avatar := firstNonempty(contact.GetAvatarURL(), contact.ProfilePictureLargeFallbackUrl, contact.ProfilePictureFallbackUrl)
		if w.updateContact(contact.Id, name, avatar) {
			changedContacts[strconv.FormatInt(contact.Id, 10)] = true
		}
	}
	for _, contact := range t.LSVerifyContactRowExists {
		if contact.ContactIdType == table.ContactIDTypeSMSLocalID {
			continue
		}
		name := firstNonempty(contact.Name, contact.FirstName, contact.SecondaryName)
		avatar := firstNonempty(contact.ProfilePictureUrl, contact.ProfilePictureFallbackUrl)
		if w.updateContact(contact.ContactId, name, avatar) {
			changedContacts[strconv.FormatInt(contact.ContactId, 10)] = true
		}
		key := strconv.FormatInt(contact.ContactId, 10)
		if contact.ContactId > 0 && (w.contacts[key].name == "" || w.contacts[key].avatarURL == "") {
			missingContacts = append(missingContacts, contact.ContactId)
		}
	}
	for _, contact := range t.LSVerifyContactParticipantExist {
		if w.updateContact(contact.ContactID, contact.Name, "") {
			changedContacts[strconv.FormatInt(contact.ContactID, 10)] = true
		}
	}
	for _, reactor := range t.LSDeleteThenInsertReactionsV2Detail {
		name := firstNonempty(reactor.FullName, reactor.SecondaryName)
		avatar := firstNonempty(reactor.ProfilePictureURL, reactor.ProfilePictureFallbackURL)
		if w.updateContact(reactor.ReactorID, name, avatar) {
			changedContacts[strconv.FormatInt(reactor.ReactorID, 10)] = true
		}
	}
	dirty := make(map[string]bool)
	for _, part := range t.LSAddParticipantIdToGroupThread {
		w.addGroupParticipant(part.ThreadKey, part.ContactId)
		if w.updateContact(part.ContactId, part.Nickname, "") {
			changedContacts[strconv.FormatInt(part.ContactId, 10)] = true
		}
		cKey := strconv.FormatInt(part.ContactId, 10)
		if part.ContactId > 0 && (w.contacts[cKey].name == "" || w.contacts[cKey].avatarURL == "") {
			missingContacts = append(missingContacts, part.ContactId)
		}
		dirty[strconv.FormatInt(part.ThreadKey, 10)] = true
	}
	for _, mem := range t.LSInsertCommunityMember {
		if w.updateContact(mem.ContactID, mem.Nickname, "") {
			changedContacts[strconv.FormatInt(mem.ContactID, 10)] = true
		}
	}
	for _, mem := range t.LSUpdateOrInsertCommunityMember {
		if w.updateContact(mem.ContactID, mem.Nickname, "") {
			changedContacts[strconv.FormatInt(mem.ContactID, 10)] = true
		}
	}
	for _, thread := range t.LSVerifyThreadExists {
		id := strconv.FormatInt(thread.ThreadKey, 10)
		w.kinds[id] = thread.ThreadType
		dirty[id] = true
		if !thread.ThreadType.IsWhatsApp() && w.titles[id] == "" {
			missingThreads = append(missingThreads, thread.ThreadKey)
			if thread.ThreadType.IsOneToOne() && w.contacts[id].name == "" {
				missingContacts = append(missingContacts, thread.ThreadKey)
			}
		}
	}
	for _, thread := range t.LSDeleteThenInsertThread {
		id := strconv.FormatInt(thread.ThreadKey, 10)
		w.kinds[id] = thread.ThreadType
		w.titles[id] = firstNonempty(thread.ThreadName, w.titles[id])
		meta := w.metadata[id]
		meta.avatarURL = firstNonempty(thread.ThreadPictureUrl, thread.ThreadPictureUrlFallback, meta.avatarURL)
		meta.snippet = firstNonempty(thread.Snippet, meta.snippet)
		meta.timestamp = max(meta.timestamp, thread.LastActivityTimestampMs)
		w.metadata[id] = meta
		dirty[id] = true
		if !thread.ThreadType.IsWhatsApp() {
			missingThreads = append(missingThreads, thread.ThreadKey)
			if thread.ThreadType.IsOneToOne() && w.contacts[id].name == "" {
				missingContacts = append(missingContacts, thread.ThreadKey)
			}
		}
	}
	for _, thread := range t.LSUpdateOrInsertThread {
		id := strconv.FormatInt(thread.ThreadKey, 10)
		w.kinds[id] = thread.ThreadType
		w.titles[id] = firstNonempty(thread.ThreadName, w.titles[id])
		meta := w.metadata[id]
		meta.avatarURL = firstNonempty(thread.ThreadPictureUrl, thread.ThreadPictureUrlFallback, meta.avatarURL)
		meta.snippet = firstNonempty(thread.Snippet, meta.snippet)
		meta.timestamp = max(meta.timestamp, thread.LastActivityTimestampMs)
		w.metadata[id] = meta
		dirty[id] = true
		if !thread.ThreadType.IsWhatsApp() {
			missingThreads = append(missingThreads, thread.ThreadKey)
			if thread.ThreadType.IsOneToOne() && w.contacts[id].name == "" {
				missingContacts = append(missingContacts, thread.ThreadKey)
			}
		}
	}
	for _, thread := range t.LSSyncUpdateThreadName {
		id := strconv.FormatInt(thread.ThreadKey, 10)
		w.titles[id] = firstNonempty(thread.ThreadName, w.titles[id])
		dirty[id] = true
	}
	for _, thread := range t.LSSetThreadImageURL {
		id := strconv.FormatInt(thread.ThreadKey, 10)
		meta := w.metadata[id]
		meta.avatarURL = firstNonempty(thread.ImageURL, thread.ImageFallbackURL, meta.avatarURL)
		w.metadata[id] = meta
		dirty[id] = true
	}
	for _, mapping := range t.LSUpdateThreadAuthorityAndMappingWithOTIDFromJID {
		w.mapThreadMetadata(mapping.ThreadKey, mapping.ThreadJID, dirty)
	}
	for _, mapping := range t.LSVerifyHybridThreadExists {
		if mapping.ThreadType.IsWhatsApp() {
			w.kinds[strconv.FormatInt(mapping.ThreadKey, 10)] = mapping.ThreadType
		}
		w.mapThreadMetadata(mapping.ThreadKey, mapping.ThreadJID, dirty)
		id := strconv.FormatInt(mapping.ThreadKey, 10)
		meta := w.metadata[id]
		meta.timestamp = max(meta.timestamp, mapping.LastActivityTimestampMS)
		w.metadata[id] = meta
	}
	for id, kind := range w.kinds {
		if kind.IsOneToOne() && (changedContacts[id] || changedContacts[w.metadata[id].peerID]) {
			dirty[id] = true
		} else if !kind.IsOneToOne() && w.titles[id] == "" {
			for _, pid := range w.participants[id] {
				if changedContacts[pid] {
					dirty[id] = true
					break
				}
			}
		}
	}
	public := make(map[string]bool)
	for id := range dirty {
		if w.kinds[id].IsWhatsApp() {
			if peer := w.metadata[id].peerID; peer != "" && !w.metadata[id].route {
				id = peer
			}
			if !w.metadata[id].route {
				continue
			}
		}
		public[id] = true
	}
	for id := range public {
		kind := w.kinds[id]
		if kind.IsOneToOne() {
			peer := firstNonempty(w.metadata[id].peerID, id)
			if cid, err := strconv.ParseInt(peer, 10, 64); err == nil && cid > 0 && (w.contacts[peer].name == "" || w.contacts[peer].avatarURL == "") {
				missingContacts = append(missingContacts, cid)
			}
		}
		title, avatar, timestamp := w.threadDisplay(id, kind)
		if !kind.IsOneToOne() && avatar == "" {
			source := firstNonempty(w.metadata[id].sourceID, id)
			if tid, err := strconv.ParseInt(source, 10, 64); err == nil && tid > 0 {
				missingThreads = append(missingThreads, tid)
			}
		}
		ev := map[string]any{
			"event":       "thread",
			"thread_id":   id,
			"thread_type": kind,
			"title":       title,
			"avatar_url":  avatar,
			"timestamp":   timestamp,
			"peer_id":     firstNonempty(w.metadata[id].peerID, id),
		}
		if snippet := w.metadata[id].snippet; snippet != "" {
			ev["snippet"] = snippet
		}
		emit(ev)
	}
	w.mu.Unlock()
	w.emitTableActivity(t, historical)

	attachmentsByMsg := make(map[string][]map[string]any)
	fallbackByMsg := make(map[string]string)
	addAtt := func(msgID, kind, url, previewURL, name string) {
		if msgID == "" {
			return
		}
		if url != "" || previewURL != "" {
			attachmentsByMsg[msgID] = append(attachmentsByMsg[msgID], map[string]any{
				"kind":        kind,
				"url":         firstNonempty(url, previewURL),
				"preview_url": firstNonempty(previewURL, url),
				"name":        name,
			})
		}
		if fallbackByMsg[msgID] == "" {
			fallbackByMsg[msgID] = fallbackLabelForKind(kind, name)
		}
	}

	for _, att := range t.LSInsertStickerAttachment {
		url := firstNonempty(att.ImageUrl, att.PreviewUrl, att.PlayableUrl)
		addAtt(att.MessageId, "sticker", url, firstNonempty(att.PreviewUrl, url), att.AccessibilitySummaryText)
	}
	for _, att := range t.LSInsertBlobAttachment {
		url := firstNonempty(att.PlayableUrl, att.PreviewUrlLarge, att.PreviewUrl)
		preview := firstNonempty(att.PreviewUrlLarge, att.PreviewUrl, att.PlayableUrl)
		kind := classifyAttachmentKind(att.AttachmentType, firstNonempty(att.PlayableUrlMimeType, att.PreviewUrlMimeType), att.Filename, url, preview)
		addAtt(att.MessageId, kind, url, preview, att.Filename)
	}
	for _, att := range t.LSInsertAttachment {
		url := firstNonempty(att.PlayableUrl, att.ImageUrl, att.PreviewUrl)
		preview := firstNonempty(att.ImageUrl, att.PreviewUrl, att.PlayableUrl)
		kind := classifyAttachmentKind(att.AttachmentType, firstNonempty(att.PlayableUrlMimeType, att.PreviewUrlMimeType), att.Filename, url, preview)
		addAtt(att.MessageId, kind, url, preview, firstNonempty(att.Filename, att.TitleText))
	}
	for _, att := range t.LSInsertXmaAttachment {
		img := firstNonempty(att.PreviewUrlLarge, att.ImageUrl, att.PreviewUrl)
		target := firstNonempty(att.ActionUrl, att.PlayableUrl, img)
		label := firstNonempty(att.TitleText, att.SubtitleText, att.BodyText)
		kind := "link"
		if img != "" && att.ActionUrl == "" && att.PlayableUrl == "" {
			kind = "image"
		}
		addAtt(att.MessageId, kind, target, img, label)
	}

	ranges := make(map[int64]bool, len(t.LSInsertNewMessageRange))
	for _, span := range t.LSInsertNewMessageRange {
		ranges[span.ThreadKey] = true
	}
	for _, m := range t.LSInsertMessage {
		if m.SenderId > 0 {
			missingContacts = append(missingContacts, m.SenderId)
		}
		w.emitPlain(m.ThreadKey, m.MessageId, m.SenderId, m.Text, m.StickerId, m.TimestampMs, historical || ranges[m.ThreadKey], attachmentsByMsg[m.MessageId], fallbackByMsg[m.MessageId])
	}
	for _, m := range t.LSUpsertMessage {
		if m.SenderId > 0 {
			missingContacts = append(missingContacts, m.SenderId)
		}
		w.emitPlain(m.ThreadKey, m.MessageId, m.SenderId, m.Text, m.StickerId, m.TimestampMs, true, attachmentsByMsg[m.MessageId], fallbackByMsg[m.MessageId])
	}
	for _, m := range t.LSDeleteThenInsertMessage {
		if m.SenderId > 0 {
			missingContacts = append(missingContacts, m.SenderId)
		}
		w.emitPlain(m.ThreadKey, m.MessageId, m.SenderId, m.Text, m.StickerId, m.TimestampMs, true, attachmentsByMsg[m.MessageId], fallbackByMsg[m.MessageId])
	}
	for _, r := range t.LSUpsertReaction {
		if r.MessageId != "" {
			emit(map[string]any{
				"event":      "reaction",
				"thread_id":  strconv.FormatInt(r.ThreadKey, 10),
				"message_id": r.MessageId,
				"sender_id":  strconv.FormatInt(r.ActorId, 10),
				"emoji":      r.Reaction,
			})
		}
	}
	for _, r := range t.LSUpdateOrInsertReactionV2 {
		if r.MessageID != "" {
			emit(map[string]any{
				"event":      "reaction",
				"thread_id":  strconv.FormatInt(r.ThreadKey, 10),
				"message_id": r.MessageID,
				"sender_id":  strconv.FormatInt(r.ReactionFBID, 10),
				"emoji":      r.ReactionLiteral,
			})
		}
	}
	for _, r := range t.LSDeleteReaction {
		if r.MessageId != "" {
			emit(map[string]any{
				"event":      "reaction",
				"thread_id":  strconv.FormatInt(r.ThreadKey, 10),
				"message_id": r.MessageId,
				"sender_id":  strconv.FormatInt(r.ActorId, 10),
				"emoji":      "",
			})
		}
	}

	if w.client != nil {
		w.scheduleMetadataAndHistorySync(missingContacts, missingThreads)
	}
	w.completePlainHistory(t)
}

func (w *worker) scheduleMetadataAndHistorySync(contacts []int64, threads []int64) {
	w.scheduleMetadataSync(contacts, threads, false)
}

func (w *worker) scheduleMetadataSync(contacts []int64, threads []int64, refresh bool) {
	if w.client == nil {
		return
	}
	todoContacts, todoThreads := w.claimMetadataLookups(contacts, threads, refresh)
	w.runMetadataLookups(todoContacts, todoThreads)
}

func (w *worker) claimMetadataLookups(contacts []int64, threads []int64, refresh bool) ([]int64, []int64) {
	w.mu.Lock()
	if w.fetchedContacts == nil {
		w.fetchedContacts = make(map[int64]bool)
	}
	if w.fetchedThreads == nil {
		w.fetchedThreads = make(map[int64]bool)
	}
	var todoContacts []int64
	for _, id := range contacts {
		if id <= 0 || w.fetchedContacts[id] {
			continue
		}
		key := strconv.FormatInt(id, 10)
		if !refresh && w.contacts[key].name != "" && w.contacts[key].avatarURL != "" {
			continue
		}
		w.fetchedContacts[id] = true
		todoContacts = append(todoContacts, id)
	}
	var todoThreads []int64
	for _, tid := range threads {
		if tid <= 0 || w.fetchedThreads[tid] {
			continue
		}
		w.fetchedThreads[tid] = true
		todoThreads = append(todoThreads, tid)
	}
	w.mu.Unlock()
	return todoContacts, todoThreads
}

func (w *worker) runMetadataLookups(todoContacts, todoThreads []int64) {
	if len(todoContacts) == 0 && len(todoThreads) == 0 {
		return
	}
	go func() {
		// Wait briefly until the socket connection is active.
		for range 30 {
			if w.client == nil || w.client.IsConnected() {
				break
			}
			time.Sleep(200 * time.Millisecond)
		}
		if w.client == nil || !w.client.IsConnected() {
			w.mu.Lock()
			for _, id := range todoContacts {
				delete(w.fetchedContacts, id)
			}
			for _, id := range todoThreads {
				delete(w.fetchedThreads, id)
			}
			w.mu.Unlock()
			return
		}
		for i := 0; i < len(todoContacts); i += 5 {
			end := min(i+5, len(todoContacts))
			tasks := make([]socket.Task, 0, end-i)
			for _, cid := range todoContacts[i:end] {
				tasks = append(tasks, &socket.GetContactsFullTask{ContactID: cid})
			}
			ctx, cancel := context.WithTimeout(context.Background(), 65*time.Second)
			tbl, err := executeMetadataWithRetry(ctx, w.client.ExecuteTasks, tasks...)
			cancel()
			if err == nil && tbl != nil {
				w.handleTableHistory(tbl, true)
				w.client.PostHandlePublishResponse(tbl)
			} else {
				w.mu.Lock()
				for _, id := range todoContacts[i:end] {
					delete(w.fetchedContacts, id)
				}
				w.mu.Unlock()
			}
		}
		for _, tid := range todoThreads {
			ctx, cancel := context.WithTimeout(context.Background(), 65*time.Second)
			tbl, err := executeMetadataWithRetry(ctx, w.client.ExecuteTasks, &socket.CreateThreadTask{
				ThreadFBID:                tid,
				ForceUpsert:               0,
				UseOpenMessengerTransport: 0,
				SyncGroup:                 1,
				MetadataOnly:              0,
				PreviewOnly:               0,
			})
			cancel()
			if err == nil && tbl != nil {
				w.handleTableHistory(tbl, true)
				w.client.PostHandlePublishResponse(tbl)
			} else {
				w.mu.Lock()
				delete(w.fetchedThreads, tid)
				w.mu.Unlock()
			}
		}
	}()
}

func executeMetadataWithRetry(ctx context.Context, execute func(context.Context, ...socket.Task) (*table.LSTable, error), tasks ...socket.Task) (*table.LSTable, error) {
	var err error
	for attempt := 0; attempt < 3; attempt++ {
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		if attempt > 0 {
			timer := time.NewTimer(time.Duration(attempt) * 300 * time.Millisecond)
			select {
			case <-timer.C:
			case <-ctx.Done():
				timer.Stop()
				return nil, ctx.Err()
			}
		}
		callCtx, cancel := context.WithTimeout(ctx, 20*time.Second)
		var response *table.LSTable
		response, err = execute(callCtx, tasks...)
		cancel()
		if err == nil && response != nil {
			return response, nil
		}
		if err == nil {
			err = errors.New("missing metadata response")
		}
	}
	return nil, err
}

func (w *worker) refreshMetadata() {
	if w.client == nil || !w.client.IsConnected() {
		status("Chờ Messenger kết nối rồi tải lại ảnh đại diện.")
		return
	}
	w.mu.Lock()
	if time.Since(w.lastMetadataRefresh) < 30*time.Second {
		w.mu.Unlock()
		return
	}
	w.lastMetadataRefresh = time.Now()
	w.fetchedContacts = make(map[int64]bool)
	w.fetchedThreads = make(map[int64]bool)
	var contacts, threads []int64
	for id := range w.contacts {
		if n, err := strconv.ParseInt(id, 10, 64); err == nil && n > 0 {
			contacts = append(contacts, n)
		}
	}
	for id, kind := range w.kinds {
		if kind.IsWhatsApp() && !w.metadata[id].route {
			continue
		}
		if kind.IsOneToOne() {
			if n, err := strconv.ParseInt(id, 10, 64); err == nil && n > 0 {
				contacts = append(contacts, n)
			}
		}
		source := firstNonempty(w.metadata[id].sourceID, id)
		if n, err := strconv.ParseInt(source, 10, 64); err == nil && n > 0 {
			threads = append(threads, n)
		}
	}
	w.mu.Unlock()
	status("Messenger: đang tải lại tên và ảnh đại diện…")
	w.scheduleMetadataSync(contacts, threads, true)
}

func (w *worker) emitPlain(thread int64, id string, sender int64, text string, stickerID int64, timestamp int64, historical bool, attachments []map[string]any, fallbackText string) {
	if id == "" {
		return
	}
	key, senderID := strconv.FormatInt(thread, 10), strconv.FormatInt(sender, 10)
	w.mu.Lock()
	kind := w.kinds[key]
	// The encrypted channel owns encrypted content; LS placeholders are not messages.
	if kind.IsWhatsApp() {
		w.mu.Unlock()
		return
	}
	meta := w.metadata[key]
	meta.timestamp = max(meta.timestamp, timestamp)
	w.metadata[key] = meta
	title, threadAvatar, _ := w.threadDisplay(key, kind)
	contact := w.contacts[senderID]
	name := firstNonempty(contact.name, builtinContactName(senderID), senderID)
	senderAvatar := contact.avatarURL
	w.mu.Unlock()
	if text == "" {
		if isThumbsUpSticker(stickerID) {
			text = "👍"
		} else if fallbackText != "" {
			text = fallbackText
		} else {
			text = "[Tin nhắn không phải văn bản]"
		}
	}
	event := map[string]any{
		"event":       "message",
		"thread_id":   key,
		"thread_type": kind,
		"title":       title,
		"id":          id,
		"sender_id":   senderID,
		"sender":      name,
		"text":        text,
		"own":         sender == w.userID,
		"timestamp":   timestamp,
	}
	if threadAvatar != "" {
		event["avatar_url"] = threadAvatar
	}
	if senderAvatar != "" {
		event["sender_avatar"] = senderAvatar
	}
	if len(attachments) > 0 {
		event["attachments"] = attachments
	}
	if historical {
		event["historical"] = true
		if w.tagPlainHistory(event) {
			return
		}
	}
	emit(event)
}

func (w *worker) downloadE2EETransportDataURL(parent context.Context, transport *waMediaTransport.WAMediaTransport, mediaType whatsmeow.MediaType, defaultMime string, thumbBytes []byte) string {
	mimeType := firstNonempty(transport.GetAncillary().GetMimetype(), defaultMime)
	if w.e2ee != nil && transport.GetIntegral() != nil {
		ctx, cancel := context.WithTimeout(parent, 20*time.Second)
		data, err := w.e2ee.DownloadFB(ctx, transport.GetIntegral(), mediaType)
		cancel()
		if err == nil && len(data) > 0 && len(data) <= 512*1024 {
			return "data:" + mimeType + ";base64," + base64.StdEncoding.EncodeToString(data)
		}
	}
	if len(thumbBytes) > 0 && len(thumbBytes) <= 512*1024 {
		return "data:image/jpeg;base64," + base64.StdEncoding.EncodeToString(thumbBytes)
	}
	return ""
}

func (w *worker) extractE2EEMessage(message any) (text string, attachments []map[string]any, reactionMsgID string, reactionEmoji string, isReaction bool) {
	return w.extractE2EEMessageContext(context.Background(), message)
}

func (w *worker) extractE2EEMessageContext(ctx context.Context, message any) (text string, attachments []map[string]any, reactionMsgID string, reactionEmoji string, isReaction bool) {
	if consumer, ok := message.(*waConsumerApplication.ConsumerApplication); ok {
		content := consumer.GetPayload().GetContent()
		if edit := content.GetEditMessage(); edit != nil {
			if editedText := edit.GetMessage().GetText(); editedText != "" {
				return editedText, nil, "", "", false
			}
		}
		if msgText := content.GetMessageText(); msgText != nil {
			return msgText.GetText(), nil, "", "", false
		}
		if extText := content.GetExtendedTextMessage(); extText != nil {
			return extText.GetText().GetText(), nil, "", "", false
		}
		if react := content.GetReactionMessage(); react != nil {
			return "", nil, react.GetKey().GetID(), react.GetText(), true
		}
		if img := content.GetImageMessage(); img != nil {
			if imgTransport, err := img.Decode(); err == nil && imgTransport != nil {
				dataURL := w.downloadE2EETransportDataURL(
					ctx,
					imgTransport.GetIntegral().GetTransport(),
					whatsmeow.MediaImage,
					"image/jpeg",
					nil,
				)
				if dataURL != "" {
					attachments = append(attachments, map[string]any{
						"kind":        "image",
						"url":         dataURL,
						"preview_url": dataURL,
						"name":        "",
					})
				}
			}
			caption := img.GetCaption().GetText()
			return firstNonempty(caption, "[Hình ảnh]"), attachments, "", "", false
		}
		if stk := content.GetStickerMessage(); stk != nil {
			if stkTransport, err := stk.Decode(); err == nil && stkTransport != nil {
				rfID := stkTransport.GetAncillary().GetReceiverFetchID()
				if rfID == "369239263222822" || rfID == "369239343222814" || rfID == "369239383222810" {
					return "👍", nil, "", "", false
				}
				var stkURL string
				if rfID != "" && w.client != nil {
					stickerCtx, cancel := context.WithTimeout(ctx, 15*time.Second)
					media, err := w.client.FetchReceiverFetchMedia(stickerCtx, rfID)
					cancel()
					if err == nil && media != nil {
						stkURL = media.URL
					}
				}
				if stkURL == "" {
					stkURL = w.downloadE2EETransportDataURL(
						ctx,
						stkTransport.GetIntegral().GetTransport(),
						whatsmeow.MediaImage,
						"image/webp",
						nil,
					)
				}
				if stkURL != "" {
					attachments = append(attachments, map[string]any{
						"kind":        "sticker",
						"url":         stkURL,
						"preview_url": stkURL,
						"name":        "Nhãn dán",
					})
				}
			}
			return "[Nhãn dán]", attachments, "", "", false
		}
		if vid := content.GetVideoMessage(); vid != nil {
			return firstNonempty(vid.GetCaption().GetText(), "[Video]"), nil, "", "", false
		}
		if content.GetAudioMessage() != nil {
			return "[Tin nhắn thoại]", nil, "", "", false
		}
		if doc := content.GetDocumentMessage(); doc != nil {
			if fn := doc.GetFileName(); fn != "" {
				return "[Tệp] " + fn, nil, "", "", false
			}
			return "[Tệp đính kèm]", nil, "", "", false
		}
	}
	if arm, ok := message.(*waArmadilloApplication.Armadillo); ok {
		rawContent := arm.GetPayload().GetContent()
		switch c := rawContent.GetContent().(type) {
		case *waArmadilloApplication.Armadillo_Content_ExtendedContentMessage:
			ext := c.ExtendedContentMessage
			var linkURL string
			for _, cta := range ext.GetCtas() {
				if u := firstNonempty(cta.GetNativeURL(), cta.GetActionURL()); strings.HasPrefix(u, "http") {
					linkURL = u
					break
				}
			}
			label := firstNonempty(ext.GetTitleText(), ext.GetSubtitleText())
			if linkURL != "" {
				attachments = append(attachments, map[string]any{
					"kind":        "link",
					"url":         linkURL,
					"preview_url": linkURL,
					"name":        firstNonempty(label, linkURL),
				})
			}
			body := firstNonempty(ext.GetMessageText(), label, linkURL, "[Liên kết]")
			return body, attachments, "", "", false
		case *waArmadilloApplication.Armadillo_Content_ImageGalleryMessage_:
			images, err := c.ImageGalleryMessage.Decode()
			if err == nil {
				for _, img := range images {
					dataURL := w.downloadE2EETransportDataURL(
						ctx,
						img.GetIntegral().GetTransport(),
						whatsmeow.MediaImage,
						"image/jpeg",
						nil,
					)
					if dataURL != "" {
						attachments = append(attachments, map[string]any{
							"kind":        "image",
							"url":         dataURL,
							"preview_url": dataURL,
							"name":        "",
						})
					}
				}
			}
			return "[Hình ảnh]", attachments, "", "", false
		case *waArmadilloApplication.Armadillo_Content_BumpExistingMessage_:
			return "[Đã nhắc lại tin nhắn]", nil, "", "", false
		}
	}
	return textFromMessage(message), nil, "", "", false
}

func (w *worker) emitE2EE(e *events.FBMessage) {
	w.mu.RLock()
	historical := w.e2eeHistory
	w.mu.RUnlock()
	w.emitE2EEMessage(e, historical)
}

func (w *worker) emitE2EEMessage(e *events.FBMessage, historical bool) {
	w.emitE2EEMessageContext(context.Background(), e, historical)
}

func (w *worker) emitE2EEMessageContext(ctx context.Context, e *events.FBMessage, historical bool) {
	w.emitE2EEMessageTo(ctx, e, historical, emit)
}

func (w *worker) emitE2EEMessageTo(ctx context.Context, e *events.FBMessage, historical bool, send func(map[string]any)) {
	id, senderID := e.Info.Chat.User, e.Info.Sender.User
	kind := table.ENCRYPTED_OVER_WA_ONE_TO_ONE
	if e.Info.Chat.Server == waTypes.GroupServer {
		kind = table.ENCRYPTED_OVER_WA_GROUP
	}
	text, attachments, reactMsgID, reactEmoji, isReaction := w.extractE2EEMessageContext(ctx, e.Message)
	if isReaction {
		if reactMsgID != "" {
			send(map[string]any{
				"event":      "reaction",
				"thread_id":  id,
				"message_id": reactMsgID,
				"sender_id":  senderID,
				"emoji":      reactEmoji,
			})
		}
		return
	}
	w.mu.Lock()
	w.kinds[id] = kind
	if w.metadata == nil {
		w.metadata = make(map[string]threadMetadata)
	}
	meta := w.metadata[id]
	meta.route = true
	meta.timestamp = max(meta.timestamp, e.Info.Timestamp.UnixMilli())
	w.metadata[id] = meta
	title, avatar, timestamp := w.threadDisplay(id, kind)
	contact := w.contacts[senderID]
	name := firstNonempty(contact.name, builtinContactName(senderID), senderID)
	senderAvatar := contact.avatarURL
	w.mu.Unlock()
	if sID, err := strconv.ParseInt(senderID, 10, 64); err == nil && sID > 0 && (name == senderID || senderAvatar == "") && w.client != nil {
		w.scheduleMetadataAndHistorySync([]int64{sID}, nil)
	}
	emit(map[string]any{"event": "thread", "thread_id": id, "thread_type": kind, "title": title, "avatar_url": avatar, "timestamp": timestamp, "peer_id": firstNonempty(meta.peerID, id)})
	event := map[string]any{
		"event":       "message",
		"thread_id":   id,
		"thread_type": kind,
		"title":       title,
		"id":          string(e.Info.ID),
		"sender_id":   senderID,
		"sender":      name,
		"text":        text,
		"own":         e.Info.IsFromMe,
		"timestamp":   e.Info.Timestamp.UnixMilli(),
	}
	if avatar != "" {
		event["avatar_url"] = avatar
	}
	if senderAvatar != "" {
		event["sender_avatar"] = senderAvatar
	}
	if len(attachments) > 0 {
		event["attachments"] = attachments
	}
	if historical {
		event["historical"] = true
	}
	send(event)
}

// Hybrid LS keys and encrypted JIDs share metadata, never routing IDs.
// Caller holds w.mu.
func (w *worker) mapThreadMetadata(threadKey, jid int64, dirty map[string]bool) {
	if threadKey <= 0 || jid <= 0 {
		return
	}
	source, id := strconv.FormatInt(threadKey, 10), strconv.FormatInt(jid, 10)
	if !w.kinds[source].IsWhatsApp() {
		return
	}
	if source == id {
		meta := w.metadata[id]
		meta.route = true
		w.metadata[id] = meta
		dirty[id] = true
		return
	}
	meta := w.metadata[source]
	meta.peerID = id
	w.metadata[source] = meta
	alias := w.metadata[id]
	alias.sourceID = source
	alias.route = true
	w.metadata[id] = alias
	w.kinds[id] = w.kinds[source]
	dirty[source] = true
	if w.kinds[id].IsWhatsApp() {
		dirty[id] = true
	}
}

func (w *worker) handleE2EEEvent(event any) {
	switch e := event.(type) {
	case *events.ChatPresence:
		w.mu.Lock()
		historical := w.e2eeHistory
		w.mu.Unlock()
		if !historical && !e.IsFromMe && e.Sender.User != strconv.FormatInt(w.userID, 10) && validActivityChat(e.Chat) && e.Sender.User != "" {
			emit(map[string]any{"event": "typing", "thread_id": e.Chat.User, "sender_id": e.Sender.User, "active": e.State == waTypes.ChatPresenceComposing})
		}
	case *events.Receipt:
		if e.Sender.User == "" || e.Sender.User == strconv.FormatInt(w.userID, 10) || !validActivityChat(e.Chat) {
			return
		}
		var state string
		switch e.Type {
		case waTypes.ReceiptTypeDelivered:
			state = "delivered"
		case waTypes.ReceiptTypeRead:
			state = "read"
		default:
			return
		}
		emit(map[string]any{"event": "receipt", "thread_id": e.Chat.User, "sender_id": e.Sender.User, "status": state, "message_ids": e.MessageIDs})
	case *events.Presence:
		if e.From.Server != waTypes.MessengerServer || e.From.User == "" || e.From.User == strconv.FormatInt(w.userID, 10) {
			return
		}
		state := "online"
		if e.Unavailable {
			state = "offline"
		}
		lastActive := int64(0)
		if !e.LastSeen.IsZero() {
			lastActive = e.LastSeen.UnixMilli()
		}
		emit(map[string]any{"event": "presence", "id": e.From.User, "state": state, "until": time.Now().Add(90 * time.Second).UnixMilli(), "last_active": lastActive})
	case *events.Connected:
		w.mu.Lock()
		w.e2eeHistory = false
		w.mu.Unlock()
		emit(map[string]any{"event": "connected", "text": "Messenger đã kết nối, có kênh mã hóa."})
		if w.historyPrompted.CompareAndSwap(false, true) {
			go w.beginHistory()
		}
	case *events.Disconnected:
		w.mu.Lock()
		w.e2eeHistory = false
		w.mu.Unlock()
		emit(map[string]any{"event": "offline", "text": "Kênh mã hóa Messenger đã ngắt; đang chờ kết nối lại."})
	case *events.OfflineSyncPreview:
		w.mu.Lock()
		w.e2eeHistory = true
		w.mu.Unlock()
	case *events.OfflineSyncCompleted:
		w.mu.Lock()
		w.e2eeHistory = false
		w.mu.Unlock()
	case *events.FBMessage:
		w.emitE2EE(e)
	case *events.UndecryptableMessage:
		status("Có tin Messenger chưa giải mã được; lịch sử cũ có thể cần khôi phục riêng.")
	}
}

func validActivityChat(jid waTypes.JID) bool {
	return jid.User != "" && (jid.Server == waTypes.MessengerServer || jid.Server == waTypes.GroupServer)
}

func (w *worker) emitTableActivity(t *table.LSTable, historical bool) {
	// Hybrid LS keys and encrypted chat IDs refer to the same remote activity.
	w.mu.Lock()
	routes := make(map[string]string)
	for id, meta := range w.metadata {
		if meta.peerID != "" {
			routes[id] = meta.peerID
		}
	}
	w.mu.Unlock()
	threadID := func(key int64) string {
		id := strconv.FormatInt(key, 10)
		if route := routes[id]; route != "" {
			return route
		}
		return id
	}
	if !historical {
		for _, typing := range t.LSUpdateTypingIndicator {
			if typing.ThreadKey > 0 && typing.SenderId > 0 && typing.SenderId != w.userID {
				emit(map[string]any{"event": "typing", "thread_id": threadID(typing.ThreadKey), "sender_id": strconv.FormatInt(typing.SenderId, 10), "active": typing.IsTyping})
			}
		}
	}
	for _, receipt := range t.LSUpdateReadReceipt {
		if receipt.ThreadKey > 0 && receipt.ContactId > 0 && receipt.ContactId != w.userID && receipt.ReadWatermarkTimestampMs > 0 {
			emit(map[string]any{"event": "receipt", "thread_id": threadID(receipt.ThreadKey), "sender_id": strconv.FormatInt(receipt.ContactId, 10), "status": "read", "before": receipt.ReadWatermarkTimestampMs})
		}
	}
	for _, receipt := range t.LSUpdateDeliveryReceipt {
		if receipt.ThreadKey > 0 && receipt.ContactId > 0 && receipt.ContactId != w.userID && receipt.DeliveredWatermarkTimestampMs > 0 {
			emit(map[string]any{"event": "receipt", "thread_id": threadID(receipt.ThreadKey), "sender_id": strconv.FormatInt(receipt.ContactId, 10), "status": "delivered", "before": receipt.DeliveredWatermarkTimestampMs})
		}
	}
}
