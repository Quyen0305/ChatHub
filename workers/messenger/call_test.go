// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"context"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/coder/websocket"
	"github.com/coder/websocket/wsjson"
	"go.mau.fi/mautrix-meta/pkg/messagix/cookies"
	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	metaTypes "go.mau.fi/mautrix-meta/pkg/messagix/types"
	waBinary "go.mau.fi/whatsmeow/binary"
	"go.mau.fi/whatsmeow/proto/waArmadilloApplication"
	"go.mau.fi/whatsmeow/proto/waArmadilloXMA"
	waTypes "go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
)

func TestResolveCallURLPlainE2EEGroupSourceIDAndAllowlist(t *testing.T) {
	w := newWorker()
	defer w.close()

	w.kinds["100"] = table.ONE_TO_ONE
	w.kinds["200"] = table.GROUP_THREAD
	w.kinds["42"] = table.ENCRYPTED_OVER_WA_ONE_TO_ONE
	w.metadata["42"] = threadMetadata{sourceID: "777", route: true}
	w.kinds["43"] = table.ENCRYPTED_OVER_WA_ONE_TO_ONE
	w.metadata["43"] = threadMetadata{route: true}
	w.kinds["999"] = table.ENCRYPTED_OVER_WA_GROUP
	w.metadata["999"] = threadMetadata{sourceID: "888", route: true}
	w.kinds["998"] = table.ENCRYPTED_OVER_WA_GROUP
	w.metadata["998"] = threadMetadata{route: true} // missing sourceID

	cases := []struct {
		name     string
		threadID string
		override string
		want     string
		wantErr  bool
	}{
		{"plain 1:1", "100", "", "https://www.facebook.com/messages/t/100/", false},
		{"plain group", "200", "", "https://www.facebook.com/messages/t/200/", false},
		{"e2ee 1:1 with sourceID", "42", "", "https://www.facebook.com/messages/e2ee/t/777/", false},
		{"e2ee 1:1 fallback without sourceID", "43", "", "https://www.facebook.com/messages/t/43/", false},
		{"e2ee group uses sourceID", "999", "", "https://www.facebook.com/messages/e2ee/t/888/", false},
		{"e2ee group missing sourceID fails", "998", "", "", true},
		{"valid messenger override", "100", "https://www.messenger.com/groupcall/ROOM123/", "https://www.messenger.com/groupcall/ROOM123/", false},
		{"reject http scheme", "100", "http://www.facebook.com/messages/t/100/", "", true},
		{"reject foreign host", "100", "https://evil.example/messages/t/100/", "", true},
		{"reject login path", "100", "https://www.facebook.com/login/", "", true},
		{"reject whitespace/injection", "100", "https://www.facebook.com/messages/t/100/ --bad", "", true},
		{"reject non-digit thread id", "42;evil", "", "", true},
	}
	for _, tc := range cases {
		got, err := w.resolveCallURL(tc.threadID, tc.override)
		if tc.wantErr {
			if err == nil {
				t.Fatalf("%s: expected error, got %q", tc.name, got)
			}
			continue
		}
		if err != nil || got != tc.want {
			t.Fatalf("%s: got (%q, %v), want %q", tc.name, got, err, tc.want)
		}
	}

	// Ongoing call URL takes precedence when present and allowed.
	w.ongoingCallURLs["999"] = "https://www.facebook.com/groupcall/ACTIVE999/"
	got, err := w.resolveCallURL("999", "")
	if err != nil || got != "https://www.facebook.com/groupcall/ACTIVE999/" {
		t.Fatalf("expected ongoing call URL override, got (%q, %v)", got, err)
	}
}

