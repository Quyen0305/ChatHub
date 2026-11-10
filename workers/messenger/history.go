// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"context"
	"errors"
	"fmt"
	"sort"
	"strconv"
	"time"

	"go.mau.fi/mautrix-meta/pkg/messagix/securehistory"
	"go.mau.fi/mautrix-meta/pkg/messagix/socket"
	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waArmadilloBackupMessage"
	"go.mau.fi/whatsmeow/proto/waConsumerApplication"
	"go.mau.fi/whatsmeow/proto/waMsgApplication"
	waTypes "go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
)

// Stored only inside the existing DPAPI-protected Messenger session by the host.
// The PIN and recovery code are never serialized here.
type historyState struct {
	AccountID string                `json:"account_id"`
	Device    *securehistory.Device `json:"device"`
}

func validHistoryPIN(pin []byte) bool {
	if len(pin) != 6 {
		return false
	}
	for _, c := range pin {
		if c < '0' || c > '9' {
			return false
		}
	}
	return true
}

func historyStep(message string, notice bool) map[string]any {
	fields := []map[string]any{}
	kind := "user_input"
	if notice {
		kind = "notice"
	} else {
		fields = append(fields, map[string]any{"id": "pin", "name": "PIN bộ nhớ an toàn Messenger (6 chữ số)", "type": "password", "max_length": 6, "input_mode": "numeric"})
		message += "\n\nNhập PIN bạn đã thiết lập trong Messenger để mở lịch sử mã hóa đầu cuối. Đóng để tiếp tục nhắn tin mà chưa khôi phục. ChatHub không lưu PIN."
	}
	return map[string]any{"event": "login", "history": true, "step": map[string]any{"type": kind, "instructions": message, "submit_label": "Khôi phục lịch sử", "user_input": map[string]any{"fields": fields}}}
}

func historyFailure(err error) (string, bool) {
	if errors.Is(err, securehistory.ErrNoPINBackup) {
		return "Messenger chưa có bản sao bộ nhớ an toàn bằng PIN. Kiểm tra mục Bộ nhớ an toàn trên ứng dụng Messenger chính thức.", true
	}
	var recovery *securehistory.RecoveryError
	if errors.As(err, &recovery) && recovery.AttemptsRemaining != nil {
		if *recovery.AttemptsRemaining <= 0 {
			return "Messenger báo đã hết lượt thử PIN. Hãy kiểm tra hoặc khôi phục bộ nhớ an toàn trong ứng dụng chính thức.", true
		}
		return fmt.Sprintf("Messenger chưa xác nhận PIN. Còn %d lượt thử theo máy chủ; chỉ thử lại khi chắc chắn mã đúng.", *recovery.AttemptsRemaining), false
	}
	return "Chưa khôi phục được lịch sử mã hóa. Kiểm tra kết nối và PIN bộ nhớ an toàn. Tin nhắn mới vẫn tiếp tục được nhận.", false
}

func (w *worker) beginHistory() {
	if w.client == nil || w.e2ee == nil || !w.e2ee.IsConnected() {
		status("Đang chờ kênh mã hóa Messenger để mở bộ nhớ an toàn.")
		return
	}
	if w.historyBusy.Load() {
		status("Messenger đang xử lý lịch sử mã hóa…")
		return
	}
	if w.historyLocked.Load() {
		emit(historyStep("Messenger báo đã hết lượt thử PIN. Kiểm tra bộ nhớ an toàn trong ứng dụng chính thức.", true))
		return
	}
	w.historyMu.Lock()
	state := w.history
	w.historyMu.Unlock()
	if state != nil && state.Device != nil {
		if state.Device.ID == "" {
			emit(historyStep("Lượt đăng ký bộ nhớ an toàn trước chưa được Messenger xác nhận. ChatHub đã dừng để tránh đăng ký lặp; kiểm tra các thiết bị trong bộ nhớ an toàn Messenger trước khi xử lý lại.", true))
			return
		}
		w.startHistory()
		return
	}
	emit(historyStep("Khôi phục lịch sử Messenger trên thiết bị này.", false))
}

