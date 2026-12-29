package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"image"
	"image/color"
	"image/jpeg"
	"image/png"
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
	"go.mau.fi/mautrix-meta/pkg/messagix"
	"go.mau.fi/mautrix-meta/pkg/messagix/cookies"
	"go.mau.fi/mautrix-meta/pkg/messagix/httpclient"
	"go.mau.fi/mautrix-meta/pkg/messagix/securehistory"
	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	metaTypes "go.mau.fi/mautrix-meta/pkg/messagix/types"
	"go.mau.fi/whatsmeow/proto/waArmadilloApplication"
	"go.mau.fi/whatsmeow/proto/waArmadilloBackupCommon"
	"go.mau.fi/whatsmeow/proto/waArmadilloBackupMessage"
	"go.mau.fi/whatsmeow/proto/waCommon"
	"go.mau.fi/whatsmeow/proto/waConsumerApplication"
	"go.mau.fi/whatsmeow/proto/waMediaTransport"
	"go.mau.fi/whatsmeow/proto/waMsgApplication"
	"go.mau.fi/whatsmeow/store/sqlstore"
	waTypes "go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	waLog "go.mau.fi/whatsmeow/util/log"
	"google.golang.org/protobuf/proto"
)

func TestNativeRepliesPlainAndEncrypted(t *testing.T) {
	c := command{RequestID: "request", ThreadID: "42", Text: "answer", Quote: &messageQuote{ID: "original", SenderID: "77"}}
	if validateSend(c) != nil || c.Quote.plainReply().ReplyMessageId != "original" || c.Quote.plainReply().ReplySender != 77 {
		t.Fatal("missing native reply")
	}
	w := metadataWorker()
	peer := waTypes.JID{User: "42", Server: waTypes.MessengerServer}
	out := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{LSInsertMessage: []*table.LSInsertMessage{
			{ThreadKey: 99, SenderId: 42, MessageId: "plain", Text: c.Text, TimestampMs: 1000,
				ReplySourceId: "original", ReplyToUserId: 77, ReplySnippet: "source"},
		}})
		w.emitE2EEMessage(&events.FBMessage{
			Info:          waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: peer, Sender: peer}, ID: "encrypted", Timestamp: time.UnixMilli(2000)},
			Message:       makeTextMessage(c.Text),
			FBApplication: &waMsgApplication.MessageApplication{Metadata: c.Quote.encryptedMetadata()},
		}, false)
	})
	for _, id := range []string{"plain", "encrypted"} {
		ev := metadataEvent(t, out, "message", "id", id)
		q, _ := ev["quote"].(map[string]any)
		if ev["text"] != c.Text || q["id"] != "original" || q["sender_id"] != "77" || (id == "plain" && q["text"] != "source") {
			t.Fatalf("missing reply metadata: %v", ev)
		}
	}
	c.Quote.SenderID = ""
	if validateSend(c) == nil {
		t.Fatal("invalid reply sent without a participant")
	}
	c.Quote = nil
	if c.Quote.plainReply() != nil || c.Quote.encryptedMetadata().GetQuotedMessage() != nil {
		t.Fatal("ordinary message became a reply")
	}
}

func TestBufferedHybridMappingActivatesLateDB95RouteAndPreservesSnippet(t *testing.T) {
	w := metadataWorker()
	eventsOut := captureMetadataEvents(t, func() {
		// Authority mapping arrives BEFORE thread row sets w.kinds["777"].
		w.handleTable(&table.LSTable{
			LSUpdateThreadAuthorityAndMappingWithOTIDFromJID: []*table.LSUpdateThreadAuthorityAndMappingWithOTIDFromJID{
				{ThreadKey: 777, ThreadJID: 42},
			},
		})
		// Later DB-95 thread row arrives with WhatsApp kind & snippet.
		w.handleTable(&table.LSTable{
			LSDeleteThenInsertContact: []*table.LSDeleteThenInsertContact{{Id: 42, Name: "An"}},
			LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{
				{ThreadKey: 777, ThreadType: table.ENCRYPTED_OVER_WA_ONE_TO_ONE, Snippet: "Xin chào E2EE", LastActivityTimestampMs: 9000},
			},
		})
	})
	thread := metadataEvent(t, eventsOut, "thread", "thread_id", "42")
	if thread["title"] != "An" || thread["snippet"] != "Xin chào E2EE" || thread["timestamp"] != float64(9000) {
		t.Fatalf("buffered hybrid mapping lost title/snippet/ts: %v", thread)
	}
	for _, ev := range eventsOut {
		if ev["event"] == "thread" && ev["thread_id"] == "777" {
			t.Fatal("leaked raw LS source key as thread event")
		}
	}
	targets := w.archiveTargets("")
	if len(targets) != 1 || targets[0].id != "42" {
		t.Fatalf("buffered mapping did not enable archive target: %+v", targets)
	}
}

func TestClaimMetadataLookupsHonorsRefreshForThreadsAndSkipsWhatsApp(t *testing.T) {
	w := metadataWorker()
	w.kinds["100"] = table.ONE_TO_ONE
	w.kinds["200"] = table.ENCRYPTED_OVER_WA_ONE_TO_ONE
	w.fetchedThreads = map[int64]bool{100: true}

	_, normal := w.claimMetadataLookups(nil, []int64{100, 200}, false)
	if len(normal) != 0 {
		t.Fatalf("normal sync should skip fetched plain and all E2EE threads: %v", normal)
	}
	_, forced := w.claimMetadataLookups(nil, []int64{100, 200}, true)
	if len(forced) != 1 || forced[0] != 100 {
		t.Fatalf("refresh should re-claim fetched plain thread 100 and skip E2EE 200: %v", forced)
	}
	_, dup := w.claimMetadataLookups(nil, []int64{100}, true)
	if len(dup) != 0 {
		t.Fatalf("in-flight thread 100 must be deduplicated: %v", dup)
	}
	w.releaseMetadataInFlight(nil, []int64{100}, false, true)
	w.mu.RLock()
	deferred := append([]int64(nil), w.deferredThreads...)
	w.mu.RUnlock()
	if len(deferred) != 1 || deferred[0] != 100 {
		t.Fatalf("disconnected lookup was not deferred for reconnect: %v", deferred)
	}
}

func TestFailedHistoryTargetsAreReleasedForRetryAndPriorityThreadMovesFirst(t *testing.T) {
	w := metadataWorker()
	w.kinds["42"] = table.ENCRYPTED_OVER_WA_ONE_TO_ONE
	w.kinds["43"] = table.ENCRYPTED_OVER_WA_ONE_TO_ONE
	w.metadata = map[string]threadMetadata{
		"42": {route: true, timestamp: 1000},
		"43": {route: true, timestamp: 2000},
	}
	w.historyPriorityID.Store("42")
	claimed := w.initialHistoryTargets("")
	if len(claimed) != 2 || claimed[0].id != "42" || claimed[1].id != "43" {
		t.Fatalf("expected priority thread 42 first, got %+v", claimed)
	}
	// Simulate failure on target 42 only.
	w.releaseHistoryTargets([]archiveTarget{claimed[0]})
	retry := w.initialHistoryTargets("")
	if len(retry) != 1 || retry[0].id != "42" {
		t.Fatalf("failed target 42 was permanently stranded: %+v", retry)
	}
}