func TestArmadilloAndPlainCallXMAParsing(t *testing.T) {
	w := metadataWorker()
	w.contacts = map[string]contactMetadata{"42": {name: "An", avatarURL: "https://example.test/an.jpg"}}
	chat := waTypes.JID{User: "42", Server: waTypes.MessengerServer}
	sender := waTypes.JID{User: "42", Server: waTypes.MessengerServer}

	makeArmXMA := func(ext *waArmadilloXMA.ExtendedContentMessage) *waArmadilloApplication.Armadillo {
		return &waArmadilloApplication.Armadillo{
			Payload: &waArmadilloApplication.Armadillo_Payload{
				Payload: &waArmadilloApplication.Armadillo_Payload_Content{
					Content: &waArmadilloApplication.Armadillo_Content{
						Content: &waArmadilloApplication.Armadillo_Content_ExtendedContentMessage{
							ExtendedContentMessage: ext,
						},
					},
				},
			},
		}
	}

	eventsOut := captureMetadataEvents(t, func() {
		// 1. E2EE missed audio call
		w.emitE2EEMessage(&events.FBMessage{
			Info: waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: chat, Sender: sender}, ID: "e2ee-missed", Timestamp: time.UnixMilli(1000)},
			Message: makeArmXMA(&waArmadilloXMA.ExtendedContentMessage{
				TargetType: waArmadilloXMA.ExtendedContentMessage_RTC_MISSED_AUDIO_CALL.Enum(),
				TitleText:  proto.String("Missed audio call"),
			}),
		}, true)
		// 2. E2EE completed video call with duration
		w.emitE2EEMessage(&events.FBMessage{
			Info: waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: chat, Sender: sender}, ID: "e2ee-video", Timestamp: time.UnixMilli(2000)},
			Message: makeArmXMA(&waArmadilloXMA.ExtendedContentMessage{
				TargetType:   waArmadilloXMA.ExtendedContentMessage_RTC_VIDEO_CALL.Enum(),
				TitleText:    proto.String("Video call"),
				SubtitleText: proto.String("05:24"),
			}),
		}, true)
		// 3. E2EE live ongoing video call with join CTA -> also triggers call_incoming
		w.emitE2EEMessage(&events.FBMessage{
			Info: waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: chat, Sender: sender}, ID: "e2ee-ongoing", Timestamp: time.UnixMilli(3000)},
			Message: makeArmXMA(&waArmadilloXMA.ExtendedContentMessage{
				TargetType: waArmadilloXMA.ExtendedContentMessage_RTC_ONGOING_VIDEO_CALL.Enum(),
				TitleText:  proto.String("Video call"),
				Ctas: []*waArmadilloXMA.ExtendedContentMessage_CTA{
					{ActionURL: proto.String("https://www.facebook.com/groupcall/LIVE42/")},
				},
			}),
		}, false)
		// 4. E2EE non-call link share -> must NOT emit call field
		w.emitE2EEMessage(&events.FBMessage{
			Info: waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: chat, Sender: sender}, ID: "e2ee-link", Timestamp: time.UnixMilli(4000)},
			Message: makeArmXMA(&waArmadilloXMA.ExtendedContentMessage{
				TargetType: waArmadilloXMA.ExtendedContentMessage_MSG_EXTERNAL_LINK_SHARE.Enum(),
				TitleText:  proto.String("Normal article"),
				Ctas:       []*waArmadilloXMA.ExtendedContentMessage_CTA{{ActionURL: proto.String("https://example.org/news")}},
			}),
		}, true)

		// 5. Plain LS XMA call logs + non-call link
		w.handleTable(&table.LSTable{
			LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{
				{ThreadKey: 100, ThreadType: table.ONE_TO_ONE, ThreadName: "Binh"},
			},
			LSInsertXmaAttachment: []*table.LSInsertXmaAttachment{
				{ThreadKey: 100, MessageId: "plain-missed", Cta1Type: "xma_rtc_missed_audio", TitleText: "Missed audio call"},
				{ThreadKey: 100, MessageId: "plain-ended", TitleText: "Video call", SubtitleText: "12 mins 5 secs", Cta1Title: "Call back"},
				{ThreadKey: 100, MessageId: "plain-ongoing", TitleText: "Group video call", Cta1Type: "join_call", ActionUrl: "https://www.messenger.com/groupcall/G100/"},
				{ThreadKey: 100, MessageId: "plain-article", TitleText: "How to make a video call on Linux", ActionUrl: "https://example.com/guide"},
			},
			LSInsertMessage: []*table.LSInsertMessage{
				{ThreadKey: 100, SenderId: 42, MessageId: "plain-missed", TimestampMs: 5000},
				{ThreadKey: 100, SenderId: 42, MessageId: "plain-ended", TimestampMs: 5100},
				{ThreadKey: 100, SenderId: 42, MessageId: "plain-ongoing", TimestampMs: 5200},
				{ThreadKey: 100, SenderId: 42, MessageId: "plain-article", TimestampMs: 5300},
			},
		})
	})

	eMissed := metadataEvent(t, eventsOut, "message", "id", "e2ee-missed")
	cMissed, _ := eMissed["call"].(map[string]any)
	if cMissed["mode"] != "audio" || cMissed["state"] != "missed" || cMissed["duration_sec"] != float64(0) {
		t.Fatalf("bad E2EE missed call: %v", eMissed)
	}
	eVideo := metadataEvent(t, eventsOut, "message", "id", "e2ee-video")
	cVideo, _ := eVideo["call"].(map[string]any)
	if cVideo["mode"] != "video" || cVideo["state"] != "ended" || cVideo["duration_sec"] != float64(324) {
		t.Fatalf("bad E2EE ended video call: %v", eVideo)
	}
	eOngoing := metadataEvent(t, eventsOut, "message", "id", "e2ee-ongoing")
	cOngoing, _ := eOngoing["call"].(map[string]any)
	if cOngoing["mode"] != "video" || cOngoing["state"] != "ongoing" {
		t.Fatalf("bad E2EE ongoing call: %v", eOngoing)
	}
	incoming := metadataEvent(t, eventsOut, "call_incoming", "call_id", "e2ee-ongoing")
	if incoming["mode"] != "video" || incoming["call_url"] != "https://www.facebook.com/groupcall/LIVE42/" || incoming["caller"] != "An" {
		t.Fatalf("bad live ongoing call_incoming: %v", incoming)
	}
	eLink := metadataEvent(t, eventsOut, "message", "id", "e2ee-link")
	if _, hasCall := eLink["call"]; hasCall {
		t.Fatalf("non-call E2EE link should omit call field: %v", eLink)
	}

	pMissed := metadataEvent(t, eventsOut, "message", "id", "plain-missed")
	pcMissed, _ := pMissed["call"].(map[string]any)
	if pcMissed["mode"] != "audio" || pcMissed["state"] != "missed" || pMissed["text"] != "Cuộc gọi thoại nhỡ" {
		t.Fatalf("bad plain missed call: %v", pMissed)
	}
	pEnded := metadataEvent(t, eventsOut, "message", "id", "plain-ended")
	pcEnded, _ := pEnded["call"].(map[string]any)
	if pcEnded["mode"] != "video" || pcEnded["state"] != "ended" || pcEnded["duration_sec"] != float64(725) {
		t.Fatalf("bad plain ended video call: %v", pEnded)
	}
	pOngoing := metadataEvent(t, eventsOut, "message", "id", "plain-ongoing")
	pcOngoing, _ := pOngoing["call"].(map[string]any)
	if pcOngoing["mode"] != "video" || pcOngoing["state"] != "ongoing" {
		t.Fatalf("bad plain ongoing call: %v", pOngoing)
	}
	plainRing := metadataEvent(t, eventsOut, "call_incoming", "call_id", "plain-ongoing")
	if plainRing["mode"] != "video" || plainRing["call_url"] != "https://www.messenger.com/groupcall/G100/" {
		t.Fatalf("missing plain call invitation: %v", plainRing)
	}
	pArticle := metadataEvent(t, eventsOut, "message", "id", "plain-article")
	if _, hasCall := pArticle["call"]; hasCall {
		t.Fatalf("external article misclassified as call: %v", pArticle)
	}
}