func (w *worker) submitHistory(c command) {
	pin := []byte(c.Fields["pin"])
	delete(c.Fields, "pin")
	if !accountMatches(c.AccountID, w.userID) || w.client == nil || w.e2ee == nil || !w.e2ee.IsConnected() {
		clear(pin)
		status("Phiên khôi phục không còn hợp lệ. Chọn Khôi phục lịch sử lại.")
		return
	}
	if w.historyLocked.Load() {
		clear(pin)
		emit(historyStep("Messenger báo đã hết lượt thử PIN.", true))
		return
	}
	if !validHistoryPIN(pin) {
		clear(pin)
		emit(historyStep("PIN phải gồm đúng 6 chữ số.", false))
		return
	}
	if !w.historyBusy.CompareAndSwap(false, true) {
		clear(pin)
		return
	}
	go func() {
		defer w.finishHistory()
		defer clear(pin)
		ctx, cancel := context.WithTimeout(context.Background(), 90*time.Second)
		defer cancel()
		if err := w.restoreHistory(ctx, pin); err != nil {
			message, notice := historyFailure(err)
			if notice {
				var recovery *securehistory.RecoveryError
				if errors.As(err, &recovery) {
					w.historyLocked.Store(true)
				}
			}
			w.historyMu.Lock()
			pending := w.history != nil && w.history.Device != nil && w.history.Device.ID == ""
			w.historyMu.Unlock()
			if pending {
				message = "Messenger chưa xác nhận đăng ký bộ nhớ an toàn. Đã giữ trạng thái chờ và dừng thử lại tự động để tránh đăng ký lặp."
				notice = true
			}
			emit(historyStep(message, notice))
			return
		}
		emit(map[string]any{"event": "history_done", "text": "Đã mở bộ nhớ an toàn. Đang tải lịch sử Messenger…"})
		w.fetchKnownHistory("")
	}()
}

func (w *worker) saveHistory(ctx context.Context) error {
	id := fmt.Sprintf("history-%d", w.historySaveID.Add(1))
	w.historyMu.Lock()
	state := w.history
	emit(map[string]any{"event": "session", "request_id": id, "session": session{Cookies: w.client.GetCookies(), Native: w.client.MessengerLite.GetNativeSession(), History: state}})
	w.historyMu.Unlock()
	timeout := time.NewTimer(10 * time.Second)
	defer timeout.Stop()
	for {
		select {
		case ack := <-w.historyAck:
			if ack.RequestID != id {
				continue
			}
			if !ack.Success {
				return errors.New("protected history save failed")
			}
			return nil
		case <-timeout.C:
			return errors.New("protected history save not acknowledged")
		case <-ctx.Done():
			return ctx.Err()
		}
	}
}

func (w *worker) restoreHistory(ctx context.Context, pin []byte) error {
	w.historyMu.Lock()
	state := w.history
	w.historyMu.Unlock()
	if state != nil && state.Device != nil {
		if state.AccountID != strconv.FormatInt(w.userID, 10) || state.Device.ID == "" {
			return errors.New("unconfirmed history enrollment")
		}
		return w.saveHistory(ctx)
	}
	history := w.client.GetSecureHistoryClient()
	backup, err := history.GetBackup(ctx)
	if err != nil {
		return err
	}
	recovered, err := history.RecoverPIN(ctx, backup, pin)
	if err != nil {
		return err
	}
	defer clear(recovered.Code)
	virtual, err := history.GetVirtualDevice(ctx, backup, w.userID, recovered.Code)
	if err != nil {
		return err
	}
	epochs, err := virtual.DeriveEpochs()
	if err != nil {
		return err
	}
	enrollment, err := virtual.PrepareDevice(backup.ID, history.RegistrationID, w.e2ee.Store.IdentityKey, epochs)
	if err != nil {
		return err
	}
	// Persist the pending state before the one non-idempotent enrollment request.
	w.historyMu.Lock()
	w.history = &historyState{AccountID: strconv.FormatInt(w.userID, 10), Device: enrollment.Device}
	w.historyMu.Unlock()
	if err = w.saveHistory(ctx); err != nil {
		w.historyMu.Lock()
		w.history = nil
		w.historyMu.Unlock()
		return err
	}
	device, err := history.AddDevice(ctx, enrollment)
	if err != nil {
		var rejected *securehistory.EnrollmentError
		if errors.As(err, &rejected) {
			w.historyMu.Lock()
			w.history = nil
			w.historyMu.Unlock()
			_ = w.saveHistory(ctx)
		}
		return err
	}
	w.historyMu.Lock()
	w.history = &historyState{AccountID: strconv.FormatInt(w.userID, 10), Device: device}
	w.historyMu.Unlock()
	return w.saveHistory(ctx)
}