func TestPlainHistoryBusyIndependentFromE2EEHistoryBusy(t *testing.T) {
	w := metadataWorker()
	w.historyBusy.Store(true)
	if !w.plainHistoryBusy.CompareAndSwap(false, true) {
		t.Fatal("E2EE historyBusy blocked plainHistoryBusy")
	}
	w.plainHistoryBusy.Store(false)
	if !w.historyBusy.Load() {
		t.Fatal("clearing plainHistoryBusy altered E2EE historyBusy")
	}
}

func TestPlainHistorySameTimestampForwardAndCutoverAndIsolation(t *testing.T) {
	// 1. Backward same-ms peer kept, anchor skipped.
	w := metadataWorker()
	w.kinds["42"] = table.GROUP_THREAD
	w.metadata = make(map[string]threadMetadata)
	p := newPlainHistoryPage(command{ThreadID: "42", RequestID: "back", Before: 2000, ReferenceID: "m2"})
	w.plainHistory = p
	if w.tagPlainHistory(map[string]any{"event": "message", "thread_id": "42", "id": "m2", "timestamp": int64(2000)}) {
		t.Fatal("should skip anchor ReferenceID")
	}
	if !w.tagPlainHistory(map[string]any{"event": "message", "thread_id": "42", "id": "m1", "timestamp": int64(2000)}) {
		t.Fatal("dropped same-ms peer on backward scroll")
	}
	if len(p.messages) != 1 || p.messages[0]["id"] != "m1" || p.minimum != 2000 {
		t.Fatalf("unexpected backward same-ms result: %+v", p.messages)
	}

	// 2. Forward (Newer) keeps same-ms peer and checks MaxTimestampMs / MaxMessageId.
	pf := newPlainHistoryPage(command{ThreadID: "42", RequestID: "fwd", Before: 2000, ReferenceID: "m1", Newer: true})
	w.plainHistory = pf
	if !w.tagPlainHistory(map[string]any{"event": "message", "thread_id": "42", "id": "m2", "timestamp": int64(2000)}) {
		t.Fatal("dropped same-ms peer on forward scroll")
	}
	// Unrelated range must not complete.
	w.completePlainHistory(&table.LSTable{LSUpdateExistingMessageRange: []*table.LSUpdateExistingMessageRange{{ThreadKey: 42, TimestampMS: 1999, UnknownBool2: false, UnknownBool3: false}}})
	select {
	case <-pf.done:
		t.Fatal("unrelated forward range completed page")
	default:
	}
	// Matching MaxTimestampMs / rangeMax completes forward page.
	w.completePlainHistory(&table.LSTable{LSInsertNewMessageRange: []*table.LSInsertNewMessageRange{{ThreadKey: 42, MinTimestampMs: 2000, MaxTimestampMs: 2000, MaxMessageId: "m2", HasMoreAfter: false}}})
	select {
	case <-pf.done:
	default:
		t.Fatal("forward range did not complete")
	}
	if pf.hasMore {
		t.Fatal("forward end left hasMore=true")
	}

	// 3. Metadata CreateThreadTask with allowPlainHistory=false must not contaminate active plainHistory.
	pIso := newPlainHistoryPage(command{ThreadID: "42", RequestID: "iso", Before: 2000, ReferenceID: "m2"})
	w.plainHistory = pIso
	captureMetadataEvents(t, func() {
		w.handleTableInternal(&table.LSTable{
			LSUpsertMessage:         []*table.LSUpsertMessage{{ThreadKey: 42, MessageId: "meta-old", SenderId: 7, Text: "meta", TimestampMs: 1500}},
			LSInsertNewMessageRange: []*table.LSInsertNewMessageRange{{ThreadKey: 42, MinTimestampMs: 1500, HasMoreBefore: false}},
		}, true, false)
	})
	if len(pIso.messages) != 0 {
		t.Fatalf("metadata response contaminated active plainHistory: %+v", pIso.messages)
	}
	select {
	case <-pIso.done:
		t.Fatal("metadata response prematurely completed active plainHistory")
	default:
	}

	// 4. Cutover link and cursor parsing + thread_id rewriting.
	captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{
			LSCreateOpenToE2EEThreadLink: []*table.LSCreateOpenToE2EEThreadLink{
				{OpenThreadID: 555, ArmadilloThreadID: 777, ShowOpenMessageHistory: true},
			},
			LSDeleteThenInsertThread:   []*table.LSDeleteThenInsertThread{{ThreadKey: 777, ThreadType: table.ENCRYPTED_OVER_WA_ONE_TO_ONE}},
			LSVerifyHybridThreadExists: []*table.LSVerifyHybridThreadExists{{ThreadKey: 777, ThreadJID: 42, ThreadType: table.ENCRYPTED_OVER_WA_ONE_TO_ONE}},
		})
	})
	if got := w.getCutoverOpenThread("42"); got != 555 {
		t.Fatalf("cutover open thread missing: got %d", got)
	}
	openID, sub, ok := parseOpenCutoverCursor("open:555")
	if !ok || openID != 555 || sub {
		t.Fatalf("bad initial cutover cursor parse: %d %v %v", openID, sub, ok)
	}
	openID, sub, ok = parseOpenCutoverCursor("open:555:fb")
	if !ok || openID != 555 || !sub {
		t.Fatalf("bad subsequent cutover cursor parse: %d %v %v", openID, sub, ok)
	}
	pc := newPlainHistoryPage(command{ThreadID: "42", RequestID: "cut", Before: 2000})
	pc.sourceThreadID = "555"
	pc.targetThreadID = "42"
	w.plainHistory = pc
	ev := map[string]any{"event": "message", "thread_id": "555", "id": "pre-e2ee", "timestamp": int64(1000)}
	if !w.tagPlainHistory(ev) || ev["thread_id"] != "42" {
		t.Fatalf("cutover message did not rewrite thread_id to E2EE target: %v", ev)
	}
}