func TestMobileCallOnPlainRoomKeepsEncryptedThread(t *testing.T) {
	w := newWorker()
	defer w.close()
	w.userID = 1
	w.kinds["42"] = table.ENCRYPTED_OVER_WA_ONE_TO_ONE
	w.metadata["42"] = threadMetadata{sourceID: "777", route: true}
	invite := &table.LSTable{LSUpdateOrInsertThread: []*table.LSUpdateOrInsertThread{
		{ThreadKey: 42, ThreadType: table.ONE_TO_ONE, OngoingCallState: 1, OngoingCallTimestampMS: 30000},
	}}
	end := &table.LSTable{LSDeleteRtcRoomOnThread: []*table.LSDeleteRtcRoomOnThread{{ThreadKey: 42}}}
	out := captureMetadataEvents(t, func() {
		w.handleTableHistory(invite, true)
		w.handleTable(invite)
		w.handleTableHistory(end, true)
		w.handleTable(invite)
		w.handleTable(end)
	})
	if len(out) != 2 || out[0]["event"] != "call_incoming" || out[0]["call_url"] != "https://www.facebook.com/messages/e2ee/t/777/" ||
		out[1]["event"] != "call_ended" || out[1]["call_id"] != out[0]["call_id"] || w.kinds["42"] != table.ENCRYPTED_OVER_WA_ONE_TO_ONE {
		t.Fatalf("unexpected room lifecycle: %v", out)
	}
}

