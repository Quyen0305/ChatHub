// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"bytes"
	"context"
	"encoding/base64"
	"errors"
	"fmt"
	"image"
	_ "image/gif"
	"image/jpeg"
	_ "image/png"
	"net/url"
	"regexp"
	"strconv"
	"strings"
	"time"

	"go.mau.fi/mautrix-meta/pkg/messagix"
	"go.mau.fi/mautrix-meta/pkg/messagix/socket"
	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	metaTypes "go.mau.fi/mautrix-meta/pkg/messagix/types"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waArmadilloApplication"
	"go.mau.fi/whatsmeow/proto/waCommon"
	"go.mau.fi/whatsmeow/proto/waConsumerApplication"
	"go.mau.fi/whatsmeow/proto/waMediaTransport"
	waTypes "go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
)

var reInlineHTTPURL = regexp.MustCompile(`https?://[^\s"'<>\\]+`)

func isMediaCDNURL(raw string) bool {
	u, err := url.Parse(strings.TrimSpace(raw))
	if err != nil {
		return false
	}
	h := strings.ToLower(u.Hostname())
	return h == "fbcdn.net" || strings.HasSuffix(h, ".fbcdn.net") ||
		h == "fbsbx.com" || strings.HasSuffix(h, ".fbsbx.com")
}

func normalizeMetaLinkURL(raw string) string {
	s := strings.TrimSpace(raw)
	if s == "" {
		return ""
	}
	s = strings.TrimRight(s, ".,;:!?)\"'")
	lower := strings.ToLower(s)
	if strings.HasPrefix(lower, "http://") || strings.HasPrefix(lower, "https://") {
		if isMediaCDNURL(s) {
			return ""
		}
		if parsed, err := url.Parse(s); err == nil {
			host := strings.ToLower(parsed.Hostname())
			if (host == "l.facebook.com" || host == "lm.facebook.com") && parsed.Path == "/l.php" {
				if target := parsed.Query().Get("u"); target != "" {
					if unwrapped := normalizeMetaLinkURL(target); unwrapped != "" {
						return unwrapped
					}
				}
			}
		}
		return s
	}
	if strings.HasPrefix(lower, "fb://") {
		parsed, err := url.Parse(s)
		if err != nil {
			return ""
		}
		host := strings.ToLower(parsed.Host)
		if host == "facewebmodal" || host == "faceweb" {
			if href := strings.TrimSpace(parsed.Query().Get("href")); href != "" {
				if strings.HasPrefix(href, "/") {
					return "https://www.facebook.com" + href
				}
				return normalizeMetaLinkURL(href)
			}
		}
		seg := strings.Trim(parsed.Path, "/")
		switch host {
		case "reel", "reels":
			if seg != "" {
				return "https://www.facebook.com/reel/" + seg
			}
		case "video", "watch":
			if v := parsed.Query().Get("v"); v != "" {
				return "https://www.facebook.com/watch/?v=" + v
			}
			if seg != "" {
				return "https://www.facebook.com/watch/?v=" + seg
			}
		case "post", "story", "photo", "feed", "permalink":
			if id := firstNonempty(parsed.Query().Get("id"), parsed.Query().Get("story_fbid"), seg); id != "" {
				return "https://www.facebook.com/" + id
			}
		}
	}
	return ""
}

func extractURLFromBlob(blob string) string {
	if blob == "" {
		return ""
	}
	cleaned := strings.ReplaceAll(blob, `\/`, "/")
	for _, match := range reInlineHTTPURL.FindAllString(cleaned, 12) {
		if u := normalizeMetaLinkURL(match); u != "" {
			return u
		}
	}
	return ""
}

type contactMetadata struct {
	name, avatarURL string
	online          bool
	lastActiveTS    int64
	presenceUntil   int64
}
type threadMetadata struct {
	avatarURL                   string
	snippet                     string
	timestamp                   int64
	lastReadTS                  int64
	muteUntil                   int64
	muteKnown                   bool
	peerReadTS, peerDeliveredTS int64
	snippetSenderID             int64
	peerID, sourceID            string
	route                       bool
	ongoingCallState            int64
}

