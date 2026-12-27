// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"time"

	"github.com/coder/websocket"
	"go.mau.fi/mautrix-meta/pkg/messagix/cookies"
	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	waBinary "go.mau.fi/whatsmeow/binary"
	"go.mau.fi/whatsmeow/proto/waArmadilloXMA"
	waTypes "go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
)

// callInfo matches the shared ChatHub structured call-log message contract.
type callInfo struct {
	Mode        string `json:"mode"`         // "audio" | "video"
	State       string `json:"state"`        // "missed" | "ended" | "rejected" | "ongoing" | "started"
	DurationSec int64  `json:"duration_sec"` // >= 0
}

type activeCall struct {
	callID    string
	threadID  string
	callerJID waTypes.JID
	mode      string
	callURL   string
	canReject bool
}

var (
	reCallClockDuration = regexp.MustCompile(`\b(?:(\d{1,2}):)?(\d{1,2}):(\d{2})\b`)
	reCallHours         = regexp.MustCompile(`(?i)\b(\d+)\s*(?:hours?|hrs?|hr|h|giờ)\b`)
	reCallMinutes       = regexp.MustCompile(`(?i)\b(\d+)\s*(?:minutes?|mins?|min|m|phút)\b`)
	reCallSeconds       = regexp.MustCompile(`(?i)\b(\d+)\s*(?:seconds?|secs?|sec|s|giây)\b`)
	reDigitsOnly        = regexp.MustCompile(`^[0-9]{1,32}$`)
)

func parseCallDurationSec(parts ...string) int64 {
	for _, raw := range parts {
		text := strings.TrimSpace(raw)
		if text == "" {
			continue
		}
		if m := reCallClockDuration.FindStringSubmatch(text); len(m) == 4 {
			h, _ := strconv.ParseInt(m[1], 10, 64)
			mins, _ := strconv.ParseInt(m[2], 10, 64)
			secs, _ := strconv.ParseInt(m[3], 10, 64)
			total := h*3600 + mins*60 + secs
			if total > 0 {
				return total
			}
		}
		var total int64
		if m := reCallHours.FindStringSubmatch(text); len(m) == 2 {
			v, _ := strconv.ParseInt(m[1], 10, 64)
			total += v * 3600
		}
		if m := reCallMinutes.FindStringSubmatch(text); len(m) == 2 {
			v, _ := strconv.ParseInt(m[1], 10, 64)
			total += v * 60
		}
		if m := reCallSeconds.FindStringSubmatch(text); len(m) == 2 {
			v, _ := strconv.ParseInt(m[1], 10, 64)
			total += v
		}
		if total > 0 {
			return total
		}
	}
	return 0
}

func formatCallDurationLabel(sec int64) string {
	if sec <= 0 {
		return ""
	}
	h := sec / 3600
	m := (sec % 3600) / 60
	s := sec % 60
	if h > 0 {
		return fmt.Sprintf("%d:%02d:%02d", h, m, s)
	}
	return fmt.Sprintf("%02d:%02d", m, s)
}

func formatCallSummary(info *callInfo, group bool) string {
	if info == nil {
		return ""
	}
	kindLabel := "Cuộc gọi thoại"
	if info.Mode == "video" {
		kindLabel = "Cuộc gọi video"
	}
	if group {
		kindLabel += " nhóm"
	}
	switch info.State {
	case "missed":
		return kindLabel + " nhỡ"
	case "rejected":
		return kindLabel + " bị từ chối"
	case "ongoing":
		return "Đang có " + strings.ToLower(kindLabel)
	case "started":
		return "Đã bắt đầu " + strings.ToLower(kindLabel)
	default:
		if dur := formatCallDurationLabel(info.DurationSec); dur != "" {
			return fmt.Sprintf("%s (%s)", kindLabel, dur)
		}
		return kindLabel
	}
}