func (w *worker) startHistory() {
	if w.client == nil || w.e2ee == nil || !w.e2ee.IsConnected() {
		return
	}
	w.historyMu.Lock()
	ready := w.history != nil && w.history.AccountID == strconv.FormatInt(w.userID, 10) && w.history.Device != nil && w.history.Device.ID != ""
	w.historyMu.Unlock()
	if !ready {
		return
	}
	w.scheduleHistory()
}

// Coalesce requests received while PIN recovery or another history page is busy.
// Each drain includes newly discovered threads; initialHistoryTargets excludes attempts already made.
func (w *worker) scheduleHistory() {
	w.historyPending.Store(true)
	if !w.historyBusy.CompareAndSwap(false, true) {
		return
	}
	w.historyPending.Store(false)
	go func() { defer w.finishHistory(); w.fetchKnownHistory("") }()
}

func (w *worker) finishHistory() {
	w.historyBusy.Store(false)
	if w.historyPending.Load() {
		w.scheduleHistory()
	}
}

type archiveTarget struct {
	id   string
	kind table.ThreadType
}

func (w *worker) archiveTargets(threadID string) []archiveTarget {
	w.mu.RLock()
	defer w.mu.RUnlock()
	var targets []archiveTarget
	for id, kind := range w.kinds {
		if kind.IsWhatsApp() && w.metadata[id].route && (threadID == "" || threadID == id) {
			targets = append(targets, archiveTarget{id, kind})
		}
	}
	sort.Slice(targets, func(i, j int) bool { return w.metadata[targets[i].id].timestamp > w.metadata[targets[j].id].timestamp })
	return targets
}

// Initial recent buffer. Older pages are requested separately with their server cursor.
func readArchivePages(ctx context.Context, fetch func(context.Context, int64) (*securehistory.MessageRange, error), consume func(*securehistory.MessageRange) error) error {
	before := time.Now().Add(time.Minute).UnixMilli()
	for pageNo := 0; pageNo < 3; pageNo++ {
		page, err := fetch(ctx, before)
		if err != nil {
			return err
		}
		if page == nil || page.Range == nil || page.Range.HasMoreBefore == nil {
			return errors.New("missing archive cursor")
		}
		if err = consume(page); err != nil {
			return err
		}
		if !*page.Range.HasMoreBefore {
			return nil
		}
		if page.Range.Before <= 0 || page.Range.Before >= before {
			return errors.New("archive cursor did not advance")
		}
		before = page.Range.Before
	}
	return nil
}

// Claim initial batches once per login. Scroll paging uses archiveTargets directly.
func (w *worker) initialHistoryTargets(threadID string) []archiveTarget {
	targets := w.archiveTargets(threadID)
	w.mu.Lock()
	defer w.mu.Unlock()
	if w.historyRequested == nil {
		w.historyRequested = make(map[string]bool)
	}
	var claimed []archiveTarget
	for _, target := range targets {
		if !w.historyRequested[target.id] {
			w.historyRequested[target.id] = true
			claimed = append(claimed, target)
		}
	}
	return claimed
}