func TestApplyHistoryEpochsSkipsSaveWhenNoEdgesAndKeyedAckNeverDrops(t *testing.T) {
	w := newWorker()
	defer w.close()
	dev := &securehistory.Device{ID: "dev-1", BackupID: "bk-1"}
	w.history = &historyState{AccountID: "1", Device: dev}
	// With client == nil, any attempt to call saveHistory would return an error.
	got, err := w.applyHistoryEpochs(context.Background(), "1", nil)
	if err != nil || got != dev {
		t.Fatalf("nil epochs unnecessarily tried to save: %v %v", got, err)
	}
	got, err = w.applyHistoryEpochs(context.Background(), "1", &securehistory.EpochDerivationSet{})
	if err != nil || got != dev {
		t.Fatalf("empty epochs unnecessarily tried to save: %v %v", got, err)
	}

	// Fill legacy channel past capacity with stale acks, then verify keyed waiter still receives its ack.
	for i := 0; i < 16; i++ {
		w.deliverHistoryAck(command{Cmd: "session_saved", RequestID: "stale", Success: false})
	}
	waiter := make(chan bool, 1)
	w.historyAckMu.Lock()
	w.historyWaiters["history-99"] = waiter
	w.historyAckMu.Unlock()
	w.deliverHistoryAck(command{Cmd: "session_saved", RequestID: "history-99", Success: true})
	select {
	case ok := <-waiter:
		if !ok {
			t.Fatal("keyed waiter got false")
		}
	default:
		t.Fatal("keyed waiter ack was dropped by stale backlog")
	}
}

func TestPlainEditsUnsendsBlobDedupReactionV2AndCommunityMembers(t *testing.T) {
	w := metadataWorker()
	eventsOut := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{
			LSInsertCommunityMember: []*table.LSInsertCommunityMember{
				{ContactID: 77, Name: "Minh", ProfilePictureURL: "https://example.test/minh.jpg"},
			},
			LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{
				{ThreadKey: 99, ThreadType: table.GROUP_THREAD, ThreadName: "Team"},
			},
			LSInsertBlobAttachment: []*table.LSInsertBlobAttachment{
				{MessageId: "m-photo", AttachmentFbid: "dup-fbid", AttachmentType: table.AttachmentTypeImage, PlayableUrl: "https://example.test/1.jpg"},
				{MessageId: "m-photo", AttachmentFbid: "dup-fbid", AttachmentType: table.AttachmentTypeImage, PlayableUrl: "https://example.test/1.jpg"},
			},
			LSInsertMessage: []*table.LSInsertMessage{
				{ThreadKey: 99, SenderId: 77, MessageId: "m-photo", TimestampMs: 1000},
				{ThreadKey: 99, SenderId: 77, MessageId: "m-edit", Text: "Before", TimestampMs: 1100},
				{ThreadKey: 99, SenderId: 77, MessageId: "m-del", Text: "ToDelete", TimestampMs: 1200},
			},
			LSDeleteThenInsertMessage: []*table.LSDeleteThenInsertMessage{
				{ThreadKey: 99, SenderId: 77, MessageId: "m-unsent", IsUnsent: true, TimestampMs: 1300},
			},
			LSUpdateOrInsertReactionV2: []*table.LSUpdateOrInsertReactionV2{
				{ThreadKey: 99, MessageID: "m-photo", ReactionFBID: 999999, ReactionLiteral: "🔥", Count: 2, ViewerIsReactor: false},
				{ThreadKey: 99, MessageID: "m-photo", ReactionFBID: 888888, ReactionLiteral: "👍", Count: 1, ViewerIsReactor: true},
			},
			LSDeleteThenInsertReactionsV2Detail: []*table.LSDeleteThenInsertReactionsV2Detail{
				{ThreadID: 99, MessageID: "m-photo", ReactorID: 77, ReactionFBID: 999999, FullName: "Minh"},
			},
		})
		w.handleTable(&table.LSTable{
			LSEditMessage:   []*table.LSEditMessage{{MessageID: "m-edit", Text: "After"}},
			LSDeleteMessage: []*table.LSDeleteMessage{{ThreadKey: 99, MessageId: "m-del"}},
		})
	})

	contact := metadataEvent(t, eventsOut, "contact", "user_id", "77")
	if contact["name"] != "Minh" || contact["avatar_url"] != "https://example.test/minh.jpg" {
		t.Fatalf("community member name/avatar lost: %v", contact)
	}
	photo := metadataEvent(t, eventsOut, "message", "id", "m-photo")
	atts, _ := photo["attachments"].([]any)
	if len(atts) != 1 {
		t.Fatalf("duplicate LSInsertBlobAttachment was not deduplicated: %d", len(atts))
	}
	unsent := metadataEvent(t, eventsOut, "message", "id", "m-unsent")
	if unsent["text"] != "[Tin nhắn đã được thu hồi]" {
		t.Fatalf("unsent message wrong text: %v", unsent)
	}
	edited := metadataEvent(t, eventsOut, "message", "id", "m-edit")
	if edited["text"] != "After" || edited["timestamp"] != float64(1100) || edited["sender_id"] != "77" {
		t.Fatalf("LSEditMessage did not preserve origin: %v", edited)
	}
	deleted := metadataEvent(t, eventsOut, "message", "id", "m-del")
	if deleted["text"] != "[Tin nhắn đã được thu hồi]" || deleted["timestamp"] != float64(1200) {
		t.Fatalf("LSDeleteMessage did not preserve origin: %v", deleted)
	}
	for _, ev := range eventsOut {
		if ev["event"] == "reaction" && (ev["sender_id"] == "999999" || ev["sender_id"] == "888888") {
			t.Fatalf("ReactionV2 emitted ReactionFBID as sender_id: %v", ev)
		}
	}
	viewerReact := metadataEvent(t, eventsOut, "reaction", "sender_id", "1")
	if viewerReact["emoji"] != "👍" {
		t.Fatalf("missing viewer ReactionV2: %v", viewerReact)
	}
	detailReact := metadataEvent(t, eventsOut, "reaction", "sender_id", "77")
	if detailReact["emoji"] != "🔥" {
		t.Fatalf("missing detail ReactionV2: %v", detailReact)
	}
}