func parseArmadilloCallXMA(ext *waArmadilloXMA.ExtendedContentMessage) (*callInfo, string, string) {
	if ext == nil {
		return nil, "", ""
	}
	var mode, state string
	group := false
	switch ext.GetTargetType() {
	case waArmadilloXMA.ExtendedContentMessage_RTC_AUDIO_CALL:
		mode, state = "audio", "ended"
	case waArmadilloXMA.ExtendedContentMessage_RTC_VIDEO_CALL:
		mode, state = "video", "ended"
	case waArmadilloXMA.ExtendedContentMessage_RTC_MISSED_AUDIO_CALL:
		mode, state = "audio", "missed"
	case waArmadilloXMA.ExtendedContentMessage_RTC_MISSED_VIDEO_CALL:
		mode, state = "video", "missed"
	case waArmadilloXMA.ExtendedContentMessage_RTC_GROUP_AUDIO_CALL:
		mode, state, group = "audio", "ended", true
	case waArmadilloXMA.ExtendedContentMessage_RTC_GROUP_VIDEO_CALL:
		mode, state, group = "video", "ended", true
	case waArmadilloXMA.ExtendedContentMessage_RTC_MISSED_GROUP_AUDIO_CALL:
		mode, state, group = "audio", "missed", true
	case waArmadilloXMA.ExtendedContentMessage_RTC_MISSED_GROUP_VIDEO_CALL:
		mode, state, group = "video", "missed", true
	case waArmadilloXMA.ExtendedContentMessage_RTC_ONGOING_AUDIO_CALL:
		mode, state = "audio", "ongoing"
	case waArmadilloXMA.ExtendedContentMessage_RTC_ONGOING_VIDEO_CALL:
		mode, state = "video", "ongoing"
	default:
		return nil, "", ""
	}

	combined := strings.ToLower(strings.Join([]string{
		ext.GetTitleText(),
		ext.GetSubtitleText(),
		ext.GetHeaderTitle(),
		ext.GetMessageText(),
	}, " "))
	duration := parseCallDurationSec(ext.GetSubtitleText(), ext.GetTitleText(), ext.GetMessageText())
	if state == "ended" && duration == 0 {
		switch {
		case strings.Contains(combined, "declined") || strings.Contains(combined, "rejected") || strings.Contains(combined, "từ chối"):
			state = "rejected"
		case strings.Contains(combined, "started") || strings.Contains(combined, "bắt đầu"):
			state = "started"
		}
	}

	var joinURL string
	if state == "ongoing" {
		for _, cta := range ext.GetCtas() {
			for _, candidate := range []string{cta.GetActionURL(), cta.GetNativeURL()} {
				if callURLAllowed(candidate) {
					joinURL = candidate
					break
				}
			}
			if joinURL != "" {
				break
			}
		}
	}

	info := &callInfo{
		Mode:        mode,
		State:       state,
		DurationSec: duration,
	}
	return info, formatCallSummary(info, group), joinURL
}