func (w *worker) fetchKnownHistory(threadID string) {
	targets := w.initialHistoryTargets(threadID)
	if len(targets) == 0 {
		return
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Minute)
	defer cancel()
	failed, skipped := 0, 0
	for i, target := range targets {
		if ctx.Err() != nil {
			failed += len(targets) - i
			break
		}
		status(fmt.Sprintf("Messenger: đang tải lịch sử mã hóa %d/%d…", i+1, len(targets)))
		history := w.client.GetSecureHistoryClient()
		err := readArchivePages(ctx, func(ctx context.Context, before int64) (*securehistory.MessageRange, error) {
			w.historyMu.Lock()
			device := w.history.Device
			w.historyMu.Unlock()
			pageCtx, pageCancel := context.WithTimeout(ctx, 20*time.Second)
			defer pageCancel()
			return history.FetchMessages(pageCtx, device, target.id, true, before, 100)
		}, func(page *securehistory.MessageRange) error {
			w.historyMu.Lock()
			device := w.history.Device
			w.historyMu.Unlock()
			updated, err := device.WithEpochs(page.Epochs)
			if err != nil {
				return err
			}
			w.historyMu.Lock()
			w.history = &historyState{AccountID: strconv.FormatInt(w.userID, 10), Device: updated}
			w.historyMu.Unlock()
			if err = w.saveHistory(ctx); err != nil {
				return err
			}
			messages := page.Decrypt(ctx, updated, target.id, w.userID, target.kind == table.ENCRYPTED_OVER_WA_GROUP)
			// Missing/unsupported ciphertext remains visible as an incomplete result.
			if len(messages) < len(page.Messages) {
				skipped += len(page.Messages) - len(messages)
			}
			for _, message := range messages {
				if ctx.Err() != nil {
					return ctx.Err()
				}
				decoded, err := decodeArchiveMessage(message, target.id, target.kind, w.userID)
				if err != nil {
					skipped++
					continue
				}
				if decoded != nil {
					w.emitE2EEMessageContext(ctx, decoded, true)
				}
			}
			return nil
		})
		if err != nil {
			failed++
		}
	}
	status(fmt.Sprintf("Messenger: đã tải phần gần đây của %d/%d hội thoại; %d tin chưa giải mã/hỗ trợ. Cuộn lên để tự lấy tin cũ hơn.", len(targets)-failed, len(targets), skipped))
}

func readOlderArchivePage(ctx context.Context, before int64, fetch func(context.Context, int64) (*securehistory.MessageRange, error), consume func(*securehistory.MessageRange) error) (int64, bool, error) {
	return readDirectionalArchivePage(ctx, before, false, fetch, consume)
}

func readDirectionalArchivePage(ctx context.Context, before int64, newer bool, fetch func(context.Context, int64) (*securehistory.MessageRange, error), consume func(*securehistory.MessageRange) error) (int64, bool, error) {
	if before <= 0 {
		return 0, false, errors.New("invalid archive timestamp")
	}
	page, err := fetch(ctx, before)
	if err != nil {
		return 0, false, err
	}
	if page == nil || page.Range == nil {
		return 0, false, errors.New("missing archive cursor")
	}
	next, hasMore := page.Range.Before, page.Range.HasMoreBefore
	if newer {
		next, hasMore = page.Range.After, page.Range.HasMoreAfter
	}
	if hasMore == nil {
		return 0, false, errors.New("missing archive cursor")
	}
	more := *hasMore
	if more && (next <= 0 || (!newer && next >= before) || (newer && next <= before)) {
		return 0, false, errors.New("archive cursor did not advance")
	}
	if err = consume(page); err != nil {
		return 0, false, err
	}
	return next, more, nil
}

