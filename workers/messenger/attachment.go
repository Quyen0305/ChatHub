// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"bytes"
	"context"
	"errors"
	"image"
	_ "image/gif"
	_ "image/jpeg"
	_ "image/png"
	"net/http"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"time"

	"go.mau.fi/mautrix-meta/pkg/messagix/httpclient"
	"go.mau.fi/mautrix-meta/pkg/messagix/methods"
	"go.mau.fi/mautrix-meta/pkg/messagix/socket"
	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waCommon"
	"go.mau.fi/whatsmeow/proto/waConsumerApplication"
	"go.mau.fi/whatsmeow/proto/waMediaTransport"
	"go.mau.fi/whatsmeow/proto/waMsgApplication"
	waTypes "go.mau.fi/whatsmeow/types"
	"google.golang.org/protobuf/proto"
)

const maxOutgoingAttachmentBytes = 16 * 1024 * 1024

func isOwnedUploadFile(filePath string) bool {
	dataDir := os.Getenv("CHATHUB_DATA")
	if dataDir == "" || !filepath.IsAbs(dataDir) || filePath == "" || !filepath.IsAbs(filePath) {
		return false
	}
	uploadsDir := filepath.Join(dataDir, "uploads")
	rel, err := filepath.Rel(uploadsDir, filePath)
	if err != nil || rel == "" || rel == "." || strings.HasPrefix(rel, "..") || strings.ContainsAny(rel, `/\`) {
		return false
	}
	return true
}

func cleanupUploadedFile(filePath string) {
	if !isOwnedUploadFile(filePath) {
		return
	}
	_ = os.Remove(filePath)
}

func clampDimTo400(w, h int) (int, int) {
	if w <= 0 || h <= 0 {
		return 0, 0
	}
	if w <= 400 && h <= 400 {
		return w, h
	}
	if w >= h {
		return 400, max(h*400/w, 1)
	}
	return max(w*400/h, 1), 400
}

func classifyOutgoingMedia(mimeType, filename string) (kind string, waType whatsmeow.MediaType, isGIF bool) {
	lowerMime := strings.ToLower(strings.TrimSpace(strings.Split(mimeType, ";")[0]))
	lowerExt := strings.ToLower(filepath.Ext(filename))
	switch {
	case lowerMime == "image/gif" || lowerExt == ".gif":
		// Messenger E2EE expects GIFs inside VideoMessage with GifPlayback=true.
		return "video", whatsmeow.MediaVideo, true
	case strings.HasPrefix(lowerMime, "image/") || lowerExt == ".jpg" || lowerExt == ".jpeg" || lowerExt == ".png" || lowerExt == ".webp":
		return "image", whatsmeow.MediaImage, false
	case strings.HasPrefix(lowerMime, "video/") || lowerExt == ".mp4" || lowerExt == ".mov" || lowerExt == ".webm":
		return "video", whatsmeow.MediaVideo, false
	case strings.HasPrefix(lowerMime, "audio/") || lowerExt == ".mp3" || lowerExt == ".m4a" || lowerExt == ".ogg" || lowerExt == ".wav":
		return "audio", whatsmeow.MediaAudio, false
	default:
		return "file", whatsmeow.MediaDocument, false
	}
}

func buildE2EEAttachmentMessage(
	kind string,
	isGIF bool,
	uploaded whatsmeow.UploadResponse,
	dataLen uint64,
	mimeType, filename, captionText string,
	width, height int,
) (*waConsumerApplication.ConsumerApplication, bool, error) {
	tw, th := clampDimTo400(width, height)
	if tw == 0 && kind == "image" {
		tw, th = 400, 400
	}
	var fileLength *uint64
	if kind != "video" || isGIF {
		fileLength = proto.Uint64(dataLen)
	}
	transport := &waMediaTransport.WAMediaTransport{
		Integral: &waMediaTransport.WAMediaTransport_Integral{
			FileSHA256:        uploaded.FileSHA256,
			MediaKey:          uploaded.MediaKey,
			FileEncSHA256:     uploaded.FileEncSHA256,
			DirectPath:        proto.String(uploaded.DirectPath),
			MediaKeyTimestamp: proto.Int64(time.Now().Unix()),
		},
		Ancillary: &waMediaTransport.WAMediaTransport_Ancillary{
			FileLength: fileLength,
			Mimetype:   proto.String(mimeType),
			Thumbnail: &waMediaTransport.WAMediaTransport_Ancillary_Thumbnail{
				ThumbnailWidth:  proto.Uint32(uint32(tw)),
				ThumbnailHeight: proto.Uint32(uint32(th)),
			},
			ObjectID: proto.String(uploaded.ObjectID),
		},
	}

	var caption *waCommon.MessageText
	if strings.TrimSpace(captionText) != "" {
		caption = &waCommon.MessageText{Text: proto.String(captionText)}
	} else {
		caption = &waCommon.MessageText{}
	}

	var waContent waConsumerApplication.ConsumerApplication_Content
	captionIncluded := false
	switch kind {
	case "image":
		imgMsg := &waConsumerApplication.ConsumerApplication_ImageMessage{Caption: caption}
		if err := imgMsg.Set(&waMediaTransport.ImageTransport{
			Integral: &waMediaTransport.ImageTransport_Integral{Transport: transport},
			Ancillary: &waMediaTransport.ImageTransport_Ancillary{
				Height: proto.Uint32(uint32(max(height, 0))),
				Width:  proto.Uint32(uint32(max(width, 0))),
			},
		}); err != nil {
			return nil, false, err
		}
		waContent.Content = &waConsumerApplication.ConsumerApplication_Content_ImageMessage{ImageMessage: imgMsg}
		captionIncluded = true
	case "video":
		vidMsg := &waConsumerApplication.ConsumerApplication_VideoMessage{Caption: caption}
		if err := vidMsg.Set(&waMediaTransport.VideoTransport{
			Integral: &waMediaTransport.VideoTransport_Integral{Transport: transport},
			Ancillary: &waMediaTransport.VideoTransport_Ancillary{
				Height:      proto.Uint32(uint32(max(height, 0))),
				Width:       proto.Uint32(uint32(max(width, 0))),
				Caption:     caption,
				GifPlayback: proto.Bool(isGIF),
				Sidecar:     uploaded.StreamingSidecar,
				IsHd:        proto.Bool(false),
			},
		}); err != nil {
			return nil, false, err
		}
		waContent.Content = &waConsumerApplication.ConsumerApplication_Content_VideoMessage{VideoMessage: vidMsg}
		captionIncluded = true
	case "audio":
		ptt := false
		audMsg := &waConsumerApplication.ConsumerApplication_AudioMessage{PTT: &ptt}
		if err := audMsg.Set(&waMediaTransport.AudioTransport{
			Integral:  &waMediaTransport.AudioTransport_Integral{Transport: transport},
			Ancillary: &waMediaTransport.AudioTransport_Ancillary{},
		}); err != nil {
			return nil, false, err
		}
		waContent.Content = &waConsumerApplication.ConsumerApplication_Content_AudioMessage{AudioMessage: audMsg}
	default:
		docMsg := &waConsumerApplication.ConsumerApplication_DocumentMessage{FileName: proto.String(filename)}
		if err := docMsg.Set(&waMediaTransport.DocumentTransport{
			Integral:  &waMediaTransport.DocumentTransport_Integral{Transport: transport},
			Ancillary: &waMediaTransport.DocumentTransport_Ancillary{},
		}); err != nil {
			return nil, false, err
		}
		waContent.Content = &waConsumerApplication.ConsumerApplication_Content_DocumentMessage{DocumentMessage: docMsg}
	}

	app := &waConsumerApplication.ConsumerApplication{
		Payload: &waConsumerApplication.ConsumerApplication_Payload{
			Payload: &waConsumerApplication.ConsumerApplication_Payload_Content{
				Content: &waContent,
			},
		},
	}
	return app, captionIncluded, nil
}

func validateSendAttachment(c command) (int64, string, error) {
	id, err := strconv.ParseInt(c.ThreadID, 10, 64)
	reqID := firstNonempty(c.ClientID, c.RequestID)
	if err != nil || id <= 0 || reqID == "" || strings.TrimSpace(c.FilePath) == "" || !c.Quote.valid() {
		return 0, reqID, errors.New("invalid attachment request")
	}
	return id, reqID, nil
}

func (w *worker) sendAttachment(c command) {
	defer cleanupUploadedFile(c.FilePath)

	threadID, reqID, err := validateSendAttachment(c)
	emitErr := func(msg string) {
		cleanupUploadedFile(c.FilePath)
		ev := map[string]any{
			"event":      "send_error",
			"request_id": reqID,
			"client_id":  reqID,
			"text":       msg,
		}
		emit(ev)
	}
	if err != nil {
		emitErr("Yêu cầu gửi tệp Messenger không hợp lệ.")
		return
	}

	client := w.getClient()
	userID := w.getUserID()
	if client == nil || !accountMatches(c.AccountID, userID) {
		emitErr("Messenger chưa kết nối để gửi tệp.")
		return
	}

	info, statErr := os.Stat(c.FilePath)
	if statErr != nil || info.IsDir() || info.Size() <= 0 || info.Size() > maxOutgoingAttachmentBytes {
		emitErr("Tệp đính kèm không hợp lệ hoặc vượt quá giới hạn 16 MB.")
		return
	}
	data, readErr := os.ReadFile(c.FilePath)
	if readErr != nil || len(data) == 0 || len(data) > maxOutgoingAttachmentBytes {
		emitErr("Không đọc được tệp đính kèm để gửi lên Messenger.")
		return
	}

	mimeType := strings.TrimSpace(c.Mime)
	if mimeType == "" {
		mimeType = http.DetectContentType(data)
	}
	filename := filepath.Base(firstNonempty(strings.TrimSpace(c.Filename), c.FilePath))
	if filename == "" || filename == "." || filename == string(filepath.Separator) {
		filename = "attachment"
	}

	w.mu.RLock()
	kind, known := w.kinds[c.ThreadID]
	if kind.IsWhatsApp() && !w.metadata[c.ThreadID].route {
		known = false
	}
	w.mu.RUnlock()
	if !known && c.ThreadType != 0 {
		fallbackKind := table.ThreadType(c.ThreadType)
		if !fallbackKind.IsWhatsApp() {
			kind = fallbackKind
			known = true
		}
	}
	if !known {
		emitErr("Chưa xác định được hội thoại Messenger để gửi tệp.")
		return
	}

	w.attachSendMu.Lock()
	defer w.attachSendMu.Unlock()

	ctx, cancel := context.WithTimeout(w.baseContext(), 90*time.Second)
	defer cancel()

	var sentID string
	caption := strings.TrimSpace(c.Text)
	if kind.IsWhatsApp() {
		e2ee := w.getE2EE()
		if e2ee == nil || !e2ee.IsConnected() {
			emitErr("Kênh mã hóa Messenger chưa sẵn sàng để gửi tệp.")
			return
		}
		mediaKind, waType, isGIF := classifyOutgoingMedia(mimeType, filename)
		var width, height int
		if mediaKind == "image" || isGIF {
			if cfg, _, decErr := image.DecodeConfig(bytes.NewReader(data)); decErr == nil {
				width, height = cfg.Width, cfg.Height
			}
		}
		uploaded, upErr := e2ee.Upload(ctx, data, waType)
		if upErr != nil {
			emitErr("Chưa tải tệp lên kênh mã hóa Messenger. Kiểm tra mạng rồi thử lại.")
			return
		}
		waMsg, captionIncluded, wrapErr := buildE2EEAttachmentMessage(
			mediaKind,
			isGIF,
			uploaded,
			uint64(len(data)),
			mimeType,
			filename,
			caption,
			width,
			height,
		)
		if wrapErr != nil {
			emitErr("Không đóng gói được tệp đính kèm cho Messenger.")
			return
		}
		server := waTypes.MessengerServer
		if kind == table.ENCRYPTED_OVER_WA_GROUP {
			server = waTypes.GroupServer
		}
		otid := methods.GenerateEpochID()
		messageID := strconv.FormatInt(otid, 10)
		waMeta := c.Quote.encryptedMetadata()
		chatJID := waTypes.JID{User: c.ThreadID, Server: server}
		resp, sendErr := e2ee.SendFBMessage(ctx, chatJID, waMsg, waMeta, whatsmeow.SendRequestExtra{ID: messageID})
		if sendErr != nil {
			emitErr("Chưa xác nhận gửi tệp qua kênh mã hóa Messenger.")
			return
		}
		sentID = resp.ID
		if sentID != "" && kind == table.ENCRYPTED_OVER_WA_ONE_TO_ONE && len(waMeta.GetFrankingKey()) > 0 {
			w.uploadSentE2EEToHistory(chatJID, sentID, waMsg, waMeta)
		}
		if sentID != "" && caption != "" && !captionIncluded {
			capOtid := methods.GenerateEpochID()
			capMsg := makeTextMessage(caption)
			capMeta := &waMsgApplication.MessageApplication_Metadata{}
			if capResp, capErr := e2ee.SendFBMessage(ctx, chatJID, capMsg, capMeta, whatsmeow.SendRequestExtra{ID: strconv.FormatInt(capOtid, 10)}); capErr == nil && capResp.ID != "" && kind == table.ENCRYPTED_OVER_WA_ONE_TO_ONE && len(capMeta.GetFrankingKey()) > 0 {
				w.uploadSentE2EEToHistory(chatJID, capResp.ID, capMsg, capMeta)
			}
		}
	} else {
		if !client.IsConnected() {
			emitErr("Kênh hội thoại Messenger đang ngắt kết nối.")
			return
		}
		upResp, upErr := client.GetHTTP().SendMercuryUploadRequest(ctx, threadID, &httpclient.MercuryUploadMedia{
			Filename:  filename,
			MimeType:  mimeType,
			MediaData: data,
		})
		if upErr != nil || upResp == nil || upResp.Payload.RealMetadata == nil {
			emitErr("Chưa tải tệp lên Messenger. Kiểm tra mạng rồi thử lại.")
			return
		}
		fbID := upResp.Payload.RealMetadata.GetFbId()
		if fbID <= 0 {
			emitErr("Messenger không trả về mã tệp sau khi tải lên.")
			return
		}
		otid := methods.GenerateEpochID()
		task := &socket.SendMessageTask{
			ThreadId:        threadID,
			Otid:            otid,
			SendType:        table.MEDIA,
			AttachmentFBIds: []int64{fbID},
			ReplyMetaData:   c.Quote.plainReply(),
			Text:            caption,
			Source:          65536,
			SyncGroup:       1,
		}
		response, sendErr := client.ExecuteTasks(ctx, task)
		if sendErr != nil {
			emitErr("Chưa xác nhận gửi tệp Messenger.")
			return
		}
		if response != nil {
			for _, replacement := range response.LSReplaceOptimsiticMessage {
				if replacement.OfflineThreadingId == strconv.FormatInt(otid, 10) {
					sentID = replacement.MessageId
				}
			}
			w.syncTable(ctx, response, false, true, false)
		}
	}

	if sentID == "" {
		emitErr("Chưa nhận được xác nhận gửi tệp từ Messenger.")
		return
	}
	cleanupUploadedFile(c.FilePath)
	emit(map[string]any{
		"event":      "sent",
		"request_id": reqID,
		"client_id":  reqID,
		"id":         sentID,
	})
}
