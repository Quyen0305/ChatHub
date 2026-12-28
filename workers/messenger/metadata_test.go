package main

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"testing"
	"time"

	"go.mau.fi/mautrix-meta/pkg/messagix/socket"
	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	waTypes "go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
)

func TestMetadataLookupRetriesTransientFailureButStopsAfterThree(t *testing.T) {
	for _, succeed := range []bool{true, false} {
		calls := 0
		result, err := executeMetadataWithRetry(context.Background(), func(_ context.Context, tasks ...socket.Task) (*table.LSTable, error) {
			calls++
			contact, ok := tasks[0].(*socket.GetContactsFullTask)
			if len(tasks) != 1 || !ok || contact.ContactID != 42 {
				t.Fatal("wrong lookup recipient")
			}
			if succeed && calls == 2 {
				return &table.LSTable{LSVerifyContactRowExists: []*table.LSVerifyContactRowExists{{ContactId: 42, ProfilePictureUrl: "https://example.test/new.jpg"}}}, nil
			}
			return nil, errors.New("offline")
		}, &socket.GetContactsFullTask{ContactID: 42})
		if succeed {
			if err != nil || calls != 2 || result.LSVerifyContactRowExists[0].ProfilePictureUrl != "https://example.test/new.jpg" {
				t.Fatalf("lost retry: %d %v", calls, err)
			}
		} else if err == nil || calls != 3 {
			t.Fatalf("retry loop unbounded: %d %v", calls, err)
		}
	}
}

func metadataWorker() *worker {
	return &worker{userID: 1, kinds: make(map[string]table.ThreadType), titles: make(map[string]string)}
}

func TestMessengerMappedThreadMuteAndActivity(t *testing.T) {
	w := metadataWorker()
	out := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{
			LSDeleteThenInsertThread:   []*table.LSDeleteThenInsertThread{{ThreadKey: 777, ThreadType: table.ENCRYPTED_OVER_WA_ONE_TO_ONE, MuteExpireTimeMs: -1}},
			LSVerifyHybridThreadExists: []*table.LSVerifyHybridThreadExists{{ThreadKey: 777, ThreadJID: 42, ThreadType: table.ENCRYPTED_OVER_WA_ONE_TO_ONE}},
			LSAddParticipantIdToGroupThread: []*table.LSAddParticipantIdToGroupThread{
				{ThreadKey: 777, ContactId: 42, ReadWatermarkTimestampMs: 2000, DeliveredWatermarkTimestampMs: 3000},
				{ThreadKey: 777, ContactId: 1, ReadWatermarkTimestampMs: 5000},
			},
			LSUpdateTypingIndicator: []*table.LSUpdateTypingIndicator{{ThreadKey: 777, SenderId: 42, IsTyping: true}},
		})
		w.handleE2EEEvent(&events.Receipt{MessageSource: waTypes.MessageSource{
			Chat: waTypes.NewJID("777", waTypes.MessengerServer), Sender: waTypes.NewJID("42", waTypes.MessengerServer)},
			Type: waTypes.ReceiptTypeRead, MessageIDs: []string{"one"}})
	})
	thread := metadataEvent(t, out, "thread", "thread_id", "42")
	if thread["mute_until"] != float64(-1) || thread["peer_read_ts"] != float64(2000) || thread["peer_delivered_ts"] != float64(3000) {
		t.Fatal(thread)
	}
	if metadataEvent(t, out, "typing", "thread_id", "42")["active"] != true || metadataEvent(t, out, "receipt", "thread_id", "42")["status"] != "read" {
		t.Fatal(out)
	}
	for _, enabled := range []bool{false, true} {
		cmd := command{AccountID: "1", ThreadID: "42", Enabled: &enabled}
		task := w.muteTask(cmd)
		if task == nil || task.ThreadKey != 777 || (task.MuteExpireTimeMS < 0) != enabled {
			t.Fatal(task)
		}
		cmd.AccountID = "2"
		if w.muteTask(cmd) != nil {
			t.Fatal("accepted another account")
		}
	}
	out = captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{LSUpdateThreadMuteSetting: []*table.LSUpdateThreadMuteSetting{{ThreadKey: 777, MuteExpireTimeMS: 0}}})
	})
	if metadataEvent(t, out, "thread", "thread_id", "42")["mute_until"] != float64(0) {
		t.Fatal(out)
	}
}

