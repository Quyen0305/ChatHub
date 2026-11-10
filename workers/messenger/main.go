// SPDX-License-Identifier: AGPL-3.0-or-later
// Uses messagix/whatsmeow directly. Browser is used only for user sign-in.
package main

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unicode/utf8"

	_ "github.com/mattn/go-sqlite3"
	"github.com/rs/zerolog"
	globalLog "github.com/rs/zerolog/log"
	"go.mau.fi/mautrix-meta/pkg/messagix"
	"go.mau.fi/mautrix-meta/pkg/messagix/cookies"
	"go.mau.fi/mautrix-meta/pkg/messagix/httpclient"
	"go.mau.fi/mautrix-meta/pkg/messagix/methods"
	"go.mau.fi/mautrix-meta/pkg/messagix/socket"
	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	metaTypes "go.mau.fi/mautrix-meta/pkg/messagix/types"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waCommon"
	"go.mau.fi/whatsmeow/proto/waConsumerApplication"
	"go.mau.fi/whatsmeow/proto/waMsgApplication"
	"go.mau.fi/whatsmeow/store/sqlstore"
	waTypes "go.mau.fi/whatsmeow/types"
	waLog "go.mau.fi/whatsmeow/util/log"
)

type command struct {
	Cmd         string            `json:"cmd"`
	RequestID   string            `json:"request_id"`
	ThreadID    string            `json:"thread_id"`
	AccountID   string            `json:"account_id"`
	Text        string            `json:"text"`
	Fields      map[string]string `json:"fields"`
	Session     *session          `json:"session"`
	Success     bool              `json:"success"`
	Before      int64             `json:"before"`
	Newer       bool              `json:"newer"`
	ReferenceID string            `json:"reference_id"`
}
type session struct {
	Cookies *cookies.Cookies         `json:"cookies"`
	Native  *metaTypes.NativeSession `json:"native"`
	History *historyState            `json:"history,omitempty"`
}

// Upstream Cookies.MarshalJSON stores values only, so persist platform separately.
func (s session) MarshalJSON() ([]byte, error) {
	platform := metaTypes.Unset
	if s.Cookies != nil {
		platform = s.Cookies.Platform
	}
	return json.Marshal(struct {
		Cookies  *cookies.Cookies         `json:"cookies"`
		Native   *metaTypes.NativeSession `json:"native"`
		Platform metaTypes.Platform       `json:"platform"`
		History  *historyState            `json:"history,omitempty"`
	}{s.Cookies, s.Native, platform, s.History})
}
func (s *session) UnmarshalJSON(data []byte) error {
	var value struct {
		Cookies  *cookies.Cookies         `json:"cookies"`
		Native   *metaTypes.NativeSession `json:"native"`
		Platform metaTypes.Platform       `json:"platform"`
		History  *historyState            `json:"history,omitempty"`
	}
	if err := json.Unmarshal(data, &value); err != nil {
		return err
	}
	if value.Cookies == nil {
		return errors.New("missing session")
	}
	if value.Platform == metaTypes.Unset {
		if value.Native != nil {
			value.Platform = metaTypes.MessengerLiteIOS
		} else {
			value.Platform = metaTypes.Facebook
		}
	}
	if !value.Platform.IsMessenger() {
		return errors.New("invalid Messenger session platform")
	}
	value.Cookies.Platform = value.Platform
	if value.History != nil && value.History.AccountID != strconv.FormatInt(value.Cookies.GetUserID(), 10) {
		return errors.New("history account mismatch")
	}
	s.Cookies = value.Cookies
	s.Native = value.Native
	s.History = value.History
	return nil
}

var outputMu sync.Mutex
var activeAccount atomic.Value

