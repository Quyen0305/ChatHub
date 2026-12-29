package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"testing"
	"time"

	"go.mau.fi/mautrix-meta/pkg/messagix/securehistory"
	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	"go.mau.fi/whatsmeow/proto/waArmadilloBackupCommon"
	"go.mau.fi/whatsmeow/proto/waArmadilloBackupMessage"
	"go.mau.fi/whatsmeow/proto/waMsgApplication"
	"google.golang.org/protobuf/proto"
)

func TestHistoryPINRejectsMalformedInputBeforeAnyNetworkUse(t *testing.T) {
	for _, value := range []string{"", "12345", "1234567", "１２３４５６", "12a456", " 123456", "12345\n"} {
		if validHistoryPIN([]byte(value)) {
			t.Fatalf("accepted malformed PIN %q", value)
		}
	}
	if !validHistoryPIN([]byte("012345")) {
		t.Fatal("lost leading zero")
	}
}

func TestHistoryDialogWaitsForEncryptedChannelAndReopensOnRequest(t *testing.T) {
	w := metadataWorker()
	out := captureMetadataEvents(t, func() {
		w.beginHistory(false)
		if w.historyPrompted {
			t.Fatal("early connection consumed the prompt")
		}
		w.beginHistory(true)
		w.historyDialog(false, true)
		w.historyDialog(false, true)
		w.cancelHistoryPrompt()
		w.historyDialog(false, true)
		w.historyDialog(true, true)
	})
	if len(out) != 3 {
		t.Fatalf("expected waiting, automatic PIN, manual PIN, got %v", out)
	}
	for i, event := range out {
		if event["event"] != "login" || event["history"] != true {
			t.Fatalf("missing history dialog: %v", event)
		}
		step := event["step"].(map[string]any)
		fields := step["user_input"].(map[string]any)["fields"].([]any)
		if i == 0 {
			if step["type"] != "notice" || len(fields) != 0 {
				t.Fatal("waiting for connection must not collect a PIN")
			}
		} else if len(fields) != 1 || fields[0].(map[string]any)["id"] != "pin" ||
			fields[0].(map[string]any)["max_length"] != float64(6) {
			t.Fatal("missing six-digit PIN field")
		}
	}
}

func TestPendingHistoryDialogCanBeDismissedAndManualRequestsAlwaysRespond(t *testing.T) {
	w := metadataWorker()
	out := captureMetadataEvents(t, func() {
		w.beginHistory(true)
		w.cancelHistoryPrompt()
		w.historyDialog(false, true)
		w.historyBusy.Store(true)
		w.historyDialog(true, true)
		w.historyBusy.Store(false)
		w.historyLocked.Store(true)
		w.historyDialog(true, true)
		w.historyLocked.Store(false)
		w.history = &historyState{AccountID: "1", Device: &securehistory.Device{}}
		w.historyDialog(true, true)
		w.history.Device.ID = "enrolled"
		if !w.historyDialog(true, true) {
			t.Fatal("already enrolled account should sync")
		}
	})
	if len(out) != 5 {
		t.Fatalf("unexpected dialogs: %v", out)
	}
	for _, event := range out {
		if event["history"] != true || event["step"].(map[string]any)["type"] != "notice" {
			t.Fatalf("expected an explanation without asking for PIN: %v", event)
		}
	}
}

func TestOversizedArchivedMediaCannotBreakHostFrameLimit(t *testing.T) {
	events := captureMetadataEvents(t, func() {
		emit(map[string]any{"event": "message", "id": "image", "thread_id": "42", "text": "[Hình ảnh]", "attachments": []map[string]any{{"kind": "image", "url": strings.Repeat("a", 1100000), "preview_url": strings.Repeat("a", 1100000)}}})
	})
	encoded, err := json.Marshal(events[0])
	if err != nil {
		t.Fatal(err)
	}
	if len(encoded) > 1900000 {
		t.Fatalf("connector emitted %d bytes; host closes at 2000000", len(encoded))
	}
	if events[0]["id"] != "image" || !strings.Contains(events[0]["text"].(string), "Hình ảnh") {
		t.Fatal("lost message identity or media marker")
	}
}

func TestHistoryErrorMessagesNeverExposeRawServerDetails(t *testing.T) {
	message, notice := historyFailure(errors.New("secret PIN 012345 cookie xs=secret"))
	if notice || strings.Contains(message, "012345") || strings.Contains(message, "xs=") {
		t.Fatal(message)
	}
	remaining := 2
	message, notice = historyFailure(&securehistory.RecoveryError{Code: "secret", AttemptsRemaining: &remaining})
	if notice || !strings.Contains(message, "2") || strings.Contains(message, "secret") {
		t.Fatal(message)
	}
	remaining = 0
	_, notice = historyFailure(&securehistory.RecoveryError{AttemptsRemaining: &remaining})
	if !notice {
		t.Fatal("must stop PIN entry when exhausted")
	}
	encoded, _ := json.Marshal(historyStep("Try again", false))
	if !strings.Contains(string(encoded), `"type":"password"`) || strings.Contains(string(encoded), "default_value") {
		t.Fatal(string(encoded))
	}
}