func (w *worker) startOlderHistory(c command) {
	done := func(before int64, more bool, message string) {
		result := map[string]any{"event": "history_page", "thread_id": c.ThreadID, "request_id": c.RequestID, "before": before, "has_more": more, "error": message}
		if c.Newer {
			result["after"] = before
		}
		emit(result)
	}
	if !accountMatches(c.AccountID, w.userID) || c.ThreadID == "" || c.RequestID == "" || len(c.RequestID) > 100 || c.Before <= 0 || c.Before > time.Now().Add(24*time.Hour).UnixMilli() {
		done(0, false, "Yêu cầu lịch sử không hợp lệ.")
		return
	}
	w.mu.RLock()
	kind, known := w.kinds[c.ThreadID]
	w.mu.RUnlock()
	if known && !kind.IsWhatsApp() {
		w.startPlainHistory(c)
		return
	}
	if w.client == nil || w.e2ee == nil || !w.e2ee.IsConnected() {
		done(0, false, "Chờ Messenger kết nối rồi thử lại.")
		return
	}
	w.historyMu.Lock()
	ready := w.history != nil && w.history.AccountID == c.AccountID && w.history.Device != nil && w.history.Device.ID != ""
	w.historyMu.Unlock()
	if !ready {
		done(0, false, "Cần mở bộ nhớ an toàn Messenger bằng PIN để xem lịch sử mã hóa.")
		if !w.historyLocked.Load() && w.historyPrompted.CompareAndSwap(false, true) {
			w.beginHistory()
		}
		return
	}
	targets := w.archiveTargets(c.ThreadID)
	if len(targets) != 1 {
		done(0, false, "Chưa có định danh mã hóa đã xác nhận cho hội thoại này.")
		return
	}
	if !w.historyBusy.CompareAndSwap(false, true) {
		done(0, false, "Messenger đang tải lịch sử khác. Chờ hoàn tất rồi thử lại.")
		return
	}
	go func() {
		defer w.finishHistory()
		ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
		defer cancel()
		target := targets[0]
		skipped := 0
		next, more, err := readDirectionalArchivePage(ctx, c.Before, c.Newer, func(ctx context.Context, before int64) (*securehistory.MessageRange, error) {
			w.historyMu.Lock()
			device := w.history.Device
			w.historyMu.Unlock()
			fetchCtx, fetchCancel := context.WithTimeout(ctx, 20*time.Second)
			defer fetchCancel()
			return w.client.GetSecureHistoryClient().FetchMessages(fetchCtx, device, target.id, !c.Newer, before, 100)
		}, func(page *securehistory.MessageRange) error {
			w.historyMu.Lock()
			device := w.history.Device
			w.historyMu.Unlock()
			updated, err := device.WithEpochs(page.Epochs)
			if err != nil {
				return err
			}
			w.historyMu.Lock()
			w.history = &historyState{AccountID: c.AccountID, Device: updated}
			w.historyMu.Unlock()
			if err = w.saveHistory(ctx); err != nil {
				return err
			}
			messages := page.Decrypt(ctx, updated, target.id, w.userID, target.kind == table.ENCRYPTED_OVER_WA_GROUP)
			skipped = len(page.Messages) - len(messages)
			for _, message := range messages {
				if ctx.Err() != nil {
					return ctx.Err()
				}
				decoded, err := decodeArchiveMessage(message, target.id, target.kind, w.userID)
				if err != nil || decoded == nil {
					skipped++
					continue
				}
				w.emitE2EEMessageTo(ctx, decoded, true, func(event map[string]any) {
					event["history_page"] = true
					event["request_id"] = c.RequestID
					emit(event)
				})
			}
			return ctx.Err()
		})
		if err != nil {
			done(0, false, "Chưa tải được trang lịch sử. Kiểm tra kết nối rồi thử lại; phần đang xem được giữ nguyên.")
			return
		}
		done(next, more, "")
		status(fmt.Sprintf("Messenger: đã tải trang lịch sử cũ; %d tin chưa giải mã/hỗ trợ trên trang này.", skipped))
	}()
}

type plainHistoryPage struct {
	command          command
	done             chan struct{}
	minimum, maximum int64
	count            int
	seen             map[string]bool
	hasMore          bool
	rangeSeen        bool
	rangeMin         int64
	messages         []map[string]any
}

func newPlainHistoryPage(c command) *plainHistoryPage {
	return &plainHistoryPage{command: c, done: make(chan struct{}, 1), rangeSeen: c.ReferenceID != "", rangeMin: c.Before, hasMore: true}
}