func parsePlainCallXMA(att *table.LSInsertXmaAttachment) (*callInfo, string, string) {
	if att == nil {
		return nil, "", ""
	}
	ctaTypes := strings.ToLower(strings.Join([]string{att.Cta1Type, att.Cta2Type, att.Cta3Type}, " "))
	ctaTitles := strings.ToLower(strings.Join([]string{att.DefaultCtaTitle, att.Cta1Title, att.Cta2Title}, " "))
	actionLower := strings.ToLower(att.ActionUrl)
	textBlob := strings.ToLower(strings.Join([]string{
		att.TitleText,
		att.SubtitleText,
		att.BodyText,
		att.AccessibilitySummaryText,
	}, " "))

	strongRTC := strings.Contains(ctaTypes, "rtc") ||
		strings.Contains(ctaTypes, "xma_call") ||
		strings.Contains(ctaTypes, "call_back") ||
		strings.Contains(ctaTypes, "join_call") ||
		strings.Contains(actionLower, "/groupcall/") ||
		strings.Contains(actionLower, "rtc_call") ||
		strings.Contains(ctaTitles, "call back") ||
		strings.Contains(ctaTitles, "gọi lại") ||
		strings.Contains(ctaTitles, "join call") ||
		strings.Contains(ctaTitles, "tham gia cuộc gọi")

	phraseMatch := false
	if !strongRTC && (att.ActionUrl == "" || callURLAllowed(att.ActionUrl)) {
		for _, phrase := range []string{
			"missed a call", "missed a video", "missed your call", "missed audio call", "missed video call",
			"audio call", "video call", "video chat ended", "call ended", "started a call", "started a video",
			"cuộc gọi thoại", "cuộc gọi video", "cuộc gọi nhỡ", "bỏ lỡ cuộc gọi",
			"đã bắt đầu cuộc gọi", "cuộc gọi đã kết thúc", "đã từ chối cuộc gọi",
		} {
			if strings.Contains(textBlob, phrase) {
				phraseMatch = true
				break
			}
		}
	}
	if !strongRTC && !phraseMatch {
		return nil, "", ""
	}

	all := ctaTypes + " " + ctaTitles + " " + textBlob
	mode := "audio"
	if strings.Contains(all, "video") {
		mode = "video"
	}
	group := strings.Contains(all, "group") || strings.Contains(all, "nhóm") || strings.Contains(actionLower, "/groupcall/")

	duration := parseCallDurationSec(att.SubtitleText, att.BodyText, att.TitleText, att.AccessibilitySummaryText)
	state := "ended"
	switch {
	case strings.Contains(all, "missed") || strings.Contains(all, "nhỡ") || strings.Contains(all, "bỏ lỡ"):
		state = "missed"
	case strings.Contains(all, "declined") || strings.Contains(all, "rejected") || strings.Contains(all, "từ chối"):
		state = "rejected"
	case strings.Contains(all, "ongoing") || strings.Contains(all, "join call") || strings.Contains(all, "join_call") || strings.Contains(all, "đang diễn ra") || strings.Contains(all, "tham gia cuộc gọi"):
		state = "ongoing"
	case duration == 0 && (strings.Contains(all, "started") || strings.Contains(all, "bắt đầu")):
		state = "started"
	}

	var joinURL string
	if state == "ongoing" && callURLAllowed(att.ActionUrl) {
		joinURL = att.ActionUrl
	}
	info := &callInfo{
		Mode:        mode,
		State:       state,
		DurationSec: duration,
	}
	return info, formatCallSummary(info, group), joinURL
}

func callURLAllowed(raw string) bool {
	if raw == "" || strings.ContainsAny(raw, " \t\r\n\"'<>\\") {
		return false
	}
	u, err := url.Parse(raw)
	if err != nil || u.Scheme != "https" || u.User != nil || u.Port() != "" || u.Path == "" {
		return false
	}
	switch strings.ToLower(u.Hostname()) {
	case "www.facebook.com", "www.messenger.com":
	default:
		return false
	}
	path := strings.ToLower(u.Path)
	for _, blocked := range []string{"/login", "/checkpoint", "/two_step", "/recover", "/auth", "/privacy/consent"} {
		if strings.HasPrefix(path, blocked) {
			return false
		}
	}
	return true
}

func (w *worker) resolveCallURL(threadID, overrideURL string) (string, error) {
	if overrideURL != "" {
		if !callURLAllowed(overrideURL) {
			return "", errors.New("đường dẫn cuộc gọi không hợp lệ")
		}
		return overrideURL, nil
	}
	if !reDigitsOnly.MatchString(threadID) {
		return "", errors.New("định danh hội thoại không hợp lệ")
	}
	idNum, err := strconv.ParseInt(threadID, 10, 64)
	if err != nil || idNum <= 0 {
		return "", errors.New("định danh hội thoại không hợp lệ")
	}

	w.mu.RLock()
	ongoing := w.ongoingCallURLs[threadID]
	kind := w.kinds[threadID]
	meta := w.metadata[threadID]
	w.mu.RUnlock()

	if ongoing != "" && callURLAllowed(ongoing) {
		return ongoing, nil
	}
	if kind.IsWhatsApp() {
		if meta.sourceID != "" && reDigitsOnly.MatchString(meta.sourceID) {
			return "https://www.facebook.com/messages/e2ee/t/" + meta.sourceID + "/", nil
		}
		if kind == table.ENCRYPTED_OVER_WA_GROUP {
			return "", errors.New("chưa có mã định danh web cho nhóm mã hóa này")
		}
		return "https://www.facebook.com/messages/t/" + threadID + "/", nil
	}
	return "https://www.facebook.com/messages/t/" + threadID + "/", nil
}