func TestHistoryRejectsEnrollmentFromAnotherAccount(t *testing.T) {
	var s session
	if json.Unmarshal([]byte(`{"cookies":{"c_user":"1"},"history":{"account_id":"2","device":{"id":"device"}}}`), &s) == nil {
		t.Fatal("accepted another account's archive keys")
	}
}

func TestArchiveTargetsExcludeUnverifiedHybridSourceAndPlainThreads(t *testing.T) {
	w := metadataWorker()
	captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{
			LSDeleteThenInsertThread:                         []*table.LSDeleteThenInsertThread{{ThreadKey: 777, ThreadType: table.ENCRYPTED_OVER_WA_ONE_TO_ONE}, {ThreadKey: 55, ThreadType: table.ONE_TO_ONE}},
			LSUpdateThreadAuthorityAndMappingWithOTIDFromJID: []*table.LSUpdateThreadAuthorityAndMappingWithOTIDFromJID{{ThreadKey: 777, ThreadJID: 42}},
		})
	})
	targets := w.archiveTargets("")
	if len(targets) != 1 || targets[0].id != "42" {
		t.Fatalf("unsafe archive targets: %v", targets)
	}
	if len(w.archiveTargets("777")) != 0 {
		t.Fatal("source LS key used as encrypted recipient")
	}
}

func TestInitialHistoryTargetsAreClaimedOncePerLoginWithoutBlockingScroll(t *testing.T) {
	for login := 0; login < 2; login++ {
		w := metadataWorker()
		w.kinds["42"] = table.ENCRYPTED_OVER_WA_ONE_TO_ONE
		w.metadata = map[string]threadMetadata{"42": {route: true}}
		if got := w.initialHistoryTargets(""); len(got) != 1 || got[0].id != "42" {
			t.Fatalf("first seed missing: %v", got)
		}
		if got := w.initialHistoryTargets("42"); len(got) != 0 {
			t.Fatalf("reopening repeated initial restore: %v", got)
		}
		if got := w.initialHistoryTargets(""); len(got) != 0 {
			t.Fatalf("reconnect repeated initial restore: %v", got)
		}
		if len(w.archiveTargets("42")) != 1 {
			t.Fatal("initial seed blocked scroll paging")
		}
		w.kinds["43"] = table.ENCRYPTED_OVER_WA_GROUP
		w.metadata["43"] = threadMetadata{route: true}
		if got := w.initialHistoryTargets("43"); len(got) != 1 || got[0].id != "43" {
			t.Fatalf("late discovered group missing: %v", got)
		}
	}
}

func TestInitialHistoryWaitsForBusyHistoryOperation(t *testing.T) {
	w := metadataWorker()
	w.historyBusy.Store(true)
	w.scheduleHistory()
	w.scheduleHistory()
	if !w.historyPending.Load() || !w.historyBusy.Load() {
		t.Fatal("initial request was dropped while another history operation ran")
	}
	w.finishHistory()
	deadline := time.Now().Add(time.Second)
	for w.historyBusy.Load() || w.historyPending.Load() {
		if time.Now().After(deadline) {
			t.Fatal("queued initial request was not drained")
		}
		time.Sleep(time.Millisecond)
	}
}

func TestArchivePaginationStopsBadCursorAndBoundsNeverEndingArchive(t *testing.T) {
	for _, stuck := range []bool{true, false} {
		calls, consumed := 0, 0
		var progress archiveProgress
		var err error
		for more := true; more && calls < 5; {
			more, err = progress.advance(context.Background(), func(_ context.Context, before int64) (*securehistory.MessageRange, error) {
				calls++
				next := before - 1
				if stuck {
					next = before
				}
				return &securehistory.MessageRange{Range: &securehistory.MessageRangeInfo{HasMoreBefore: proto.Bool(true), Before: next}}, nil
			}, func(_ *securehistory.MessageRange) error { consumed++; return nil })
		}
		if stuck {
			if err == nil || calls != 1 {
				t.Fatalf("bad cursor loop: %d %v", calls, err)
			}
		} else if err != nil || calls != 3 || consumed != 3 {
			t.Fatalf("unbounded archive: %d %d %v", calls, consumed, err)
		}
	}
}

