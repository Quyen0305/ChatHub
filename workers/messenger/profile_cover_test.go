// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"bytes"
	"context"
	"io"
	"os"
	"testing"
	"time"

	"go.mau.fi/mautrix-meta/pkg/messagix/cookies"
	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	metaTypes "go.mau.fi/mautrix-meta/pkg/messagix/types"
	waTypes "go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
)

func TestProfileCoverUsesMatchingProfileAndNotAvatar(t *testing.T) {
	body := []byte(`<meta property="og:image" content="https://scontent.fbcdn.net/avatar.jpg">
<script>var fake = {"id":"42","cover_photo":{"photo":{"image":{"uri":"https://scontent.fbcdn.net/fake.jpg"}}}};</script>
<script type="application/json">{"require":[{"id":"99","cover_photo":{"photo":{"image":{"uri":"https://scontent.fbcdn.net/other.jpg"}}}},
{"id":"42","cover_photo":{"photo":{"image":{"uri":"https:\/\/scontent.fbcdn.net\/cover.jpg?a=1\u0026b=2"}}}}]}</script>`)
	if got := profileCoverURL(bytes.NewReader(body), "42"); got != "https://scontent.fbcdn.net/cover.jpg?a=1&b=2" {
		t.Errorf("incorrect cover URL: %q", got)
	}
	if got := profileCoverURL(bytes.NewReader(body), "74"); got != "" {
		t.Errorf("cover from another profile: %q", got)
	}
	unsafe := []byte(`<script type="application/json">{"id":"42","cover_photo":{"photo":{"image":{"uri":"https://fbcdn.net.example/cover.jpg"}}}}</script>`)
	if got := profileCoverURL(bytes.NewReader(unsafe), "42"); got != "" {
		t.Errorf("accepted unexpected image host: %q", got)
	}
}

type unreadProfileTail struct {
	reads int
}

func (r *unreadProfileTail) Read(_ []byte) (int, error) {
	r.reads++
	return 0, io.ErrUnexpectedEOF
}

func TestProfileCoverReturnsBeforeRemainingHTML(t *testing.T) {
	body := bytes.NewBufferString(`<script type="application/json">{"id":"42","cover_photo":{"photo":{"image":{"uri":"https://scontent.fbcdn.net/cover.jpg"}}}}</script>`)
	tail := &unreadProfileTail{}
	got := profileCoverURL(io.MultiReader(body, tail), "42")
	if got != "https://scontent.fbcdn.net/cover.jpg" || tail.reads != 0 {
		t.Fatalf("URL %q, reads after cover script %d", got, tail.reads)
	}
}

func TestPublicFacebookProfileCover(t *testing.T) {
	if os.Getenv("CHATHUB_PROFILE_COVER_SMOKE") != "1" {
		t.Skip("requires outbound access to the public Facebook profile")
	}
	client := newClient(&cookies.Cookies{Platform: metaTypes.Facebook})
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	if cover := fetchProfileCover(ctx, client.GetHTTP().BuildHeaders(false, true), "4"); cover == "" {
		t.Fatal("public Facebook profile did not return a recognized cover")
	}
}

func TestMessengerReceiptEvents(t *testing.T) {
	w := metadataWorker()
	w.userID = 1
	out := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{
			LSUpdateReadReceipt: []*table.LSUpdateReadReceipt{
				{ThreadKey: 42, ContactId: 42, ReadWatermarkTimestampMs: 2000, ReadActionTimestampMs: 3600},
			},
			LSUpdateDeliveryReceipt: []*table.LSUpdateDeliveryReceipt{
				{ThreadKey: 42, ContactId: 42, DeliveredWatermarkTimestampMs: 2500},
			},
		})
		w.handleE2EEEvent(&events.Receipt{
			MessageSource: waTypes.MessageSource{
				Chat: waTypes.NewJID("43", waTypes.MessengerServer), Sender: waTypes.NewJID("43", waTypes.MessengerServer),
			},
			MessageIDs: []waTypes.MessageID{"remote-id"}, Type: waTypes.ReceiptTypeRead,
		})
	})
	var foundRead bool
	for _, event := range out {
		if event["event"] == "receipt" && event["thread_id"] == "42" && event["status"] == "read" {
			foundRead = event["watermark_ts"] == float64(2000)
		}
	}
	if !foundRead {
		t.Fatalf("wrong watermark: %v", out)
	}
	delivery := metadataEvent(t, out, "receipt", "status", "delivered")
	if delivery["watermark_ts"] != float64(2500) {
		t.Fatalf("wrong delivery: %v", delivery)
	}
	encrypted := metadataEvent(t, out, "receipt", "thread_id", "43")
	if encrypted["status"] != "read" || encrypted["message_ids"].([]any)[0] != "remote-id" {
		t.Fatalf("wrong encrypted receipt: %v", encrypted)
	}
}