func hasCallVideoNode(node *waBinary.Node) bool {
	if node == nil {
		return false
	}
	if strings.EqualFold(node.Tag, "video") {
		return true
	}
	for _, child := range node.GetChildren() {
		if strings.EqualFold(child.Tag, "video") {
			return true
		}
	}
	return false
}

func (w *worker) recordAndEmitIncomingCall(threadID, callID, callerID string, callerJID waTypes.JID, mode, overrideURL string, tsMs int64, canReject bool) {
	if threadID == "" || callID == "" {
		return
	}
	if mode != "video" {
		mode = "audio"
	}
	if tsMs <= 0 {
		tsMs = time.Now().UnixMilli()
	}

	w.mu.Lock()
	if w.activeCalls == nil {
		w.activeCalls = make(map[string]activeCall)
	}
	if overrideURL != "" && callURLAllowed(overrideURL) {
		if w.ongoingCallURLs == nil {
			w.ongoingCallURLs = make(map[string]string)
		}
		w.ongoingCallURLs[threadID] = overrideURL
	}
	kind := w.kinds[threadID]
	title, threadAvatar, _, _ := w.threadDisplay(threadID, kind)
	callerName := title
	callerAvatar := threadAvatar
	if callerID != "" {
		contact := w.contacts[callerID]
		callerName = firstNonempty(contact.name, builtinContactName(callerID), callerName, callerID)
		callerAvatar = firstNonempty(contact.avatarURL, callerAvatar)
	}
	if callerName == "" {
		callerName = threadID
	}
	w.mu.Unlock()

	callURL, _ := w.resolveCallURL(threadID, overrideURL)

	w.mu.Lock()
	if w.activeCalls == nil {
		w.activeCalls = make(map[string]activeCall)
	}
	w.activeCalls[callID] = activeCall{
		callID:    callID,
		threadID:  threadID,
		callerJID: callerJID,
		mode:      mode,
		callURL:   callURL,
		canReject: canReject,
	}
	w.mu.Unlock()

	ev := map[string]any{
		"event":         "call_incoming",
		"thread_id":     threadID,
		"call_id":       callID,
		"caller":        callerName,
		"caller_avatar": callerAvatar,
		"mode":          mode,
		"call_url":      callURL,
		"timestamp":     tsMs,
	}
	emit(ev)
}

func (w *worker) emitCallEnded(callID, threadID string) {
	w.endCallWithReason(callID, threadID, "remote_ended")
}

func (w *worker) endCallWithReason(callID, threadID, reason string) {
	if callID == "" && threadID == "" {
		return
	}
	w.callLaunchMu.Lock()
	defer w.callLaunchMu.Unlock()
	w.callBridgeMu.Lock()
	embMatch := w.embeddedCallID != "" &&
		(callID == "" || callID == w.embeddedCallID) &&
		(threadID == "" || threadID == w.embeddedThreadID)
	w.callBridgeMu.Unlock()
	if embMatch || w.matchingBridge(command{CallID: callID, ThreadID: threadID}) != nil {
		w.stopCallBridgeLocked(reason)
		return
	}
	w.emitCallEndedEvent(callID, threadID, reason)
}

func (w *worker) emitCallEndedEvent(callID, threadID, reason string) {
	w.mu.Lock()
	if callID != "" {
		if active, ok := w.activeCalls[callID]; ok {
			if threadID == "" {
				threadID = active.threadID
			}
			delete(w.activeCalls, callID)
		}
	}
	if threadID != "" {
		if synthID, ok := w.ongoingCalls[threadID]; ok {
			if callID == "" {
				callID = synthID
			}
			delete(w.ongoingCalls, threadID)
			delete(w.activeCalls, synthID)
		}
		delete(w.ongoingCallURLs, threadID)
		for cid, active := range w.activeCalls {
			if active.threadID == threadID && (callID == "" || cid == callID) {
				if callID == "" {
					callID = cid
				}
				delete(w.activeCalls, cid)
			}
		}
	}
	w.mu.Unlock()

	if callID == "" && threadID == "" {
		return
	}
	emit(map[string]any{
		"event":     "call_ended",
		"reason":    reason,
		"call_id":   callID,
		"thread_id": threadID,
	})
}