func TestE2EEEditRevokeMetadataSyncThumbFallbackAndArchiveReactions(t *testing.T) {
	w := metadataWorker()
	// Create a valid tiny JPEG thumbnail.
	var thumbBuf bytes.Buffer
	img := image.NewRGBA(image.Rect(0, 0, 16, 16))
	img.Set(0, 0, color.RGBA{R: 255, A: 255})
	if err := jpeg.Encode(&thumbBuf, img, nil); err != nil {
		t.Fatal(err)
	}
	imgTransport, err := proto.Marshal(&waMediaTransport.ImageTransport{
		Integral: &waMediaTransport.ImageTransport_Integral{
			Transport: &waMediaTransport.WAMediaTransport{
				Ancillary: &waMediaTransport.WAMediaTransport_Ancillary{
					Mimetype: proto.String("image/jpeg"),
					ObjectID: proto.String("obj-1"),
					Thumbnail: &waMediaTransport.WAMediaTransport_Ancillary_Thumbnail{
						JPEGThumbnail: thumbBuf.Bytes(),
					},
				},
			},
		},
	})
	if err != nil {
		t.Fatal(err)
	}

	chat := waTypes.JID{User: "42", Server: waTypes.MessengerServer}
	sender := waTypes.JID{User: "42", Server: waTypes.MessengerServer}

	eventsOut := captureMetadataEvents(t, func() {
		// Original text message.
		w.emitE2EEMessage(&events.FBMessage{
			Info:    waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: chat, Sender: sender}, ID: "orig-1", Timestamp: time.UnixMilli(5000)},
			Message: makeTextMessage("Original"),
		}, false)
		// Edit targeting orig-1 should update orig-1 with original timestamp 5000.
		w.emitE2EEMessage(&events.FBMessage{
			Info: waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: chat, Sender: sender}, ID: "edit-stanza", Timestamp: time.UnixMilli(6000)},
			Message: &waConsumerApplication.ConsumerApplication{
				Payload: &waConsumerApplication.ConsumerApplication_Payload{
					Payload: &waConsumerApplication.ConsumerApplication_Payload_Content{
						Content: &waConsumerApplication.ConsumerApplication_Content{
							Content: &waConsumerApplication.ConsumerApplication_Content_EditMessage{
								EditMessage: &waConsumerApplication.ConsumerApplication_EditMessage{
									Key:     &waCommon.MessageKey{ID: proto.String("orig-1")},
									Message: &waCommon.MessageText{Text: proto.String("Edited")},
								},
							},
						},
					},
				},
			},
		}, false)
		// Revoke targeting orig-1.
		w.emitE2EEMessage(&events.FBMessage{
			Info: waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: chat, Sender: sender}, ID: "revoke-stanza", Timestamp: time.UnixMilli(7000)},
			Message: &waConsumerApplication.ConsumerApplication{
				Payload: &waConsumerApplication.ConsumerApplication_Payload{
					Payload: &waConsumerApplication.ConsumerApplication_Payload_ApplicationData{
						ApplicationData: &waConsumerApplication.ConsumerApplication_ApplicationData{
							ApplicationContent: &waConsumerApplication.ConsumerApplication_ApplicationData_Revoke{
								Revoke: &waConsumerApplication.ConsumerApplication_RevokeMessage{
									Key: &waCommon.MessageKey{ID: proto.String("orig-1")},
								},
							},
						},
					},
				},
			},
		}, false)
		// Armadillo MetadataSync control message should be skipped.
		w.emitE2EEMessage(&events.FBMessage{
			Info: waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: chat, Sender: sender}, ID: "meta-sync", Timestamp: time.UnixMilli(8000)},
			Message: &waArmadilloApplication.Armadillo{
				Payload: &waArmadilloApplication.Armadillo_Payload{
					Payload: &waArmadilloApplication.Armadillo_Payload_ApplicationData{
						ApplicationData: &waArmadilloApplication.Armadillo_ApplicationData{
							ApplicationData: &waArmadilloApplication.Armadillo_ApplicationData_MetadataSync{
								MetadataSync: &waArmadilloApplication.Armadillo_ApplicationData_MetadataSyncNotification{},
							},
						},
					},
				},
			},
		}, false)
		// Image message with embedded thumbnail (no preview_url duplication).
		w.emitE2EEMessage(&events.FBMessage{
			Info: waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: chat, Sender: sender}, ID: "img-1", Timestamp: time.UnixMilli(4000)},
			Message: &waConsumerApplication.ConsumerApplication{
				Payload: &waConsumerApplication.ConsumerApplication_Payload{
					Payload: &waConsumerApplication.ConsumerApplication_Payload_Content{
						Content: &waConsumerApplication.ConsumerApplication_Content{
							Content: &waConsumerApplication.ConsumerApplication_Content_ImageMessage{
								ImageMessage: &waConsumerApplication.ConsumerApplication_ImageMessage{
									Image: &waCommon.SubProtocol{Payload: imgTransport, Version: proto.Int32(1)},
								},
							},
						},
					},
				},
			},
		}, true)
	})

	for _, ev := range eventsOut {
		if ev["event"] == "message" && (ev["id"] == "edit-stanza" || ev["id"] == "revoke-stanza" || ev["id"] == "meta-sync") {
			t.Fatalf("unexpected raw control/duplicate event emitted: %v", ev)
		}
	}
	// Historical older image message on already-routed thread must not emit extra thread event.
	threadCount := 0
	for _, ev := range eventsOut {
		if ev["event"] == "thread" && ev["thread_id"] == "42" {
			threadCount++
		}
	}
	if threadCount != 3 { // 3 live emissions (orig-1, edit, revoke), 0 for historical img-1
		t.Fatalf("expected 3 thread events (none for historical older msg), got %d", threadCount)
	}
	imgEv := metadataEvent(t, eventsOut, "message", "id", "img-1")
	atts, ok := imgEv["attachments"].([]any)
	if !ok || len(atts) != 1 {
		t.Fatalf("embedded thumbnail fallback failed: %v", imgEv)
	}
	att := atts[0].(map[string]any)
	if !strings.HasPrefix(att["url"].(string), "data:image/jpeg;base64,") {
		t.Fatalf("bad inline data url: %v", att)
	}
	if _, dup := att["preview_url"]; dup {
		t.Fatalf("inline base64 was duplicated into preview_url: %v", att)
	}

	// Verify downscaleImageToJPEG shrinks a 1600x1200 PNG to <= 1024px JPEG.
	big := image.NewRGBA(image.Rect(0, 0, 1600, 1200))
	for y := 0; y < 1200; y += 8 {
		for x := 0; x < 1600; x += 8 {
			big.Set(x, y, color.RGBA{R: uint8(x % 255), G: uint8(y % 255), B: 120, A: 255})
		}
	}
	var pngBuf bytes.Buffer
	if err := png.Encode(&pngBuf, big); err != nil {
		t.Fatal(err)
	}
	resized := downscaleImageToJPEG(pngBuf.Bytes(), 200*1024)
	if len(resized) == 0 || len(resized) > 200*1024 {
		t.Fatalf("downscale failed: len=%d", len(resized))
	}
	cfg, _, err := image.DecodeConfig(bytes.NewReader(resized))
	if err != nil || cfg.Width > 1024 || cfg.Height > 1024 {
		t.Fatalf("unexpected resized dimensions: %dx%d err=%v", cfg.Width, cfg.Height, err)
	}

	// Verify archive media paths context helper & archived reactions extraction.
	ctx := withArchiveMediaPaths(context.Background(), []securehistory.ArchiveAttachment{{ObjectID: "obj-1", URL: "/v/fresh-path"}})
	if archiveMediaPaths(ctx)["obj-1"] != "/v/fresh-path" {
		t.Fatal("archive media paths lost")
	}

	marshalApp := func(c *waConsumerApplication.ConsumerApplication) []byte {
		sub := &waMsgApplication.MessageApplication_SubProtocolPayload_ConsumerMessage{}
		if err := sub.Set(c); err != nil {
			t.Fatal(err)
		}
		app := &waMsgApplication.MessageApplication{Payload: &waMsgApplication.MessageApplication_Payload{Content: &waMsgApplication.MessageApplication_Payload_SubProtocol{SubProtocol: &waMsgApplication.MessageApplication_SubProtocolPayload{SubProtocol: sub}}}}
		raw, err := proto.Marshal(app)
		if err != nil {
			t.Fatal(err)
		}
		return raw
	}
	reactMsg := func(emoji string) []byte {
		return marshalApp(&waConsumerApplication.ConsumerApplication{
			Payload: &waConsumerApplication.ConsumerApplication_Payload{
				Payload: &waConsumerApplication.ConsumerApplication_Payload_Content{
					Content: &waConsumerApplication.ConsumerApplication_Content{
						Content: &waConsumerApplication.ConsumerApplication_Content_ReactionMessage{
							ReactionMessage: &waConsumerApplication.ConsumerApplication_ReactionMessage{
								Key:  &waCommon.MessageKey{ID: proto.String("parent-1")},
								Text: proto.String(emoji),
							},
						},
					},
				},
			},
		})
	}
	archived := &securehistory.DecryptedMessage{
		ID: "parent-1",
		Message: &securehistory.DecryptedProtobuf{
			TimestampMS: 1000,
			Message: &waArmadilloBackupMessage.BackupMessage{
				Metadata: &waArmadilloBackupCommon.Metadata{MessageID: proto.String("parent-1"), SenderID: proto.String("42")},
				Payload:  &waArmadilloBackupMessage.BackupMessage_EncryptedTransportMessage{EncryptedTransportMessage: marshalApp(makeTextMessage("hello"))},
			},
		},
		Supplementals: map[string]*securehistory.DecryptedProtobuf{
			"r1": {
				TimestampMS: 1010,
				Message: &waArmadilloBackupMessage.BackupMessage{
					Metadata: &waArmadilloBackupCommon.Metadata{MessageID: proto.String("rx-1"), SenderID: proto.String("42"), TimestampMS: proto.Int64(1010)},
					Payload:  &waArmadilloBackupMessage.BackupMessage_EncryptedTransportMessage{EncryptedTransportMessage: reactMsg("❤️")},
				},
			},
			"r2": {
				TimestampMS: 1020,
				Message: &waArmadilloBackupMessage.BackupMessage{
					Metadata: &waArmadilloBackupCommon.Metadata{MessageID: proto.String("rx-2"), SenderID: proto.String("99"), TimestampMS: proto.Int64(1020)},
					Payload:  &waArmadilloBackupMessage.BackupMessage_EncryptedTransportMessage{EncryptedTransportMessage: reactMsg("😂")},
				},
			},
			"r3": {
				TimestampMS: 1030,
				Message: &waArmadilloBackupMessage.BackupMessage{
					Metadata: &waArmadilloBackupCommon.Metadata{MessageID: proto.String("rx-3"), SenderID: proto.String("99"), TimestampMS: proto.Int64(1030)},
					Payload:  &waArmadilloBackupMessage.BackupMessage_EncryptedTransportMessage{EncryptedTransportMessage: reactMsg("")},
				},
			},
		},
	}
	decoded, reactions, err := decodeArchiveMessageWithReactions(archived, "42", table.ENCRYPTED_OVER_WA_ONE_TO_ONE, 1)
	if err != nil || decoded == nil {
		t.Fatalf("decode failed: %v", err)
	}
	if len(reactions) != 1 || reactions[0].senderID != "42" || reactions[0].emoji != "❤️" {
		t.Fatalf("expected only surviving ❤️ reaction from 42, got %+v", reactions)
	}
}