func TestArchiveResumeAfterInteractiveYield(t *testing.T) {
	var p archiveProgress
	fetch := func(_ context.Context, before int64) (*securehistory.MessageRange, error) {
		if p.pages > 0 && before != 1000 {
			t.Fatalf("unexpected restart at %d", before)
		}
		return &securehistory.MessageRange{Range: &securehistory.MessageRangeInfo{Before: 1000 - int64(p.pages), HasMoreBefore: proto.Bool(true)}}, nil
	}
	consume := func(*securehistory.MessageRange) error { return nil }
	if more, err := p.advance(context.Background(), fetch, consume); err != nil || !more {
		t.Fatal(err, more)
	}
	_, err := p.advance(context.Background(), fetch, func(*securehistory.MessageRange) error { return errInteractiveYield })
	if err != errInteractiveYield || p.pages != 1 || p.before != 1000 {
		t.Fatal(err, p)
	}
	if _, err = p.advance(context.Background(), fetch, consume); err != nil || p.before != 999 {
		t.Fatal(err, p)
	}
}

func TestOlderArchiveContinuesServerCursorBeyondRecentThreePages(t *testing.T) {
	before := int64(1700000000000)
	for i := 0; i < 6; i++ {
		next, more, err := readOlderArchivePage(context.Background(), before, func(_ context.Context, actual int64) (*securehistory.MessageRange, error) {
			if actual != before {
				t.Fatalf("restarted at newest instead of %d: %d", before, actual)
			}
			return &securehistory.MessageRange{Range: &securehistory.MessageRangeInfo{Before: actual - 1000000, HasMoreBefore: proto.Bool(i < 5)}}, nil
		}, func(_ *securehistory.MessageRange) error { return nil })
		if err != nil || next != before-1000000 || more != (i < 5) {
			t.Fatalf("page %d: %d %v %v", i, next, more, err)
		}
		before = next
	}
}

func TestOlderArchiveRejectsMissingAndNonadvancingCursor(t *testing.T) {
	for _, page := range []*securehistory.MessageRange{nil, {}, {Range: &securehistory.MessageRangeInfo{Before: 1000, HasMoreBefore: proto.Bool(true)}}} {
		_, _, err := readOlderArchivePage(context.Background(), 1000, func(context.Context, int64) (*securehistory.MessageRange, error) { return page, nil }, func(*securehistory.MessageRange) error { return nil })
		if err == nil {
			t.Fatal("accepted invalid page")
		}
	}
}

func TestForwardArchiveUsesAfterCursorAndRejectsStalls(t *testing.T) {
	for _, next := range []int64{1200, 1000} {
		_, _, err := readDirectionalArchivePage(context.Background(), 1000, true, func(context.Context, int64) (*securehistory.MessageRange, error) {
			return &securehistory.MessageRange{Range: &securehistory.MessageRangeInfo{After: next, HasMoreAfter: proto.Bool(true)}}, nil
		}, func(*securehistory.MessageRange) error { return nil })
		if (err == nil) != (next == 1200) {
			t.Fatalf("cursor %d: %v", next, err)
		}
	}
}

func TestPlainGroupHistoryTagsOnlyRequestedHistoricalRowsAndUsesRangeCompletion(t *testing.T) {
	w := metadataWorker()
	w.kinds["42"] = table.GROUP_THREAD
	w.metadata = make(map[string]threadMetadata)
	w.plainHistory = &plainHistoryPage{command: command{ThreadID: "42", RequestID: "page", Before: 2000}, done: make(chan struct{}, 1)}
	events := captureMetadataEvents(t, func() {
		w.emitPlain(42, "live", 7, "Live", 0, 1500, false, nil, "")
		w.handleTableHistory(&table.LSTable{LSUpsertMessage: []*table.LSUpsertMessage{{ThreadKey: 42, MessageId: "old", SenderId: 7, Text: "Old group", TimestampMs: 1000}}, LSInsertNewMessageRange: []*table.LSInsertNewMessageRange{{ThreadKey: 42, MinTimestampMs: 1000, HasMoreBefore: true}}}, true)
	})
	if len(w.plainHistory.messages) != 1 || w.plainHistory.messages[0]["request_id"] != "page" {
		t.Fatal("group history missed window")
	}
	if metadataEvent(t, events, "message", "id", "live")["history_page"] == true {
		t.Fatal("concurrent live contaminated")
	}
	select {
	case <-w.plainHistory.done:
	default:
		t.Fatal("range did not complete")
	}
}