func TestExplicitAvatarRefreshFetchesCachedPhotoOnceAndDeduplicatesInFlight(t *testing.T) {
	w := metadataWorker()
	w.contacts = map[string]contactMetadata{"42": {name: "An", avatarURL: "https://example.test/stale.jpg"}}
	normal, _ := w.claimMetadataLookups([]int64{42}, nil, false)
	if len(normal) != 0 {
		t.Fatal("normal sync unnecessarily reloads complete profile")
	}
	forced, _ := w.claimMetadataLookups([]int64{42, 42}, nil, true)
	if len(forced) != 1 || forced[0] != 42 {
		t.Fatalf("manual refresh skipped cached profile: %v", forced)
	}
	duplicate, _ := w.claimMetadataLookups([]int64{42}, nil, true)
	if len(duplicate) != 0 {
		t.Fatal("duplicate in-flight lookup")
	}
}

func TestFreshContactPhotoOverridesStaleDirectThreadPhoto(t *testing.T) {
	w := metadataWorker()
	events := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{
			{ThreadKey: 42, ThreadType: table.ONE_TO_ONE, ThreadPictureUrl: "https://example.test/old.jpg"},
		}})
		w.handleTable(&table.LSTable{LSVerifyContactRowExists: []*table.LSVerifyContactRowExists{
			{ContactId: 42, Name: "An", ProfilePictureUrl: "https://example.test/new.jpg"},
		}})
	})
	if got := metadataEvent(t, events, "thread", "thread_id", "42")["avatar_url"]; got != "https://example.test/new.jpg" {
		t.Fatalf("stale thread photo hides refreshed contact photo: %v", got)
	}
}

func TestHistoryEnrollmentSurvivesProtectedSessionRoundtrip(t *testing.T) {
	var s session
	input := []byte(`{"cookies":{"c_user":"1","xs":"fixture"},"history":{"account_id":"1","device":{"id":"confirmed-device","backup_id":"backup"}}}`)
	if err := json.Unmarshal(input, &s); err != nil {
		t.Fatal(err)
	}
	data, err := json.Marshal(s)
	if err != nil {
		t.Fatal(err)
	}
	var output map[string]any
	if err = json.Unmarshal(data, &output); err != nil {
		t.Fatal(err)
	}
	history, ok := output["history"].(map[string]any)
	if !ok || history["account_id"] != "1" {
		t.Fatalf("lost history enrollment: %s", data)
	}
}

func captureMetadataEvents(t *testing.T, run func()) []map[string]any {
	t.Helper()
	file, err := os.CreateTemp(t.TempDir(), "events")
	if err != nil {
		t.Fatal(err)
	}
	saved := os.Stdout
	os.Stdout = file
	defer func() { os.Stdout = saved; file.Close() }()
	run()
	if _, err = file.Seek(0, 0); err != nil {
		t.Fatal(err)
	}
	decoder := json.NewDecoder(file)
	var events []map[string]any
	for decoder.More() {
		var event map[string]any
		if err = decoder.Decode(&event); err != nil {
			t.Fatal(err)
		}
		events = append(events, event)
	}
	return events
}

func metadataEvent(t *testing.T, events []map[string]any, kind, key, id string) map[string]any {
	t.Helper()
	for i := len(events) - 1; i >= 0; i-- {
		if events[i]["event"] == kind && events[i][key] == id {
			return events[i]
		}
	}
	t.Fatalf("missing %s %s=%s in %v", kind, key, id, events)
	return nil
}

func TestContactMetadataResolvesSenderAndUnnamedDirectThread(t *testing.T) {
	w := metadataWorker()
	events := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{
			LSDeleteThenInsertContact: []*table.LSDeleteThenInsertContact{{Id: 42, Name: "Linh", ProfilePictureLargeUrl: "https://example.test/linh.jpg"}},
			LSDeleteThenInsertThread:  []*table.LSDeleteThenInsertThread{{ThreadKey: 42, ThreadType: table.ONE_TO_ONE, LastActivityTimestampMs: 12345}},
			LSInsertMessage:           []*table.LSInsertMessage{{ThreadKey: 42, SenderId: 42, MessageId: "live", Text: "hello", TimestampMs: 12346}},
		})
	})
	contact := metadataEvent(t, events, "contact", "user_id", "42")
	if contact["name"] != "Linh" || contact["avatar_url"] != "https://example.test/linh.jpg" {
		t.Fatalf("contact metadata lost: %v", contact)
	}
	thread := metadataEvent(t, events, "thread", "thread_id", "42")
	if thread["title"] != "Linh" || thread["avatar_url"] != "https://example.test/linh.jpg" || thread["timestamp"] != float64(12345) {
		t.Fatalf("direct metadata lost: %v", thread)
	}
	msg := metadataEvent(t, events, "message", "id", "live")
	if msg["sender_id"] != "42" || msg["sender"] != "Linh" || msg["historical"] == true {
		t.Fatalf("sender/live identity lost: %v", msg)
	}
}