func TestOwnRevokeTargetsExactChat(t *testing.T) {
	for _, server := range []string{waTypes.MessengerServer, waTypes.GroupServer} {
		chat := waTypes.NewJID("200", server)
		key := ownRevoke(chat, "101", "900000000000003").GetPayload().GetApplicationData().GetRevoke().GetKey()
		if !key.GetFromMe() || key.GetID() != "900000000000003" || key.GetRemoteJID() != chat.String() || (key.GetParticipant() != "") != (server == waTypes.GroupServer) {
			t.Fatal(key)
		}
	}
}

func TestStreamReplacementPreservesOtherChannelAndDoesNotLoop(t *testing.T) {
	w := newWorker()
	defer w.close()
	w.dgwConnected.Store(true)
	w.e2eeConnected.Store(true)
	out := captureMetadataEvents(t, func() {
		w.handleE2EEEvent(&events.StreamReplaced{})
		w.handleE2EEEvent(&events.StreamReplaced{})
		w.handleE2EEEvent(&events.Disconnected{})
	})
	if w.e2eeConnected.Load() || !w.needsLocalDevice.Load() || w.e2eeReconnectTries.Load() != 1 || len(out) != 3 {
		t.Fatalf("bad collision handling: %v", out)
	}
	for _, ev := range out {
		if ev["event"] != "status" {
			t.Fatal(ev)
		}
	}
	w.dgwConnected.Store(false)
	w.e2eeConnected.Store(true)
	out = captureMetadataEvents(t, func() { w.channelInterrupted("web") })
	if len(out) != 1 || out[0]["event"] != "status" || out[0]["encrypted_ready"] != true || out[0]["web_ready"] != false {
		t.Fatal(out)
	}
	peer := waTypes.NewJID("42", waTypes.MessengerServer)
	out = captureMetadataEvents(t, func() {
		w.handleE2EEEvent(&events.FBMessage{
			Info:    waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: peer, Sender: peer}, ID: "live", Timestamp: time.Now()},
			Message: makeTextMessage("Vừa đến"),
		})
	})
	msg := metadataEvent(t, out, "message", "id", "live")
	if msg["text"] != "Vừa đến" || msg["historical"] == true || msg["own"] == true {
		t.Fatal(msg)
	}
}

func TestE2EEDisconnectEventsNotifyOfflineAndSQLiteWALDSNWorksWithSpecialChars(t *testing.T) {
	w := newWorker()
	defer w.close()
	w.cancel() // Keep reconnect timers/goroutines from actually dialing in this unit test.
	eventsOut := captureMetadataEvents(t, func() {
		w.handleE2EEEvent(&events.CATRefreshError{Error: errors.New("expired")})
		w.handleE2EEEvent(&events.LoggedOut{Reason: events.ConnectFailureLoggedOut})
		w.handleE2EEEvent(&events.ConnectFailure{Reason: events.ConnectFailureNotFound})
	})
	offlineCount := 0
	for _, ev := range eventsOut {
		if ev["event"] == "offline" {
			offlineCount++
		}
	}
	if offlineCount != 3 {
		t.Fatalf("expected 3 offline events for CATRefreshError/LoggedOut/ConnectFailure, got %d: %v", offlineCount, eventsOut)
	}

	specialDir := filepath.Join(t.TempDir(), "user #1 %test")
	if err := os.MkdirAll(specialDir, 0700); err != nil {
		t.Fatal(err)
	}
	dsn := sqliteKeysDSN(specialDir)
	if !strings.Contains(dsn, "%23") || !strings.Contains(dsn, "%25") || !strings.Contains(dsn, "_journal_mode=WAL") {
		t.Fatalf("DSN missing escaping or WAL: %s", dsn)
	}
	store, err := sqlstore.New(context.Background(), "sqlite3", dsn, waLog.Noop)
	if err != nil {
		t.Fatalf("sqlstore failed on special-char WAL DSN %s: %v", dsn, err)
	}
	_ = store.Close()
}