func normalizeTimestampMs(ts int64) int64 {
	if ts <= 0 {
		return 0
	}
	// 10-digit Unix seconds (2001–2286) -> 13-digit ms; preserves small synthetic test timestamps.
	if ts >= 1_000_000_000 && ts < 10_000_000_000 {
		return ts * 1000
	}
	// 16-digit Unix microseconds -> 13-digit ms.
	if ts >= 1_000_000_000_000_000 {
		return ts / 1000
	}
	return ts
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

// Caller holds w.mu. Returns an event to emit after releasing w.mu so locks are never held across stdout writes.
func (w *worker) updateContact(id int64, name, avatar string) (bool, map[string]any) {
	if id <= 0 {
		return false, nil
	}
	if w.contacts == nil {
		w.contacts = make(map[string]contactMetadata)
	}
	key := strconv.FormatInt(id, 10)
	old := w.contacts[key]
	next := contactMetadata{
		name:          firstNonempty(name, old.name, builtinContactName(key)),
		avatarURL:     firstNonempty(avatar, old.avatarURL),
		online:        old.online,
		lastActiveTS:  old.lastActiveTS,
		presenceUntil: old.presenceUntil,
	}
	if next == old {
		return false, nil
	}
	w.contacts[key] = next
	return true, map[string]any{
		"event":      "contact",
		"id":         key,
		"user_id":    key,
		"name":       next.name,
		"avatar_url": next.avatarURL,
	}
}

// Caller holds w.mu.
func (w *worker) addGroupParticipant(threadID int64, contactID int64) {
	w.addGroupParticipantWithRole(threadID, contactID, "")
}

// Caller holds w.mu.
func (w *worker) addGroupParticipantWithRole(threadID int64, contactID int64, role string) {
	if threadID <= 0 || contactID <= 0 {
		return
	}
	if w.participants == nil {
		w.participants = make(map[string][]string)
	}
	tKey := strconv.FormatInt(threadID, 10)
	cKey := strconv.FormatInt(contactID, 10)
	if role != "" {
		if w.participantRoles == nil {
			w.participantRoles = make(map[string]map[string]string)
		}
		if w.participantRoles[tKey] == nil {
			w.participantRoles[tKey] = make(map[string]string)
		}
		w.participantRoles[tKey][cKey] = role
	}
	for _, existing := range w.participants[tKey] {
		if existing == cKey {
			return
		}
	}
	w.participants[tKey] = append(w.participants[tKey], cKey)
}

// Caller holds w.mu.
func (w *worker) removeGroupParticipant(threadID int64, contactID int64) {
	if threadID <= 0 || contactID <= 0 || w.participants == nil {
		return
	}
	tKey := strconv.FormatInt(threadID, 10)
	cKey := strconv.FormatInt(contactID, 10)
	members := w.participants[tKey]
	for i, existing := range members {
		if existing == cKey {
			w.participants[tKey] = append(members[:i], members[i+1:]...)
			break
		}
	}
	if w.participantRoles != nil && w.participantRoles[tKey] != nil {
		delete(w.participantRoles[tKey], cKey)
	}
}

// Caller holds w.mu.
func (w *worker) threadMembers(id string, kind table.ThreadType) []map[string]any {
	if kind.IsOneToOne() {
		return nil
	}
	keys := []string{id}
	if src := w.metadata[id].sourceID; src != "" && src != id {
		keys = append(keys, src)
	}
	seen := make(map[string]bool)
	var out []map[string]any
	for _, k := range keys {
		roles := w.participantRoles[k]
		for _, pid := range w.participants[k] {
			if pid == "" || seen[pid] {
				continue
			}
			seen[pid] = true
			contact := w.contacts[pid]
			name := firstNonempty(contact.name, builtinContactName(pid), pid)
			role := ""
			if roles != nil {
				role = roles[pid]
			}
			if role == "" && w.participantRoles != nil {
				for _, rk := range keys {
					if r := w.participantRoles[rk][pid]; r != "" {
						role = r
						break
					}
				}
			}
			out = append(out, map[string]any{
				"id":         pid,
				"name":       name,
				"avatar_url": contact.avatarURL,
				"role":       role,
			})
			if len(out) >= 300 {
				return out
			}
		}
	}
	return out
}

// Caller holds w.mu.
func (w *worker) threadUnreadAndReadTS(id string, kind table.ThreadType, activityTS int64) (int64, int) {
	ownMeta := w.metadata[id]
	lastRead := ownMeta.lastReadTS
	snippetSender := ownMeta.snippetSenderID
	if kind.IsWhatsApp() && ownMeta.sourceID != "" {
		srcMeta := w.metadata[ownMeta.sourceID]
		lastRead = max(lastRead, srcMeta.lastReadTS)
		if snippetSender == 0 {
			snippetSender = srcMeta.snippetSenderID
		}
	}
	if lastRead <= 0 || activityTS <= 0 || lastRead >= activityTS {
		return lastRead, 0
	}
	if snippetSender > 0 && snippetSender == w.userID {
		return lastRead, 0
	}
	return lastRead, 1
}

// Caller holds w.mu.
func (w *worker) rememberMsgOrigin(msgID, threadID, senderID string, ts int64, own bool) {
	if msgID == "" || threadID == "" {
		return
	}
	if w.msgMeta == nil {
		w.msgMeta = make(map[string]msgOrigin)
	}
	if _, exists := w.msgMeta[msgID]; !exists {
		if len(w.msgMetaOrder) >= 4000 {
			evict := w.msgMetaOrder[0]
			w.msgMetaOrder = w.msgMetaOrder[1:]
			delete(w.msgMeta, evict)
		}
		w.msgMetaOrder = append(w.msgMetaOrder, msgID)
	}
	w.msgMeta[msgID] = msgOrigin{threadID: threadID, senderID: senderID, timestamp: ts, own: own}
}

// Caller holds w.mu. Contact identity applies to one-to-one threads; unnamed groups use participant names.
func (w *worker) threadDisplay(id string, kind table.ThreadType) (string, string, string, int64) {
	ownMeta := w.metadata[id]
	source := id
	if kind.IsWhatsApp() && ownMeta.sourceID != "" && w.kinds[ownMeta.sourceID] == kind {
		source = ownMeta.sourceID
	}
	meta := w.metadata[source]
	title := w.titles[source]
	if title == "" {
		title = w.titles[id]
	}
	avatar := firstNonempty(meta.avatarURL, ownMeta.avatarURL)
	snippet := firstNonempty(ownMeta.snippet, meta.snippet)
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
	return title, avatar, snippet, normalizeTimestampMs(max(meta.timestamp, ownMeta.timestamp))
}

func (w *worker) handleTable(t *table.LSTable) { w.handleTableHistory(t, false) }

func (w *worker) handleTableHistory(t *table.LSTable, historical bool) {
	w.handleTableInternal(t, historical, true)
}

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

// Caller holds w.mu. Never downgrade an encrypted thread's ThreadType to a plain type
// (e.g. when a pre-cutover open 1:1 thread shares the same numeric FBID as the E2EE JID).
func (w *worker) setThreadKind(id string, incoming table.ThreadType) (table.ThreadType, bool) {
	if existing, ok := w.kinds[id]; ok && existing.IsWhatsApp() && !incoming.IsWhatsApp() {
		return existing, true
	}
	w.kinds[id] = incoming
	return incoming, false
}

func (w *worker) handleTableInternal(t *table.LSTable, historical, allowPlainHistory bool) {
	if t == nil {
		return
	}
	w.mu.Lock()
	if w.kinds == nil {
		w.kinds = make(map[string]table.ThreadType)
	}
	if w.titles == nil {
		w.titles = make(map[string]string)
	}
	if w.contacts == nil {
		w.contacts = make(map[string]contactMetadata)
	}
	if w.metadata == nil {
		w.metadata = make(map[string]threadMetadata)
	}
	if w.participants == nil {
		w.participants = make(map[string][]string)
	}
	if w.pendingMappings == nil {
		w.pendingMappings = make(map[string]string)
	}
	if w.cutoverOpen == nil {
		w.cutoverOpen = make(map[string]int64)
	}
	if w.reactionV2Literals == nil {
		w.reactionV2Literals = make(map[int64]string)
	}

	var pendingEvents []map[string]any
	type lsCallStart struct {
		rawID string
		ts    int64
	}
	var startedCalls []lsCallStart
	var endedCallRawIDs []string
	// A live room update can arrive on the plain thread even after the chat
	// switched to encrypted messages. Handle the room independently of that route.
	updateRoom := func(id string, state, ts int64) {
		if historical {
			return
		}
		meta := w.metadata[id]
		if state > 0 && meta.ongoingCallState == 0 {
			startedCalls = append(startedCalls, lsCallStart{rawID: id, ts: ts})
		} else if state == 0 && meta.ongoingCallState > 0 {
			endedCallRawIDs = append(endedCallRawIDs, id)
		}
		meta.ongoingCallState = state
		w.metadata[id] = meta
	}
	changedContacts := make(map[string]bool)
	var missingContacts []int64
	var missingThreads []int64
	newE2EERoute := false
	cutoverSourceID, cutoverTargetID := "", ""
	if w.plainHistory != nil && w.plainHistory.outCursor != "" {
		cutoverSourceID = w.plainHistory.sourceID()
		cutoverTargetID = w.plainHistory.targetID()
	}

	applyContact := func(id int64, name, avatar string) {
		if changed, ev := w.updateContact(id, name, avatar); changed {
			changedContacts[strconv.FormatInt(id, 10)] = true
			if ev != nil {
				pendingEvents = append(pendingEvents, ev)
			}
		}
	}

	for _, contact := range t.LSDeleteThenInsertContact {
		name := firstNonempty(contact.Name, contact.FirstName, contact.SecondaryName, contact.Username)
		avatar := firstNonempty(contact.GetAvatarURL(), contact.ProfilePictureLargeFallbackUrl, contact.ProfilePictureFallbackUrl)
		applyContact(contact.Id, name, avatar)
	}
	nowMs := time.Now().UnixMilli()
	for _, pres := range t.LSDeleteThenInsertContactPresence {
		if pres.ContactId <= 0 {
			continue
		}
		cid := strconv.FormatInt(pres.ContactId, 10)
		expMs := normalizeTimestampMs(pres.ExpirationTimestampMs)
		online := pres.Status > 0 && (expMs == 0 || expMs > nowMs)
		lastActive := normalizeTimestampMs(pres.LastActiveTimestampMs)
		cm := w.contacts[cid]
		cm.online = online
		cm.presenceUntil = expMs
		if cm.presenceUntil == 0 {
			cm.presenceUntil = nowMs + 90_000
		}
		if lastActive > cm.lastActiveTS {
			cm.lastActiveTS = lastActive
		}
		w.contacts[cid] = cm
		pendingEvents = append(pendingEvents, map[string]any{
			"event":          "presence",
			"thread_id":      cid,
			"online":         online,
			"last_active_ts": cm.lastActiveTS,
			"until":          cm.presenceUntil,
		})
	}
	for _, contact := range t.LSVerifyContactRowExists {
		if contact.ContactIdType == table.ContactIDTypeSMSLocalID {
			continue
		}
		name := firstNonempty(contact.Name, contact.FirstName, contact.SecondaryName)
		avatar := firstNonempty(contact.ProfilePictureUrl, contact.ProfilePictureFallbackUrl)
		applyContact(contact.ContactId, name, avatar)
		key := strconv.FormatInt(contact.ContactId, 10)
		if contact.ContactId > 0 && (w.contacts[key].name == "" || w.contacts[key].avatarURL == "") {
			missingContacts = append(missingContacts, contact.ContactId)
		}
	}
	dirty := make(map[string]bool)
	for _, contact := range t.LSVerifyContactParticipantExist {
		applyContact(contact.ContactID, contact.Name, "")
		if contact.ThreadKey > 0 {
			tKey := strconv.FormatInt(contact.ThreadKey, 10)
			if tKey != cutoverSourceID {
				w.addGroupParticipant(contact.ThreadKey, contact.ContactID)
				dirty[tKey] = true
			}
		}
	}
	for _, reactor := range t.LSDeleteThenInsertReactionsV2Detail {
		name := firstNonempty(reactor.FullName, reactor.SecondaryName)
		avatar := firstNonempty(reactor.ProfilePictureURL, reactor.ProfilePictureFallbackURL)
		applyContact(reactor.ReactorID, name, avatar)
	}
	for _, part := range t.LSAddParticipantIdToGroupThread {
		applyContact(part.ContactId, part.Nickname, "")
		cKey := strconv.FormatInt(part.ContactId, 10)
		if part.ContactId > 0 && (w.contacts[cKey].name == "" || w.contacts[cKey].avatarURL == "") {
			missingContacts = append(missingContacts, part.ContactId)
		}
		tKey := strconv.FormatInt(part.ThreadKey, 10)
		if tKey != cutoverSourceID {
			role := ""
			if part.IsSuperAdmin || part.IsAdmin {
				role = "admin"
			} else if part.IsModerator {
				role = "moderator"
			}
			w.addGroupParticipantWithRole(part.ThreadKey, part.ContactId, role)
			dirty[tKey] = true
		}
	}
	for _, rem := range t.LSRemoveParticipantFromThread {
		tKey := strconv.FormatInt(rem.ThreadKey, 10)
		if tKey != cutoverSourceID {
			w.removeGroupParticipant(rem.ThreadKey, rem.ParticipantId)
			dirty[tKey] = true
		}
	}
	for _, mem := range t.LSInsertCommunityMember {
		name := firstNonempty(mem.Name, mem.FirstName, mem.Nickname)
		avatar := firstNonempty(mem.ProfilePictureURL, mem.ProfilePictureURLFallback)
		applyContact(mem.ContactID, name, avatar)
		if mem.CommunityID > 0 {
			tKey := strconv.FormatInt(mem.CommunityID, 10)
			if tKey != cutoverSourceID {
				w.addGroupParticipant(mem.CommunityID, mem.ContactID)
				dirty[tKey] = true
			}
		}
	}
	for _, mem := range t.LSUpdateOrInsertCommunityMember {
		name := firstNonempty(mem.Name, mem.FirstName, mem.Nickname)
		avatar := firstNonempty(mem.ProfilePictureURL, mem.ProfilePictureURLFallback)
		applyContact(mem.ContactID, name, avatar)
		if mem.CommunityID > 0 {
			tKey := strconv.FormatInt(mem.CommunityID, 10)
			if tKey != cutoverSourceID {
				w.addGroupParticipant(mem.CommunityID, mem.ContactID)
				dirty[tKey] = true
			}
		}
	}
	for _, link := range t.LSCreateOpenToE2EEThreadLink {
		if link.ShowOpenMessageHistory && link.OpenThreadID > 0 && link.ArmadilloThreadID > 0 {
			armID := strconv.FormatInt(link.ArmadilloThreadID, 10)
			w.cutoverOpen[armID] = link.OpenThreadID
			if peer := w.metadata[armID].peerID; peer != "" {
				w.cutoverOpen[peer] = link.OpenThreadID
			}
		}
	}
	for _, thread := range t.LSVerifyThreadExists {
		id := strconv.FormatInt(thread.ThreadKey, 10)
		if cutoverSourceID != "" && id == cutoverSourceID {
			continue
		}
		kind, downgraded := w.setThreadKind(id, thread.ThreadType)
		if downgraded {
			continue
		}
		dirty[id] = true
		if kind.IsWhatsApp() {
			if w.flushPendingMapping(id, dirty) {
				newE2EERoute = true
			}
		} else if w.titles[id] == "" {
			missingThreads = append(missingThreads, thread.ThreadKey)
			if kind.IsOneToOne() && w.contacts[id].name == "" {
				missingContacts = append(missingContacts, thread.ThreadKey)
			}
		}
	}
	for _, thread := range t.LSDeleteThenInsertThread {
		id := strconv.FormatInt(thread.ThreadKey, 10)
		if cutoverSourceID != "" && id == cutoverSourceID {
			continue
		}
		actTS := normalizeTimestampMs(thread.LastActivityTimestampMs)
		updateRoom(id, thread.OngoingCallState, actTS)
		kind, downgraded := w.setThreadKind(id, thread.ThreadType)
		if downgraded {
			w.titles[id] = firstNonempty(w.titles[id], thread.ThreadName)
			meta := w.metadata[id]
			meta.avatarURL = firstNonempty(meta.avatarURL, thread.ThreadPictureUrl, thread.ThreadPictureUrlFallback)
			w.metadata[id] = meta
			continue
		}
		w.titles[id] = firstNonempty(thread.ThreadName, w.titles[id])
		meta := w.metadata[id]
		meta.muteUntil, meta.muteKnown = thread.MuteExpireTimeMs, true
		readTS := normalizeTimestampMs(thread.LastReadWatermarkTimestampMs)
		meta.avatarURL = firstNonempty(thread.ThreadPictureUrl, thread.ThreadPictureUrlFallback, meta.avatarURL)
		meta.snippet = firstNonempty(thread.Snippet, meta.snippet)
		meta.timestamp = max(meta.timestamp, actTS)
		meta.lastReadTS = max(meta.lastReadTS, readTS)
		if thread.SnippetSenderContactId > 0 {
			meta.snippetSenderID = thread.SnippetSenderContactId
		}
		w.metadata[id] = meta
		dirty[id] = true
		if kind.IsWhatsApp() {
			if w.flushPendingMapping(id, dirty) {
				newE2EERoute = true
			}
		} else {
			missingThreads = append(missingThreads, thread.ThreadKey)
			if kind.IsOneToOne() && w.contacts[id].name == "" {
				missingContacts = append(missingContacts, thread.ThreadKey)
			}
		}
	}
	for _, thread := range t.LSUpdateOrInsertThread {
		id := strconv.FormatInt(thread.ThreadKey, 10)
		if cutoverSourceID != "" && id == cutoverSourceID {
			continue
		}
		actTS := normalizeTimestampMs(thread.LastActivityTimestampMs)
		updateRoom(id, thread.OngoingCallState, max(normalizeTimestampMs(thread.OngoingCallTimestampMS), actTS))
		kind, downgraded := w.setThreadKind(id, thread.ThreadType)
		if downgraded {
			w.titles[id] = firstNonempty(w.titles[id], thread.ThreadName)
			meta := w.metadata[id]
			meta.avatarURL = firstNonempty(meta.avatarURL, thread.ThreadPictureUrl, thread.ThreadPictureUrlFallback)
			w.metadata[id] = meta
			continue
		}
		w.titles[id] = firstNonempty(thread.ThreadName, w.titles[id])
		meta := w.metadata[id]
		meta.muteUntil, meta.muteKnown = thread.MuteExpireTimeMs, true
		readTS := normalizeTimestampMs(thread.LastReadWatermarkTimestampMs)
		meta.avatarURL = firstNonempty(thread.ThreadPictureUrl, thread.ThreadPictureUrlFallback, meta.avatarURL)
		meta.snippet = firstNonempty(thread.Snippet, meta.snippet)
		meta.timestamp = max(meta.timestamp, actTS)
		meta.lastReadTS = max(meta.lastReadTS, readTS)
		if thread.SnippetSenderContactId > 0 {
			meta.snippetSenderID = thread.SnippetSenderContactId
		}
		w.metadata[id] = meta
		dirty[id] = true
		if kind.IsWhatsApp() {
			if w.flushPendingMapping(id, dirty) {
				newE2EERoute = true
			}
		} else {
			missingThreads = append(missingThreads, thread.ThreadKey)
			if kind.IsOneToOne() && w.contacts[id].name == "" {
				missingContacts = append(missingContacts, thread.ThreadKey)
			}
		}
	}
	for _, rtc := range t.LSDeleteRtcRoomOnThread {
		if historical {
			continue
		}
		id := strconv.FormatInt(rtc.ThreadKey, 10)
		meta := w.metadata[id]
		meta.ongoingCallState = 0
		w.metadata[id] = meta
		endedCallRawIDs = append(endedCallRawIDs, id)
	}
	for _, r := range t.LSMarkThreadRead {
		id := strconv.FormatInt(r.ThreadKey, 10)
		if id == "" || (cutoverSourceID != "" && id == cutoverSourceID) {
			continue
		}
		meta := w.metadata[id]
		meta.lastReadTS = max(meta.lastReadTS, normalizeTimestampMs(r.LastReadWatermarkTimestampMs))
		w.metadata[id] = meta
		dirty[id] = true
	}
	for _, r := range t.LSMarkThreadReadV2 {
		id := strconv.FormatInt(r.ThreadKey, 10)
		if id == "" || (cutoverSourceID != "" && id == cutoverSourceID) {
			continue
		}
		meta := w.metadata[id]
		meta.lastReadTS = max(meta.lastReadTS, normalizeTimestampMs(r.LastReadWatermarkTimestampMs))
		w.metadata[id] = meta
		dirty[id] = true
	}
	for _, update := range t.LSUpdateThreadMuteSetting {
		if update.ThreadKey <= 0 {
			continue
		}
		id := strconv.FormatInt(update.ThreadKey, 10)
		id = firstNonempty(w.metadata[id].sourceID, id)
		meta := w.metadata[id]
		meta.muteUntil, meta.muteKnown = update.MuteExpireTimeMS, true
		w.metadata[id] = meta
		if _, known := w.kinds[id]; known {
			dirty[id] = true
		}
	}
	// Participant snapshots can precede the encrypted thread mapping.
	// Preserve peer watermarks on the source until its public route exists.
	for _, part := range t.LSAddParticipantIdToGroupThread {
		if part.ContactId <= 0 || part.ContactId == w.userID || part.ThreadKey <= 0 {
			continue
		}
		id := strconv.FormatInt(part.ThreadKey, 10)
		meta := w.metadata[id]
		meta.peerReadTS = max(meta.peerReadTS, normalizeTimestampMs(part.ReadWatermarkTimestampMs))
		meta.peerDeliveredTS = max(meta.peerDeliveredTS, normalizeTimestampMs(part.DeliveredWatermarkTimestampMs))
		w.metadata[id] = meta
	}
	for _, thread := range t.LSSyncUpdateThreadName {
		id := strconv.FormatInt(thread.ThreadKey, 10)
		if cutoverSourceID != "" && id == cutoverSourceID {
			continue
		}
		w.titles[id] = firstNonempty(thread.ThreadName, w.titles[id])
		dirty[id] = true
	}
	for _, thread := range t.LSSetThreadImageURL {
		id := strconv.FormatInt(thread.ThreadKey, 10)
		if cutoverSourceID != "" && id == cutoverSourceID {
			continue
		}
		meta := w.metadata[id]
		meta.avatarURL = firstNonempty(thread.ImageURL, thread.ImageFallbackURL, meta.avatarURL)
		w.metadata[id] = meta
		dirty[id] = true
	}
	// Process LSVerifyHybridThreadExists before authority mappings so ThreadType is known first.
	for _, mapping := range t.LSVerifyHybridThreadExists {
		id := strconv.FormatInt(mapping.ThreadKey, 10)
		if mapping.ThreadType.IsWhatsApp() {
			w.kinds[id] = mapping.ThreadType
		}
		if w.mapThreadMetadata(mapping.ThreadKey, mapping.ThreadJID, dirty) {
			newE2EERoute = true
		}
		meta := w.metadata[id]
		meta.timestamp = max(meta.timestamp, normalizeTimestampMs(mapping.LastActivityTimestampMS))
		meta.lastReadTS = max(meta.lastReadTS, normalizeTimestampMs(mapping.LastReadWatermarkTimestampMS))
		w.metadata[id] = meta
	}
	for _, mapping := range t.LSUpdateThreadAuthorityAndMappingWithOTIDFromJID {
		if w.mapThreadMetadata(mapping.ThreadKey, mapping.ThreadJID, dirty) {
			newE2EERoute = true
		}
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
		if cutoverSourceID != "" && id == cutoverSourceID {
			continue
		}
		kind := w.kinds[id]
		if kind.IsOneToOne() {
			peer := firstNonempty(w.metadata[id].peerID, id)
			if cid, err := strconv.ParseInt(peer, 10, 64); err == nil && cid > 0 && (w.contacts[peer].name == "" || w.contacts[peer].avatarURL == "") {
				missingContacts = append(missingContacts, cid)
			}
		}
		title, avatar, snippet, timestamp := w.threadDisplay(id, kind)
		if !kind.IsOneToOne() && !kind.IsWhatsApp() && avatar == "" {
			source := firstNonempty(w.metadata[id].sourceID, id)
			if tid, err := strconv.ParseInt(source, 10, 64); err == nil && tid > 0 {
				missingThreads = append(missingThreads, tid)
			}
		}
		lastReadTS, unreadCount := w.threadUnreadAndReadTS(id, kind, timestamp)
		ev := map[string]any{
			"event":        "thread",
			"thread_id":    id,
			"thread_type":  kind,
			"title":        title,
			"avatar_url":   avatar,
			"timestamp":    timestamp,
			"unread_count": unreadCount,
		}
		src := w.metadata[firstNonempty(w.metadata[id].sourceID, id)]
		if src.muteKnown {
			ev["mute_until"] = src.muteUntil
		}
		if src.peerReadTS > 0 {
			ev["peer_read_ts"] = src.peerReadTS
		}
		if src.peerDeliveredTS > 0 {
			ev["peer_delivered_ts"] = src.peerDeliveredTS
		}
		if lastReadTS > 0 {
			ev["last_read_ts"] = lastReadTS
		}
		if snippet != "" {
			ev["snippet"] = snippet
		}
		if kind.IsOneToOne() {
			peer := firstNonempty(w.metadata[id].peerID, id)
			cMeta := w.contacts[peer]
			if cMeta.online || cMeta.lastActiveTS > 0 {
				ev["online"] = cMeta.online && cMeta.presenceUntil > nowMs
				ev["until"] = cMeta.presenceUntil
				ev["last_active_ts"] = cMeta.lastActiveTS
			}
		} else if members := w.threadMembers(id, kind); len(members) > 0 {
			ev["members"] = members
			ev["member_count"] = len(members)
		}
		pendingEvents = append(pendingEvents, ev)
	}
	resolvePublicID := func(rawID string) (string, bool) {
		pub := rawID
		if w.kinds[pub].IsWhatsApp() {
			if peer := w.metadata[pub].peerID; peer != "" && !w.metadata[pub].route {
				pub = peer
			}
			if !w.metadata[pub].route {
				return "", false
			}
		}
		return pub, pub != ""
	}
	addReceipt := func(threadKey, contactID, watermark int64, status string) {
		if threadKey <= 0 || contactID <= 0 || watermark <= 0 {
			return
		}
		raw := strconv.FormatInt(threadKey, 10)
		if contactID != w.userID {
			meta := w.metadata[raw]
			if status == "read" {
				meta.peerReadTS = max(meta.peerReadTS, normalizeTimestampMs(watermark))
			} else {
				meta.peerDeliveredTS = max(meta.peerDeliveredTS, normalizeTimestampMs(watermark))
			}
			w.metadata[raw] = meta
		}
		if threadID, ok := resolvePublicID(raw); ok {
			pendingEvents = append(pendingEvents, map[string]any{
				"event": "receipt", "thread_id": threadID, "sender_id": strconv.FormatInt(contactID, 10),
				"watermark_ts": normalizeTimestampMs(watermark), "status": status,
			})
		}
	}
	for _, receipt := range t.LSUpdateReadReceipt {
		addReceipt(receipt.ThreadKey, receipt.ContactId, receipt.ReadWatermarkTimestampMs, "read")
	}
	for _, receipt := range t.LSUpdateDeliveryReceipt {
		addReceipt(receipt.ThreadKey, receipt.ContactId, receipt.DeliveredWatermarkTimestampMs, "delivered")
	}
	for _, ind := range t.LSUpdateTypingIndicator {
		if ind.ThreadKey <= 0 || ind.SenderId <= 0 || ind.SenderId == w.userID {
			continue
		}
		senderKey := strconv.FormatInt(ind.SenderId, 10)
		pub, ok := resolvePublicID(strconv.FormatInt(ind.ThreadKey, 10))
		if !ok {
			continue
		}
		senderName := firstNonempty(w.contacts[senderKey].name, builtinContactName(senderKey), senderKey)
		pendingEvents = append(pendingEvents, map[string]any{
			"event":     "typing",
			"thread_id": pub,
			"sender":    senderName,
			"sender_id": senderKey,
			"active":    ind.IsTyping,
		})
	}
	type resolvedCallStart struct {
		threadID string
		callID   string
		ts       int64
	}
	var resolvedStarts []resolvedCallStart
	for _, sc := range startedCalls {
		pub, ok := resolvePublicID(sc.rawID)
		if !ok || (cutoverSourceID != "" && pub == cutoverSourceID) {
			continue
		}
		if w.ongoingCalls == nil {
			w.ongoingCalls = make(map[string]string)
		}
		if w.ongoingCalls[pub] != "" {
			continue
		}
		ts := sc.ts
		if ts <= 0 {
			ts = time.Now().UnixMilli()
		}
		cid := fmt.Sprintf("ls-call-%s-%d", pub, ts)
		w.ongoingCalls[pub] = cid
		resolvedStarts = append(resolvedStarts, resolvedCallStart{threadID: pub, callID: cid, ts: ts})
	}
	var resolvedEnds []string
	for _, rawID := range endedCallRawIDs {
		if pub, ok := resolvePublicID(rawID); ok {
			resolvedEnds = append(resolvedEnds, pub)
		}
	}
	w.mu.Unlock()

	for _, ev := range pendingEvents {
		emit(ev)
	}
	for _, sc := range resolvedStarts {
		w.recordAndEmitIncomingCall(sc.threadID, sc.callID, "", waTypes.JID{}, "audio", "", sc.ts, false)
	}
	for _, pubID := range resolvedEnds {
		w.emitCallEnded("", pubID)
	}

	attachmentsByMsg := make(map[string][]map[string]any)
	fallbackByMsg := make(map[string]string)
	callByMsg := make(map[string]*callInfo)
	addRichAtt := func(msgID, kind, targetURL, previewURL, name, subtitle, header, headerAvatar string) {
		if msgID == "" {
			return
		}
		if targetURL != "" || previewURL != "" || name != "" || header != "" {
			storedURL := targetURL
			if kind != "link" && kind != "video" && storedURL == "" {
				storedURL = previewURL
			}
			item := map[string]any{
				"kind":        kind,
				"url":         storedURL,
				"preview_url": firstNonempty(previewURL, storedURL),
				"name":        name,
			}
			if subtitle != "" {
				item["subtitle"] = subtitle
			}
			if header != "" {
				item["header"] = header
			}
			if headerAvatar != "" {
				item["header_avatar"] = headerAvatar
			}
			attachmentsByMsg[msgID] = append(attachmentsByMsg[msgID], item)
		}
		if fallbackByMsg[msgID] == "" {
			fallbackByMsg[msgID] = fallbackLabelForKind(kind, firstNonempty(name, header))
		}
	}
	addAtt := func(msgID, kind, url, previewURL, name string) {
		addRichAtt(msgID, kind, url, previewURL, name, "", "", "")
	}

	// Index real clickable post/link URLs from CTA rows, attachment items, and message text
	// BEFORE scanning LSInsertAttachment / LSInsertXmaAttachment so shared posts never fall back to thumbnail CDN URLs.
	ctaURLByID := make(map[int64]string, len(t.LSInsertAttachmentCta))
	ctaURLByFBID := make(map[string]string, len(t.LSInsertAttachmentCta))
	ctaURLByMsg := make(map[string]string, len(t.LSInsertAttachmentCta))
	for _, cta := range t.LSInsertAttachmentCta {
		u := firstNonempty(
			normalizeMetaLinkURL(cta.ActionUrl),
			normalizeMetaLinkURL(cta.NativeUrl),
			extractURLFromBlob(cta.ActionContentBlob),
		)
		if u == "" && cta.TargetId > 0 {
			u = fmt.Sprintf("https://www.facebook.com/%d", cta.TargetId)
		}
		if u == "" {
			continue
		}
		if cta.CtaId > 0 && ctaURLByID[cta.CtaId] == "" {
			ctaURLByID[cta.CtaId] = u
		}
		if cta.AttachmentFbid != "" && ctaURLByFBID[cta.AttachmentFbid] == "" {
			ctaURLByFBID[cta.AttachmentFbid] = u
		}
		if cta.MessageId != "" && ctaURLByMsg[cta.MessageId] == "" {
			ctaURLByMsg[cta.MessageId] = u
		}
	}
	for _, item := range t.LSInsertAttachmentItem {
		u := firstNonempty(
			normalizeMetaLinkURL(item.DefaultActionUrl),
			ctaURLByID[item.DefaultCtaId],
			ctaURLByID[item.AttachmentCta1Id],
			ctaURLByID[item.AttachmentCta2Id],
			ctaURLByID[item.AttachmentCta3Id],
		)
		if u == "" {
			continue
		}
		if item.AttachmentFbid != "" && ctaURLByFBID[item.AttachmentFbid] == "" {
			ctaURLByFBID[item.AttachmentFbid] = u
		}
		if item.MessageId != "" && ctaURLByMsg[item.MessageId] == "" {
			ctaURLByMsg[item.MessageId] = u
		}
	}
	msgTextURL := make(map[string]string)
	for _, m := range t.LSInsertMessage {
		if m.MessageId != "" && m.Text != "" {
			if u := extractURLFromBlob(m.Text); u != "" {
				msgTextURL[m.MessageId] = u
			}
		}
	}
	for _, m := range t.LSUpsertMessage {
		if m.MessageId != "" && m.Text != "" && msgTextURL[m.MessageId] == "" {
			if u := extractURLFromBlob(m.Text); u != "" {
				msgTextURL[m.MessageId] = u
			}
		}
	}
	for _, m := range t.LSDeleteThenInsertMessage {
		if m.MessageId != "" && m.Text != "" && msgTextURL[m.MessageId] == "" {
			if u := extractURLFromBlob(m.Text); u != "" {
				msgTextURL[m.MessageId] = u
			}
		}
	}
	resolveXMALinkURL := func(actionURL, playableURL, playableFallback, xmaDataclass, attFBID, msgID string, defaultCtaID, cta1, cta2, cta3, targetID int64) string {
		u := firstNonempty(
			normalizeMetaLinkURL(actionURL),
			ctaURLByID[defaultCtaID],
			ctaURLByID[cta1],
			ctaURLByID[cta2],
			ctaURLByID[cta3],
			ctaURLByFBID[attFBID],
			ctaURLByMsg[msgID],
			extractURLFromBlob(xmaDataclass),
			normalizeMetaLinkURL(playableURL),
			normalizeMetaLinkURL(playableFallback),
			msgTextURL[msgID],
		)
		if u == "" && targetID > 0 {
			u = fmt.Sprintf("https://www.facebook.com/%d", targetID)
		}
		return u
	}

	for _, att := range t.LSInsertStickerAttachment {
		url := firstNonempty(att.ImageUrl, att.ImageUrlFallback, att.PreviewUrl, att.PreviewUrlFallback, att.PlayableUrl, att.PlayableUrlFallback)
		preview := firstNonempty(att.PreviewUrl, att.PreviewUrlFallback, url)
		addAtt(att.MessageId, "sticker", url, preview, att.AccessibilitySummaryText)
	}
	seenBlobFBIDs := make(map[string]bool, len(t.LSInsertBlobAttachment))
	for _, att := range t.LSInsertBlobAttachment {
		// Meta frequently duplicates LSInsertBlobAttachment rows with identical AttachmentFbid on initial sync.
		if att.AttachmentFbid != "" {
			if seenBlobFBIDs[att.AttachmentFbid] {
				continue
			}
			seenBlobFBIDs[att.AttachmentFbid] = true
		}
		url := firstNonempty(att.PlayableUrl, att.PlayableUrlFallback, att.PreviewUrlLarge, att.PreviewUrl, att.PreviewUrlFallback)
		preview := firstNonempty(att.PreviewUrlLarge, att.PreviewUrl, att.PreviewUrlFallback, att.PlayableUrl, att.PlayableUrlFallback)
		mime := firstNonempty(att.PlayableUrlMimeType, att.AttachmentMimeType, att.PreviewUrlMimeType)
		kind := classifyAttachmentKind(att.AttachmentType, mime, att.Filename, url, preview)
		if kind == "video" {
			url = firstNonempty(att.PlayableUrl, att.PlayableUrlFallback)
		}
		addAtt(att.MessageId, kind, url, preview, att.Filename)
	}
	for _, att := range t.LSInsertAttachment {
		img := firstNonempty(att.ImageUrl, att.ImageUrlFallback, att.PreviewUrl, att.PreviewUrlFallback)
		header := strings.TrimSpace(att.HeaderTitle)
		title := firstNonempty(att.TitleText, att.BodyText, att.DescriptionText)
		subtitle := firstNonempty(att.SubtitleText, att.SourceText, att.HeaderSubtitleText, att.AttributionAppName)
		resolvedLink := resolveXMALinkURL(
			att.ActionUrl, att.PlayableUrl, att.PlayableUrlFallback, "",
			att.AttachmentFbid, att.MessageId,
			att.DefaultCtaId, att.AttachmentCta1Id, att.AttachmentCta2Id, att.AttachmentCta3Id,
			att.TargetId,
		)
		directMedia := att.AttachmentType == table.AttachmentTypeVideo || att.AttachmentType == table.AttachmentTypeImage || att.AttachmentType == table.AttachmentTypeAnimatedImage
		isRichLink := att.HasXma || !directMedia && (resolvedLink != "" || header != "" || (title != "" && (subtitle != "" || att.TargetId > 0)))
		if isRichLink {
			headerAvatar := firstNonempty(att.HeaderImageUrl, att.HeaderImageUrlFallback)
			addRichAtt(att.MessageId, "link", resolvedLink, img, firstNonempty(title, att.Filename), subtitle, header, headerAvatar)
			continue
		}
		url := firstNonempty(att.PlayableUrl, att.PlayableUrlFallback, att.ImageUrl, att.ImageUrlFallback, att.PreviewUrl, att.PreviewUrlFallback)
		preview := firstNonempty(att.ImageUrl, att.ImageUrlFallback, att.PreviewUrl, att.PreviewUrlFallback, att.PlayableUrl, att.PlayableUrlFallback)
		mime := firstNonempty(att.PlayableUrlMimeType, att.AttachmentMimeType, att.PreviewUrlMimeType)
		kind := classifyAttachmentKind(att.AttachmentType, mime, att.Filename, url, preview)
		if kind == "video" {
			url = firstNonempty(att.PlayableUrl, att.PlayableUrlFallback)
		}
		addAtt(att.MessageId, kind, url, preview, firstNonempty(att.Filename, att.TitleText))
	}
	for _, att := range t.LSInsertXmaAttachment {
		if info, summary, joinURL := parsePlainCallXMA(att); info != nil {
			if att.MessageId != "" {
				callByMsg[att.MessageId] = info
				fallbackByMsg[att.MessageId] = summary
			}
			if joinURL != "" {
				if att.ThreadKey > 0 {
					tKey := strconv.FormatInt(att.ThreadKey, 10)
					w.mu.Lock()
					if w.kinds[tKey].IsWhatsApp() && w.metadata[tKey].peerID != "" && !w.metadata[tKey].route {
						tKey = w.metadata[tKey].peerID
					}
					if w.ongoingCallURLs == nil {
						w.ongoingCallURLs = make(map[string]string)
					}
					w.ongoingCallURLs[tKey] = joinURL
					w.mu.Unlock()
				}
				addAtt(att.MessageId, "link", joinURL, "", summary)
			}
			continue
		}
		img := firstNonempty(att.PreviewUrlLarge, att.ImageUrl, att.ImageUrlFallback, att.PreviewUrl, att.PreviewUrlFallback)
		target := resolveXMALinkURL(
			att.ActionUrl, att.PlayableUrl, att.PlayableUrlFallback, att.XmaDataclass,
			att.AttachmentFbid, att.MessageId,
			att.DefaultCtaId, att.AttachmentCta1Id, att.AttachmentCta2Id, att.AttachmentCta3Id,
			att.TargetId,
		)
		title := firstNonempty(att.TitleText, att.CaptionBodyText, att.BodyText, att.DescriptionText)
		subtitle := firstNonempty(att.SubtitleText, att.SourceText, att.HeaderSubtitleText, att.AttributionAppName)
		header := strings.TrimSpace(att.HeaderTitle)
		headerAvatar := firstNonempty(att.HeaderImageUrl, att.HeaderImageUrlFallback)
		kind := "link"
		if img != "" && target == "" && title == "" && subtitle == "" && header == "" && att.TargetId <= 0 {
			kind = "image"
		}
		addRichAtt(att.MessageId, kind, target, img, firstNonempty(title, subtitle), subtitle, header, headerAvatar)
	}

	ranges := make(map[int64][]*table.LSInsertNewMessageRange, len(t.LSInsertNewMessageRange))
	for _, span := range t.LSInsertNewMessageRange {
		ranges[span.ThreadKey] = append(ranges[span.ThreadKey], span)
	}
	for _, m := range t.LSInsertMessage {
		if m.SenderId > 0 {
			missingContacts = append(missingContacts, m.SenderId)
		}
		// A single publish can contain a history range and a live insert in the same conversation.
		fromHistory := historical
		for _, span := range ranges[m.ThreadKey] {
			if m.MessageId == span.MinMessageId || m.MessageId == span.MaxMessageId ||
				((span.MinTimestampMs <= 0 || m.TimestampMs >= span.MinTimestampMs) &&
					(span.MaxTimestampMs <= 0 || m.TimestampMs <= span.MaxTimestampMs)) {
				fromHistory = true
				break
			}
		}
		if info := callByMsg[m.MessageId]; info != nil && info.State == "ongoing" &&
			!fromHistory && !m.IsUnsent && m.SenderId > 0 && m.SenderId != w.getUserID() {
			w.mu.RLock()
			pub, ok := resolvePublicID(strconv.FormatInt(m.ThreadKey, 10))
			w.mu.RUnlock()
			if ok {
				w.recordAndEmitIncomingCall(pub, m.MessageId, strconv.FormatInt(m.SenderId, 10), waTypes.JID{}, info.Mode, "", normalizeTimestampMs(m.TimestampMs), false)
			}
		}
		w.emitPlainFull(m.ThreadKey, m.MessageId, m.SenderId, m.Text, m.StickerId, m.TimestampMs, fromHistory, m.IsUnsent, allowPlainHistory, attachmentsByMsg[m.MessageId], fallbackByMsg[m.MessageId], callByMsg[m.MessageId],
			plainQuote(m.ReplySourceId, m.ReplyToUserId, m.ReplyMessageText, m.ReplySnippet))
	}
	for _, m := range t.LSUpsertMessage {
		if m.SenderId > 0 {
			missingContacts = append(missingContacts, m.SenderId)
		}
		w.emitPlainFull(m.ThreadKey, m.MessageId, m.SenderId, m.Text, m.StickerId, m.TimestampMs, true, m.IsUnsent, allowPlainHistory, attachmentsByMsg[m.MessageId], fallbackByMsg[m.MessageId], callByMsg[m.MessageId],
			plainQuote(m.ReplySourceId, m.ReplyToUserId, m.ReplyMessageText, m.ReplySnippet))
	}
	for _, m := range t.LSDeleteThenInsertMessage {
		if m.SenderId > 0 {
			missingContacts = append(missingContacts, m.SenderId)
		}
		w.emitPlainFull(m.ThreadKey, m.MessageId, m.SenderId, m.Text, m.StickerId, m.TimestampMs, true, m.IsUnsent, allowPlainHistory, attachmentsByMsg[m.MessageId], fallbackByMsg[m.MessageId], callByMsg[m.MessageId],
			plainQuote(m.ReplySourceId, m.ReplyToUserId, m.ReplyMessageText, m.ReplySnippet))
	}
	for _, edit := range t.LSEditMessage {
		if edit.MessageID == "" || edit.Text == "" {
			continue
		}
		w.mu.RLock()
		origin, ok := w.msgMeta[edit.MessageID]
		w.mu.RUnlock()
		if !ok {
			continue
		}
		tid, err1 := strconv.ParseInt(origin.threadID, 10, 64)
		sid, err2 := strconv.ParseInt(origin.senderID, 10, 64)
		if err1 == nil && err2 == nil {
			w.emitPlainFull(tid, edit.MessageID, sid, edit.Text, 0, origin.timestamp, true, false, false, nil, "", nil, nil)
		}
	}
	for _, del := range t.LSDeleteMessage {
		if del.MessageId == "" {
			continue
		}
		w.mu.RLock()
		origin, ok := w.msgMeta[del.MessageId]
		w.mu.RUnlock()
		if !ok {
			if del.ThreadKey > 0 {
				emit(map[string]any{
					"event": "message", "thread_id": strconv.FormatInt(del.ThreadKey, 10),
					"id": del.MessageId, "text": "[Tin nhắn đã được thu hồi]",
					"historical": true, "recall_cached_only": true,
				})
			}
			continue
		}
		sid, err := strconv.ParseInt(origin.senderID, 10, 64)
		if err == nil {
			w.emitPlainFull(del.ThreadKey, del.MessageId, sid, "", 0, origin.timestamp, true, true, false, nil, "", nil, nil)
		}
	}
	reactionThreadID := func(raw int64) string {
		tid := strconv.FormatInt(raw, 10)
		if cutoverSourceID != "" && tid == cutoverSourceID && cutoverTargetID != "" {
			return cutoverTargetID
		}
		return tid
	}
	for _, r := range t.LSUpsertReaction {
		if r.MessageId != "" {
			emit(map[string]any{
				"event":      "reaction",
				"thread_id":  reactionThreadID(r.ThreadKey),
				"message_id": r.MessageId,
				"sender_id":  strconv.FormatInt(r.ActorId, 10),
				"emoji":      r.Reaction,
			})
		}
	}
	selfID := w.getUserID()
	for _, r := range t.LSUpdateOrInsertReactionV2 {
		if r.ReactionFBID != 0 && r.ReactionLiteral != "" {
			w.mu.Lock()
			w.reactionV2Literals[r.ReactionFBID] = r.ReactionLiteral
			w.mu.Unlock()
		}
		// ReactionV2 is an aggregate counter; only emit a per-user reaction for viewer (never ReactionFBID as sender_id).
		if r.MessageID != "" && r.ViewerIsReactor && selfID > 0 {
			emit(map[string]any{
				"event":      "reaction",
				"thread_id":  reactionThreadID(r.ThreadKey),
				"message_id": r.MessageID,
				"sender_id":  strconv.FormatInt(selfID, 10),
				"emoji":      r.ReactionLiteral,
			})
		}
	}
	for _, d := range t.LSDeleteThenInsertReactionsV2Detail {
		if d.MessageID == "" || d.ReactorID <= 0 {
			continue
		}
		w.mu.RLock()
		emoji := w.reactionV2Literals[d.ReactionFBID]
		w.mu.RUnlock()
		if emoji != "" {
			emit(map[string]any{
				"event":      "reaction",
				"thread_id":  reactionThreadID(d.ThreadID),
				"message_id": d.MessageID,
				"sender_id":  strconv.FormatInt(d.ReactorID, 10),
				"emoji":      emoji,
			})
		}
	}
	for _, r := range t.LSDeleteReaction {
		if r.MessageId != "" {
			emit(map[string]any{
				"event":      "reaction",
				"thread_id":  reactionThreadID(r.ThreadKey),
				"message_id": r.MessageId,
				"sender_id":  strconv.FormatInt(r.ActorId, 10),
				"emoji":      "",
			})
		}
	}
	for _, r := range t.LSDeleteReactionV2 {
		if r.MessageID != "" && selfID > 0 {
			emit(map[string]any{
				"event":      "reaction",
				"thread_id":  reactionThreadID(r.ThreadKey),
				"message_id": r.MessageID,
				"sender_id":  strconv.FormatInt(selfID, 10),
				"emoji":      "",
			})
		}
	}

	if w.getClient() != nil {
		w.scheduleMetadataAndHistorySync(missingContacts, missingThreads)
		if newE2EERoute {
			w.startHistory()
		}
	}
	if allowPlainHistory {
		w.completePlainHistory(t)
	}
}

func (w *worker) backfillInboxThreads(c *messagix.Client) {
	ctx := w.baseContext()
	const maxBatchesPerGroup = 25
	for _, syncGroup := range []int64{1, 95} {
		var prevMinThreadKey int64
		for batch := 0; batch < maxBatchesPerGroup; batch++ {
			if ctx.Err() != nil || w.getClient() != c || !c.IsConnected() {
				return
			}
			w.lsMu.Lock()
			ks := c.GetSyncGroupKeyStore(syncGroup)
			var hasMore bool
			var parentKey, minThreadKey, minActivityTS int64
			var cursor string
			if ks != nil {
				hasMore = ks.HasMoreBefore
				parentKey = ks.ParentThreadKey
				minThreadKey = ks.MinThreadKey
				minActivityTS = ks.MinLastActivityTimestampMs
			}
			cursor = c.GetCursor(syncGroup)
			w.lsMu.Unlock()
			if !hasMore || (batch > 0 && minThreadKey == prevMinThreadKey) {
				break
			}
			prevMinThreadKey = minThreadKey

			batchCtx, cancel := context.WithTimeout(ctx, 25*time.Second)
			tbl, err := c.ExecuteTasks(batchCtx, &socket.FetchThreadsTask{
				IsAfter:                    0,
				ParentThreadKey:            parentKey,
				ReferenceThreadKey:         minThreadKey,
				ReferenceActivityTimestamp: minActivityTS,
				AdditionalPagesToFetch:     0,
				Cursor:                     cursor,
				SyncGroup:                  int(syncGroup),
			})
			cancel()
			if err != nil || tbl == nil {
				break
			}
			w.syncTable(ctx, tbl, true, true, false)

			timer := time.NewTimer(200 * time.Millisecond)
			select {
			case <-timer.C:
			case <-ctx.Done():
				timer.Stop()
				return
			}
		}
	}
}

func (w *worker) scheduleMetadataAndHistorySync(contacts []int64, threads []int64) {
	w.scheduleMetadataSync(contacts, threads, false)
}

func (w *worker) scheduleMetadataSync(contacts []int64, threads []int64, refresh bool) {
	w.scheduleMetadataSyncMode(contacts, threads, refresh, false)
}

func (w *worker) scheduleMetadataSyncMode(contacts []int64, threads []int64, refresh, metadataOnly bool) {
	if w.getClient() == nil {
		return
	}
	todoContacts, todoThreads := w.claimMetadataLookups(contacts, threads, refresh)
	w.runMetadataLookups(todoContacts, todoThreads, metadataOnly)
}

func (w *worker) claimMetadataLookups(contacts []int64, threads []int64, refresh bool) ([]int64, []int64) {
	w.mu.Lock()
	defer w.mu.Unlock()
	if w.fetchedContacts == nil {
		w.fetchedContacts = make(map[int64]bool)
	}
	if w.fetchedThreads == nil {
		w.fetchedThreads = make(map[int64]bool)
	}
	if w.inFlightContacts == nil {
		w.inFlightContacts = make(map[int64]bool)
	}
	if w.inFlightThreads == nil {
		w.inFlightThreads = make(map[int64]bool)
	}
	var todoContacts []int64
	for _, id := range contacts {
		if id <= 0 || w.inFlightContacts[id] {
			continue
		}
		if !refresh {
			if w.fetchedContacts[id] {
				continue
			}
			key := strconv.FormatInt(id, 10)
			if w.contacts[key].name != "" && w.contacts[key].avatarURL != "" {
				continue
			}
		}
		w.inFlightContacts[id] = true
		todoContacts = append(todoContacts, id)
	}
	var todoThreads []int64
	for _, tid := range threads {
		if tid <= 0 || w.inFlightThreads[tid] {
			continue
		}
		key := strconv.FormatInt(tid, 10)
		// Never issue plain SyncGroup=1 CreateThreadTask for E2EE threads.
		if w.kinds[key].IsWhatsApp() {
			continue
		}
		if !refresh && w.fetchedThreads[tid] {
			continue
		}
		w.inFlightThreads[tid] = true
		todoThreads = append(todoThreads, tid)
	}
	return todoContacts, todoThreads
}

func (w *worker) drainDeferredMetadata() {
	w.mu.Lock()
	contacts := w.deferredContacts
	threads := w.deferredThreads
	w.deferredContacts = nil
	w.deferredThreads = nil
	w.mu.Unlock()
	if len(contacts) > 0 || len(threads) > 0 {
		w.scheduleMetadataSync(contacts, threads, false)
	}
}

func (w *worker) runMetadataLookups(todoContacts, todoThreads []int64, metadataOnly bool) {
	if len(todoContacts) == 0 && len(todoThreads) == 0 {
		return
	}
	w.metaMu.Lock()
	if w.metaWake == nil {
		w.metaWake = make(chan struct{}, 1)
	}
	w.metaQueue = append(w.metaQueue, metadataWork{
		contacts:     todoContacts,
		threads:      todoThreads,
		metadataOnly: metadataOnly,
	})
	w.metaMu.Unlock()

	select {
	case w.metaWake <- struct{}{}:
	default:
	}

	if !w.metaRunning.CompareAndSwap(false, true) {
		return
	}
	go func() {
		defer w.metaRunning.Store(false)
		ctx := w.baseContext()
		for {
			w.metaMu.Lock()
			var work metadataWork
			var hasWork bool
			if len(w.metaQueue) > 0 {
				work = w.metaQueue[0]
				w.metaQueue[0] = metadataWork{}
				w.metaQueue = w.metaQueue[1:]
				hasWork = true
			}
			w.metaMu.Unlock()
			if !hasWork {
				select {
				case <-w.metaWake:
					continue
				case <-ctx.Done():
					return
				}
			}
			w.executeMetadataWork(ctx, work)
		}
	}()
}

func (w *worker) executeMetadataWork(ctx context.Context, work metadataWork) {
	client := w.getClient()
	if client == nil || ctx.Err() != nil {
		w.releaseMetadataInFlight(work.contacts, work.threads, false, false)
		return
	}
	if err := client.WaitUntilCanSendMessages(ctx, 25*time.Second); err != nil || !client.IsConnected() {
		w.releaseMetadataInFlight(work.contacts, work.threads, false, true)
		return
	}
	for i := 0; i < len(work.contacts); i += 5 {
		if ctx.Err() != nil {
			w.releaseMetadataInFlight(work.contacts[i:], work.threads, false, false)
			return
		}
		end := min(i+5, len(work.contacts))
		batch := work.contacts[i:end]
		tasks := make([]socket.Task, 0, len(batch))
		for _, cid := range batch {
			tasks = append(tasks, &socket.GetContactsFullTask{ContactID: cid})
		}
		callCtx, cancel := context.WithTimeout(ctx, 65*time.Second)
		tbl, err := executeMetadataWithRetry(callCtx, client.ExecuteTasks, tasks...)
		cancel()
		if err == nil && tbl != nil {
			w.releaseMetadataInFlight(batch, nil, true, false)
			w.syncTable(ctx, tbl, true, true, false)
		} else {
			w.releaseMetadataInFlight(batch, nil, false, !client.IsConnected())
		}
	}
	metaFlag := 0
	if work.metadataOnly {
		metaFlag = 1
	}
	for idx, tid := range work.threads {
		if ctx.Err() != nil {
			w.releaseMetadataInFlight(nil, work.threads[idx:], false, false)
			return
		}
		tidStr := strconv.FormatInt(tid, 10)
		w.mu.RLock()
		activePlain := w.plainHistory != nil && w.plainHistory.sourceID() == tidStr
		w.mu.RUnlock()
		if activePlain {
			w.releaseMetadataInFlight(nil, []int64{tid}, false, false)
			continue
		}
		callCtx, cancel := context.WithTimeout(ctx, 65*time.Second)
		tbl, err := executeMetadataWithRetry(callCtx, client.ExecuteTasks, &socket.CreateThreadTask{
			ThreadFBID:                tid,
			ForceUpsert:               0,
			UseOpenMessengerTransport: 0,
			SyncGroup:                 1,
			MetadataOnly:              metaFlag,
			PreviewOnly:               metaFlag,
		})
		cancel()
		if err == nil && tbl != nil {
			w.releaseMetadataInFlight(nil, []int64{tid}, true, false)
			w.syncTable(ctx, tbl, true, true, false)
		} else {
			w.releaseMetadataInFlight(nil, []int64{tid}, false, !client.IsConnected())
		}
	}
}

func (w *worker) releaseMetadataInFlight(contacts, threads []int64, succeeded, deferForReconnect bool) {
	w.mu.Lock()
	defer w.mu.Unlock()
	for _, id := range contacts {
		delete(w.inFlightContacts, id)
		if succeeded {
			w.fetchedContacts[id] = true
		} else if deferForReconnect {
			w.deferredContacts = append(w.deferredContacts, id)
		}
	}
	for _, id := range threads {
		delete(w.inFlightThreads, id)
		if succeeded {
			w.fetchedThreads[id] = true
		} else if deferForReconnect {
			w.deferredThreads = append(w.deferredThreads, id)
		}
	}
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
	client := w.getClient()
	if client == nil || !client.IsConnected() {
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
			peer := firstNonempty(w.metadata[id].peerID, id)
			if n, err := strconv.ParseInt(peer, 10, 64); err == nil && n > 0 {
				contacts = append(contacts, n)
			}
		}
		if !kind.IsWhatsApp() {
			source := firstNonempty(w.metadata[id].sourceID, id)
			if n, err := strconv.ParseInt(source, 10, 64); err == nil && n > 0 {
				threads = append(threads, n)
			}
		}
	}
	w.mu.Unlock()
	status("Messenger: đang tải lại tên và ảnh đại diện…")
	w.scheduleMetadataSyncMode(contacts, threads, true, true)
}