func TestEncryptedThreadReceivesOnlyCompletedLSCallCard(t *testing.T) {
	w := newWorker()
	defer w.close()
	w.userID = 1
	w.kinds["777"] = table.ENCRYPTED_OVER_WA_ONE_TO_ONE
	w.kinds["42"] = table.ENCRYPTED_OVER_WA_ONE_TO_ONE
	w.metadata["777"] = threadMetadata{peerID: "42"}
	w.metadata["42"] = threadMetadata{sourceID: "777", route: true}
	out := captureMetadataEvents(t, func() {
		w.emitPlain(777, "placeholder", 42, "placeholder", 0, 1000, false, nil, "")
		w.emitPlainFull(777, "rtc", 42, "placeholder", 0, 2000, false, false, true, nil,
			"Cuộc gọi thoại nhỡ", &callInfo{Mode: "audio", State: "missed"}, nil)
	})
	if len(out) != 1 || out[0]["thread_id"] != "42" || out[0]["text"] != "Cuộc gọi thoại nhỡ" || out[0]["call"] == nil {
		t.Fatalf("unexpected LS events: %v", out)
	}
}

func TestCallOfferNoticeTerminateRejectAndLSOngoingCall(t *testing.T) {
	w := newWorker()
	defer w.close()
	w.userID = 1
	w.contacts["42"] = contactMetadata{name: "An", avatarURL: "https://example.test/an.jpg"}
	w.kinds["42"] = table.ENCRYPTED_OVER_WA_ONE_TO_ONE
	w.metadata["42"] = threadMetadata{sourceID: "777", route: true}
	w.kinds["999"] = table.ENCRYPTED_OVER_WA_GROUP
	w.titles["999"] = "Team E2EE"
	w.metadata["999"] = threadMetadata{sourceID: "888", route: true}

	caller := waTypes.NewJID("42", waTypes.MessengerServer)
	group := waTypes.NewJID("999", waTypes.GroupServer)

	eventsOut := captureMetadataEvents(t, func() {
		// 1:1 video CallOffer
		w.handleE2EEEvent(&events.CallOffer{
			BasicCallMeta: waTypes.BasicCallMeta{
				From:        caller,
				CallCreator: caller,
				CallID:      "call-1",
				Timestamp:   time.UnixMilli(10000),
			},
			Data: &waBinary.Node{Tag: "offer", Content: []waBinary.Node{{Tag: "video"}}},
		})
		// Terminate call-1
		w.handleE2EEEvent(&events.CallTerminate{
			BasicCallMeta: waTypes.BasicCallMeta{From: caller, CallCreator: caller, CallID: "call-1"},
			Reason:        "timeout",
		})
		// Group audio CallOfferNotice -> rejected via rejectCall command
		w.handleE2EEEvent(&events.CallOfferNotice{
			BasicCallMeta: waTypes.BasicCallMeta{
				From:        group,
				CallCreator: caller,
				GroupJID:    group,
				CallID:      "call-grp-2",
				Timestamp:   time.UnixMilli(20000),
			},
			Media: "audio",
			Type:  "group",
		})
		w.rejectCall(command{AccountID: "1", CallID: "call-grp-2", ThreadID: "999"})

		// Plain LS OngoingCallState 0 -> 1 then LSDeleteRtcRoomOnThread
		w.handleTable(&table.LSTable{
			LSUpdateOrInsertThread: []*table.LSUpdateOrInsertThread{
				{ThreadKey: 300, ThreadType: table.GROUP_THREAD, ThreadName: "Plain Group", OngoingCallState: 1, OngoingCallTimestampMS: 30000},
			},
		})
		w.handleTable(&table.LSTable{
			LSDeleteRtcRoomOnThread: []*table.LSDeleteRtcRoomOnThread{{ThreadKey: 300}},
		})
	})

	inc1 := metadataEvent(t, eventsOut, "call_incoming", "call_id", "call-1")
	if inc1["thread_id"] != "42" || inc1["mode"] != "video" || inc1["caller"] != "An" || inc1["call_url"] != "https://www.facebook.com/messages/e2ee/t/777/" {
		t.Fatalf("bad CallOffer event: %v", inc1)
	}
	end1 := metadataEvent(t, eventsOut, "call_ended", "call_id", "call-1")
	if end1["thread_id"] != "42" || end1["reason"] != "missed" {
		t.Fatalf("bad CallTerminate event: %v", end1)
	}
	inc2 := metadataEvent(t, eventsOut, "call_incoming", "call_id", "call-grp-2")
	if inc2["thread_id"] != "999" || inc2["mode"] != "audio" || inc2["call_url"] != "https://www.facebook.com/messages/e2ee/t/888/" {
		t.Fatalf("bad CallOfferNotice event: %v", inc2)
	}
	end2 := metadataEvent(t, eventsOut, "call_ended", "call_id", "call-grp-2")
	if end2["thread_id"] != "999" || end2["reason"] != "rejected" {
		t.Fatalf("rejectCall did not emit call_ended: %v", end2)
	}
	incLS := metadataEvent(t, eventsOut, "call_incoming", "thread_id", "300")
	if incLS["call_url"] != "https://www.facebook.com/messages/t/300/" {
		t.Fatalf("bad LS OngoingCallState event: %v", incLS)
	}
	endLS := metadataEvent(t, eventsOut, "call_ended", "thread_id", "300")
	if endLS["call_id"] != incLS["call_id"] {
		t.Fatalf("LSDeleteRtcRoomOnThread did not match ongoing call_id: start=%v end=%v", incLS, endLS)
	}
	w.mu.RLock()
	remaining := len(w.activeCalls) + len(w.ongoingCalls)
	w.mu.RUnlock()
	if remaining != 0 {
		t.Fatalf("active/ongoing calls were not cleaned up: %d", remaining)
	}
}