func (w *worker) handleCallOfferEvent(e *events.CallOffer) {
	if e == nil {
		return
	}
	callerJID := e.CallCreator
	if callerJID.IsEmpty() {
		callerJID = e.From
	}
	threadID := callerJID.User
	if !e.GroupJID.IsEmpty() {
		threadID = e.GroupJID.User
	}
	if threadID == "" {
		threadID = e.From.User
	}
	mode := "audio"
	if hasCallVideoNode(e.Data) {
		mode = "video"
	}
	tsMs := e.Timestamp.UnixMilli()
	if e.Timestamp.IsZero() {
		tsMs = time.Now().UnixMilli()
	}
	callID := firstNonempty(e.CallID, fmt.Sprintf("e2ee-%s-%d", threadID, tsMs))
	w.recordAndEmitIncomingCall(threadID, callID, callerJID.User, callerJID, mode, "", tsMs, true)
}

func (w *worker) handleCallOfferNoticeEvent(e *events.CallOfferNotice) {
	if e == nil {
		return
	}
	callerJID := e.CallCreator
	if callerJID.IsEmpty() {
		callerJID = e.From
	}
	threadID := e.GroupJID.User
	if threadID == "" {
		threadID = e.From.User
	}
	if threadID == "" {
		threadID = callerJID.User
	}
	mode := "audio"
	if strings.EqualFold(e.Media, "video") || hasCallVideoNode(e.Data) {
		mode = "video"
	}
	tsMs := e.Timestamp.UnixMilli()
	if e.Timestamp.IsZero() {
		tsMs = time.Now().UnixMilli()
	}
	callID := firstNonempty(e.CallID, fmt.Sprintf("e2ee-%s-%d", threadID, tsMs))
	w.recordAndEmitIncomingCall(threadID, callID, callerJID.User, callerJID, mode, "", tsMs, true)
}

func (w *worker) handleCallEndMeta(meta waTypes.BasicCallMeta, reason string) {
	threadID := meta.GroupJID.User
	if threadID == "" {
		threadID = meta.CallCreator.User
	}
	if threadID == "" {
		threadID = meta.From.User
	}
	w.endCallWithReason(meta.CallID, threadID, reason)
}

func (w *worker) rejectCall(c command) {
	if c.AccountID != "" && !accountMatches(c.AccountID, w.getUserID()) {
		return
	}
	w.mu.Lock()
	var target activeCall
	var found bool
	if c.CallID != "" {
		target, found = w.activeCalls[c.CallID]
		if found {
			delete(w.activeCalls, c.CallID)
		}
	}
	if !found && c.ThreadID != "" {
		for cid, active := range w.activeCalls {
			if active.threadID == c.ThreadID {
				target = active
				found = true
				delete(w.activeCalls, cid)
				break
			}
		}
	}
	w.mu.Unlock()

	if found && target.canReject && !target.callerJID.IsEmpty() && target.callID != "" {
		if e2ee := w.getE2EE(); e2ee != nil && e2ee.IsConnected() {
			ctx, cancel := context.WithTimeout(w.baseContext(), 10*time.Second)
			_ = e2ee.RejectCall(ctx, target.callerJID, target.callID)
			cancel()
		}
	}
	callID := firstNonempty(target.callID, c.CallID)
	threadID := firstNonempty(target.threadID, c.ThreadID)
	w.endCallWithReason(callID, threadID, "rejected")
}

const callProfileDirName = "messenger-call-profile"
const callProfileAccountFile = ".chathub-account"