func (w *worker) emitPlain(thread int64, id string, sender int64, text string, stickerID int64, timestamp int64, historical bool, attachments []map[string]any, fallbackText string) {
	w.emitPlainFull(thread, id, sender, text, stickerID, timestamp, historical, false, true, attachments, fallbackText, nil, nil)
}

func plainQuote(id string, sender int64, text, snippet string) *messageQuote {
	if id == "" {
		return nil
	}
	q := &messageQuote{ID: id, Text: firstNonempty(text, snippet)}
	if sender > 0 {
		q.SenderID = strconv.FormatInt(sender, 10)
	}
	return q
}

func (w *worker) emitPlainFull(thread int64, id string, sender int64, text string, stickerID int64, timestamp int64, historical, isUnsent, allowPlainHistory bool, attachments []map[string]any, fallbackText string, call *callInfo, quote *messageQuote) {
	if id == "" {
		return
	}
	timestamp = normalizeTimestampMs(timestamp)
	key, senderID := strconv.FormatInt(thread, 10), strconv.FormatInt(sender, 10)
	w.mu.Lock()
	kind := w.kinds[key]
	cutover := historical && allowPlainHistory && w.plainHistory != nil && w.plainHistory.outCursor != "" && w.plainHistory.sourceID() == key
	// The encrypted channel owns encrypted content; LS placeholders are not messages.
	// Exception: active pre-cutover open-thread pagination (including 1:1 DM where OpenThreadID == ThreadJID).
	if kind.IsWhatsApp() && !cutover {
		// A completed RTC card can arrive only on LS. Never forward its
		// placeholder body or create a second thread for the LS source ID.
		if call != nil && !isUnsent && (call.State == "ended" || call.State == "missed" || call.State == "rejected") {
			if peer := w.metadata[key].peerID; peer != "" && !w.metadata[key].route {
				key = peer
			}
			if w.metadata[key].route {
				kind = w.kinds[key]
				text, attachments = fallbackText, nil
			} else {
				w.mu.Unlock()
				return
			}
		} else {
			w.mu.Unlock()
			return
		}
	}
	if w.metadata == nil {
		w.metadata = make(map[string]threadMetadata)
	}
	displayKey, displayKind := key, kind
	if cutover {
		displayKey = w.plainHistory.targetID()
		if tk, ok := w.kinds[displayKey]; ok {
			displayKind = tk
		}
	} else {
		meta := w.metadata[key]
		meta.timestamp = max(meta.timestamp, timestamp)
		w.metadata[key] = meta
	}
	title, threadAvatar, _, _ := w.threadDisplay(displayKey, displayKind)
	contact := w.contacts[senderID]
	name := firstNonempty(contact.name, builtinContactName(senderID), senderID)
	senderAvatar := contact.avatarURL
	own := sender == w.userID
	if !cutover {
		w.rememberMsgOrigin(id, key, senderID, timestamp, own)
	}
	w.mu.Unlock()

	if isUnsent {
		text = "[Tin nhắn đã được thu hồi]"
		attachments = nil
	} else if text == "" {
		if isThumbsUpSticker(stickerID) {
			text = "👍"
			attachments = nil
		} else if fallbackText != "" {
			text = fallbackText
		} else {
			text = "[Tin nhắn không phải văn bản]"
		}
	}
	event := map[string]any{
		"event":       "message",
		"thread_id":   key,
		"thread_type": displayKind,
		"title":       title,
		"id":          id,
		"sender_id":   senderID,
		"sender":      name,
		"text":        text,
		"own":         own,
		"timestamp":   timestamp,
	}
	if !isUnsent && quote != nil {
		event["quote"] = quote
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
	if call != nil && !isUnsent {
		event["call"] = call
	}
	if historical {
		event["historical"] = true
		if allowPlainHistory && w.tagPlainHistory(event) {
			return
		}
	}
	if cutover {
		// Never leak out-of-range or anchor messages from a pre-cutover open thread to the live stream.
		return
	}
	emit(event)
}

const (
	maxInlineRawMediaBytes  = 900 * 1024
	maxThumbBytes           = 512 * 1024
	maxGalleryDataURLBytes  = 1_400_000
	maxDownscaleImageDim    = 1024
	maxRawDownloadForResize = 16 * 1024 * 1024
)

func downscaleImageToJPEG(raw []byte, maxBytes int) []byte {
	if len(raw) == 0 || len(raw) > maxRawDownloadForResize {
		return nil
	}
	src, _, err := image.Decode(bytes.NewReader(raw))
	if err != nil {
		return nil
	}
	bounds := src.Bounds()
	sw, sh := bounds.Dx(), bounds.Dy()
	if sw <= 0 || sh <= 0 {
		return nil
	}
	dw, dh := sw, sh
	if dw > maxDownscaleImageDim {
		dh = max(dh*maxDownscaleImageDim/dw, 1)
		dw = maxDownscaleImageDim
	}
	if dh > maxDownscaleImageDim {
		dw = max(dw*maxDownscaleImageDim/dh, 1)
		dh = maxDownscaleImageDim
	}
	dst := image.NewRGBA(image.Rect(0, 0, dw, dh))
	for y := 0; y < dh; y++ {
		sy := bounds.Min.Y + y*sh/dh
		for x := 0; x < dw; x++ {
			sx := bounds.Min.X + x*sw/dw
			dst.Set(x, y, src.At(sx, sy))
		}
	}
	for _, quality := range []int{78, 60, 42} {
		var out bytes.Buffer
		if err := jpeg.Encode(&out, dst, &jpeg.Options{Quality: quality}); err == nil && out.Len() > 0 && out.Len() <= maxBytes {
			return out.Bytes()
		}
	}
	return nil
}

func makeInlineAttachment(kind, dataURL, name string) map[string]any {
	att := map[string]any{
		"kind": kind,
		"url":  dataURL,
		"name": name,
	}
	// Do not duplicate huge inline base64 payloads in both url and preview_url.
	if !strings.HasPrefix(dataURL, "data:") {
		att["preview_url"] = dataURL
	}
	return att
}

func (w *worker) downloadE2EETransportDataURL(parent context.Context, transport *waMediaTransport.WAMediaTransport, mediaType whatsmeow.MediaType, defaultMime string, thumbBytes []byte) string {
	return w.downloadE2EETransportDataURLWithCap(parent, transport, mediaType, defaultMime, thumbBytes, maxInlineRawMediaBytes)
}

func (w *worker) downloadE2EETransportDataURLWithCap(parent context.Context, transport *waMediaTransport.WAMediaTransport, mediaType whatsmeow.MediaType, defaultMime string, thumbBytes []byte, maxRawBytes int) string {
	if maxRawBytes <= 0 {
		maxRawBytes = maxInlineRawMediaBytes
	}
	mimeType := firstNonempty(transport.GetAncillary().GetMimetype(), defaultMime)
	if len(thumbBytes) == 0 && transport != nil {
		thumbBytes = transport.GetAncillary().GetThumbnail().GetJPEGThumbnail()
	}
	paths := archiveMediaPaths(parent)
	e2ee := w.getE2EE()
	if e2ee != nil && transport.GetIntegral() != nil {
		effective := transport
		if len(paths) > 0 {
			if override := paths[transport.GetAncillary().GetObjectID()]; override != "" {
				effective = proto.CloneOf(transport)
				effective.Integral.DirectPath = proto.String(override)
			}
		}
		ctx, cancel := context.WithTimeout(parent, 15*time.Second)
		data, err := e2ee.DownloadFB(ctx, effective.GetIntegral(), mediaType)
		cancel()
		if err == nil && len(data) > 0 {
			if len(data) <= maxRawBytes {
				return "data:" + mimeType + ";base64," + base64.StdEncoding.EncodeToString(data)
			}
			if mediaType == whatsmeow.MediaImage {
				if resized := downscaleImageToJPEG(data, min(maxRawBytes, maxThumbBytes)); len(resized) > 0 {
					return "data:image/jpeg;base64," + base64.StdEncoding.EncodeToString(resized)
				}
			}
		}
		// Try downloadable encrypted thumbnail if full download failed or exceeded cap.
		if len(thumbBytes) == 0 {
			if dt := transport.GetAncillary().GetThumbnail().GetDownloadableThumbnail(); dt != nil && (dt.GetDirectPath() != "" || paths[dt.GetObjectID()] != "") {
				dtPath := dt.GetDirectPath()
				if override := paths[dt.GetObjectID()]; override != "" {
					dtPath = override
				}
				dtIntegral := &waMediaTransport.WAMediaTransport_Integral{
					FileSHA256:    dt.GetFileSHA256(),
					FileEncSHA256: dt.GetFileEncSHA256(),
					DirectPath:    proto.String(dtPath),
					MediaKey:      dt.GetMediaKey(),
				}
				tCtx, tCancel := context.WithTimeout(parent, 10*time.Second)
				tData, tErr := e2ee.DownloadFB(tCtx, dtIntegral, whatsmeow.MediaImage)
				tCancel()
				if tErr == nil && len(tData) > 0 && len(tData) <= min(maxRawBytes, maxThumbBytes) {
					return "data:image/jpeg;base64," + base64.StdEncoding.EncodeToString(tData)
				}
			}
		}
	}
	if len(thumbBytes) > 0 && len(thumbBytes) <= min(maxRawBytes, maxThumbBytes) {
		return "data:image/jpeg;base64," + base64.StdEncoding.EncodeToString(thumbBytes)
	}
	return ""
}

type extractedE2EE struct {
	text           string
	attachments    []map[string]any
	call           *callInfo
	ongoingJoinURL string
	reactionMsgID  string
	reactionEmoji  string
	isReaction     bool
	targetMsgID    string
	isEditOrRevoke bool
	skip           bool
}

func (w *worker) fetchCachedStickerURL(ctx context.Context, rfID string) string {
	if rfID == "" {
		return ""
	}
	w.mu.RLock()
	cached := w.stickerURLCache[rfID]
	w.mu.RUnlock()
	if cached != "" {
		return cached
	}
	client := w.getClient()
	if client == nil {
		return ""
	}
	stickerCtx, cancel := context.WithTimeout(ctx, 10*time.Second)
	media, err := client.FetchReceiverFetchMedia(stickerCtx, rfID)
	cancel()
	if err != nil || media == nil || media.URL == "" {
		return ""
	}
	w.mu.Lock()
	if w.stickerURLCache == nil {
		w.stickerURLCache = make(map[string]string)
	}
	if len(w.stickerURLCache) >= 500 {
		clear(w.stickerURLCache)
	}
	w.stickerURLCache[rfID] = media.URL
	w.mu.Unlock()
	return media.URL
}

func (w *worker) extractE2EEMessage(message any) (text string, attachments []map[string]any, reactionMsgID string, reactionEmoji string, isReaction bool) {
	res := w.extractE2EEMessageDetailed(context.Background(), message)
	return res.text, res.attachments, res.reactionMsgID, res.reactionEmoji, res.isReaction
}

func (w *worker) extractE2EEMessageContext(ctx context.Context, message any) (text string, attachments []map[string]any, reactionMsgID string, reactionEmoji string, isReaction bool) {
	res := w.extractE2EEMessageDetailed(ctx, message)
	return res.text, res.attachments, res.reactionMsgID, res.reactionEmoji, res.isReaction
}

func (w *worker) extractE2EEMessageDetailed(ctx context.Context, message any) extractedE2EE {
	if consumer, ok := message.(*waConsumerApplication.ConsumerApplication); ok {
		if revoke := consumer.GetPayload().GetApplicationData().GetRevoke(); revoke != nil {
			target := revoke.GetKey().GetID()
			if target == "" {
				return extractedE2EE{skip: true}
			}
			return extractedE2EE{
				text:           "[Tin nhắn đã được thu hồi]",
				targetMsgID:    target,
				isEditOrRevoke: true,
			}
		}
		content := consumer.GetPayload().GetContent()
		if edit := content.GetEditMessage(); edit != nil {
			if editedText := edit.GetMessage().GetText(); editedText != "" {
				return extractedE2EE{
					text:           editedText,
					targetMsgID:    edit.GetKey().GetID(),
					isEditOrRevoke: true,
				}
			}
		}
		if msgText := content.GetMessageText(); msgText != nil {
			return extractedE2EE{text: msgText.GetText()}
		}
		if extText := content.GetExtendedTextMessage(); extText != nil {
			return extractedE2EE{text: extText.GetText().GetText()}
		}
		if react := content.GetReactionMessage(); react != nil {
			return extractedE2EE{
				reactionMsgID: react.GetKey().GetID(),
				reactionEmoji: react.GetText(),
				isReaction:    true,
			}
		}
		if img := content.GetImageMessage(); img != nil {
			var attachments []map[string]any
			if imgTransport, err := img.Decode(); err == nil && imgTransport != nil {
				tr := imgTransport.GetIntegral().GetTransport()
				if ctx.Value(galleryPageKey{}) == true || tr.GetIntegral().GetDirectPath() != "" || archiveMediaPaths(ctx)[tr.GetAncillary().GetObjectID()] != "" || tr.GetAncillary().GetThumbnail().GetDownloadableThumbnail() != nil {
					att := w.galleryAttachment(ctx, tr, false)
					if att != nil {
						return extractedE2EE{text: firstNonempty(img.GetCaption().GetText(), "[Hình ảnh]"), attachments: []map[string]any{att}}
					}
				}
				dataURL := w.downloadE2EETransportDataURL(
					ctx,
					imgTransport.GetIntegral().GetTransport(),
					whatsmeow.MediaImage,
					"image/jpeg",
					nil,
				)
				if dataURL != "" {
					attachments = append(attachments, makeInlineAttachment("image", dataURL, ""))
				}
			}
			caption := img.GetCaption().GetText()
			return extractedE2EE{text: firstNonempty(caption, "[Hình ảnh]"), attachments: attachments}
		}
		if stk := content.GetStickerMessage(); stk != nil {
			if ctx.Value(galleryPageKey{}) == true {
				return extractedE2EE{skip: true}
			}
			var attachments []map[string]any
			if stkTransport, err := stk.Decode(); err == nil && stkTransport != nil {
				rfID := stkTransport.GetAncillary().GetReceiverFetchID()
				if rfID == "369239263222822" || rfID == "369239343222814" || rfID == "369239383222810" {
					return extractedE2EE{text: "👍"}
				}
				if att := w.galleryAttachment(ctx, stkTransport.GetIntegral().GetTransport(), false); att != nil {
					att["kind"], att["name"] = "sticker", "Nhãn dán"
					return extractedE2EE{text: "[Nhãn dán]", attachments: []map[string]any{att}}
				}
				stkURL := w.fetchCachedStickerURL(ctx, rfID)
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
					attachments = append(attachments, makeInlineAttachment("sticker", stkURL, "Nhãn dán"))
				}
			}
			return extractedE2EE{text: "[Nhãn dán]", attachments: attachments}
		}
		if vid := content.GetVideoMessage(); vid != nil {
			result := extractedE2EE{text: firstNonempty(vid.GetCaption().GetText(), "[Video]")}
			if decoded, err := vid.Decode(); err == nil && decoded != nil {
				if att := w.galleryAttachment(ctx, decoded.GetIntegral().GetTransport(), true); att != nil {
					result.attachments = []map[string]any{att}
				}
			}
			return result
		}
		if content.GetAudioMessage() != nil {
			return extractedE2EE{text: "[Tin nhắn thoại]"}
		}
		if doc := content.GetDocumentMessage(); doc != nil {
			if decoded, err := doc.Decode(); err == nil && decoded != nil {
				name := firstNonempty(doc.GetFileName(), "Tệp đính kèm")
				if att := w.galleryDocument(ctx, decoded.GetIntegral().GetTransport(), name); att != nil {
					return extractedE2EE{text: "[Tệp] " + name, attachments: []map[string]any{att}}
				}
			}
			if fn := doc.GetFileName(); fn != "" {
				return extractedE2EE{text: "[Tệp] " + fn}
			}
			return extractedE2EE{text: "[Tệp đính kèm]"}
		}
	}
	if arm, ok := message.(*waArmadilloApplication.Armadillo); ok {
		if arm.GetPayload().GetApplicationData().GetMetadataSync() != nil {
			return extractedE2EE{skip: true}
		}
		rawContent := arm.GetPayload().GetContent()
		switch c := rawContent.GetContent().(type) {
		case *waArmadilloApplication.Armadillo_Content_ExtendedContentMessage:
			ext := c.ExtendedContentMessage
			if info, summary, joinURL := parseArmadilloCallXMA(ext); info != nil {
				var attachments []map[string]any
				if joinURL != "" {
					attachments = append(attachments, map[string]any{
						"kind":        "link",
						"url":         joinURL,
						"preview_url": joinURL,
						"name":        summary,
					})
				}
				return extractedE2EE{
					text:           summary,
					attachments:    attachments,
					call:           info,
					ongoingJoinURL: joinURL,
				}
			}
			var linkURL string
			for _, cta := range ext.GetCtas() {
				if u := firstNonempty(
					normalizeMetaLinkURL(cta.GetActionURL()),
					normalizeMetaLinkURL(cta.GetNativeURL()),
					extractURLFromBlob(cta.GetActionContentBlob()),
				); u != "" {
					linkURL = u
					break
				}
			}
			if linkURL == "" {
				linkURL = firstNonempty(
					extractURLFromBlob(ext.GetXmaDataclass()),
					extractURLFromBlob(ext.GetMessageText()),
				)
			}
			if linkURL == "" {
				if tid := strings.TrimSpace(ext.GetTargetID()); tid != "" && reDigitsOnly.MatchString(tid) {
					linkURL = "https://www.facebook.com/" + tid
				}
			}
			header := strings.TrimSpace(ext.GetHeaderTitle())
			title := firstNonempty(ext.GetTitleText(), ext.GetOverlayTitle())
			subtitle := firstNonempty(ext.GetSubtitleText(), ext.GetHeaderSubtitle(), ext.GetOverlayDescription())
			decodeSubImg := func(sp *waCommon.SubProtocol, maxBytes int) string {
				if sp == nil || len(sp.GetPayload()) == 0 {
					return ""
				}
				var tr waMediaTransport.ImageTransport
				if proto.Unmarshal(sp.GetPayload(), &tr) != nil || tr.GetIntegral() == nil {
					return ""
				}
				if ctx.Value(galleryPageKey{}) == true {
					return ""
				}
				if att := w.galleryAttachment(ctx, tr.GetIntegral().GetTransport(), false); att != nil {
					return firstNonempty(att["preview_url"].(string), att["url"].(string))
				}
				return w.downloadE2EETransportDataURLWithCap(
					ctx,
					tr.GetIntegral().GetTransport(),
					whatsmeow.MediaImage,
					"image/jpeg",
					nil,
					maxBytes,
				)
			}
			var previewImg string
			for _, p := range ext.GetPreviews() {
				if previewImg = decodeSubImg(p, 180*1024); previewImg != "" {
					break
				}
			}
			headerAvatar := decodeSubImg(ext.GetHeaderImage(), 48*1024)
			var attachments []map[string]any
			if linkURL != "" || previewImg != "" || title != "" || header != "" {
				item := map[string]any{
					"kind":        "link",
					"url":         linkURL,
					"preview_url": firstNonempty(previewImg, linkURL),
					"name":        firstNonempty(title, subtitle, linkURL),
				}
				if subtitle != "" {
					item["subtitle"] = subtitle
				}
				if header != "" {
					item["header"] = header
				}
				if headerAvatar != "" {
					item["header_avatar"] = headerAvatar
				}
				attachments = append(attachments, item)
			}
			body := firstNonempty(ext.GetMessageText(), title, header, linkURL, "[Liên kết]")
			return extractedE2EE{text: body, attachments: attachments}
		case *waArmadilloApplication.Armadillo_Content_ImageGalleryMessage_:
			var attachments []map[string]any
			images, err := c.ImageGalleryMessage.Decode()
			if err == nil && len(images) > 0 {
				perImageRawCap := max(min(maxInlineRawMediaBytes, (maxGalleryDataURLBytes*3/4)/len(images)), 96*1024)
				totalBytes := 0
				for _, img := range images {
					if att := w.galleryAttachment(ctx, img.GetIntegral().GetTransport(), false); att != nil {
						attachments = append(attachments, att)
						continue
					}
					if totalBytes >= maxGalleryDataURLBytes {
						break
					}
					dataURL := w.downloadE2EETransportDataURLWithCap(
						ctx,
						img.GetIntegral().GetTransport(),
						whatsmeow.MediaImage,
						"image/jpeg",
						nil,
						perImageRawCap,
					)
					if dataURL != "" && totalBytes+len(dataURL) <= maxGalleryDataURLBytes {
						totalBytes += len(dataURL)
						attachments = append(attachments, makeInlineAttachment("image", dataURL, ""))
					}
				}
			}
			return extractedE2EE{text: "[Hình ảnh]", attachments: attachments}
		case *waArmadilloApplication.Armadillo_Content_BumpExistingMessage_:
			return extractedE2EE{text: "[Đã nhắc lại tin nhắn]"}
		}
	}
	return extractedE2EE{text: textFromMessage(message)}
}