func TestContactLateUpdateRepairsThreadWithoutReplacingExplicitNameOrGroup(t *testing.T) {
	w := metadataWorker()
	events := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{
			{ThreadKey: 42, ThreadType: table.ONE_TO_ONE, LastActivityTimestampMs: 900},
			{ThreadKey: 43, ThreadType: table.ONE_TO_ONE, ThreadName: "Custom name"},
			{ThreadKey: 44, ThreadType: table.GROUP_THREAD},
		}})
		w.handleTable(&table.LSTable{LSVerifyContactRowExists: []*table.LSVerifyContactRowExists{
			{ContactId: 42, Name: "Linh", ProfilePictureFallbackUrl: "https://example.test/fallback.jpg"},
			{ContactId: 43, Name: "Different name"}, {ContactId: 44, Name: "Never group name", ProfilePictureUrl: "https://example.test/person.jpg"},
		}})
		w.handleTable(&table.LSTable{LSVerifyContactRowExists: []*table.LSVerifyContactRowExists{{ContactId: 42, ProfilePictureUrl: "https://example.test/new.jpg"}}})
	})
	thread := metadataEvent(t, events, "thread", "thread_id", "42")
	if thread["title"] != "Linh" || thread["avatar_url"] != "https://example.test/new.jpg" || thread["timestamp"] != float64(900) {
		t.Fatalf("late update did not merge: %v", thread)
	}
	if got := metadataEvent(t, events, "thread", "thread_id", "43")["title"]; got != "Custom name" {
		t.Fatalf("overwrote explicit title: %v", got)
	}
	group := metadataEvent(t, events, "thread", "thread_id", "44")
	if group["title"] != "" || (group["avatar_url"] != nil && group["avatar_url"] != "") {
		t.Fatalf("group inherited contact: %v", group)
	}
}

func TestThreadUpdateInsertNameAndPhotoVariants(t *testing.T) {
	w := metadataWorker()
	events := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{LSUpdateOrInsertThread: []*table.LSUpdateOrInsertThread{{ThreadKey: 99, ThreadType: table.GROUP_THREAD, ThreadName: "Family", ThreadPictureUrlFallback: "https://example.test/group.jpg", LastActivityTimestampMs: 2000}}})
		w.handleTable(&table.LSTable{LSSyncUpdateThreadName: []*table.LSSyncUpdateThreadName{{ThreadKey: 99, ThreadName: "Friends"}}, LSSetThreadImageURL: []*table.LSSetThreadImageURL{{ThreadKey: 99, ImageURL: "https://example.test/new-group.jpg"}}})
	})
	thread := metadataEvent(t, events, "thread", "thread_id", "99")
	if thread["title"] != "Friends" || thread["avatar_url"] != "https://example.test/new-group.jpg" || thread["timestamp"] != float64(2000) || thread["thread_type"] != float64(table.GROUP_THREAD) {
		t.Fatalf("thread update lost metadata: %v", thread)
	}
}

func TestContactCacheDoesNotLeakBetweenWorkers(t *testing.T) {
	first, second := metadataWorker(), metadataWorker()
	events := captureMetadataEvents(t, func() {
		first.handleTable(&table.LSTable{LSDeleteThenInsertContact: []*table.LSDeleteThenInsertContact{{Id: 42, Name: "Private name"}}})
		second.handleTable(&table.LSTable{LSInsertMessage: []*table.LSInsertMessage{{ThreadKey: 42, SenderId: 42, MessageId: "unknown", Text: "hello"}}})
	})
	msg := metadataEvent(t, events, "message", "id", "unknown")
	if msg["sender_id"] != "42" || msg["sender"] != "42" {
		t.Fatalf("unknown contact leaked identity: %v", msg)
	}
}