func TestOpenCallProfileAccountSwitchAndCDPCookieSeeding(t *testing.T) {
	// 1. Persistent profile preserved for same account, wiped cleanly on account switch.
	dataDir := t.TempDir()
	profile, err := ensureCallProfileForAccount(dataDir, "111")
	if err != nil {
		t.Fatal(err)
	}
	marker := filepath.Join(profile, "sentinel.txt")
	if err := os.WriteFile(marker, []byte("keep"), 0600); err != nil {
		t.Fatal(err)
	}
	if _, err := ensureCallProfileForAccount(dataDir, "111"); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(marker); err != nil {
		t.Fatalf("same-account call profile was unexpectedly wiped: %v", err)
	}
	wipeCallProfileIfAccountChanged(dataDir, "222")
	if _, err := os.Stat(profile); !os.IsNotExist(err) {
		t.Fatalf("different-account switch did not wipe call profile: err=%v", err)
	}

	// 2. openCall resolves E2EE group sourceID URL, rejects bad override, and emits call_status.
	w := newWorker()
	defer w.close()
	w.userID = 111
	ck := &cookies.Cookies{Platform: metaTypes.Facebook}
	ck.UpdateValues(map[cookies.MetaCookieName]string{
		cookies.FBCookieCUser:  "111",
		cookies.FBCookieXS:     "secret-xs",
		cookies.MetaCookieDatr: "secret-datr",
	})
	w.sessionCookies = ck
	w.kinds["999"] = table.ENCRYPTED_OVER_WA_GROUP
	w.metadata["999"] = threadMetadata{sourceID: "888", route: true}

	var launchedURL string
	w.callLauncher = func(ctx context.Context, dir, acc string, c *cookies.Cookies, targetURL string) error {
		launchedURL = targetURL
		return nil
	}
	eventsOut := captureMetadataEvents(t, func() {
		w.openCall(command{Cmd: "open_call", AccountID: "111", ThreadID: "999", Mode: "video"})
		w.openCall(command{Cmd: "open_call", AccountID: "111", ThreadID: "999", Mode: "audio", CallURL: "https://evil.example/phish"})
		w.openCall(command{Cmd: "open_call", AccountID: "222", ThreadID: "999", Mode: "audio"})
	})
	if launchedURL != "https://www.facebook.com/messages/e2ee/t/888/" {
		t.Fatalf("openCall launched wrong URL: %q", launchedURL)
	}
	var okCount, failCount int
	for _, ev := range eventsOut {
		if ev["event"] == "call_status" {
			if ev["ok"] == true {
				okCount++
			} else {
				failCount++
			}
		}
	}
	if okCount != 1 || failCount != 2 {
		t.Fatalf("unexpected call_status counts: ok=%d fail=%d events=%v", okCount, failCount, eventsOut)
	}

	// 3. CDP cookie seeding + hidden navigation over local mock WebSocket.
	var mu sync.Mutex
	var seededCookies []string
	var navigatedURL string
	var broughtToFront bool
	srv := httptest.NewServer(http.HandlerFunc(func(rw http.ResponseWriter, r *http.Request) {
		conn, err := websocket.Accept(rw, r, nil)
		if err != nil {
			return
		}
		defer conn.CloseNow()
		for {
			var req struct {
				ID        int            `json:"id"`
				Method    string         `json:"method"`
				Params    map[string]any `json:"params"`
				SessionID string         `json:"sessionId"`
			}
			if wsjson.Read(r.Context(), conn, &req) != nil {
				return
			}
			var res any = map[string]any{}
			switch req.Method {
			case "Target.getTargets":
				res = map[string]any{"targetInfos": []map[string]any{{"type": "page", "url": "about:blank", "targetId": "call-tab"}}}
			case "Target.attachToTarget":
				res = map[string]string{"sessionId": "sess-call"}
			case "Network.setCookie":
				if req.Params["domain"] != ".facebook.com" || req.Params["url"] != "https://www.facebook.com/" {
					t.Errorf("cookie seeded for unexpected scope: %v", req.Params)
				}
				mu.Lock()
				seededCookies = append(seededCookies, req.Params["name"].(string))
				mu.Unlock()
			case "Page.navigate":
				mu.Lock()
				navigatedURL = req.Params["url"].(string)
				mu.Unlock()
			case "Page.bringToFront":
				mu.Lock()
				broughtToFront = true
				mu.Unlock()
			}
			if wsjson.Write(r.Context(), conn, map[string]any{"id": req.ID, "result": res}) != nil {
				return
			}
		}
	}))
	defer srv.Close()

	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	conn, _, err := websocket.Dial(ctx, "ws"+strings.TrimPrefix(srv.URL, "http"), nil)
	if err != nil {
		t.Fatal(err)
	}
	defer conn.CloseNow()
	if err := navigateTestCallBridge(ctx, &devTools{conn: conn}, ck, "https://www.facebook.com/messages/e2ee/t/888/"); err != nil {
		t.Fatalf("navigateCallBrowserCDP failed: %v", err)
	}
	mu.Lock()
	defer mu.Unlock()
	if len(seededCookies) != 3 || navigatedURL != "https://www.facebook.com/messages/e2ee/t/888/" || broughtToFront {
		t.Fatalf("unexpected CDP call sequence: cookies=%v nav=%q front=%v", seededCookies, navigatedURL, broughtToFront)
	}
}

