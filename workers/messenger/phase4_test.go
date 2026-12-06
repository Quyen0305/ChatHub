// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"os"
	"path/filepath"
	"testing"
	"time"

	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	"go.mau.fi/whatsmeow"
	waTypes "go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
)

func TestAttachmentClassificationE2EEBuilderValidationAndSafeCleanup(t *testing.T) {
	// 1. Media classification
	k, mt, gif := classifyOutgoingMedia("image/png", "photo.png")
	if k != "image" || mt != whatsmeow.MediaImage || gif {
		t.Fatalf("bad PNG classification: %s %v %v", k, mt, gif)
	}
	k, mt, gif = classifyOutgoingMedia("image/gif", "anim.gif")
	if k != "video" || mt != whatsmeow.MediaVideo || !gif {
		t.Fatalf("bad GIF classification: %s %v %v", k, mt, gif)
	}
	k, mt, gif = classifyOutgoingMedia("video/mp4", "clip.mp4")
	if k != "video" || mt != whatsmeow.MediaVideo || gif {
		t.Fatalf("bad MP4 classification: %s %v %v", k, mt, gif)
	}
	k, mt, gif = classifyOutgoingMedia("audio/mpeg", "voice.mp3")
	if k != "audio" || mt != whatsmeow.MediaAudio || gif {
		t.Fatalf("bad MP3 classification: %s %v %v", k, mt, gif)
	}
	k, mt, gif = classifyOutgoingMedia("application/pdf", "report.pdf")
	if k != "file" || mt != whatsmeow.MediaDocument || gif {
		t.Fatalf("bad PDF classification: %s %v %v", k, mt, gif)
	}

	// 2. E2EE ConsumerApplication builders
	uploaded := whatsmeow.UploadResponse{
		DirectPath:    "/v/t62.123",
		MediaKey:      []byte{1, 2, 3, 4},
		FileEncSHA256: []byte{5, 6, 7, 8},
		FileSHA256:    []byte{9, 10, 11, 12},
		ObjectID:      "obj-42",
	}
	imgApp, capInc, err := buildE2EEAttachmentMessage("image", false, uploaded, 2048, "image/jpeg", "pic.jpg", "Hello pic", 1200, 600)
	if err != nil || !capInc || imgApp.GetPayload().GetContent().GetImageMessage() == nil {
		t.Fatalf("bad image E2EE msg: err=%v capInc=%v", err, capInc)
	}
	imgT, err := imgApp.GetPayload().GetContent().GetImageMessage().Decode()
	if err != nil || imgT.GetAncillary().GetWidth() != 1200 || imgT.GetIntegral().GetTransport().GetAncillary().GetThumbnail().GetThumbnailWidth() != 400 {
		t.Fatalf("bad decoded ImageTransport: %+v err=%v", imgT, err)
	}

	vidApp, capInc, err := buildE2EEAttachmentMessage("video", true, uploaded, 4096, "image/gif", "cat.gif", "", 320, 240)
	if err != nil || !capInc || vidApp.GetPayload().GetContent().GetVideoMessage() == nil {
		t.Fatalf("bad GIF video E2EE msg: err=%v capInc=%v", err, capInc)
	}
	vidT, err := vidApp.GetPayload().GetContent().GetVideoMessage().Decode()
	if err != nil || !vidT.GetAncillary().GetGifPlayback() {
		t.Fatalf("GIF VideoTransport missing GifPlayback: %+v err=%v", vidT, err)
	}

	audApp, capInc, err := buildE2EEAttachmentMessage("audio", false, uploaded, 1024, "audio/mp4", "note.m4a", "caption", 0, 0)
	if err != nil || capInc || audApp.GetPayload().GetContent().GetAudioMessage() == nil {
		t.Fatalf("bad audio E2EE msg: err=%v capInc=%v", err, capInc)
	}

	docApp, capInc, err := buildE2EEAttachmentMessage("file", false, uploaded, 8192, "application/pdf", "spec.pdf", "see doc", 0, 0)
	if err != nil || capInc || docApp.GetPayload().GetContent().GetDocumentMessage().GetFileName() != "spec.pdf" {
		t.Fatalf("bad document E2EE msg: err=%v capInc=%v", err, capInc)
	}

	// 3. Safe upload cleanup: only deletes files directly inside CHATHUB_DATA/uploads
	dataDir := t.TempDir()
	t.Setenv("CHATHUB_DATA", dataDir)
	uploadsDir := filepath.Join(dataDir, "uploads")
	if err := os.MkdirAll(uploadsDir, 0700); err != nil {
		t.Fatal(err)
	}
	ownedFile := filepath.Join(uploadsDir, "abc_test.png")
	outsideFile := filepath.Join(dataDir, "keep_me.txt")
	if err := os.WriteFile(ownedFile, []byte("png"), 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(outsideFile, []byte("important"), 0600); err != nil {
		t.Fatal(err)
	}
	if !isOwnedUploadFile(ownedFile) {
		t.Fatalf("expected %s to be owned upload file", ownedFile)
	}
	if isOwnedUploadFile(outsideFile) || isOwnedUploadFile(filepath.Join(uploadsDir, "..", "keep_me.txt")) {
		t.Fatal("accepted file outside uploads dir")
	}

	// Offline sendAttachment must emit send_error with client_id AND clean up ownedFile.
	w := newWorker()
	defer w.close()
	w.userID = 1
	eventsOut := captureMetadataEvents(t, func() {
		w.sendAttachment(command{
			Cmd:       "send_attachment",
			AccountID: "1",
			ThreadID:  "42",
			FilePath:  ownedFile,
			Filename:  "test.png",
			Mime:      "image/png",
			ClientID:  "cid-99",
		})
	})
	errEv := metadataEvent(t, eventsOut, "send_error", "client_id", "cid-99")
	if errEv["request_id"] != "cid-99" {
		t.Fatalf("send_error missing matching request_id: %v", errEv)
	}
	if _, err := os.Stat(ownedFile); !os.IsNotExist(err) {
		t.Fatalf("owned upload temp file was not cleaned up: %v", err)
	}
	cleanupUploadedFile(outsideFile)
	if _, err := os.Stat(outsideFile); err != nil {
		t.Fatalf("outside file was unexpectedly removed: %v", err)
	}
}

func TestUnreadWatermarksHistoricalFlagAndTimestampNormalization(t *testing.T) {
	if got := normalizeTimestampMs(1700000000); got != 1700000000000 {
		t.Fatalf("10-digit seconds not normalized to ms: %d", got)
	}
	if got := normalizeTimestampMs(1700000000123); got != 1700000000123 {
		t.Fatalf("13-digit ms altered: %d", got)
	}
	if got := normalizeTimestampMs(1700000000123456); got != 1700000000123 {
		t.Fatalf("16-digit microseconds not normalized to ms: %d", got)
	}

	w := metadataWorker()
	eventsOut := captureMetadataEvents(t, func() {
		// Historical sync: thread 10 is already read (watermark == activity), thread 11 is unread (peer sent),
		// thread 12 has own last message (SnippetSenderContactId == 1 -> unread 0).
		w.handleTableHistory(&table.LSTable{
			LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{
				{ThreadKey: 10, ThreadType: table.ONE_TO_ONE, LastActivityTimestampMs: 1700000000, LastReadWatermarkTimestampMs: 1700000000, SnippetSenderContactId: 42},
				{ThreadKey: 11, ThreadType: table.ONE_TO_ONE, LastActivityTimestampMs: 1700000005000, LastReadWatermarkTimestampMs: 1700000001000, SnippetSenderContactId: 42},
				{ThreadKey: 12, ThreadType: table.ONE_TO_ONE, LastActivityTimestampMs: 1700000005000, LastReadWatermarkTimestampMs: 1700000001000, SnippetSenderContactId: 1},
			},
			LSInsertMessage: []*table.LSInsertMessage{
				{ThreadKey: 10, MessageId: "hist-m1", SenderId: 42, Text: "Synced", TimestampMs: 1700000000},
			},
		}, true)
		// Mark thread 11 read via LSMarkThreadReadV2 -> unread_count drops to 0.
		w.handleTable(&table.LSTable{
			LSMarkThreadReadV2: []*table.LSMarkThreadReadV2{
				{ThreadKey: 11, LastReadWatermarkTimestampMs: 1700000005000},
			},
			LSInsertMessage: []*table.LSInsertMessage{
				{ThreadKey: 11, MessageId: "live-m2", SenderId: 42, Text: "Live", TimestampMs: 1700000006000},
			},
		})
	})

	th10 := metadataEvent(t, eventsOut, "thread", "thread_id", "10")
	if th10["timestamp"] != float64(1700000000000) || th10["unread_count"] != float64(0) || th10["last_read_ts"] != float64(1700000000000) {
		t.Fatalf("bad read thread 10 watermark/ms: %v", th10)
	}
	th12 := metadataEvent(t, eventsOut, "thread", "thread_id", "12")
	if th12["unread_count"] != float64(0) {
		t.Fatalf("own last message should keep unread_count=0: %v", th12)
	}
	// Check both thread 11 emissions: first unread=1, then after LSMarkThreadReadV2 unread=0.
	var th11Unreads []float64
	for _, ev := range eventsOut {
		if ev["event"] == "thread" && ev["thread_id"] == "11" {
			th11Unreads = append(th11Unreads, ev["unread_count"].(float64))
		}
	}
	if len(th11Unreads) != 2 || th11Unreads[0] != 1 || th11Unreads[1] != 0 {
		t.Fatalf("expected thread 11 unread_count transition [1, 0], got %v", th11Unreads)
	}
	histMsg := metadataEvent(t, eventsOut, "message", "id", "hist-m1")
	if histMsg["historical"] != true || histMsg["timestamp"] != float64(1700000000000) {
		t.Fatalf("synced message missing historical:true or ms timestamp: %v", histMsg)
	}
	liveMsg := metadataEvent(t, eventsOut, "message", "id", "live-m2")
	if liveMsg["historical"] == true {
		t.Fatalf("live message should not be marked historical: %v", liveMsg)
	}
}

func TestGroupMembersPresenceAndTypingEvents(t *testing.T) {
	w := metadataWorker()
	futureExp := time.Now().Add(5 * time.Minute).UnixMilli()
	pastExp := time.Now().Add(-5 * time.Minute).UnixMilli()

	eventsOut := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{
			LSDeleteThenInsertContact: []*table.LSDeleteThenInsertContact{
				{Id: 42, Name: "An", ProfilePictureUrl: "https://example.test/an.jpg"},
				{Id: 43, Name: "Binh", ProfilePictureUrl: "https://example.test/binh.jpg"},
				{Id: 44, Name: "Chi"},
			},
			LSDeleteThenInsertContactPresence: []*table.LSDeleteThenInsertContactPresence{
				{ContactId: 42, Status: 2, LastActiveTimestampMs: 1700000010, ExpirationTimestampMs: futureExp},
				{ContactId: 43, Status: 2, LastActiveTimestampMs: 1700000005, ExpirationTimestampMs: pastExp},
			},
			LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{
				{ThreadKey: 42, ThreadType: table.ONE_TO_ONE, LastActivityTimestampMs: 1700000010000},
				{ThreadKey: 500, ThreadType: table.GROUP_THREAD, ThreadName: "Dev Team", LastActivityTimestampMs: 1700000020000},
			},
			LSAddParticipantIdToGroupThread: []*table.LSAddParticipantIdToGroupThread{
				{ThreadKey: 500, ContactId: 42, IsAdmin: true},
				{ThreadKey: 500, ContactId: 43, IsModerator: true},
				{ThreadKey: 500, ContactId: 44},
			},
			LSUpdateTypingIndicator: []*table.LSUpdateTypingIndicator{
				{ThreadKey: 500, SenderId: 42, IsTyping: true},
				{ThreadKey: 500, SenderId: 1, IsTyping: true}, // own typing must be ignored
			},
		})
		// Remove member 44 and fire E2EE ChatPresence typing.
		w.handleTable(&table.LSTable{
			LSRemoveParticipantFromThread: []*table.LSRemoveParticipantFromThread{
				{ThreadKey: 500, ParticipantId: 44},
			},
		})
		w.handleE2EEEvent(&events.ChatPresence{
			MessageSource: waTypes.MessageSource{
				Chat:     waTypes.NewJID("42", waTypes.MessengerServer),
				Sender:   waTypes.NewJID("42", waTypes.MessengerServer),
				IsFromMe: false,
			},
			State: waTypes.ChatPresenceComposing,
		})
		w.handleE2EEEvent(&events.ChatPresence{
			MessageSource: waTypes.MessageSource{
				Chat:     waTypes.NewJID("42", waTypes.MessengerServer),
				Sender:   waTypes.NewJID("1", waTypes.MessengerServer),
				IsFromMe: true,
			},
			State: waTypes.ChatPresenceComposing,
		})
	})

	// Presence events
	pres42 := metadataEvent(t, eventsOut, "presence", "thread_id", "42")
	if pres42["online"] != true || pres42["last_active_ts"] != float64(1700000010000) {
		t.Fatalf("bad active presence 42: %v", pres42)
	}
	pres43 := metadataEvent(t, eventsOut, "presence", "thread_id", "43")
	if pres43["online"] != false {
		t.Fatalf("expired presence 43 should be offline: %v", pres43)
	}
	th42 := metadataEvent(t, eventsOut, "thread", "thread_id", "42")
	if th42["online"] != true || th42["last_active_ts"] != float64(1700000010000) {
		t.Fatalf("1:1 thread 42 missing presence fields: %v", th42)
	}

	// Group members after removal (latest thread 500 event should have 2 members: 42 admin, 43 moderator)
	var lastGrp map[string]any
	for _, ev := range eventsOut {
		if ev["event"] == "thread" && ev["thread_id"] == "500" {
			lastGrp = ev
		}
	}
	if lastGrp == nil || lastGrp["member_count"] != float64(2) {
		t.Fatalf("expected group 500 member_count=2 after removal, got: %v", lastGrp)
	}
	members, _ := lastGrp["members"].([]any)
	if len(members) != 2 {
		t.Fatalf("expected 2 members in group 500, got: %v", members)
	}
	m0 := members[0].(map[string]any)
	m1 := members[1].(map[string]any)
	if m0["id"] != "42" || m0["role"] != "admin" || m1["id"] != "43" || m1["role"] != "moderator" {
		t.Fatalf("unexpected group member roles: %v %v", m0, m1)
	}

	// Typing events (LS group + E2EE 1:1, zero own typing)
	var typingCount int
	for _, ev := range eventsOut {
		if ev["event"] == "typing" {
			if ev["sender_id"] == "1" {
				t.Fatalf("emitted own typing indicator: %v", ev)
			}
			typingCount++
		}
	}
	if typingCount != 2 {
		t.Fatalf("expected 2 typing events (LS + E2EE), got %d", typingCount)
	}
	lsTyping := metadataEvent(t, eventsOut, "typing", "thread_id", "500")
	if lsTyping["sender"] != "An" || lsTyping["active"] != true {
		t.Fatalf("bad LS typing event: %v", lsTyping)
	}
	e2eeTyping := metadataEvent(t, eventsOut, "typing", "thread_id", "42")
	if e2eeTyping["sender"] != "An" || e2eeTyping["active"] != true {
		t.Fatalf("bad E2EE typing event: %v", e2eeTyping)
	}
}