func emit(v map[string]any) {
	v["platform"] = "messenger"
	if account := activeAccount.Load(); account != nil {
		v["account_id"] = account
	}
	outputMu.Lock()
	defer outputMu.Unlock()
	data, err := json.Marshal(v)
	if err != nil {
		return
	}
	if len(data) > 1_900_000 && v["event"] == "message" {
		delete(v, "attachments")
		body, _ := v["text"].(string)
		v["text"] = body + "\n[Đính kèm vượt giới hạn hiển thị; mở trong Messenger để xem đầy đủ]"
		data, err = json.Marshal(v)
		if err != nil {
			return
		}
	}
	_, _ = os.Stdout.Write(append(data, '\n'))
}
func status(text string) { emit(map[string]any{"event": "status", "text": text}) }
func fail(text string)   { emit(map[string]any{"event": "error", "text": text}) }
func loginFailure(err error) string {
	switch {
	case errors.Is(err, httpclient.ErrChallengeRequired), errors.Is(err, httpclient.ErrCheckpointRequired):
		return "Facebook yêu cầu xác minh thêm. Hoàn tất yêu cầu trong trình duyệt rồi kết nối lại. Mã lỗi: checkpoint."
	case errors.Is(err, httpclient.ErrConsentRequired):
		return "Facebook yêu cầu bạn xác nhận thông tin trong trang chính thức. Hoàn tất trong trình duyệt rồi kết nối lại. Mã lỗi: consent."
	case errors.Is(err, httpclient.ErrRateLimited):
		return "Facebook đang giới hạn đăng nhập. Chờ vài phút trước khi thử lại. Mã lỗi: rate_limited."
	case errors.Is(err, httpclient.ErrTokenInvalidated):
		return "Facebook không chấp nhận phiên vừa đăng nhập. Mở lại luồng đăng nhập trình duyệt. Mã lỗi: session_invalid."
	case errors.Is(err, context.DeadlineExceeded):
		return "Kết nối Messenger quá thời gian chờ. Kiểm tra mạng rồi thử lại. Mã lỗi: timeout."
	default:
		return "Đã nhận phiên từ trình duyệt nhưng chưa tải được Messenger. Kiểm tra mạng hoặc thử lại sau. Mã lỗi: inbox_load."
	}
}

func validateSend(c command) error {
	id, err := strconv.ParseInt(c.ThreadID, 10, 64)
	if err != nil || id <= 0 || c.RequestID == "" || strings.TrimSpace(c.Text) == "" || utf8.RuneCountInString(c.Text) > 10000 {
		return errors.New("invalid send request")
	}
	return nil
}
func accountMatches(expected string, actual int64) bool {
	return actual > 0 && expected == strconv.FormatInt(actual, 10)
}
func makeTextMessage(text string) *waConsumerApplication.ConsumerApplication {
	return &waConsumerApplication.ConsumerApplication{
		Payload: &waConsumerApplication.ConsumerApplication_Payload{
			Payload: &waConsumerApplication.ConsumerApplication_Payload_Content{
				Content: &waConsumerApplication.ConsumerApplication_Content{
					Content: &waConsumerApplication.ConsumerApplication_Content_MessageText{
						MessageText: &waCommon.MessageText{Text: &text},
					},
				},
			},
		},
	}
}
func textFromMessage(message any) string {
	if consumer, ok := message.(*waConsumerApplication.ConsumerApplication); ok {
		content := consumer.GetPayload().GetContent()
		if text := content.GetMessageText(); text != nil {
			return text.GetText()
		}
		if text := content.GetExtendedTextMessage(); text != nil {
			return text.GetText().GetText()
		}
	}
	return "[Tin nhắn không phải văn bản hoặc chưa hỗ trợ]"
}

type worker struct {
	browser             *browserLogin
	client              *messagix.Client
	e2ee                *whatsmeow.Client
	store               *sqlstore.Container
	userID              int64
	mu                  sync.RWMutex
	kinds               map[string]table.ThreadType
	titles              map[string]string
	contacts            map[string]contactMetadata
	metadata            map[string]threadMetadata
	participants        map[string][]string
	fetchedContacts     map[int64]bool
	fetchedThreads      map[int64]bool
	lastMetadataRefresh time.Time
	e2eeHistory         bool
	historyMu           sync.Mutex
	history             *historyState
	historyBusy         atomic.Bool
	sendBusy            atomic.Bool
	historyLocked       atomic.Bool
	historySaveID       atomic.Uint64
	historyAck          chan command
	historyPrompted     atomic.Bool
	historyPending      atomic.Bool
	historyRequested    map[string]bool
	plainHistory        *plainHistoryPage
}