func TestInitialAndHistoryMessagesAreMarkedWithoutMarkingLiveInserts(t *testing.T) {
	w := metadataWorker()
	events := captureMetadataEvents(t, func() {
		w.handleTableHistory(&table.LSTable{LSInsertMessage: []*table.LSInsertMessage{{ThreadKey: 42, SenderId: 42, MessageId: "initial", Text: "old"}}}, true)
		w.handleTable(&table.LSTable{LSUpsertMessage: []*table.LSUpsertMessage{{ThreadKey: 42, SenderId: 42, MessageId: "upsert", Text: "old"}}})
		w.handleTable(&table.LSTable{LSInsertNewMessageRange: []*table.LSInsertNewMessageRange{{ThreadKey: 42}}, LSInsertMessage: []*table.LSInsertMessage{{ThreadKey: 42, SenderId: 42, MessageId: "range", Text: "old"}, {ThreadKey: 99, SenderId: 42, MessageId: "live-other-thread", Text: "new"}}})
		w.handleTable(&table.LSTable{
			LSInsertNewMessageRange: []*table.LSInsertNewMessageRange{{ThreadKey: 42, MinTimestampMs: 1700000000000, MaxTimestampMs: 1700000002000}},
			LSInsertMessage: []*table.LSInsertMessage{
				{ThreadKey: 42, SenderId: 42, MessageId: "bounded-history", TimestampMs: 1700000001000, Text: "old"},
				{ThreadKey: 42, SenderId: 42, MessageId: "live-with-history", TimestampMs: 1700000003000, Text: "new"},
			},
		})
		w.handleTable(&table.LSTable{LSInsertMessage: []*table.LSInsertMessage{{ThreadKey: 42, SenderId: 42, MessageId: "live", Text: "new"}}})
	})
	for _, id := range []string{"initial", "upsert", "range", "bounded-history"} {
		if msg := metadataEvent(t, events, "message", "id", id); msg["historical"] != true {
			t.Fatalf("history can notify: %v", msg)
		}
	}
	for _, id := range []string{"live", "live-other-thread", "live-with-history"} {
		if msg := metadataEvent(t, events, "message", "id", id); msg["historical"] == true {
			t.Fatalf("suppressed live notification: %v", msg)
		}
	}
}

