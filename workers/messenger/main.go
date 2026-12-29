// SPDX-License-Identifier: AGPL-3.0-or-later
// Uses messagix/whatsmeow directly, with a hidden browser bridge for calls.
package main

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"net/url"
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

type messageQuote struct {
	ID       string `json:"id"`
	SenderID string `json:"sender_id"`
	Text     string `json:"text,omitempty"`
}

func (q *messageQuote) valid() bool {
	if q == nil {
		return true
	}
	sender, err := strconv.ParseInt(q.SenderID, 10, 64)
	return err == nil && sender > 0 && strings.TrimSpace(q.ID) != "" && len(q.ID) <= 512
}

func (q *messageQuote) plainReply() *socket.ReplyMetaData {
	if q == nil {
		return nil
	}
	sender, _ := strconv.ParseInt(q.SenderID, 10, 64)
	return &socket.ReplyMetaData{ReplyMessageId: q.ID, ReplySourceType: 1, ReplySender: sender}
}

func (q *messageQuote) encryptedMetadata() *waMsgApplication.MessageApplication_Metadata {
	meta := &waMsgApplication.MessageApplication_Metadata{}
	if q != nil {
		participant := waTypes.JID{User: q.SenderID, Server: waTypes.MessengerServer}.String()
		meta.QuotedMessage = &waMsgApplication.MessageApplication_Metadata_QuotedMessage{
			StanzaID: &q.ID, Participant: &participant,
		}
	}
	return meta
}

type command struct {
	Quote       *messageQuote     `json:"quote"`
	Muted       *bool             `json:"muted"`
	Enabled     *bool             `json:"enabled"`
	Cmd         string            `json:"cmd"`
	RequestID   string            `json:"request_id"`
	ThreadID    string            `json:"thread_id"`
	AccountID   string            `json:"account_id"`
	Text        string            `json:"text"`
	Fields      map[string]string `json:"fields"`
	Cookies     []browserCookie   `json:"cookies"`
	Session     *session          `json:"session"`
	Success     bool              `json:"success"`
	Before      int64             `json:"before"`
	Newer       bool              `json:"newer"`
	ReferenceID string            `json:"reference_id"`
	Cursor      string            `json:"cursor"`
	ThreadType  int64             `json:"thread_type"`
	MessageID   string            `json:"message_id"`
	MessageIDs  []string          `json:"message_ids"`
	Mode        string            `json:"mode"`
	CallID      string            `json:"call_id"`
	CallURL     string            `json:"call_url"`
	Incoming    bool              `json:"incoming"`
	FilePath    string            `json:"file_path"`
	Filename    string            `json:"filename"`
	Mime        string            `json:"mime"`
	ClientID    string            `json:"client_id"`
}

type session struct {
	DeviceJID string                   `json:"device_jid,omitempty"`
	Cookies   *cookies.Cookies         `json:"cookies"`
	Native    *metaTypes.NativeSession `json:"native"`
	History   *historyState            `json:"history,omitempty"`
}

// Upstream Cookies.MarshalJSON stores values only, so persist platform separately.
func (s session) MarshalJSON() ([]byte, error) {
	platform := metaTypes.Unset
	if s.Cookies != nil {
		platform = s.Cookies.Platform
	}
	return json.Marshal(struct {
		DeviceJID string                   `json:"device_jid,omitempty"`
		Cookies   *cookies.Cookies         `json:"cookies"`
		Native    *metaTypes.NativeSession `json:"native"`
		Platform  metaTypes.Platform       `json:"platform"`
		History   *historyState            `json:"history,omitempty"`
	}{s.DeviceJID, s.Cookies, s.Native, platform, s.History})
}