func (w *worker) emitE2EE(e *events.FBMessage) {
	w.mu.RLock()
	historical := w.e2eeHistory
	w.mu.RUnlock()
	w.emitE2EEMessage(e, historical)
}

func (w *worker) emitE2EEMessage(e *events.FBMessage, historical bool) {
	w.emitE2EEMessageContext(w.baseContext(), e, historical)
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
	res := w.extractE2EEMessageDetailed(ctx, e.Message)
	if res.skip {
		return
	}
	if res.isReaction {
		if res.reactionMsgID != "" {
			send(map[string]any{
				"event":      "reaction",
				"thread_id":  id,
				"message_id": res.reactionMsgID,
				"sender_id":  senderID,
				"emoji":      res.reactionEmoji,
			})
		}
		return
	}
	msgID := string(e.Info.ID)
	msgTS := normalizeTimestampMs(e.Info.Timestamp.UnixMilli())
	msgOwn := e.Info.IsFromMe
	if res.isEditOrRevoke && res.targetMsgID != "" {
		msgID = res.targetMsgID
		w.mu.RLock()
		if origin, ok := w.msgMeta[msgID]; ok {
			msgTS = origin.timestamp
			if origin.senderID != "" {
				senderID = origin.senderID
			}
			msgOwn = origin.own
		}
		w.mu.RUnlock()
	}

	w.mu.Lock()
	if w.kinds == nil {
		w.kinds = make(map[string]table.ThreadType)
	}
	if w.metadata == nil {
		w.metadata = make(map[string]threadMetadata)
	}
	prevMeta := w.metadata[id]
	prevKind := w.kinds[id]
	w.kinds[id] = kind
	meta := prevMeta
	meta.route = true
	meta.timestamp = max(meta.timestamp, msgTS)
	if msgOwn {
		meta.lastReadTS = max(meta.lastReadTS, msgTS)
	}
	w.metadata[id] = meta
	title, avatar, snippet, timestamp := w.threadDisplay(id, kind)
	lastReadTS, unreadCount := w.threadUnreadAndReadTS(id, kind, timestamp)
	var groupMembers []map[string]any
	var peerOnline bool
	var peerLastActive int64
	var peerPresenceUntil int64
	if kind.IsOneToOne() {
		peer := firstNonempty(w.metadata[id].peerID, id)
		cMeta := w.contacts[peer]
		peerOnline = cMeta.online && cMeta.presenceUntil > time.Now().UnixMilli()
		peerLastActive = cMeta.lastActiveTS
		peerPresenceUntil = cMeta.presenceUntil
	} else {
		groupMembers = w.threadMembers(id, kind)
	}
	contact := w.contacts[senderID]
	name := firstNonempty(contact.name, builtinContactName(senderID), senderID)
	senderAvatar := contact.avatarURL
	w.rememberMsgOrigin(msgID, id, senderID, msgTS, msgOwn)
	shouldEmitThread := !historical || !prevMeta.route || prevKind != kind || meta.timestamp > prevMeta.timestamp
	w.mu.Unlock()

	if sID, err := strconv.ParseInt(senderID, 10, 64); err == nil && sID > 0 && (name == senderID || senderAvatar == "") && w.getClient() != nil {
		w.scheduleMetadataAndHistorySync([]int64{sID}, nil)
	}
	if shouldEmitThread {
		threadEv := map[string]any{
			"event":        "thread",
			"thread_id":    id,
			"thread_type":  kind,
			"title":        title,
			"avatar_url":   avatar,
			"timestamp":    timestamp,
			"unread_count": unreadCount,
		}
		if lastReadTS > 0 {
			threadEv["last_read_ts"] = lastReadTS
		}
		if snippet != "" {
			threadEv["snippet"] = snippet
		}
		if kind.IsOneToOne() && (peerOnline || peerLastActive > 0) {
			threadEv["online"] = peerOnline
			threadEv["last_active_ts"] = peerLastActive
			threadEv["until"] = peerPresenceUntil
		} else if len(groupMembers) > 0 {
			threadEv["members"] = groupMembers
			threadEv["member_count"] = len(groupMembers)
		}
		emit(threadEv)
	}
	event := map[string]any{
		"event":       "message",
		"thread_id":   id,
		"thread_type": kind,
		"title":       title,
		"id":          msgID,
		"sender_id":   senderID,
		"sender":      name,
		"text":        res.text,
		"own":         msgOwn,
		"timestamp":   msgTS,
	}
	if q := e.FBApplication.GetMetadata().GetQuotedMessage(); q.GetStanzaID() != "" && !res.isEditOrRevoke {
		participant, _ := waTypes.ParseJID(q.GetParticipant())
		event["quote"] = messageQuote{ID: q.GetStanzaID(), SenderID: participant.User}
	}
	if avatar != "" {
		event["avatar_url"] = avatar
	}
	if senderAvatar != "" {
		event["sender_avatar"] = senderAvatar
	}
	if len(res.attachments) > 0 {
		event["attachments"] = res.attachments
	}
	if res.call != nil {
		event["call"] = res.call
	}
	if historical || res.isEditOrRevoke {
		event["historical"] = true
	}
	send(event)
	if !historical && !msgOwn && res.call != nil && res.call.State == "ongoing" {
		w.recordAndEmitIncomingCall(id, msgID, senderID, waTypes.JID{}, res.call.Mode, res.ongoingJoinURL, msgTS, false)
	}
}