func TestRichFacebookPostXMAAttachmentMetadata(t *testing.T) {
	w := newWorker()
	defer w.close()
	w.userID = 1
	eventsOut := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{
			LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{
				{ThreadKey: 200, ThreadType: table.ONE_TO_ONE, ThreadName: "Minh"},
			},
			LSInsertAttachment: []*table.LSInsertAttachment{
				{
					ThreadKey:      200,
					MessageId:      "fb-share-att",
					HasXma:         true,
					ImageUrl:       "https://scontent.xx.fbcdn.net/v/post-thumb.jpg",
					HeaderTitle:    "Bùi Văn Nguyện",
					HeaderImageUrl: "https://scontent.xx.fbcdn.net/v/avatar.jpg",
					TitleText:      "Share về để nhớ: Dành 20% quota",
					SubtitleText:   "Facebook",
					TargetId:       1234567890,
				},
			},
			LSInsertXmaAttachment: []*table.LSInsertXmaAttachment{
				{
					ThreadKey:      200,
					MessageId:      "fb-share-xma",
					PreviewUrl:     "https://scontent.xx.fbcdn.net/v/xma-thumb.jpg",
					HeaderTitle:    "Bùi Văn Nguyện",
					HeaderImageUrl: "https://scontent.xx.fbcdn.net/v/avatar.jpg",
					TitleText:      "Bài viết chia sẻ trên Facebook",
					SourceText:     "Facebook",
					TargetId:       9876543210,
				},
			},
			LSInsertMessage: []*table.LSInsertMessage{
				{ThreadKey: 200, SenderId: 42, MessageId: "fb-share-att", TimestampMs: 1000},
				{ThreadKey: 200, SenderId: 42, MessageId: "fb-share-xma", TimestampMs: 2000},
			},
		})
	})

	for _, tc := range []struct {
		id    string
		url   string
		title string
	}{
		{"fb-share-att", "https://www.facebook.com/1234567890", "Share về để nhớ: Dành 20% quota"},
		{"fb-share-xma", "https://www.facebook.com/9876543210", "Bài viết chia sẻ trên Facebook"},
	} {
		ev := metadataEvent(t, eventsOut, "message", "id", tc.id)
		atts, _ := ev["attachments"].([]any)
		if len(atts) != 1 {
			t.Fatalf("%s expected 1 attachment, got %v", tc.id, atts)
		}
		att, _ := atts[0].(map[string]any)
		if att["kind"] != "link" || att["url"] != tc.url || att["name"] != tc.title || att["header"] != "Bùi Văn Nguyện" || att["subtitle"] != "Facebook" {
			t.Fatalf("%s unexpected rich link attachment: %v", tc.id, att)
		}
	}

	// Verify CTA table lookup, fb:// deep-link normalization, and never falling back to fbcdn thumbnail URLs.
	ctaEvents := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{
			LSInsertAttachmentCta: []*table.LSInsertAttachmentCta{
				{
					CtaId:          5001,
					MessageId:      "fb-cta-post",
					AttachmentFbid: "fbid-5001",
					ActionUrl:      "https://www.facebook.com/share/p/1AbCdEfGh/",
				},
				{
					CtaId:     5002,
					MessageId: "fb-deeplink-post",
					NativeUrl: "fb://facewebmodal/f?href=%2Fbui.van.nguyen%2Fposts%2F888",
				},
			},
			LSInsertXmaAttachment: []*table.LSInsertXmaAttachment{
				{
					ThreadKey:    200,
					MessageId:    "fb-cta-post",
					DefaultCtaId: 5001,
					PreviewUrl:   "https://scontent.fhan5-8.fna.fbcdn.net/v/t39.30808-1/thumb.jpg",
					HeaderTitle:  "Bùi Văn Nguyện",
					TitleText:    "Share về để nhớ",
					SubtitleText: "Facebook",
				},
				{
					ThreadKey:    200,
					MessageId:    "fb-deeplink-post",
					DefaultCtaId: 5002,
					PreviewUrl:   "https://scontent.fhan5-8.fna.fbcdn.net/v/t39.30808-1/thumb2.jpg",
					HeaderTitle:  "Bùi Văn Nguyện",
					TitleText:    "Deep link post",
				},
				{
					ThreadKey:    200,
					MessageId:    "fb-no-url-post",
					PreviewUrl:   "https://scontent.fhan5-8.fna.fbcdn.net/v/t39.30808-1/thumb3.jpg",
					HeaderTitle:  "Bùi Văn Nguyện",
					TitleText:    "Post without action URL",
					SubtitleText: "Facebook",
				},
			},
			LSInsertMessage: []*table.LSInsertMessage{
				{ThreadKey: 200, SenderId: 42, MessageId: "fb-cta-post", TimestampMs: 3000},
				{ThreadKey: 200, SenderId: 42, MessageId: "fb-deeplink-post", TimestampMs: 4000},
				{ThreadKey: 200, SenderId: 42, MessageId: "fb-no-url-post", TimestampMs: 5000},
			},
		})
	})

	ctaPost := metadataEvent(t, ctaEvents, "message", "id", "fb-cta-post")
	ctaAtt := ctaPost["attachments"].([]any)[0].(map[string]any)
	if ctaAtt["url"] != "https://www.facebook.com/share/p/1AbCdEfGh/" {
		t.Fatalf("expected CTA post URL, got %v", ctaAtt["url"])
	}
	deepPost := metadataEvent(t, ctaEvents, "message", "id", "fb-deeplink-post")
	deepAtt := deepPost["attachments"].([]any)[0].(map[string]any)
	if deepAtt["url"] != "https://www.facebook.com/bui.van.nguyen/posts/888" {
		t.Fatalf("expected normalized fb:// deep link, got %v", deepAtt["url"])
	}
	noURLPost := metadataEvent(t, ctaEvents, "message", "id", "fb-no-url-post")
	noURLAtt := noURLPost["attachments"].([]any)[0].(map[string]any)
	if noURLAtt["url"] != "" {
		t.Fatalf("must never fall back to fbcdn thumbnail URL, got %v", noURLAtt["url"])
	}
}