func TestBrowserPageAllowedWebFacebookAndMultiTabFallback(t *testing.T) {
	for _, okURL := range []string{
		"https://web.facebook.com/",
		"https://web.facebook.com/messages/t/123",
		"https://www.messenger.com/t/123",
		"https://messenger.com/",
	} {
		if !browserPageAllowed(okURL) {
			t.Fatalf("rejected valid Messenger/Facebook URL: %s", okURL)
		}
	}
	for _, badURL := range []string{
		"https://web.facebook.com/login/",
		"https://www.messenger.com/login.php",
		"https://messenger.com.evil.example/",
	} {
		if browserPageAllowed(badURL) {
			t.Fatalf("accepted disallowed URL: %s", badURL)
		}
	}

	// Tab 1 has incomplete cookies; tab 2 has valid cookies -> collectFacebookSession must scan tab 2.
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		conn, err := websocket.Accept(w, r, nil)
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
				res = map[string]any{"targetInfos": []map[string]any{
					{"type": "page", "url": "https://web.facebook.com/", "targetId": "tab1"},
					{"type": "page", "url": "https://www.messenger.com/t/1", "targetId": "tab2"},
				}}
			case "Target.attachToTarget":
				res = map[string]string{"sessionId": "sess-" + req.Params["targetId"].(string)}
			case "Network.getCookies":
				if req.SessionID == "sess-tab1" {
					res = map[string]any{"cookies": []browserCookie{{Name: "datr", Value: "only-datr", Domain: ".facebook.com"}}}
				} else {
					res = map[string]any{"cookies": []browserCookie{
						{Name: "c_user", Value: "456", Domain: ".facebook.com"},
						{Name: "xs", Value: "tok", Domain: ".facebook.com"},
						{Name: "datr", Value: "dev", Domain: ".facebook.com"},
					}}
				}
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
	c, err := collectFacebookSession(ctx, &devTools{conn: conn})
	if err != nil || c.GetUserID() != 456 {
		t.Fatalf("multi-tab cookie fallback failed: c=%v err=%v", c, err)
	}
}

func TestTableLoopSerializesConcurrentTablesAndEmitClonesAndBounds(t *testing.T) {
	w := newWorker()
	w.startTableLoop()
	defer w.close()

	captureMetadataEvents(t, func() {
		var wg sync.WaitGroup
		for g := 0; g < 4; g++ {
			wg.Add(1)
			go func(base int64) {
				defer wg.Done()
				for i := int64(1); i <= 10; i++ {
					id := base*100 + i
					w.enqueueTable(&table.LSTable{
						LSDeleteThenInsertContact: []*table.LSDeleteThenInsertContact{{Id: id, Name: "User"}},
						LSDeleteThenInsertThread:  []*table.LSDeleteThenInsertThread{{ThreadKey: id, ThreadType: table.ONE_TO_ONE, LastActivityTimestampMs: id}},
					}, true, false, false)
				}
			}(int64(g + 1))
		}
		wg.Wait()
		w.syncTable(context.Background(), &table.LSTable{}, true, false, false)
	})

	// emit must not mutate caller map and must bound oversized text & session frames.
	orig := map[string]any{"event": "message", "id": "big-txt", "thread_id": "1", "text": strings.Repeat("ă", 1_000_000)}
	out := captureMetadataEvents(t, func() {
		emit(orig)
		emit(map[string]any{"event": "session", "session": strings.Repeat("x", 2_000_000)})
	})
	if _, mutated := orig["platform"]; mutated {
		t.Fatal("emit mutated caller map")
	}
	if len(out) != 2 {
		t.Fatalf("expected 2 bounded events, got %d", len(out))
	}
	b0, _ := json.Marshal(out[0])
	if len(b0) > hardMaxEmitBytes {
		t.Fatalf("oversized text message exceeded host limit: %d", len(b0))
	}
	if out[1]["event"] != "status" {
		t.Fatalf("oversized session should fall back to status instead of crashing pipe: %v", out[1])
	}
}