func (w *worker) tagPlainHistory(event map[string]any) bool {
	w.mu.Lock()
	defer w.mu.Unlock()
	p := w.plainHistory
	if p == nil || event["thread_id"] != p.command.ThreadID {
		return false
	}
	ts, _ := event["timestamp"].(int64)
	if (!p.command.Newer && ts > p.command.Before) || (p.command.Newer && ts <= p.command.Before) {
		return false
	}
	if p.seen == nil {
		p.seen = make(map[string]bool)
	}
	id, _ := event["id"].(string)
	if id == p.command.ReferenceID {
		return false
	}
	if !p.seen[id] {
		p.count++
		p.seen[id] = true
	}
	event["history_page"] = true
	event["request_id"] = p.command.RequestID
	for i, existing := range p.messages {
		if existing["id"] == id {
			p.messages[i] = event
			return true
		}
	}
	p.messages = append(p.messages, event)
	sort.Slice(p.messages, func(i, j int) bool { return p.messages[i]["timestamp"].(int64) < p.messages[j]["timestamp"].(int64) })
	if len(p.messages) > 100 {
		if p.command.Newer {
			p.messages[100] = nil
			p.messages = p.messages[:100]
		} else {
			copy(p.messages, p.messages[1:])
			p.messages[100] = nil
			p.messages = p.messages[:100]
		}
	}
	p.minimum = p.messages[0]["timestamp"].(int64)
	p.maximum = p.messages[len(p.messages)-1]["timestamp"].(int64)
	return true
}

func (w *worker) completePlainHistory(t *table.LSTable) {
	w.mu.Lock()
	defer w.mu.Unlock()
	p := w.plainHistory
	if p == nil {
		return
	}
	for _, r := range t.LSInsertNewMessageRange {
		if strconv.FormatInt(r.ThreadKey, 10) != p.command.ThreadID {
			continue
		}
		if (!p.command.Newer && r.MinTimestampMs > p.command.Before) || (p.command.Newer && r.MaxTimestampMs < p.command.Before) {
			continue
		}
		if p.count == 0 && p.command.ReferenceID != "" && (r.MinTimestampMs != p.command.Before || r.MinMessageId != p.command.ReferenceID) {
			continue
		}
		p.rangeSeen = true
		p.rangeMin = r.MinTimestampMs
		p.hasMore = r.HasMoreBefore
		if p.command.Newer {
			p.hasMore = r.HasMoreAfter
		}
		if p.count > 100 {
			p.hasMore = true
		}
		if p.count == 0 && p.hasMore {
			continue
		}
		select {
		case p.done <- struct{}{}:
		default:
		}
	}
	for _, r := range t.LSUpdateExistingMessageRange {
		if strconv.FormatInt(r.ThreadKey, 10) != p.command.ThreadID || !p.rangeSeen || r.TimestampMS != p.rangeMin {
			continue
		}
		endsBefore := r.UnknownBool2 && !r.UnknownBool3
		if endsBefore == p.command.Newer {
			continue
		}
		p.hasMore = p.count > 100
		select {
		case p.done <- struct{}{}:
		default:
		}
	}
}

func (w *worker) startPlainHistory(c command) {
	done := func(before, after int64, more bool, message string) {
		emit(map[string]any{"event": "history_page", "thread_id": c.ThreadID, "request_id": c.RequestID, "before": before, "after": after, "has_more": more, "error": message})
	}
	id, err := strconv.ParseInt(c.ThreadID, 10, 64)
	if err != nil || id <= 0 || w.client == nil || !w.client.IsConnected() {
		done(0, 0, false, "Messenger chưa kết nối hội thoại này.")
		return
	}
	if !w.historyBusy.CompareAndSwap(false, true) {
		done(0, 0, false, "Messenger đang tải lịch sử. Chờ một chút để tải tiếp.")
		return
	}
	p := newPlainHistoryPage(c)
	w.mu.Lock()
	w.plainHistory = p
	w.mu.Unlock()
	go func() {
		defer w.finishHistory()
		ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
		defer cancel()
		direction := int64(0)
		if c.Newer {
			direction = 1
		}
		var task socket.Task = &socket.FetchMessagesTask{ThreadKey: id, Direction: direction, ReferenceTimestampMs: c.Before, ReferenceMessageId: c.ReferenceID, SyncGroup: 1, Cursor: w.client.GetCursor(1)}
		if c.ReferenceID == "" {
			task = &socket.CreateThreadTask{ThreadFBID: id, SyncGroup: 1, MetadataOnly: 0, PreviewOnly: 0}
		}
		tbl, err := w.client.ExecuteTasks(ctx, task)
		if err == nil && tbl != nil {
			w.handleTableHistory(tbl, true)
			w.client.PostHandlePublishResponse(tbl)
		}
		if err == nil {
			select {
			case <-p.done:
			case <-ctx.Done():
				err = ctx.Err()
			}
		}
		w.mu.Lock()
		w.plainHistory = nil
		minimum, maximum, more, messages := p.minimum, p.maximum, p.hasMore, p.messages
		w.mu.Unlock()
		if err != nil {
			done(0, 0, false, "Chưa tải được trang lịch sử Messenger tiếp theo. Đang giữ nguyên các tin hiển thị.")
			return
		}
		if minimum == 0 {
			minimum = c.Before
		}
		if more && ((!c.Newer && minimum >= c.Before) || (c.Newer && maximum <= c.Before)) {
			done(0, 0, false, "Messenger chưa trả về con trỏ lịch sử tiếp theo.")
			return
		}
		for _, message := range messages {
			emit(message)
		}
		done(minimum, maximum, more, "")
	}()
}