// Caller holds w.mu. Replays a buffered JID mapping once the source thread's WhatsApp ThreadType arrives.
func (w *worker) flushPendingMapping(source string, dirty map[string]bool) bool {
	if w.pendingMappings == nil {
		return false
	}
	jidStr, ok := w.pendingMappings[source]
	if !ok {
		return false
	}
	delete(w.pendingMappings, source)
	tk, err1 := strconv.ParseInt(source, 10, 64)
	jid, err2 := strconv.ParseInt(jidStr, 10, 64)
	if err1 != nil || err2 != nil {
		return false
	}
	return w.mapThreadMetadata(tk, jid, dirty)
}

// Hybrid LS keys and encrypted JIDs share metadata, never routing IDs.
// Caller holds w.mu. Returns true when a verified E2EE route is newly enabled.
func (w *worker) mapThreadMetadata(threadKey, jid int64, dirty map[string]bool) bool {
	if threadKey <= 0 || jid <= 0 {
		return false
	}
	source, id := strconv.FormatInt(threadKey, 10), strconv.FormatInt(jid, 10)
	if !w.kinds[source].IsWhatsApp() {
		if w.pendingMappings == nil {
			w.pendingMappings = make(map[string]string)
		}
		w.pendingMappings[source] = id
		return false
	}
	delete(w.pendingMappings, source)
	if source == id {
		meta := w.metadata[id]
		wasRoute := meta.route
		meta.route = true
		w.metadata[id] = meta
		dirty[id] = true
		return !wasRoute
	}
	meta := w.metadata[source]
	meta.peerID = id
	w.metadata[source] = meta
	alias := w.metadata[id]
	wasRoute := alias.route
	alias.sourceID = source
	alias.route = true
	w.metadata[id] = alias
	w.kinds[id] = w.kinds[source]
	if openID := w.cutoverOpen[source]; openID > 0 {
		w.cutoverOpen[id] = openID
	}
	dirty[source] = true
	if w.kinds[id].IsWhatsApp() {
		dirty[id] = true
	}
	return !wasRoute
}