func TestCutoverOneToOneSameIDAndGroupSuppressGhostThreadsAndPreserveE2EE(t *testing.T) {
	// 1. 1:1 DM cutover where OpenThreadID == ThreadJID == 42 (ArmadilloThreadID == 777).
	w := metadataWorker()
	captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{
			LSDeleteThenInsertContact: []*table.LSDeleteThenInsertContact{{Id: 42, Name: "An", ProfilePictureUrl: "https://example.test/an.jpg"}},
			LSCreateOpenToE2EEThreadLink: []*table.LSCreateOpenToE2EEThreadLink{
				{OpenThreadID: 42, ArmadilloThreadID: 777, ShowOpenMessageHistory: true},
			},
			LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{
				{ThreadKey: 777, ThreadType: table.ENCRYPTED_OVER_WA_ONE_TO_ONE, Snippet: "Tin mã hóa mới nhất", LastActivityTimestampMs: 9000},
			},
			LSVerifyHybridThreadExists: []*table.LSVerifyHybridThreadExists{
				{ThreadKey: 777, ThreadJID: 42, ThreadType: table.ENCRYPTED_OVER_WA_ONE_TO_ONE, LastActivityTimestampMS: 9000},
			},
		})
	})
	if w.kinds["42"] != table.ENCRYPTED_OVER_WA_ONE_TO_ONE {
		t.Fatalf("expected E2EE 1:1 kind for 42, got %v", w.kinds["42"])
	}
	if got := w.getCutoverOpenThread("42"); got != 42 {
		t.Fatalf("expected cutover open thread 42, got %d", got)
	}

	// Normal sync packets for open thread 42 must never downgrade w.kinds["42"] or leak LS placeholders.
	normalEvents := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{
			LSVerifyThreadExists:     []*table.LSVerifyThreadExists{{ThreadKey: 42, ThreadType: table.ONE_TO_ONE}},
			LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{{ThreadKey: 42, ThreadType: table.ONE_TO_ONE, Snippet: "Old open snippet", LastActivityTimestampMs: 4000}},
			LSUpdateOrInsertThread:   []*table.LSUpdateOrInsertThread{{ThreadKey: 42, ThreadType: table.ONE_TO_ONE, Snippet: "Older open snippet", LastActivityTimestampMs: 3000}},
			LSInsertMessage:          []*table.LSInsertMessage{{ThreadKey: 42, MessageId: "ls-placeholder", SenderId: 42, Text: "placeholder", TimestampMs: 9100}},
		})
	})
	if w.kinds["42"] != table.ENCRYPTED_OVER_WA_ONE_TO_ONE {
		t.Fatalf("normal open thread rows downgraded E2EE 1:1 thread 42 to %v", w.kinds["42"])
	}
	for _, ev := range normalEvents {
		if ev["event"] == "message" && ev["id"] == "ls-placeholder" {
			t.Fatalf("leaked plain LS placeholder for E2EE thread: %v", ev)
		}
		if ev["event"] == "thread" && ev["thread_id"] == "42" && ev["snippet"] == "Old open snippet" {
			t.Fatalf("open thread row clobbered E2EE snippet: %v", ev)
		}
	}

	// Active 1:1 cutover pagination (CreateThreadTask response with OpenThreadID == ThreadJID == 42).
	p1 := newPlainHistoryPage(command{ThreadID: "42", RequestID: "cut-1to1", Before: 5000, ReferenceID: "anchor-5000"})
	p1.sourceThreadID = "42"
	p1.targetThreadID = "42"
	p1.outCursor = "open:42:fb"
	w.plainHistory = p1
	cut1Events := captureMetadataEvents(t, func() {
		w.handleTableInternal(&table.LSTable{
			LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{
				{ThreadKey: 42, ThreadType: table.ONE_TO_ONE, Snippet: "Legacy", LastActivityTimestampMs: 4500},
			},
			LSUpsertMessage: []*table.LSUpsertMessage{
				{ThreadKey: 42, MessageId: "pre-1", SenderId: 42, Text: "Trước khi mã hóa", TimestampMs: 4000},
				{ThreadKey: 42, MessageId: "anchor-5000", SenderId: 42, Text: "Anchor", TimestampMs: 5000},
				{ThreadKey: 42, MessageId: "post-cutover", SenderId: 42, Text: "After cutover", TimestampMs: 6000},
			},
			LSInsertNewMessageRange: []*table.LSInsertNewMessageRange{
				{ThreadKey: 42, MinTimestampMs: 4000, MaxTimestampMs: 5000, HasMoreBefore: false},
			},
		}, true, true)
	})
	if w.kinds["42"] != table.ENCRYPTED_OVER_WA_ONE_TO_ONE {
		t.Fatalf("cutover CreateThreadTask downgraded 1:1 E2EE thread 42 to %v", w.kinds["42"])
	}
	for _, ev := range cut1Events {
		if ev["event"] == "thread" || ev["event"] == "message" {
			t.Fatalf("1:1 cutover leaked thread or live message event: %v", ev)
		}
	}
	if len(p1.messages) != 1 || p1.messages[0]["id"] != "pre-1" || p1.messages[0]["thread_id"] != "42" || p1.messages[0]["thread_type"] != table.ENCRYPTED_OVER_WA_ONE_TO_ONE || p1.messages[0]["title"] != "An" {
		t.Fatalf("1:1 cutover failed to capture pre-cutover message cleanly: %+v", p1.messages)
	}
	select {
	case <-p1.done:
	default:
		t.Fatal("1:1 cutover page did not complete")
	}
	// Non-history metadata sync (allowPlainHistory=false) during active cutover must still drop plain E2EE messages.
	metaDropEvents := captureMetadataEvents(t, func() {
		w.handleTableInternal(&table.LSTable{
			LSUpsertMessage: []*table.LSUpsertMessage{
				{ThreadKey: 42, MessageId: "meta-leak", SenderId: 42, Text: "should drop", TimestampMs: 3500},
			},
		}, true, false)
	})
	if len(metaDropEvents) != 0 || len(p1.messages) != 1 {
		t.Fatalf("allowPlainHistory=false leaked or contaminated 1:1 cutover: events=%v msgs=%v", metaDropEvents, p1.messages)
	}
	w.plainHistory = nil

	// 2. Group cutover where OpenThreadID (555) != ThreadJID (999): no ghost thread 555, messages & reactions target 999.
	captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{
			LSCreateOpenToE2EEThreadLink: []*table.LSCreateOpenToE2EEThreadLink{
				{OpenThreadID: 555, ArmadilloThreadID: 888, ShowOpenMessageHistory: true},
			},
			LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{
				{ThreadKey: 888, ThreadType: table.ENCRYPTED_OVER_WA_GROUP, ThreadName: "Nhóm mã hóa", LastActivityTimestampMs: 9500},
			},
			LSVerifyHybridThreadExists: []*table.LSVerifyHybridThreadExists{
				{ThreadKey: 888, ThreadJID: 999, ThreadType: table.ENCRYPTED_OVER_WA_GROUP, LastActivityTimestampMS: 9500},
			},
		})
	})
	pg := newPlainHistoryPage(command{ThreadID: "999", RequestID: "cut-grp", Before: 5000})
	pg.sourceThreadID = "555"
	pg.targetThreadID = "999"
	pg.outCursor = "open:555:fb"
	w.plainHistory = pg
	cutGrpEvents := captureMetadataEvents(t, func() {
		w.handleTableInternal(&table.LSTable{
			LSDeleteThenInsertContact:       []*table.LSDeleteThenInsertContact{{Id: 77, Name: "Minh"}},
			LSAddParticipantIdToGroupThread: []*table.LSAddParticipantIdToGroupThread{{ThreadKey: 555, ContactId: 77}},
			LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{
				{ThreadKey: 555, ThreadType: table.GROUP_THREAD, ThreadName: "Nhóm cũ", LastActivityTimestampMs: 4000},
			},
			LSUpsertMessage: []*table.LSUpsertMessage{
				{ThreadKey: 555, MessageId: "grp-pre-1", SenderId: 77, Text: "Tin nhóm cũ", TimestampMs: 3000},
				{ThreadKey: 555, MessageId: "grp-too-new", SenderId: 77, Text: "After", TimestampMs: 7000},
			},
			LSUpsertReaction: []*table.LSUpsertReaction{
				{ThreadKey: 555, MessageId: "grp-pre-1", ActorId: 77, Reaction: "❤️"},
			},
			LSInsertNewMessageRange: []*table.LSInsertNewMessageRange{
				{ThreadKey: 555, MinTimestampMs: 3000, MaxTimestampMs: 4000, HasMoreBefore: false},
			},
		}, true, true)
	})
	if _, leakedKind := w.kinds["555"]; leakedKind {
		t.Fatalf("group cutover inserted ghost open thread 555 into w.kinds: %v", w.kinds["555"])
	}
	var sawRewrittenReaction bool
	for _, ev := range cutGrpEvents {
		if ev["event"] == "thread" && ev["thread_id"] == "555" {
			t.Fatalf("group cutover emitted ghost open thread event: %v", ev)
		}
		if ev["event"] == "message" {
			t.Fatalf("group cutover leaked live message event: %v", ev)
		}
		if ev["event"] == "reaction" {
			if ev["thread_id"] != "999" {
				t.Fatalf("group cutover reaction targeted ghost thread %v instead of 999", ev["thread_id"])
			}
			sawRewrittenReaction = true
		}
	}
	if !sawRewrittenReaction {
		t.Fatal("expected pre-cutover reaction rewritten to thread 999")
	}
	if len(pg.messages) != 1 || pg.messages[0]["id"] != "grp-pre-1" || pg.messages[0]["thread_id"] != "999" || pg.messages[0]["title"] != "Nhóm mã hóa" || pg.messages[0]["sender"] != "Minh" {
		t.Fatalf("group cutover failed to capture/rewrite message: %+v", pg.messages)
	}
	w.plainHistory = nil
}