func TestEncryptedMessagesKeepRawSenderAndRoutingIDWithResolvedName(t *testing.T) {
	w := metadataWorker()
	output := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{LSDeleteThenInsertContact: []*table.LSDeleteThenInsertContact{{Id: 42, Name: "Linh", ProfilePictureUrl: "https://example.test/linh.jpg"}}})
		w.emitE2EE(&events.FBMessage{Info: waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: waTypes.JID{User: "42", Server: waTypes.MessengerServer}, Sender: waTypes.JID{User: "42", Server: waTypes.MessengerServer}}, ID: "encrypted", Timestamp: time.UnixMilli(5000)}, Message: makeTextMessage("secret fixture")})
		w.emitE2EE(&events.FBMessage{Info: waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: waTypes.JID{User: "42", Server: waTypes.GroupServer}, Sender: waTypes.JID{User: "42", Server: waTypes.MessengerServer}}, ID: "group", Timestamp: time.UnixMilli(6000)}, Message: makeTextMessage("group fixture")})
	})
	direct := metadataEvent(t, output, "message", "id", "encrypted")
	if direct["thread_id"] != "42" || direct["sender_id"] != "42" || direct["sender"] != "Linh" || direct["title"] != "Linh" || direct["thread_type"] != float64(table.ENCRYPTED_OVER_WA_ONE_TO_ONE) {
		t.Fatalf("encrypted identity lost: %v", direct)
	}
	group := metadataEvent(t, output, "message", "id", "group")
	if group["title"] != "" || group["thread_type"] != float64(table.ENCRYPTED_OVER_WA_GROUP) {
		t.Fatalf("encrypted group inherited contact: %v", group)
	}
	if thread := metadataEvent(t, output, "thread", "thread_id", "42"); thread["timestamp"] != float64(6000) {
		t.Fatalf("encrypted activity missing: %v", thread)
	}
}
func TestHybridMetadataUsesJIDWithoutChangingRoutingOrGroupIdentity(t *testing.T) {
	w := metadataWorker()
	output := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{
			LSDeleteThenInsertContact:  []*table.LSDeleteThenInsertContact{{Id: 42, Name: "Linh", ProfilePictureUrl: "https://example.test/linh.jpg"}, {Id: 777, Name: "Not peer"}, {Id: 88, Name: "Not group"}},
			LSDeleteThenInsertThread:   []*table.LSDeleteThenInsertThread{{ThreadKey: 777, ThreadType: table.ENCRYPTED_OVER_WA_ONE_TO_ONE, LastActivityTimestampMs: 1000}, {ThreadKey: 888, ThreadType: table.ENCRYPTED_OVER_WA_GROUP, ThreadName: "Family", ThreadPictureUrl: "https://example.test/family.jpg", LastActivityTimestampMs: 2000}},
			LSVerifyHybridThreadExists: []*table.LSVerifyHybridThreadExists{{ThreadKey: 777, ThreadJID: 42, ThreadType: table.ENCRYPTED_OVER_WA_ONE_TO_ONE}, {ThreadKey: 888, ThreadJID: 88, ThreadType: table.ENCRYPTED_OVER_WA_GROUP, IsGroupThread: true}},
		})
		w.emitE2EE(&events.FBMessage{Info: waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: waTypes.JID{User: "88", Server: waTypes.GroupServer}, Sender: waTypes.JID{User: "42", Server: waTypes.MessengerServer}}, ID: "hybrid-group", Timestamp: time.UnixMilli(3000)}, Message: makeTextMessage("fixture")})
		w.emitE2EE(&events.FBMessage{Info: waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: waTypes.JID{User: "42", Server: waTypes.MessengerServer}, Sender: waTypes.JID{User: "42", Server: waTypes.MessengerServer}}, ID: "hybrid-dm", Timestamp: time.UnixMilli(4000)}, Message: makeTextMessage("fixture")})
		w.handleTable(&table.LSTable{LSVerifyContactRowExists: []*table.LSVerifyContactRowExists{{ContactId: 42, Name: "Linh updated"}}})
	})
	source := metadataEvent(t, output, "thread", "thread_id", "42")
	if source["title"] != "Linh updated" || source["thread_type"] != float64(table.ENCRYPTED_OVER_WA_ONE_TO_ONE) {
		t.Fatalf("LS thread used wrong peer: %v", source)
	}
	for _, event := range output {
		if event["event"] == "thread" && (event["thread_id"] == "777" || event["thread_id"] == "888") {
			t.Fatal("published LS source key as encrypted destination")
		}
	}
	direct := metadataEvent(t, output, "message", "id", "hybrid-dm")
	if direct["thread_id"] != "42" || direct["title"] != "Linh" || direct["sender_id"] != "42" {
		t.Fatalf("changed E2EE route/identity: %v", direct)
	}
	group := metadataEvent(t, output, "message", "id", "hybrid-group")
	if group["thread_id"] != "88" || group["title"] != "Family" || group["sender"] != "Linh" || group["thread_type"] != float64(table.ENCRYPTED_OVER_WA_GROUP) {
		t.Fatalf("group metadata/route lost: %v", group)
	}
	if thread := metadataEvent(t, output, "thread", "thread_id", "88"); thread["avatar_url"] != "https://example.test/family.jpg" || thread["timestamp"] != float64(3000) {
		t.Fatalf("hybrid group photo/activity lost: %v", thread)
	}
}