func newClient(c *cookies.Cookies) *messagix.Client {
	return messagix.NewClient(c, zerolog.Nop(), &messagix.Config{})
}
func (w *worker) connect(s *session) {
	if w.client != nil {
		return
	}
	if s == nil || s.Cookies == nil || s.Cookies.GetUserID() <= 0 {
		fail("Phiên Messenger không hợp lệ.")
		return
	}
	status("Messenger: đang tải thông tin kết nối trực tiếp…")
	c := newClient(s.Cookies)
	c.MessengerLite.SetNativeSession(s.Native)
	ctx, cancel := context.WithTimeout(context.Background(), 120*time.Second)
	defer cancel()
	expectedAccount := s.Cookies.GetUserID()
	user, initial, err := c.LoadMessagesPage(ctx)
	if err != nil {
		fail(loginFailure(err))
		return
	}
	if user.GetFBID() != expectedAccount {
		fail("Tài khoản trả về không khớp phiên đăng nhập. Đã dừng kết nối.")
		return
	}
	w.client, w.userID = c, user.GetFBID()
	w.history = s.History
	activeAccount.Store(strconv.FormatInt(w.userID, 10))
	emit(map[string]any{"event": "session", "session": session{Cookies: c.GetCookies(), Native: c.MessengerLite.GetNativeSession(), History: w.history}})
	w.handleTableHistory(initial, true)
	c.SetEventHandler(func(ctx context.Context, event any) {
		switch e := event.(type) {
		case *table.LSTable:
			w.handleTable(e)
			c.PostHandlePublishResponse(e)
		case *messagix.ConnectedEvent, *messagix.ReconnectedEvent:
			status("Messenger: đã kết nối kênh hội thoại.")
		case *messagix.TransientDisconnectEvent:
			emit(map[string]any{"event": "offline", "text": "Messenger đang kết nối lại…"})
		case *messagix.PermanentErrorEvent:
			emit(map[string]any{"event": "offline", "text": "Phiên Messenger bị ngắt. Cần khởi động lại hoặc đăng nhập lại."})
		}
	})
	if err = c.Connect(context.Background()); err != nil {
		fail("Không mở được kênh nhận tin Messenger.")
		return
	}
	if err = w.connectE2EE(); err != nil {
		fail("Messenger chưa kết nối được tin mã hóa. Không coi bản thử đã hoạt động đầy đủ.")
		return
	}
}
func (w *worker) connectE2EE() error {
	data := os.Getenv("CHATHUB_DATA")
	if data == "" {
		return errors.New("missing private data directory")
	}
	var err error
	w.store, err = sqlstore.New(context.Background(), "sqlite3", "file:"+filepath.ToSlash(filepath.Join(data, "messenger-keys.db"))+"?_foreign_keys=on&_busy_timeout=5000", waLog.Noop)
	if err != nil {
		return err
	}
	devices, err := w.store.GetAllDevices(context.Background())
	if err != nil {
		return err
	}
	device := w.store.NewDevice()
	isNew := true
	for _, d := range devices {
		if d.ID != nil && d.ID.User == strconv.FormatInt(w.userID, 10) {
			device, isNew = d, false
			break
		}
	}
	if isNew {
		if s := w.client.MessengerLite.GetNativeSession(); s != nil {
			device.FacebookUUID = s.DeviceID
		}
	}
	w.client.SetDevice(device)
	if isNew {
		if err = w.client.RegisterE2EE(context.Background(), w.userID); err != nil {
			return err
		}
		if err = device.Save(context.Background()); err != nil {
			return err
		}
	}
	w.e2ee, err = w.client.PrepareE2EEClient()
	if err != nil {
		return err
	}
	w.e2ee.AddEventHandler(w.handleE2EEEvent)
	return w.e2ee.Connect()
}
func (w *worker) send(c command) {
	errorEvent := map[string]any{"event": "send_error", "request_id": c.RequestID,
		"text": "Chưa xác nhận gửi Messenger. Giữ bản nháp và kiểm tra hội thoại trước khi gửi lại."}
	if validateSend(c) != nil || w.client == nil || !accountMatches(c.AccountID, w.userID) {
		emit(errorEvent)
		return
	}
	w.mu.RLock()
	kind, known := w.kinds[c.ThreadID]
	if kind.IsWhatsApp() && !w.metadata[c.ThreadID].route {
		known = false
	}
	w.mu.RUnlock()
	if !known {
		emit(errorEvent)
		return
	}
	ctx, cancel := context.WithTimeout(context.Background(), 45*time.Second)
	defer cancel()
	var id string
	if kind.IsWhatsApp() {
		if w.e2ee == nil || !w.e2ee.IsConnected() {
			emit(errorEvent)
			return
		}
		server := waTypes.MessengerServer
		if kind == table.ENCRYPTED_OVER_WA_GROUP {
			server = waTypes.GroupServer
		}
		resp, err := w.e2ee.SendFBMessage(ctx, waTypes.JID{User: c.ThreadID, Server: server}, makeTextMessage(c.Text), &waMsgApplication.MessageApplication_Metadata{})
		if err != nil {
			emit(errorEvent)
			return
		}
		id = resp.ID
	} else {
		if !w.client.IsConnected() {
			emit(errorEvent)
			return
		}
		thread, _ := strconv.ParseInt(c.ThreadID, 10, 64)
		otid := methods.GenerateEpochID()
		response, err := w.client.ExecuteTasks(ctx, &socket.SendMessageTask{ThreadId: thread, Otid: otid, Text: c.Text, SendType: 1, Source: 65536, SyncGroup: 1})
		if err != nil {
			emit(errorEvent)
			return
		}
		for _, replacement := range response.LSReplaceOptimsiticMessage {
			if replacement.OfflineThreadingId == strconv.FormatInt(otid, 10) {
				id = replacement.MessageId
			}
		}
		w.handleTable(response)
		w.client.PostHandlePublishResponse(response)
	}
	if id == "" {
		emit(errorEvent)
		return
	}
	emit(map[string]any{"event": "sent", "request_id": c.RequestID, "id": id})
}
func main() {
	globalLog.Logger = zerolog.Nop()
	w := &worker{kinds: make(map[string]table.ThreadType), titles: make(map[string]string), historyAck: make(chan command, 8)}
	defer func() {
		if w.browser != nil {
			w.browser.Close()
		}
		if w.e2ee != nil {
			w.e2ee.Disconnect()
		}
		if w.client != nil {
			w.client.Disconnect()
		}
		if w.store != nil {
			_ = w.store.Close()
		}
	}()
	emit(map[string]any{"event": "ready"})
	input := bufio.NewScanner(os.Stdin)
	input.Buffer(make([]byte, 4096), 2_000_000)
	for input.Scan() {
		var c command
		if json.Unmarshal(input.Bytes(), &c) != nil {
			fail("Lệnh Messenger không hợp lệ.")
			continue
		}
		switch c.Cmd {
		case "login":
			if !w.beginBrowserLogin() {
				return
			}
		case "auth":
			if !w.finishBrowserLogin() {
				return
			}
		case "cancel_login":
			return // Rust closes the worker's job, including any handed-off browser child.
		case "resume":
			w.connect(c.Session)
		case "send":
			if !w.sendBusy.CompareAndSwap(false, true) {
				emit(map[string]any{"event": "send_error", "request_id": c.RequestID, "text": "Đang chờ xác nhận tin Messenger trước. Giữ bản nháp và kiểm tra hội thoại."})
			} else {
				go func(c command) { defer w.sendBusy.Store(false); w.send(c) }(c)
			}
		case "history":
			w.beginHistory()
		case "refresh_metadata":
			w.refreshMetadata()
		case "restore_history":
			w.submitHistory(c)
		case "fetch_history":
			if accountMatches(c.AccountID, w.userID) {
				w.mu.RLock()
				kind, known := w.kinds[c.ThreadID]
				w.mu.RUnlock()
				if known && !kind.IsWhatsApp() {
					if id, err := strconv.ParseInt(c.ThreadID, 10, 64); err == nil && id > 0 {
						w.scheduleMetadataSync(nil, []int64{id}, true)
					}
				} else {
					w.startHistory()
				}
			}
		case "fetch_older":
			w.startOlderHistory(c)
		case "session_saved":
			if accountMatches(c.AccountID, w.userID) {
				select {
				case w.historyAck <- c:
				default:
				}
			}
		case "shutdown":
			return
		default:
			fail("Lệnh Messenger không hợp lệ.")
		}
	}
	if input.Err() != nil {
		fmt.Fprintln(os.Stderr, "Messenger command stream closed or too large")
	}
}