func TestFullReconnectClearsStaleClientsSchedulesRetryOnCooldownAndStopsOnClose(t *testing.T) {
	// 1. Transient LoadMessagesPage error clears stale w.client and schedules a delayed retry that executes after cooldown.
	w := newWorker()
	w.reconnectCooldown = 25 * time.Millisecond
	w.userID = 123
	w.sessionCookies = &cookies.Cookies{Platform: metaTypes.Facebook}
	w.client = newClient(&cookies.Cookies{Platform: metaTypes.Facebook})

	var calls int
	var mu sync.Mutex
	retried := make(chan struct{}, 1)
	w.loadMessagesPage = func(ctx context.Context, c *messagix.Client) (metaTypes.UserInfo, *table.LSTable, error) {
		if w.getClient() != nil {
			t.Error("stale w.client was not cleared before disconnecting/reloading")
		}
		mu.Lock()
		calls++
		n := calls
		mu.Unlock()
		if n == 2 {
			select {
			case retried <- struct{}{}:
			default:
			}
			// Return a fatal error on the second call so retries stop cleanly.
			return nil, nil, httpclient.ErrTokenInvalidated
		}
		return nil, nil, errors.New("temporary network error")
	}

	captureMetadataEvents(t, func() {
		w.fullReconnect()
		if w.getClient() != nil {
			t.Fatal("failed fullReconnect left stale w.client non-nil")
		}
		w.fullReconnectMu.Lock()
		hasTimer := w.fullReconnectTimer != nil
		w.fullReconnectMu.Unlock()
		if !hasTimer {
			t.Fatal("transient fullReconnect failure did not schedule delayed retry")
		}
		select {
		case <-retried:
		case <-time.After(2 * time.Second):
			t.Fatal("scheduled fullReconnect retry did not fire")
		}
		// Wait for the retry goroutine to finish emitting before restoring stdout.
		deadline := time.Now().Add(time.Second)
		for w.reconnecting.Load() && time.Now().Before(deadline) {
			time.Sleep(5 * time.Millisecond)
		}
	})
	w.fullReconnectMu.Lock()
	fatalHasTimer := w.fullReconnectTimer != nil
	w.fullReconnectMu.Unlock()
	if fatalHasTimer {
		t.Fatal("fatal ErrTokenInvalidated should not schedule another fullReconnect retry")
	}
	w.close()

	// 2. Cooldown schedules delayed retry instead of silently dropping, deduplicates duplicate calls, and w.close() cancels it cleanly.
	w2 := newWorker()
	w2.reconnectCooldown = 5 * time.Second
	w2.lastFullReconnect = time.Now()
	w2.userID = 123
	w2.sessionCookies = &cookies.Cookies{Platform: metaTypes.Facebook}
	w2.loadMessagesPage = func(ctx context.Context, c *messagix.Client) (metaTypes.UserInfo, *table.LSTable, error) {
		t.Error("should not dial while inside cooldown")
		return nil, nil, errors.New("unexpected")
	}
	w2.fullReconnect()
	w2.fullReconnect() // duplicate within cooldown must coalesce onto the pending timer
	w2.fullReconnectMu.Lock()
	cooldownTimer := w2.fullReconnectTimer != nil
	w2.fullReconnectMu.Unlock()
	if !cooldownTimer || w2.fullReconnectTries.Load() != 1 {
		t.Fatalf("cooldown did not schedule coalesced delayed retry: timer=%v tries=%d", cooldownTimer, w2.fullReconnectTries.Load())
	}
	w2.close()
	w2.fullReconnectMu.Lock()
	afterClose := w2.fullReconnectTimer != nil
	w2.fullReconnectMu.Unlock()
	if afterClose {
		t.Fatal("w.close() did not clear fullReconnectTimer")
	}
}

func TestInteractiveWaitingRefcountAndEmitStripsOversizedAvatars(t *testing.T) {
	// 1. Overlapping interactive E2EE fetch_older waiters keep interactiveWaiting > 0 until the last finishes.
	w := newWorker()
	defer w.close()
	w.historyBusy.Store(true)
	w.historyPending.Store(true)
	w.interactiveWaiting.Add(1)
	w.interactiveWaiting.Add(1)
	if rem := w.interactiveWaiting.Add(-1); rem != 1 {
		t.Fatalf("expected 1 remaining interactive waiter, got %d", rem)
	}
	w.finishHistory()
	if w.historyBusy.Load() || !w.historyPending.Load() {
		t.Fatalf("finishHistory restarted background backfill while another interactive waiter remained: busy=%v pending=%v", w.historyBusy.Load(), w.historyPending.Load())
	}
	if rem := w.interactiveWaiting.Add(-1); rem != 0 {
		t.Fatalf("expected 0 remaining interactive waiters, got %d", rem)
	}

	// 2. emit() strips oversized avatar_url/sender_avatar on message frames instead of dropping the message.
	hugeAvatar := "data:image/png;base64," + strings.Repeat("A", 1_100_000)
	msgOnlyAvatars := map[string]any{
		"event":         "message",
		"id":            "big-avatar-msg",
		"thread_id":     "1",
		"text":          "Xin chào",
		"avatar_url":    hugeAvatar,
		"sender_avatar": hugeAvatar,
	}
	msgAttachmentsAndAvatars := map[string]any{
		"event":         "message",
		"id":            "big-both-msg",
		"thread_id":     "1",
		"text":          "Ảnh lớn",
		"avatar_url":    hugeAvatar,
		"sender_avatar": hugeAvatar,
		"attachments":   []map[string]any{{"kind": "image", "url": "data:image/jpeg;base64," + strings.Repeat("B", 1_000_000)}},
	}
	out := captureMetadataEvents(t, func() {
		emit(msgOnlyAvatars)
		emit(msgAttachmentsAndAvatars)
	})
	if len(out) != 2 {
		t.Fatalf("expected 2 message frames after avatar stripping, got %d", len(out))
	}
	for i, ev := range out {
		raw, _ := json.Marshal(ev)
		if len(raw) > hardMaxEmitBytes {
			t.Fatalf("frame %d still exceeded hardMaxEmitBytes: %d", i, len(raw))
		}
		if _, ok := ev["avatar_url"]; ok {
			t.Fatalf("frame %d kept oversized avatar_url", i)
		}
		if _, ok := ev["sender_avatar"]; ok {
			t.Fatalf("frame %d kept oversized sender_avatar", i)
		}
	}
	if out[0]["text"] != "Xin chào" {
		t.Fatalf("avatar-only strip unexpectedly altered message text: %v", out[0]["text"])
	}
	if _, hasAtt := out[1]["attachments"]; hasAtt {
		t.Fatalf("oversized attachments were not removed: %v", out[1])
	}
}