func TestPlainHistoryIgnoresUnrelatedRangeAndBoundsLargeValidBatch(t *testing.T) {
	w := metadataWorker()
	w.metadata = make(map[string]threadMetadata)
	w.kinds["42"] = table.GROUP_THREAD
	p := &plainHistoryPage{command: command{ThreadID: "42", Before: 2000, ReferenceID: "anchor", RequestID: "page"}, done: make(chan struct{}, 1)}
	w.plainHistory = p
	w.completePlainHistory(&table.LSTable{LSUpdateExistingMessageRange: []*table.LSUpdateExistingMessageRange{{ThreadKey: 42, TimestampMS: 1999, UnknownBool2: true}}})
	select {
	case <-p.done:
		t.Fatal("unrelated range completed page")
	default:
	}
	for i := int64(1); i <= 250; i++ {
		w.tagPlainHistory(map[string]any{"event": "message", "thread_id": "42", "id": fmt.Sprint(i), "timestamp": i})
	}
	w.completePlainHistory(&table.LSTable{LSInsertNewMessageRange: []*table.LSInsertNewMessageRange{{ThreadKey: 42, MinTimestampMs: 1, MaxTimestampMs: 250, HasMoreBefore: false}}})
	if len(p.messages) != 100 || p.minimum != 151 || p.maximum != 250 || !p.hasMore {
		t.Fatalf("invalid bounded page: %d %d %d %v", len(p.messages), p.minimum, p.maximum, p.hasMore)
	}
	select {
	case <-p.done:
	default:
		t.Fatal("valid range did not finish")
	}
}

func TestPlainHistoryAnchorTerminalUpdateFinishesWithoutNewRows(t *testing.T) {
	w := metadataWorker()
	p := newPlainHistoryPage(command{ThreadID: "42", Before: 2000, ReferenceID: "anchor"})
	w.plainHistory = p
	w.completePlainHistory(&table.LSTable{LSUpdateExistingMessageRange: []*table.LSUpdateExistingMessageRange{{ThreadKey: 42, TimestampMS: 1999, UnknownBool2: true}}})
	select {
	case <-p.done:
		t.Fatal("wrong boundary ended history")
	default:
	}
	w.completePlainHistory(&table.LSTable{LSUpdateExistingMessageRange: []*table.LSUpdateExistingMessageRange{{ThreadKey: 42, TimestampMS: 2000, UnknownBool2: true}}})
	select {
	case <-p.done:
	default:
		t.Fatal("terminal-only update did not finish")
	}
	if p.hasMore {
		t.Fatal("terminal boundary left open")
	}
}

func TestArchiveDecodeUsesOriginalMessageIDAndNeverMarksConcurrentLiveAsHistory(t *testing.T) {
	sub := &waMsgApplication.MessageApplication_SubProtocolPayload_ConsumerMessage{}
	if err := sub.Set(makeTextMessage("Tin nhắn lịch sử")); err != nil {
		t.Fatal(err)
	}
	app := &waMsgApplication.MessageApplication{Payload: &waMsgApplication.MessageApplication_Payload{Content: &waMsgApplication.MessageApplication_Payload_SubProtocol{SubProtocol: &waMsgApplication.MessageApplication_SubProtocolPayload{SubProtocol: sub}}}}
	data, err := proto.Marshal(app)
	if err != nil {
		t.Fatal(err)
	}
	archived := &securehistory.DecryptedMessage{ID: "archive-storage-id", Message: &securehistory.DecryptedProtobuf{TimestampMS: 123456, Message: &waArmadilloBackupMessage.BackupMessage{
		Metadata: &waArmadilloBackupCommon.Metadata{MessageID: proto.String("real-message-id"), SenderID: proto.String("42")},
		Payload:  &waArmadilloBackupMessage.BackupMessage_EncryptedTransportMessage{EncryptedTransportMessage: data},
	}}}
	decoded, err := decodeArchiveMessage(archived, "42", table.ENCRYPTED_OVER_WA_ONE_TO_ONE, 1)
	if err != nil {
		t.Fatal(err)
	}
	if decoded.Info.ID != "real-message-id" || decoded.Info.Chat.User != "42" || textFromMessage(decoded.Message) != "Tin nhắn lịch sử" {
		t.Fatalf("bad decode: %+v", decoded)
	}
	w := metadataWorker()
	events := captureMetadataEvents(t, func() { w.emitE2EEMessage(decoded, true); decoded.Info.ID = "live-id"; w.emitE2EE(decoded) })
	if metadataEvent(t, events, "message", "id", "real-message-id")["historical"] != true {
		t.Fatal("archive is live")
	}
	if metadataEvent(t, events, "message", "id", "live-id")["historical"] == true {
		t.Fatal("archive import contaminated live receiver")
	}
}