func callProfileDir(dataDir string) (string, error) {
	if dataDir == "" || !filepath.IsAbs(dataDir) {
		return "", errors.New("missing private data directory")
	}
	profile := filepath.Join(dataDir, callProfileDirName)
	rel, err := filepath.Rel(dataDir, profile)
	if err != nil || rel != callProfileDirName {
		return "", errors.New("invalid call profile path")
	}
	if info, err := os.Lstat(profile); err == nil {
		if !info.IsDir() || info.Mode()&os.ModeSymlink != 0 {
			return "", errors.New("invalid call profile directory")
		}
	} else if !os.IsNotExist(err) {
		return "", err
	}
	return profile, nil
}

func removeDirWithRetry(dir string) {
	for attempt := 0; attempt < 10; attempt++ {
		if err := os.RemoveAll(dir); err == nil || os.IsNotExist(err) {
			return
		}
		time.Sleep(150 * time.Millisecond)
	}
}

// wipeCallProfileIfAccountChanged clears an existing messenger-call-profile when
// switching Messenger accounts without creating the directory eagerly before any call.
func wipeCallProfileIfAccountChanged(dataDir, accountID string) {
	if dataDir == "" || accountID == "" {
		return
	}
	profile, err := callProfileDir(dataDir)
	if err != nil {
		return
	}
	markerPath := filepath.Join(profile, callProfileAccountFile)
	existing, err := os.ReadFile(markerPath)
	if err != nil {
		return
	}
	if saved := strings.TrimSpace(string(existing)); saved != "" && saved != accountID {
		removeDirWithRetry(profile)
	}
}

// ensureCallProfileForAccount preserves messenger-call-profile for the same account
// (avoiding repeated E2EE device registrations) and wipes it cleanly when switching accounts.
func ensureCallProfileForAccount(dataDir, accountID string) (string, error) {
	profile, err := callProfileDir(dataDir)
	if err != nil {
		return "", err
	}
	markerPath := filepath.Join(profile, callProfileAccountFile)
	if existing, readErr := os.ReadFile(markerPath); readErr == nil {
		saved := strings.TrimSpace(string(existing))
		if saved != "" && accountID != "" && saved != accountID {
			removeDirWithRetry(profile)
		}
	}
	if err := os.MkdirAll(profile, 0700); err != nil {
		return "", err
	}
	if accountID != "" {
		_ = os.WriteFile(markerPath, []byte(accountID+"\n"), 0600)
	}
	return profile, nil
}

func seedFacebookCookiesCDP(ctx context.Context, tools *devTools, sessionID string, ck *cookies.Cookies) error {
	if tools == nil || ck == nil {
		return nil
	}
	all := ck.GetAll()
	for _, name := range []cookies.MetaCookieName{
		cookies.FBCookieCUser,
		cookies.FBCookieXS,
		cookies.MetaCookieDatr,
		cookies.FBCookieSB,
		cookies.FBCookieFR,
	} {
		val := all[name]
		if val == "" {
			continue
		}
		httpOnly := name == cookies.FBCookieXS || name == cookies.MetaCookieDatr || name == cookies.FBCookieSB
		params := map[string]any{
			"name":     string(name),
			"value":    val,
			"url":      "https://www.facebook.com/",
			"domain":   ".facebook.com",
			"path":     "/",
			"secure":   true,
			"httpOnly": httpOnly,
			"sameSite": "None",
		}
		if err := tools.call(ctx, "Network.setCookie", params, sessionID, nil); err != nil {
			return err
		}
	}
	return nil
}

func dialExistingCallBrowser(ctx context.Context, profile string, httpClient *http.Client) (*devTools, error) {
	content, err := os.ReadFile(filepath.Join(profile, "DevToolsActivePort"))
	if err != nil {
		return nil, err
	}
	endpoint, err := debugEndpoint(string(content))
	if err != nil {
		return nil, err
	}
	attempt, cancel := context.WithTimeout(ctx, 1500*time.Millisecond)
	defer cancel()
	conn, _, err := websocket.Dial(attempt, endpoint, &websocket.DialOptions{HTTPClient: httpClient})
	if err != nil {
		return nil, err
	}
	conn.SetReadLimit(1 << 20)
	return &devTools{conn: conn}, nil
}