func TestEncryptedThreadWithoutKnownJIDCannotBePublished(t *testing.T) {
	w := metadataWorker()
	output := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{{ThreadKey: 777, ThreadType: table.ENCRYPTED_OVER_WA_ONE_TO_ONE, ThreadName: "Pending mapping"}}})
	})
	for _, event := range output {
		if event["event"] == "thread" {
			t.Fatal("published unverified encrypted route")
		}
	}
}
func TestLateMetadataKeepsLatestMessageActivity(t *testing.T) {
	w := metadataWorker()
	output := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{{ThreadKey: 42, ThreadType: table.ONE_TO_ONE, LastActivityTimestampMs: 1000}}, LSInsertMessage: []*table.LSInsertMessage{{ThreadKey: 42, SenderId: 42, MessageId: "live", Text: "hello", TimestampMs: 3000}}})
		w.handleTable(&table.LSTable{LSUpdateOrInsertThread: []*table.LSUpdateOrInsertThread{{ThreadKey: 42, ThreadType: table.ONE_TO_ONE, LastActivityTimestampMs: 1500}}, LSVerifyContactRowExists: []*table.LSVerifyContactRowExists{{ContactId: 42, Name: "Linh"}}})
	})
	if thread := metadataEvent(t, output, "thread", "thread_id", "42"); thread["timestamp"] != float64(3000) {
		t.Fatalf("metadata moved activity backwards: %v", thread)
	}
}
func TestEncryptedOfflineReplayIsHistoricalUntilCompletion(t *testing.T) {
	w := metadataWorker()
	output := captureMetadataEvents(t, func() {
		w.handleE2EEEvent(&events.OfflineSyncPreview{Messages: 1})
		w.handleE2EEEvent(&events.FBMessage{Info: waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: waTypes.JID{User: "42", Server: waTypes.MessengerServer}, Sender: waTypes.JID{User: "42", Server: waTypes.MessengerServer}}, ID: "replay"}, Message: makeTextMessage("old")})
		w.handleE2EEEvent(&events.OfflineSyncCompleted{Count: 1})
		w.handleE2EEEvent(&events.FBMessage{Info: waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: waTypes.JID{User: "42", Server: waTypes.MessengerServer}, Sender: waTypes.JID{User: "42", Server: waTypes.MessengerServer}}, ID: "new"}, Message: makeTextMessage("live")})
	})
	if msg := metadataEvent(t, output, "message", "id", "replay"); msg["historical"] != true {
		t.Fatalf("E2EE replay can notify: %v", msg)
	}
	if msg := metadataEvent(t, output, "message", "id", "new"); msg["historical"] == true {
		t.Fatalf("E2EE live incorrectly muted: %v", msg)
	}
}

func TestUnnamedGroupDerivesTitleFromParticipantsAndMetaAI(t *testing.T) {
	w := metadataWorker()
	output := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{
			LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{
				{ThreadKey: 1603593720856134, ThreadType: table.GROUP_THREAD, Snippet: "Minh Thư đã xóa bạn khỏi nhóm.", LastActivityTimestampMs: 7000},
				{ThreadKey: 156025504001094, ThreadType: table.ONE_TO_ONE, LastActivityTimestampMs: 8000},
			},
			LSAddParticipantIdToGroupThread: []*table.LSAddParticipantIdToGroupThread{
				{ThreadKey: 1603593720856134, ContactId: 100031078537664, Nickname: "Minh Thư"},
			},
			LSInsertBlobAttachment: []*table.LSInsertBlobAttachment{
				{MessageId: "img-msg", AttachmentType: table.AttachmentTypeImage, PlayableUrl: "https://example.test/photo.jpg", PreviewUrl: "https://example.test/thumb.jpg"},
			},
			LSInsertMessage: []*table.LSInsertMessage{
				{ThreadKey: 1603593720856134, SenderId: 100031078537664, MessageId: "img-msg", TimestampMs: 7001},
				{ThreadKey: 156025504001094, SenderId: 156025504001094, MessageId: "like-msg", StickerId: 369239263222822, TimestampMs: 8001},
			},
			LSUpsertReaction: []*table.LSUpsertReaction{
				{ThreadKey: 1603593720856134, MessageId: "img-msg", ActorId: 100031078537664, Reaction: "❤️"},
			},
		})
	})
	group := metadataEvent(t, output, "thread", "thread_id", "1603593720856134")
	if group["title"] != "Minh Thư" || group["snippet"] != "Minh Thư đã xóa bạn khỏi nhóm." {
		t.Fatalf("unnamed group title/snippet not derived: %v", group)
	}
	metaAI := metadataEvent(t, output, "thread", "thread_id", "156025504001094")
	if metaAI["title"] != "Meta AI" {
		t.Fatalf("Meta AI thread title not resolved: %v", metaAI)
	}
	imgMsg := metadataEvent(t, output, "message", "id", "img-msg")
	if imgMsg["sender"] != "Minh Thư" || imgMsg["text"] != "[Hình ảnh]" || imgMsg["attachments"] == nil {
		t.Fatalf("image attachment or participant sender lost: %v", imgMsg)
	}
	likeMsg := metadataEvent(t, output, "message", "id", "like-msg")
	if likeMsg["sender"] != "Meta AI" || likeMsg["text"] != "👍" {
		t.Fatalf("thumbs-up sticker or Meta AI sender lost: %v", likeMsg)
	}
	react := metadataEvent(t, output, "reaction", "message_id", "img-msg")
	if react["emoji"] != "❤️" || react["sender_id"] != "100031078537664" {
		t.Fatalf("reaction lost: %v", react)
	}
}