func (s *session) UnmarshalJSON(data []byte) error {
	var value struct {
		DeviceJID string                   `json:"device_jid,omitempty"`
		Cookies   *cookies.Cookies         `json:"cookies"`
		Native    *metaTypes.NativeSession `json:"native"`
		Platform  metaTypes.Platform       `json:"platform"`
		History   *historyState            `json:"history,omitempty"`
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
	s.DeviceJID = value.DeviceJID
	return nil
}

const (
	maxEmitBytes     = 1_900_000
	hardMaxEmitBytes = 1_950_000
)

var outputMu sync.Mutex
var activeAccount atomic.Value

func truncateUTF8Bytes(s string, maxBytes int) string {
	if maxBytes <= 0 || len(s) <= maxBytes {
		if maxBytes <= 0 {
			return ""
		}
		return s
	}
	cut := maxBytes
	for cut > 0 && !utf8.RuneStart(s[cut]) {
		cut--
	}
	return s[:cut]
}

func emit(v map[string]any) {
	payload := maps.Clone(v)
	payload["platform"] = "messenger"
	if account := activeAccount.Load(); account != nil {
		payload["account_id"] = account
	}
	outputMu.Lock()
	defer outputMu.Unlock()
	data, err := json.Marshal(payload)
	if err != nil {
		return
	}
	if len(data) > maxEmitBytes {
		switch payload["event"] {
		case "message":
			_, hadAttachments := payload["attachments"]
			delete(payload, "attachments")
			body, _ := payload["text"].(string)
			const suffix = "\n[Đính kèm vượt giới hạn hiển thị; mở trong Messenger để xem đầy đủ]"
			truncated := false
			if len(body) > maxEmitBytes/2 {
				body = truncateUTF8Bytes(body, maxEmitBytes/2)
				truncated = true
			}
			if hadAttachments || truncated {
				payload["text"] = body + suffix
			}
			data, err = json.Marshal(payload)
			if err != nil {
				return
			}
			if len(data) > maxEmitBytes {
				delete(payload, "avatar_url")
				delete(payload, "sender_avatar")
				data, err = json.Marshal(payload)
				if err != nil {
					return
				}
			}
		case "thread", "contact":
			delete(payload, "avatar_url")
			data, err = json.Marshal(payload)
			if err != nil {
				return
			}
		}
	}
	if len(data) > hardMaxEmitBytes {
		if payload["event"] == "session" {
			// Never crash the host IPC pipe with an oversized frame.
			fallback, fErr := json.Marshal(map[string]any{
				"platform":   "messenger",
				"account_id": payload["account_id"],
				"event":      "status",
				"text":       "Phiên Messenger vượt giới hạn lưu trữ an toàn.",
			})
			if fErr == nil {
				_, _ = os.Stdout.Write(append(fallback, '\n'))
			}
		}
		return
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
	if err != nil || id <= 0 || c.RequestID == "" || strings.TrimSpace(c.Text) == "" || utf8.RuneCountInString(c.Text) > 10000 || !c.Quote.valid() {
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

func sqliteKeysDSN(dataDir string) string {
	dbPath := filepath.ToSlash(filepath.Join(dataDir, "messenger-keys.db"))
	u := &url.URL{
		Scheme:   "file",
		Opaque:   escapeSQLiteURIPath(dbPath),
		RawQuery: "_foreign_keys=on&_busy_timeout=5000&_journal_mode=WAL",
	}
	return u.String()
}

func escapeSQLiteURIPath(path string) string {
	var b strings.Builder
	b.Grow(len(path))
	for i := 0; i < len(path); i++ {
		switch path[i] {
		case '%':
			b.WriteString("%25")
		case '?':
			b.WriteString("%3F")
		case '#':
			b.WriteString("%23")
		default:
			b.WriteByte(path[i])
		}
	}
	return b.String()
}

type tableWork struct {
	tbl               *table.LSTable
	historical        bool
	postHandle        bool
	allowPlainHistory bool
	done              chan struct{}
}

type msgOrigin struct {
	threadID  string
	senderID  string
	timestamp int64
	own       bool
}

type metadataWork struct {
	contacts     []int64
	threads      []int64
	metadataOnly bool
}

type worker struct {
	media  galleryServer
	ctx    context.Context
	cancel context.CancelFunc

	browser *browserLogin

	mu                  sync.RWMutex
	client              *messagix.Client
	e2ee                *whatsmeow.Client
	store               *sqlstore.Container
	userID              int64
	sessionCookies      *cookies.Cookies
	sessionNative       *metaTypes.NativeSession
	kinds               map[string]table.ThreadType
	titles              map[string]string
	contacts            map[string]contactMetadata
	coverRequests       map[string]bool
	viewingEncrypted    atomic.Bool
	presenceMu          sync.Mutex
	viewingPeer         atomic.Value
	metadata            map[string]threadMetadata
	participants        map[string][]string
	participantRoles    map[string]map[string]string
	pendingMappings     map[string]string
	cutoverOpen         map[string]int64
	reactionV2Literals  map[int64]string
	msgMeta             map[string]msgOrigin
	msgMetaOrder        []string
	stickerURLCache     map[string]string
	fetchedContacts     map[int64]bool
	fetchedThreads      map[int64]bool
	inFlightContacts    map[int64]bool
	inFlightThreads     map[int64]bool
	deferredContacts    []int64
	deferredThreads     []int64
	lastMetadataRefresh time.Time
	e2eeHistory         bool
	historyRequested    map[string]bool
	historyProgress     map[string]archiveProgress // owned by the historyBusy holder
	plainHistory        *plainHistoryPage
	threadBackfillRun   uint64
	activeCalls         map[string]activeCall
	ongoingCalls        map[string]string
	ongoingCallURLs     map[string]string

	// Serializes Lightspeed cursor & table mutations.
	lsMu         sync.Mutex
	tableMu      sync.Mutex
	tableQueue   []tableWork
	tableWake    chan struct{}
	tableRunning atomic.Bool

	// Bounded single-worker metadata queue.
	metaMu      sync.Mutex
	metaQueue   []metadataWork
	metaWake    chan struct{}
	metaRunning atomic.Bool

	// Connection & reconnect state.
	connectMu          sync.Mutex
	e2eeMu             sync.Mutex
	fullReconnectMu    sync.Mutex
	fullReconnectTimer *time.Timer
	fullReconnectTries atomic.Int32
	reconnectCooldown  time.Duration
	loadMessagesPage   func(context.Context, *messagix.Client) (metaTypes.UserInfo, *table.LSTable, error)
	reconnecting       atomic.Bool
	lastFullReconnect  time.Time
	e2eeReconnectTimer *time.Timer
	e2eeReconnectTries atomic.Int32
	e2eeLogoutRetried  atomic.Bool
	streamReplaced     atomic.Bool
	needsLocalDevice   atomic.Bool
	deviceJID          atomic.Value
	webEpoch           atomic.Uint64
	socketLive         atomic.Bool
	dgwConnected       atomic.Bool
	e2eeConnected      atomic.Bool

	// History & backup upload state.
	historyMu          sync.Mutex
	history            *historyState
	historyDirty       atomic.Bool
	historyBusy        atomic.Bool
	plainHistoryBusy   atomic.Bool
	interactiveWaiting atomic.Int32
	sendBusy           atomic.Bool
	historyLocked      atomic.Bool
	historySaveID      atomic.Uint64
	historyAck         chan command
	historyAckMu       sync.Mutex
	historyWaiters     map[string]chan bool
	historyPromptMu    sync.Mutex
	historyPrompted    bool
	historyWaiting     bool
	historyPending     atomic.Bool
	historyPriorityID  atomic.Value

	historyUploadMu        sync.Mutex
	historyBackupID        string
	historyBackupCheckedAt time.Time

	callBridgeMu     sync.Mutex
	callBridge       *messengerCallBridge
	embeddedCallID   string
	embeddedThreadID string
	callLaunchMu     sync.Mutex
	callLauncher     func(context.Context, string, string, *cookies.Cookies, string) error
	attachSendMu     sync.Mutex
}

func newWorker() *worker {
	ctx, cancel := context.WithCancel(context.Background())
	return &worker{
		ctx:              ctx,
		cancel:           cancel,
		kinds:            make(map[string]table.ThreadType),
		titles:           make(map[string]string),
		contacts:         make(map[string]contactMetadata),
		metadata:         make(map[string]threadMetadata),
		participants:     make(map[string][]string),
		participantRoles: make(map[string]map[string]string),
		pendingMappings:  make(map[string]string),
		cutoverOpen:      make(map[string]int64),
		stickerURLCache:  make(map[string]string),
		historyRequested: make(map[string]bool),
		activeCalls:      make(map[string]activeCall),
		ongoingCalls:     make(map[string]string),
		ongoingCallURLs:  make(map[string]string),
		tableWake:        make(chan struct{}, 1),
		metaWake:         make(chan struct{}, 1),
		historyAck:       make(chan command, 8),
		historyWaiters:   make(map[string]chan bool),
	}
}

func (w *worker) baseContext() context.Context {
	if w != nil && w.ctx != nil {
		return w.ctx
	}
	return context.Background()
}

func (w *worker) getClient() *messagix.Client {
	w.mu.RLock()
	defer w.mu.RUnlock()
	return w.client
}

func (w *worker) getE2EE() *whatsmeow.Client {
	w.mu.RLock()
	defer w.mu.RUnlock()
	return w.e2ee
}

func (w *worker) getUserID() int64 {
	w.mu.RLock()
	defer w.mu.RUnlock()
	return w.userID
}

func (w *worker) postHandlePublish(tbl *table.LSTable) {
	if tbl == nil {
		return
	}
	cli := w.getClient()
	if cli == nil {
		return
	}
	w.lsMu.Lock()
	cli.PostHandlePublishResponse(tbl)
	w.lsMu.Unlock()
}

func (w *worker) getCursor(syncGroup int64) string {
	cli := w.getClient()
	if cli == nil {
		return ""
	}
	w.lsMu.Lock()
	defer w.lsMu.Unlock()
	return cli.GetCursor(syncGroup)
}

func (w *worker) startTableLoop() {
	if !w.tableRunning.CompareAndSwap(false, true) {
		return
	}
	if w.tableWake == nil {
		w.tableWake = make(chan struct{}, 1)
	}
	go func() {
		defer w.tableRunning.Store(false)
		ctx := w.baseContext()
		for {
			w.tableMu.Lock()
			var item tableWork
			var hasItem bool
			if len(w.tableQueue) > 0 {
				item = w.tableQueue[0]
				w.tableQueue[0] = tableWork{}
				w.tableQueue = w.tableQueue[1:]
				hasItem = true
			}
			w.tableMu.Unlock()
			if !hasItem {
				select {
				case <-w.tableWake:
					continue
				case <-ctx.Done():
					return
				}
			}
			if ctx.Err() == nil && item.tbl != nil {
				w.handleTableInternal(item.tbl, item.historical, item.allowPlainHistory)
				if item.postHandle {
					w.postHandlePublish(item.tbl)
				}
			}
			if item.done != nil {
				close(item.done)
			}
		}
	}()
}

func (w *worker) enqueueTable(tbl *table.LSTable, historical, postHandle, allowPlainHistory bool) {
	if tbl == nil {
		return
	}
	if !w.tableRunning.Load() {
		w.handleTableInternal(tbl, historical, allowPlainHistory)
		if postHandle {
			w.postHandlePublish(tbl)
		}
		return
	}
	w.tableMu.Lock()
	w.tableQueue = append(w.tableQueue, tableWork{
		tbl:               tbl,
		historical:        historical,
		postHandle:        postHandle,
		allowPlainHistory: allowPlainHistory,
	})
	w.tableMu.Unlock()
	select {
	case w.tableWake <- struct{}{}:
	default:
	}
}

func (w *worker) syncTable(ctx context.Context, tbl *table.LSTable, historical, postHandle, allowPlainHistory bool) {
	if tbl == nil {
		return
	}
	if !w.tableRunning.Load() {
		w.handleTableInternal(tbl, historical, allowPlainHistory)
		if postHandle {
			w.postHandlePublish(tbl)
		}
		return
	}
	done := make(chan struct{})
	w.tableMu.Lock()
	w.tableQueue = append(w.tableQueue, tableWork{
		tbl:               tbl,
		historical:        historical,
		postHandle:        postHandle,
		allowPlainHistory: allowPlainHistory,
		done:              done,
	})
	w.tableMu.Unlock()
	select {
	case w.tableWake <- struct{}{}:
	default:
	}
	select {
	case <-done:
	case <-ctx.Done():
	case <-w.baseContext().Done():
	}
}

func (w *worker) close() {
	w.media.close()
	if w.cancel != nil {
		w.cancel()
	}
	w.stopCallBridge("shutdown")
	if w.browser != nil {
		w.browser.Close()
		w.browser = nil
	}
	w.fullReconnectMu.Lock()
	if w.fullReconnectTimer != nil {
		w.fullReconnectTimer.Stop()
		w.fullReconnectTimer = nil
	}
	w.fullReconnectMu.Unlock()
	w.e2eeMu.Lock()
	if w.e2eeReconnectTimer != nil {
		w.e2eeReconnectTimer.Stop()
		w.e2eeReconnectTimer = nil
	}
	w.e2eeMu.Unlock()

	w.mu.Lock()
	e2ee := w.e2ee
	client := w.client
	store := w.store
	w.e2ee = nil
	w.client = nil
	w.store = nil
	w.mu.Unlock()

	if e2ee != nil {
		e2ee.Disconnect()
	}
	if client != nil {
		client.SetEventHandler(nil)
		client.Disconnect()
	}
	if store != nil {
		_ = store.Close()
	}
}

func newClient(c *cookies.Cookies) *messagix.Client {
	return messagix.NewClient(c, zerolog.Nop(), &messagix.Config{})
}

func (w *worker) startConnect(s *session) {
	w.stopCallBridge("account_switch")
	go w.connect(s)
}

func (w *worker) connect(s *session) {
	w.connectMu.Lock()
	defer w.connectMu.Unlock()
	if w.getClient() != nil {
		return
	}
	if s == nil || s.Cookies == nil || s.Cookies.GetUserID() <= 0 {
		fail("Phiên Messenger không hợp lệ.")
		return
	}
	if w.baseContext().Err() != nil {
		return
	}
	w.startTableLoop()
	status("Messenger: đang tải thông tin kết nối trực tiếp…")
	c := newClient(s.Cookies)
	c.MessengerLite.SetNativeSession(s.Native)
	ctx, cancel := context.WithTimeout(w.baseContext(), 120*time.Second)
	defer cancel()
	expectedAccount := s.Cookies.GetUserID()
	w.deviceJID.Store(s.DeviceJID)
	user, initial, err := c.LoadMessagesPage(ctx)
	if err != nil {
		if w.baseContext().Err() != nil {
			return
		}
		if isFatalSessionError(err) {
			fail(loginFailure(err))
			return
		}
		w.mu.Lock()
		w.userID, w.sessionCookies, w.sessionNative = expectedAccount, s.Cookies, s.Native
		w.mu.Unlock()
		w.historyMu.Lock()
		w.history = s.History
		w.historyMu.Unlock()
		delay := 5 * time.Second
		if errors.Is(err, httpclient.ErrRateLimited) {
			delay = time.Minute
		}
		w.channelInterrupted("Messenger chưa tải được phiên, đang tự thử lại…")
		w.scheduleFullReconnect(delay)
		return
	}
	if user.GetFBID() != expectedAccount {
		fail("Tài khoản trả về không khớp phiên đăng nhập. Đã dừng kết nối.")
		return
	}

	w.historyMu.Lock()
	w.history = s.History
	w.historyMu.Unlock()

	w.mu.Lock()
	w.client = c
	w.userID = user.GetFBID()
	w.sessionCookies = c.GetCookies()
	w.sessionNative = c.MessengerLite.GetNativeSession()
	w.mu.Unlock()

	w.socketLive.Store(false)
	w.emitSession(c)

	w.installClientEventHandler(c)
	w.syncTable(ctx, initial, true, false, false)
	if name := strings.TrimSpace(user.GetName()); name != "" {
		emit(map[string]any{"event": "contact", "id": strconv.FormatInt(user.GetFBID(), 10), "name": name, "account_profile": true})
	}

	if err = c.Connect(w.baseContext()); err != nil {
		w.mu.Lock()
		if w.client == c {
			w.client = nil
		}
		w.mu.Unlock()
		if w.baseContext().Err() == nil {
			w.channelInterrupted("Không mở được kênh nhận tin Messenger, đang tự thử lại…")
			w.scheduleFullReconnect(5 * time.Second)
		}
		return
	}
	if err = w.connectE2EE(false); err != nil {
		if w.baseContext().Err() != nil {
			return
		}
		if errors.Is(err, messagix.ErrICDCUnauthorized) {
			status("Messenger: kênh mã hóa cần làm mới phiên; đang thử kết nối lại…")
			go w.fullReconnect()
			return
		}
		status("Messenger: chưa kết nối được kênh mã hóa ngay lập tức; đang tự thử lại…")
		w.scheduleE2EEReconnect(false)
	}
}

func (w *worker) preferredDevice() string {
	id, _ := w.deviceJID.Load().(string)
	return id
}

func (w *worker) emitSession(c *messagix.Client) {
	if w.getClient() != c || w.baseContext().Err() != nil {
		return
	}
	account := strconv.FormatInt(w.getUserID(), 10)
	activeAccount.Store(account)
	wipeCallProfileIfAccountChanged(os.Getenv("CHATHUB_DATA"), account)
	w.historyMu.Lock()
	hist := w.history
	w.historyMu.Unlock()
	emit(map[string]any{"event": "session", "session": session{DeviceJID: w.preferredDevice(), Cookies: c.GetCookies(), Native: c.MessengerLite.GetNativeSession(), History: hist}})
}

func (w *worker) reportChannels(kind, msg string) {
	web, encrypted := w.dgwConnected.Load(), w.e2eeConnected.Load()
	if web && encrypted {
		w.fullReconnectTries.Store(0)
	}
	emit(map[string]any{"event": kind, "text": msg, "web_ready": web, "encrypted_ready": encrypted})
}

func (w *worker) channelInterrupted(msg string) {
	kind := "offline"
	if w.dgwConnected.Load() || w.e2eeConnected.Load() {
		kind = "status"
	}
	w.reportChannels(kind, msg)
}

// A loaded inbox does not mean the live socket has completed its handshake.
func (w *worker) watchWebSocket(c *messagix.Client) {
	epoch := w.webEpoch.Add(1)
	time.AfterFunc(60*time.Second, func() {
		if w.baseContext().Err() == nil && w.webEpoch.Load() == epoch && w.getClient() == c && !w.dgwConnected.Load() {
			w.scheduleFullReconnect(3 * time.Second)
		}
	})
}

func (w *worker) installClientEventHandler(c *messagix.Client) {
	w.watchWebSocket(c)
	c.SetEventHandler(func(ctx context.Context, event any) {
		if w.getClient() != c {
			return
		}
		switch e := event.(type) {
		case *table.LSTable:
			historical := !w.socketLive.Load()
			w.enqueueTable(e, historical, true, true)
		case *messagix.ConnectedEvent:
			w.socketLive.Store(true)
			w.dgwConnected.Store(true)
			w.webEpoch.Add(1)
			msg := "Messenger: đã kết nối kênh hội thoại."
			if w.e2eeConnected.Load() {
				msg = "Messenger đã kết nối, có kênh mã hóa."
			}
			w.reportChannels("connected", msg)
			w.drainDeferredMetadata()
			go w.backfillInboxThreads(c)
		case *messagix.ReconnectedEvent:
			w.socketLive.Store(true)
			w.dgwConnected.Store(true)
			w.webEpoch.Add(1)
			w.reportChannels("connected", "Messenger: đã kết nối lại kênh hội thoại.")
			w.drainDeferredMetadata()
			go w.backfillInboxThreads(c)
		case *messagix.TransientDisconnectEvent:
			w.socketLive.Store(false)
			if w.dgwConnected.Swap(false) {
				w.watchWebSocket(c)
			}
			w.channelInterrupted("Kênh hội thoại Messenger đang kết nối lại…")
			if errors.Is(e.Err, messagix.ErrFatalSocketSyncError) {
				go w.fullReconnect()
			}
		case *messagix.PermanentErrorEvent:
			w.socketLive.Store(false)
			w.dgwConnected.Store(false)
			w.channelInterrupted("Phiên Messenger bị ngắt. Đang thử mở lại phiên…")
			w.scheduleFullReconnect(5 * time.Second)
		}
	})
}

const (
	defaultFullReconnectCooldown = 30 * time.Second
	maxFullReconnectAttempts     = 6
)

func (w *worker) getReconnectCooldown() time.Duration {
	if w != nil && w.reconnectCooldown > 0 {
		return w.reconnectCooldown
	}
	return defaultFullReconnectCooldown
}

func isFatalSessionError(err error) bool {
	return errors.Is(err, httpclient.ErrChallengeRequired) ||
		errors.Is(err, httpclient.ErrCheckpointRequired) ||
		errors.Is(err, httpclient.ErrConsentRequired) ||
		errors.Is(err, httpclient.ErrTokenInvalidated)
}

func (w *worker) scheduleFullReconnect(delay time.Duration) bool {
	if w.baseContext().Err() != nil {
		return false
	}
	w.fullReconnectMu.Lock()
	if w.baseContext().Err() != nil {
		w.fullReconnectMu.Unlock()
		return false
	}
	if w.fullReconnectTimer != nil {
		w.fullReconnectMu.Unlock()
		return true
	}
	attempt := w.fullReconnectTries.Add(1)
	if attempt > maxFullReconnectAttempts {
		w.fullReconnectMu.Unlock()
		w.channelInterrupted("Messenger không tự kết nối lại được sau nhiều lần thử. Mở Cài đặt để thử lại hoặc đăng nhập lại.")
		return false
	}
	if delay <= 0 {
		cooldown := w.getReconnectCooldown()
		pad := min(cooldown/10, time.Second)
		if pad < time.Millisecond {
			pad = time.Millisecond
		}
		if cooldown < defaultFullReconnectCooldown {
			delay = cooldown + pad
		} else {
			backoff := min(time.Duration(1<<min(attempt+4, 9))*time.Second, 5*time.Minute)
			delay = max(backoff, cooldown+pad)
		}
	}
	var timer *time.Timer
	timer = time.AfterFunc(delay, func() {
		w.fullReconnectMu.Lock()
		if w.fullReconnectTimer == timer {
			w.fullReconnectTimer = nil
		}
		w.fullReconnectMu.Unlock()
		if w.baseContext().Err() != nil {
			return
		}
		w.fullReconnect()
	})
	w.fullReconnectTimer = timer
	w.fullReconnectMu.Unlock()
	return true
}

func (w *worker) fullReconnect() {
	if w.baseContext().Err() != nil {
		return
	}
	if !w.reconnecting.CompareAndSwap(false, true) {
		return
	}
	shouldRetry, retryDelay := w.runFullReconnect()
	w.reconnecting.Store(false)
	if shouldRetry {
		w.scheduleFullReconnect(retryDelay)
	}
}

func (w *worker) runFullReconnect() (bool, time.Duration) {
	w.connectMu.Lock()
	defer w.connectMu.Unlock()
	if w.baseContext().Err() != nil {
		return false, 0
	}
	cooldown := w.getReconnectCooldown()
	pad := min(cooldown/10, time.Second)
	if pad < time.Millisecond {
		pad = time.Millisecond
	}
	if !w.lastFullReconnect.IsZero() {
		since := time.Since(w.lastFullReconnect)
		if since < cooldown {
			return true, cooldown - since + pad
		}
		if since > 5*time.Minute {
			w.fullReconnectTries.Store(0)
		}
	}
	w.fullReconnectMu.Lock()
	if w.fullReconnectTimer != nil {
		w.fullReconnectTimer.Stop()
		w.fullReconnectTimer = nil
	}
	w.fullReconnectMu.Unlock()
	w.lastFullReconnect = time.Now()

	w.mu.Lock()
	savedCookies := w.sessionCookies
	savedNative := w.sessionNative
	expectedUser := w.userID
	if savedCookies == nil || expectedUser <= 0 {
		w.mu.Unlock()
		return false, 0
	}
	oldClient := w.client
	oldE2EE := w.e2ee
	w.client = nil
	w.e2ee = nil
	w.mu.Unlock()

	w.e2eeMu.Lock()
	if w.e2eeReconnectTimer != nil {
		w.e2eeReconnectTimer.Stop()
		w.e2eeReconnectTimer = nil
	}
	w.e2eeMu.Unlock()

	w.socketLive.Store(false)
	w.dgwConnected.Store(false)
	w.e2eeConnected.Store(false)
	w.channelInterrupted("Messenger đang làm mới kết nối và đồng bộ lại…")

	if oldE2EE != nil {
		oldE2EE.Disconnect()
	}
	if oldClient != nil {
		oldClient.SetEventHandler(nil)
		oldClient.Disconnect()
	}

	c := newClient(savedCookies)
	c.MessengerLite.SetNativeSession(savedNative)
	ctx, cancel := context.WithTimeout(w.baseContext(), 90*time.Second)
	defer cancel()
	var (
		user    metaTypes.UserInfo
		initial *table.LSTable
		err     error
	)
	if w.loadMessagesPage != nil {
		user, initial, err = w.loadMessagesPage(ctx, c)
	} else {
		user, initial, err = c.LoadMessagesPage(ctx)
	}
	if err != nil {
		if w.baseContext().Err() != nil {
			return false, 0
		}
		emit(map[string]any{"event": "offline", "text": loginFailure(err)})
		if isFatalSessionError(err) {
			return false, 0
		}
		if errors.Is(err, httpclient.ErrRateLimited) {
			return true, max(cooldown+pad, 60*time.Second)
		}
		return true, 0
	}
	if user.GetFBID() != expectedUser {
		emit(map[string]any{"event": "offline", "text": "Tài khoản trả về không khớp phiên hiện tại. Cần đăng nhập lại."})
		return false, 0
	}

	w.mu.Lock()
	w.client = c
	w.e2ee = nil
	w.sessionCookies = c.GetCookies()
	w.sessionNative = c.MessengerLite.GetNativeSession()
	w.mu.Unlock()

	w.emitSession(c)
	w.installClientEventHandler(c)
	w.syncTable(ctx, initial, true, false, false)

	if err = c.Connect(w.baseContext()); err != nil {
		w.mu.Lock()
		if w.client == c {
			w.client = nil
		}
		w.mu.Unlock()
		c.SetEventHandler(nil)
		c.Disconnect()
		if w.baseContext().Err() == nil {
			emit(map[string]any{"event": "offline", "text": "Không mở lại được kênh nhận tin Messenger."})
			return true, 0
		}
		return false, 0
	}
	if err = w.connectE2EE(false); err != nil && w.baseContext().Err() == nil {
		if errors.Is(err, messagix.ErrICDCUnauthorized) {
			return true, 0
		}
		w.scheduleE2EEReconnect(false)
	}
	return false, 0
}

func (w *worker) scheduleE2EEReconnect(resetDevice bool) {
	if w.baseContext().Err() != nil {
		return
	}
	attempt := w.e2eeReconnectTries.Add(1)
	if attempt > 8 {
		w.channelInterrupted("Kênh mã hóa Messenger không tự kết nối lại được. Hãy đăng nhập lại.")
		return
	}
	backoff := min(time.Duration(1<<min(attempt, 8))*time.Second, 5*time.Minute)
	w.e2eeMu.Lock()
	if w.e2eeReconnectTimer != nil {
		w.e2eeReconnectTimer.Stop()
	}
	w.e2eeReconnectTimer = time.AfterFunc(backoff, func() {
		if w.baseContext().Err() != nil || w.reconnecting.Load() || w.e2eeConnected.Load() {
			return
		}
		if err := w.connectE2EE(resetDevice); err != nil && w.baseContext().Err() == nil {
			if errors.Is(err, messagix.ErrICDCUnauthorized) {
				go w.fullReconnect()
				return
			}
			w.scheduleE2EEReconnect(false)
		}
	})
	w.e2eeMu.Unlock()
}

func (w *worker) connectE2EE(resetDevice bool) error {
	w.e2eeMu.Lock()
	defer w.e2eeMu.Unlock()

	if w.baseContext().Err() != nil {
		return w.baseContext().Err()
	}
	client := w.getClient()
	userID := w.getUserID()
	if client == nil || userID <= 0 {
		return errors.New("missing Messenger client")
	}

	w.mu.Lock()
	oldE2EE := w.e2ee
	store := w.store
	w.e2ee = nil
	w.mu.Unlock()
	if oldE2EE != nil {
		oldE2EE.Disconnect()
	}

	if store == nil {
		data := os.Getenv("CHATHUB_DATA")
		if data == "" {
			return errors.New("missing private data directory")
		}
		dbCtx, dbCancel := context.WithTimeout(w.baseContext(), 15*time.Second)
		var err error
		store, err = sqlstore.New(dbCtx, "sqlite3", sqliteKeysDSN(data), waLog.Noop)
		dbCancel()
		if err != nil {
			return err
		}
		w.mu.Lock()
		w.store = store
		w.mu.Unlock()
	}

	opCtx, opCancel := context.WithTimeout(w.baseContext(), 45*time.Second)
	defer opCancel()

	devices, err := store.GetAllDevices(opCtx)
	if err != nil {
		return err
	}
	userStr := strconv.FormatInt(userID, 10)
	device := store.NewDevice()
	isNew := true
	preferred := w.preferredDevice()
	fresh := w.needsLocalDevice.Load()
	for _, d := range devices {
		if d.ID == nil || d.ID.User != userStr || fresh || (preferred != "" && d.ID.String() != preferred) {
			continue
		}
		if resetDevice {
			if err := d.Delete(opCtx); err != nil {
				return err
			}
			break
		}
		device, isNew = d, false
		break
	}
	if isNew && !fresh && preferred == "" {
		if s := client.MessengerLite.GetNativeSession(); s != nil {
			device.FacebookUUID = s.DeviceID
		}
	}
	client.SetDevice(device)
	if isNew {
		if err = client.RegisterE2EE(opCtx, userID); err != nil {
			return err
		}
		if err = device.Save(opCtx); err != nil {
			return err
		}
	}
	if device.ID == nil {
		return errors.New("missing registered device")
	}
	if device.ID.String() != preferred {
		w.deviceJID.Store(device.ID.String())
		w.emitSession(client)
	}
	w.needsLocalDevice.Store(false)
	e2ee, err := client.PrepareE2EEClient()
	if err != nil {
		return err
	}
	e2ee.SynchronousAck = true
	e2ee.EnableDecryptedEventBuffer = true
	e2ee.AddEventHandler(func(event any) {
		if w.getE2EE() == e2ee && w.baseContext().Err() == nil {
			w.handleE2EEEvent(event)
		}
	})

	w.mu.Lock()
	if w.client != client {
		w.mu.Unlock()
		return errors.New("retired Messenger client")
	}
	w.e2ee = e2ee
	w.mu.Unlock()

	if err = e2ee.Connect(); err != nil {
		w.mu.Lock()
		if w.e2ee == e2ee {
			w.e2ee = nil
		}
		w.mu.Unlock()
		return err
	}
	return nil
}

func (w *worker) send(c command) {
	errorEvent := map[string]any{"event": "send_error", "request_id": c.RequestID,
		"text": "Chưa xác nhận gửi Messenger. Giữ bản nháp và kiểm tra hội thoại trước khi gửi lại."}
	client := w.getClient()
	userID := w.getUserID()
	if validateSend(c) != nil || client == nil || !accountMatches(c.AccountID, userID) {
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
	ctx, cancel := context.WithTimeout(w.baseContext(), 45*time.Second)
	defer cancel()
	var id string
	if kind.IsWhatsApp() {
		e2ee := w.getE2EE()
		if e2ee == nil || !e2ee.IsConnected() {
			emit(errorEvent)
			return
		}
		server := waTypes.MessengerServer
		if kind == table.ENCRYPTED_OVER_WA_GROUP {
			server = waTypes.GroupServer
		}
		otid := methods.GenerateEpochID()
		messageID := strconv.FormatInt(otid, 10)
		waMsg := makeTextMessage(c.Text)
		waMeta := c.Quote.encryptedMetadata()
		chatJID := waTypes.JID{User: c.ThreadID, Server: server}
		resp, err := e2ee.SendFBMessage(ctx, chatJID, waMsg, waMeta, whatsmeow.SendRequestExtra{ID: messageID})
		if err != nil {
			emit(errorEvent)
			return
		}
		id = resp.ID
		if id != "" && kind == table.ENCRYPTED_OVER_WA_ONE_TO_ONE && len(waMeta.GetFrankingKey()) > 0 {
			w.uploadSentE2EEToHistory(chatJID, id, waMsg, waMeta)
		}
	} else {
		if !client.IsConnected() {
			emit(errorEvent)
			return
		}
		thread, _ := strconv.ParseInt(c.ThreadID, 10, 64)
		otid := methods.GenerateEpochID()
		response, err := client.ExecuteTasks(ctx, &socket.SendMessageTask{ThreadId: thread, Otid: otid, Text: c.Text, SendType: 1, Source: 65536, SyncGroup: 1, ReplyMetaData: c.Quote.plainReply()})
		if err != nil {
			emit(errorEvent)
			return
		}
		if response != nil {
			for _, replacement := range response.LSReplaceOptimsiticMessage {
				if replacement.OfflineThreadingId == strconv.FormatInt(otid, 10) {
					id = replacement.MessageId
				}
			}
			w.syncTable(ctx, response, false, true, false)
		}
	}
	if id == "" {
		emit(errorEvent)
		return
	}
	emit(map[string]any{"event": "sent", "request_id": c.RequestID, "id": id})
}

func main() {
	globalLog.Logger = zerolog.Nop()
	w := newWorker()
	defer w.close()
	emit(map[string]any{"event": "ready"})
	input := bufio.NewScanner(os.Stdin)
	input.Buffer(make([]byte, 4096), 8_000_000)
	for input.Scan() {
		var c command
		if json.Unmarshal(input.Bytes(), &c) != nil {
			fail("Lệnh Messenger không hợp lệ.")
			continue
		}
		switch c.Cmd {
		case "login":
			w.stopCallBridge("account_switch")
			if !w.beginBrowserLogin() {
				return
			}
		case "login_webview":
			w.stopCallBridge("account_switch")
			if !w.beginWebViewLogin() {
				return
			}
		case "auth":
			if !w.finishBrowserLogin() {
				return
			}
		case "auth_cookies":
			if !w.finishWebViewLogin(c.Cookies) {
				return
			}
		case "cancel_login":
			return // Rust closes the worker's job, including any handed-off browser child.
		case "resume":
			w.startConnect(c.Session)
		case "send":
			if !w.sendBusy.CompareAndSwap(false, true) {
				emit(map[string]any{"event": "send_error", "request_id": c.RequestID, "text": "Đang chờ xác nhận tin Messenger trước. Giữ bản nháp và kiểm tra hội thoại."})
			} else {
				go func(c command) { defer w.sendBusy.Store(false); w.send(c) }(c)
			}
		case "recall_message":
			go w.recall(c)
		case "send_attachment":
			go w.sendAttachment(c)
		case "history":
			go w.beginHistory(true)
		case "cancel_history":
			w.cancelHistoryPrompt()
		case "refresh_metadata":
			w.refreshMetadata()
		case "restore_history":
			w.submitHistory(c)
		case "fetch_history":
			if accountMatches(c.AccountID, w.getUserID()) {
				w.mu.RLock()
				kind, known := w.kinds[c.ThreadID]
				w.mu.RUnlock()
				if !known && c.ThreadType != 0 {
					kind = table.ThreadType(c.ThreadType)
					known = true
				}
				if known && !kind.IsWhatsApp() {
					if id, err := strconv.ParseInt(c.ThreadID, 10, 64); err == nil && id > 0 {
						w.scheduleMetadataSync(nil, []int64{id}, true)
					}
				} else {
					w.startHistoryFor(c.ThreadID)
				}
			}
		case "fetch_cover":
			w.requestProfileCover(c)
		case "fetch_older":
			w.startOlderHistory(c)
		case "set_thread_mute":
			go w.setThreadMute(c)
		case "viewed_messages":
			go w.sendReadReceipt(c)
		case "set_viewing_encrypted":
			if c.Enabled != nil && accountMatches(c.AccountID, w.getUserID()) {
				peer := ""
				w.mu.RLock()
				if *c.Enabled && w.kinds[c.ThreadID] == table.ENCRYPTED_OVER_WA_ONE_TO_ONE {
					peer = firstNonempty(w.metadata[c.ThreadID].peerID, c.ThreadID)
				}
				w.mu.RUnlock()
				previousPeer := w.viewingPeer.Swap(peer)
				if w.viewingEncrypted.Swap(*c.Enabled) != *c.Enabled || previousPeer != peer {
					go w.updateViewingPresence()
				}
			}
		case "open_call", "listen_calls":
			go w.openCall(c)
		case "end_call":
			go w.endCall(c)
		case "set_call_mute":
			go w.setCallMute(c)
		case "set_call_camera":
			go w.setCallCamera(c)
		case "set_call_screen_share":
			go w.setCallScreenShare(c)
		case "logout":
			return
		case "reject_call":
			go w.rejectCall(c)
		case "session_saved":
			if accountMatches(c.AccountID, w.getUserID()) {
				w.deliverHistoryAck(c)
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