func decodeArchiveMessage(archived *securehistory.DecryptedMessage, threadID string, kind table.ThreadType, self int64) (*events.FBMessage, error) {
	if archived == nil || archived.Message == nil || archived.Message.Message == nil {
		return nil, errors.New("missing archive message")
	}
	backup := archived.Message.Message
	payload, ok := backup.GetPayload().(*waArmadilloBackupMessage.BackupMessage_EncryptedTransportMessage)
	if !ok {
		return nil, nil
	}
	metadata := backup.GetMetadata()
	if metadata.GetMessageID() == "" || metadata.GetSenderID() == "" || archived.Message.TimestampMS < 0 {
		return nil, errors.New("missing archive metadata")
	}
	if id, err := strconv.ParseInt(metadata.GetSenderID(), 10, 64); err != nil || id <= 0 {
		return nil, errors.New("invalid archive sender")
	}
	var application waMsgApplication.MessageApplication
	if err := proto.Unmarshal(payload.EncryptedTransportMessage, &application); err != nil {
		return nil, err
	}
	decoded, err := whatsmeow.DecodeFBApplication(&application)
	if err != nil {
		return nil, err
	}
	server := waTypes.MessengerServer
	if kind == table.ENCRYPTED_OVER_WA_GROUP {
		server = waTypes.GroupServer
	}
	decoded.Info = waTypes.MessageInfo{MessageSource: waTypes.MessageSource{Chat: waTypes.NewJID(threadID, server), Sender: waTypes.NewJID(metadata.GetSenderID(), waTypes.MessengerServer), IsFromMe: metadata.GetSenderID() == strconv.FormatInt(self, 10), IsGroup: server == waTypes.GroupServer}, ID: metadata.GetMessageID(), Timestamp: time.UnixMilli(archived.Message.TimestampMS)}
	// Apply the most recent valid text edit so restored messages do not show stale text.
	var latest *waConsumerApplication.ConsumerApplication_EditMessage
	var latestTS int64
	for _, supplemental := range archived.Supplementals {
		if supplemental == nil || supplemental.Message == nil {
			continue
		}
		nested := &securehistory.DecryptedMessage{Message: supplemental}
		child, err := decodeArchiveMessage(nested, threadID, kind, self)
		if err != nil || child == nil {
			continue
		}
		consumer, ok := child.Message.(*waConsumerApplication.ConsumerApplication)
		if !ok {
			continue
		}
		edit := consumer.GetPayload().GetContent().GetEditMessage()
		if edit != nil && edit.GetMessage() != nil && edit.GetKey().GetID() == decoded.Info.ID && child.Info.Sender == decoded.Info.Sender && child.Info.Timestamp.UnixMilli() > latestTS {
			latest = edit
			latestTS = child.Info.Timestamp.UnixMilli()
		}
	}
	if latest != nil {
		decoded.Message = makeTextMessage(latest.GetMessage().GetText())
	}
	return &decoded, nil
}