func (w *worker) handleE2EEEvent(event any) {
	switch e := event.(type) {
	case *events.Connected:
		w.e2eeConnected.Store(true)
		if w.viewingEncrypted.Load() {
			go w.updateViewingPresence()
		}
		w.e2eeReconnectTries.Store(0)
		w.fullReconnectTries.Store(0)
		w.e2eeLogoutRetried.Store(false)
		w.mu.Lock()
		w.e2eeHistory = false
		w.mu.Unlock()
		if !w.pinPromptOpen.Load() {
			emit(map[string]any{"event": "connected", "text": "Messenger đã kết nối, có kênh mã hóa."})
		} else {
			status("Messenger đã kết nối, có kênh mã hóa.")
		}
		if w.historyPrompted.CompareAndSwap(false, true) {
			go w.beginHistory()
		} else if w.historyReady() {
			w.startHistory()
		}
	case *events.Disconnected:
		w.e2eeConnected.Store(false)
		w.mu.Lock()
		w.e2eeHistory = false
		w.mu.Unlock()
		emit(map[string]any{"event": "offline", "text": "Kênh mã hóa Messenger đã ngắt; đang chờ kết nối lại."})
	case *events.CATRefreshError:
		w.e2eeConnected.Store(false)
		w.mu.Lock()
		w.e2eeHistory = false
		w.mu.Unlock()
		emit(map[string]any{"event": "offline", "text": "Kênh mã hóa Messenger cần làm mới phiên; đang kết nối lại…"})
		if errors.Is(e.Error, metaTypes.ErrPleaseReloadPage) || w.getClient() != nil {
			go w.fullReconnect()
		} else {
			w.scheduleE2EEReconnect(false)
		}
	case *events.LoggedOut:
		w.e2eeConnected.Store(false)
		w.mu.Lock()
		w.e2eeHistory = false
		w.mu.Unlock()
		if !w.e2eeLogoutRetried.Swap(true) {
			emit(map[string]any{"event": "offline", "text": "Thiết bị mã hóa Messenger hết hạn; đang đăng ký lại…"})
			w.scheduleE2EEReconnect(true)
		} else {
			emit(map[string]any{"event": "offline", "text": "Kênh mã hóa Messenger đã bị đăng xuất. Cần đăng nhập lại."})
		}
	case *events.ConnectFailure:
		w.e2eeConnected.Store(false)
		w.mu.Lock()
		w.e2eeHistory = false
		w.mu.Unlock()
		switch e.Reason {
		case events.ConnectFailureNotFound:
			if !w.e2eeLogoutRetried.Swap(true) {
				emit(map[string]any{"event": "offline", "text": "Thiết bị mã hóa Messenger không còn trên máy chủ; đang tạo lại…"})
				w.scheduleE2EEReconnect(true)
			} else {
				emit(map[string]any{"event": "offline", "text": "Không khôi phục được thiết bị mã hóa Messenger. Cần đăng nhập lại."})
			}
		case events.ConnectFailureClientUnknown:
			if !w.e2eeLogoutRetried.Swap(true) {
				emit(map[string]any{"event": "offline", "text": "Kênh mã hóa Messenger cần làm mới thiết bị; đang kết nối lại…"})
				w.scheduleE2EEReconnect(true)
			} else {
				emit(map[string]any{"event": "offline", "text": "Kênh mã hóa Messenger gặp lỗi thiết bị. Cần đăng nhập lại."})
			}
		case events.ConnectFailureGeneric:
			emit(map[string]any{"event": "offline", "text": "Kênh mã hóa Messenger gặp lỗi phiên; đang kết nối lại…"})
			go w.fullReconnect()
		default:
			emit(map[string]any{"event": "offline", "text": "Kênh mã hóa Messenger tạm ngắt; đang thử kết nối lại…"})
			w.scheduleE2EEReconnect(false)
		}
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
	case *events.Presence:
		if e.From.Server != waTypes.MessengerServer || e.From.User == "" ||
			e.From.User == strconv.FormatInt(w.getUserID(), 10) {
			return
		}
		until := time.Now().Add(90 * time.Second).UnixMilli()
		w.mu.Lock()
		if w.contacts == nil {
			w.contacts = make(map[string]contactMetadata)
		}
		c := w.contacts[e.From.User]
		c.online = !e.Unavailable
		c.presenceUntil = until
		if !e.LastSeen.IsZero() {
			c.lastActiveTS = max(c.lastActiveTS, e.LastSeen.UnixMilli())
		}
		w.contacts[e.From.User] = c
		w.mu.Unlock()
		emit(map[string]any{"event": "presence", "thread_id": e.From.User, "online": c.online,
			"last_active_ts": c.lastActiveTS, "until": until})
	case *events.Receipt:
		w.emitEncryptedReceipt(e)
	case *events.ChatPresence:
		if !e.IsFromMe && e.Chat.User != "" && e.Sender.User != "" {
			senderKey := e.Sender.User
			w.mu.RLock()
			senderName := firstNonempty(w.contacts[senderKey].name, builtinContactName(senderKey), senderKey)
			threadID := w.publicChatID(e.Chat.User)
			w.mu.RUnlock()
			emit(map[string]any{
				"event":     "typing",
				"thread_id": threadID,
				"sender":    senderName,
				"sender_id": senderKey,
				"active":    e.State == waTypes.ChatPresenceComposing,
			})
		}
	case *events.CallOffer:
		w.handleCallOfferEvent(e)
	case *events.CallOfferNotice:
		w.handleCallOfferNoticeEvent(e)
	case *events.CallTerminate:
		reason := "remote_ended"
		switch strings.ToLower(e.Reason) {
		case "timeout", "missed":
			reason = "missed"
		case "reject", "rejected", "declined":
			reason = "rejected"
		}
		w.handleCallEndMeta(e.BasicCallMeta, reason)
	case *events.CallReject:
		w.handleCallEndMeta(e.BasicCallMeta, "rejected")
	case *events.CallAccept:
		// Accept from our WebView also reaches the messaging connection.
		w.callBridgeMu.Lock()
		answeredHere := e.CallID != "" && (w.embeddedCallID == e.CallID || (w.callBridge != nil && w.callBridge.callID == e.CallID))
		w.callBridgeMu.Unlock()
		if !answeredHere {
			w.handleCallEndMeta(e.BasicCallMeta, "answered_elsewhere")
		}
	case *events.UndecryptableMessage:
		status("Có tin Messenger chưa giải mã được; lịch sử cũ có thể cần khôi phục riêng.")
	}
}
