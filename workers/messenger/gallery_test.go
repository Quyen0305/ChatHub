// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"context"
	"io"
	"net/http"
	"strings"
	"sync/atomic"
	"testing"

	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waMediaTransport"
)

func TestGalleryPlainVideosKeepPlayableURLSeparateFromPoster(t *testing.T) {
	w := metadataWorker()
	eventsOut := captureMetadataEvents(t, func() {
		w.handleTable(&table.LSTable{
			LSDeleteThenInsertThread: []*table.LSDeleteThenInsertThread{{ThreadKey: 99, ThreadType: table.ONE_TO_ONE}},
			LSInsertAttachment: []*table.LSInsertAttachment{
				{MessageId: "clip", AttachmentType: table.AttachmentTypeVideo, PlayableUrl: "https://example.test/v.mp4", PreviewUrl: "https://example.test/p.jpg"},
			},
			LSInsertBlobAttachment: []*table.LSInsertBlobAttachment{
				{MessageId: "poster", AttachmentType: table.AttachmentTypeVideo, PreviewUrl: "https://example.test/p.jpg"},
			},
			LSInsertMessage: []*table.LSInsertMessage{
				{ThreadKey: 99, SenderId: 77, MessageId: "clip", TimestampMs: 1000},
				{ThreadKey: 99, SenderId: 77, MessageId: "poster", TimestampMs: 1100},
			},
		})
	})
	for id, expected := range map[string]string{"clip": "https://example.test/v.mp4", "poster": ""} {
		ev := metadataEvent(t, eventsOut, "message", "id", id)
		att := ev["attachments"].([]any)[0].(map[string]any)
		if att["kind"] != "video" || att["url"] != expected || att["preview_url"] != "https://example.test/p.jpg" {
			t.Fatalf("%s: %v", id, att)
		}
	}
}

func TestGalleryPreviewWithoutOriginal(t *testing.T) {
	w := &worker{}
	defer w.media.close()
	tr := &waMediaTransport.WAMediaTransport{Ancillary: &waMediaTransport.WAMediaTransport_Ancillary{
		Thumbnail: &waMediaTransport.WAMediaTransport_Ancillary_Thumbnail{JPEGThumbnail: []byte("preview")},
	}}
	att := w.galleryAttachment(context.Background(), tr, true)
	if image := w.galleryAttachment(context.Background(), tr, false); image["preview_url"] != "data:image/jpeg;base64,cHJldmlldw==" {
		t.Fatal(image)
	}
	if other := w.galleryAttachment(context.Background(), tr, true); other["preview_url"] != att["preview_url"] {
		t.Fatal("duplicate thumbnail URL")
	}
	if att["url"] != "" || att["kind"] != "video" {
		t.Fatal(att)
	}
	resp, err := http.Get(att["preview_url"].(string))
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	data, err := io.ReadAll(resp.Body)
	if err != nil || string(data) != "preview" || resp.Header.Get("Content-Type") != "image/jpeg" {
		t.Fatal(resp.Status, err)
	}
}

func TestGalleryDownloadAllowsOnlyLocalUIOrigin(t *testing.T) {
	var server galleryServer
	defer server.close()
	url := server.add(galleryFile{mime: "image/jpeg", load: func(context.Context) ([]byte, error) { return []byte("photo"), nil }})
	for _, origin := range []string{"http://127.0.0.1:45678", "https://unrelated.invalid"} {
		req, err := http.NewRequest("GET", url, nil)
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Origin", origin)
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		resp.Body.Close()
		if (resp.Header.Get("Access-Control-Allow-Origin") == origin) != (origin == "http://127.0.0.1:45678") {
			t.Fatal(origin)
		}
	}
}

func TestGalleryImageReopenUsesMemory(t *testing.T) {
	var server galleryServer
	defer server.close()
	var downloads atomic.Int32
	url := server.add(galleryFile{mime: "image/jpeg", load: func(context.Context) ([]byte, error) {
		downloads.Add(1)
		return []byte("thumbnail"), nil
	}})
	for i := 0; i < 3; i++ {
		resp, err := http.Get(url)
		if err != nil {
			t.Fatal(err)
		}
		body, err := io.ReadAll(resp.Body)
		resp.Body.Close()
		if err != nil || string(body) != "thumbnail" {
			t.Fatal(err, resp.Status)
		}
	}
	if downloads.Load() != 1 {
		t.Fatalf("image fetched %d times", downloads.Load())
	}
}

func TestGalleryVideoRangeAndCleanup(t *testing.T) {
	var server galleryServer
	defer server.close()
	var downloads atomic.Int32
	url := server.add(galleryFile{mime: "video/mp4", load: func(context.Context) ([]byte, error) {
		downloads.Add(1)
		return []byte("0123456789"), nil
	}})
	for _, r := range []string{"bytes=2-5", "bytes=6-9"} {
		req, err := http.NewRequest("GET", url, nil)
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Range", r)
		res, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		data, err := io.ReadAll(res.Body)
		res.Body.Close()
		if err != nil || res.StatusCode != 206 || res.Header.Get("Content-Type") != "video/mp4" || string(data) != map[string]string{"bytes=2-5": "2345", "bytes=6-9": "6789"}[r] {
			t.Fatalf("range %s: %s %q %v", r, res.Status, data, err)
		}
	}
	if downloads.Load() != 1 {
		t.Fatal("seek downloaded video again")
	}
	res, err := http.Get(url + "-wrong")
	if err != nil {
		t.Fatal(err)
	}
	res.Body.Close()
	if res.StatusCode != 404 {
		t.Fatal(res.Status)
	}
	server.close()
	if server.add(galleryFile{}) != "" {
		t.Fatal("closed media server accepted new URL")
	}
}

func TestMessengerGalleryReceivesPlayableReferences(t *testing.T) {
	w := &worker{}
	defer w.media.close()
	ctx := context.WithValue(context.Background(), galleryPageKey{}, true)
	for _, kind := range []string{"image", "video"} {
		mime := map[string]string{"image": "image/jpeg", "video": "video/mp4"}[kind]
		app, _, err := buildE2EEAttachmentMessage(kind, false, whatsmeow.UploadResponse{DirectPath: "/v/test", ObjectID: "demo"}, 4096, mime, "media", "", 320, 240)
		if err != nil {
			t.Fatal(err)
		}
		res := w.extractE2EEMessageDetailed(ctx, app)
		if len(res.attachments) != 1 || res.attachments[0]["kind"] != kind || !strings.HasPrefix(res.attachments[0]["url"].(string), "http://127.0.0.1:") {
			t.Fatalf("%s: %+v", kind, res)
		}
	}
}
