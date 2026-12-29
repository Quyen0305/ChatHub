// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"errors"
	"fmt"
	"sort"
	"strconv"
	"strings"
	"time"

	"go.mau.fi/mautrix-meta/pkg/messagix/securehistory"
	"go.mau.fi/mautrix-meta/pkg/messagix/socket"
	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	"go.mau.fi/whatsmeow"
	armadillo "go.mau.fi/whatsmeow/proto"
	"go.mau.fi/whatsmeow/proto/waArmadilloApplication"
	"go.mau.fi/whatsmeow/proto/waArmadilloBackupMessage"
	"go.mau.fi/whatsmeow/proto/waCommon"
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

type archiveMediaPathsKey struct{}

func withArchiveMediaPaths(ctx context.Context, attachments []securehistory.ArchiveAttachment) context.Context {
	if len(attachments) == 0 {
		return ctx
	}
	paths := make(map[string]string, len(attachments))
	for _, att := range attachments {
		if att.ObjectID != "" && att.URL != "" {
			paths[att.ObjectID] = att.URL
		}
	}
	if len(paths) == 0 {
		return ctx
	}
	return context.WithValue(ctx, archiveMediaPathsKey{}, paths)
}

func archiveMediaPaths(ctx context.Context) map[string]string {
	if ctx == nil {
		return nil
	}
	paths, _ := ctx.Value(archiveMediaPathsKey{}).(map[string]string)
	return paths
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

func (w *worker) emitHistoryStep(message string, notice bool) {
	emit(historyStep(message, notice))
}

func (w *worker) deliverHistoryAck(c command) {
	w.historyAckMu.Lock()
	ch := w.historyWaiters[c.RequestID]
	w.historyAckMu.Unlock()
	if ch != nil {
		select {
		case ch <- c.Success:
		default:
		}
		return
	}
	if w.historyAck != nil {
		select {
		case w.historyAck <- c:
		default:
		}
	}
}

func (w *worker) cancelHistoryPrompt() {
	w.historyPromptMu.Lock()
	w.historyWaiting = false
	w.historyPrompted = true
	w.historyPromptMu.Unlock()
}

// A manual request always gets a dialog. Only consume the automatic prompt
// when the encrypted channel is ready to accept a PIN.
func (w *worker) historyDialog(manual, connected bool) bool {
	if !connected {
		if manual {
			w.historyWaiting = true
			w.emitHistoryStep("Đang chờ kết nối mã hóa Messenger. Hộp nhập PIN sẽ hiện khi kết nối sẵn sàng. Nếu chờ lâu, hãy kết nối lại Messenger trong Cài đặt.", true)
		}
		return false
	}
	manual = manual || w.historyWaiting
	w.historyWaiting = false
	if !manual && w.historyPrompted {
		return w.historyReady()
	}
	if w.historyLocked.Load() {
		w.historyPrompted = true
		w.emitHistoryStep("Messenger báo đã hết lượt thử PIN. Kiểm tra bộ nhớ an toàn trong ứng dụng chính thức.", true)
		return false
	}
	if w.historyBusy.Load() {
		if manual {
			w.emitHistoryStep("Messenger đang xử lý lịch sử mã hóa. Vui lòng chờ hoàn tất.", true)
		}
		return false
	}
	w.historyPrompted = true
	w.historyMu.Lock()
	state := w.history
	w.historyMu.Unlock()
	if state != nil && state.Device != nil {
		if state.Device.ID == "" || !accountMatches(state.AccountID, w.getUserID()) {
			w.emitHistoryStep("Lượt đăng ký bộ nhớ an toàn trước chưa được Messenger xác nhận. ChatHub đã dừng để tránh đăng ký lặp; kiểm tra các thiết bị trong bộ nhớ an toàn Messenger trước khi xử lý lại.", true)
			return false
		}
		if manual {
			w.emitHistoryStep("Bộ nhớ an toàn Messenger đã mở trên thiết bị này. ChatHub sẽ đồng bộ lịch sử mà không cần nhập lại PIN.", true)
		}
		return true
	}
	w.emitHistoryStep("Khôi phục lịch sử Messenger trên thiết bị này.", false)
	return false
}

func (w *worker) beginHistory(manual bool) {
	w.historyPromptMu.Lock()
	e2ee := w.getE2EE()
	syncHistory := w.historyDialog(manual, w.getClient() != nil && e2ee != nil && e2ee.IsConnected())
	w.historyPromptMu.Unlock()
	if !syncHistory {
		return
	}
	if w.historyDirty.Load() {
		saveCtx, cancel := context.WithTimeout(w.baseContext(), 15*time.Second)
		if err := w.saveHistory(saveCtx); err == nil {
			w.historyDirty.Store(false)
		}
		cancel()
	}
	w.startHistory()
}

func (w *worker) submitHistory(c command) {
	pin := []byte(c.Fields["pin"])
	delete(c.Fields, "pin")
	client := w.getClient()
	e2ee := w.getE2EE()
	userID := w.getUserID()
	if !accountMatches(c.AccountID, userID) {
		clear(pin)
		w.emitHistoryStep("Phiên khôi phục không còn hợp lệ. Chọn Mở PIN lại trong Cài đặt.", true)
		return
	}
	if client == nil || e2ee == nil || !e2ee.IsConnected() {
		clear(pin)
		go w.beginHistory(true)
		return
	}
	if w.historyLocked.Load() {
		clear(pin)
		w.emitHistoryStep("Messenger báo đã hết lượt thử PIN.", true)
		return
	}
	if !validHistoryPIN(pin) {
		clear(pin)
		w.emitHistoryStep("PIN phải gồm đúng 6 chữ số.", false)
		return
	}
	if !w.historyBusy.CompareAndSwap(false, true) {
		clear(pin)
		w.emitHistoryStep("Messenger đang xử lý lịch sử mã hóa. Vui lòng chờ hoàn tất.", true)
		return
	}
	go func() {
		defer w.finishHistory()
		defer clear(pin)
		ctx, cancel := context.WithTimeout(w.baseContext(), 90*time.Second)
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
			w.emitHistoryStep(message, notice)
			return
		}
		emit(map[string]any{"event": "history_done", "text": "Đã mở bộ nhớ an toàn. Đang tải lịch sử Messenger…"})
		w.fetchKnownHistory("")
	}()
}

func (w *worker) saveHistory(ctx context.Context) error {
	client := w.getClient()
	if client == nil {
		return errors.New("missing Messenger client")
	}
	id := fmt.Sprintf("history-%d", w.historySaveID.Add(1))
	waiter := make(chan bool, 1)
	w.historyAckMu.Lock()
	if w.historyWaiters == nil {
		w.historyWaiters = make(map[string]chan bool)
	}
	w.historyWaiters[id] = waiter
	w.historyAckMu.Unlock()
	defer func() {
		w.historyAckMu.Lock()
		delete(w.historyWaiters, id)
		w.historyAckMu.Unlock()
	}()

	w.historyMu.Lock()
	state := w.history
	w.historyMu.Unlock()

	emit(map[string]any{
		"event":      "session",
		"request_id": id,
		"session": session{
			DeviceJID: w.preferredDevice(),
			Cookies:   client.GetCookies(),
			Native:    client.MessengerLite.GetNativeSession(),
			History:   state,
		},
	})
	timeout := time.NewTimer(15 * time.Second)
	defer timeout.Stop()
	for {
		select {
		case ok := <-waiter:
			if !ok {
				return errors.New("protected history save failed")
			}
			return nil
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

func (w *worker) applyHistoryEpochs(ctx context.Context, accountID string, epochs *securehistory.EpochDerivationSet) (*securehistory.Device, error) {
	w.historyMu.Lock()
	previous := w.history
	w.historyMu.Unlock()
	if previous == nil || previous.Device == nil {
		return nil, errors.New("missing history enrollment")
	}
	if epochs == nil || len(epochs.Edges) == 0 {
		return previous.Device, nil
	}
	updated, err := previous.Device.WithEpochs(epochs)
	if err != nil {
		return nil, err
	}
	w.historyMu.Lock()
	if w.history == nil || w.history.Device == nil || w.history.Device.ID != previous.Device.ID {
		w.historyMu.Unlock()
		return nil, errors.New("history enrollment changed while updating epochs")
	}
	w.history = &historyState{AccountID: accountID, Device: updated}
	w.historyMu.Unlock()

	saveCtx, saveCancel := context.WithTimeout(context.WithoutCancel(ctx), 15*time.Second)
	err = w.saveHistory(saveCtx)
	saveCancel()
	if err != nil {
		w.historyMu.Lock()
		w.history = previous
		w.historyMu.Unlock()
		return nil, err
	}
	return updated, nil
}

func (w *worker) restoreHistory(ctx context.Context, pin []byte) error {
	client := w.getClient()
	e2ee := w.getE2EE()
	userID := w.getUserID()
	if client == nil || e2ee == nil || userID <= 0 {
		return errors.New("Messenger client not ready")
	}
	userStr := strconv.FormatInt(userID, 10)
	w.historyMu.Lock()
	state := w.history
	w.historyMu.Unlock()
	if state != nil && state.Device != nil {
		if state.AccountID != userStr || state.Device.ID == "" {
			return errors.New("unconfirmed history enrollment")
		}
		err := w.saveHistory(ctx)
		if err == nil {
			w.historyDirty.Store(false)
		}
		return err
	}
	history := client.GetSecureHistoryClient()
	backup, err := history.GetBackup(ctx)
	if err != nil {
		return err
	}
	recovered, err := history.RecoverPIN(ctx, backup, pin)
	if err != nil {
		return err
	}
	defer clear(recovered.Code)
	virtual, err := history.GetVirtualDevice(ctx, backup, userID, recovered.Code)
	if err != nil {
		return err
	}
	epochs, err := virtual.DeriveEpochs()
	if err != nil {
		return err
	}
	enrollment, err := virtual.PrepareDevice(backup.ID, history.RegistrationID, e2ee.Store.IdentityKey, epochs)
	if err != nil {
		return err
	}
	// Persist the pending state before the one non-idempotent enrollment request.
	w.historyMu.Lock()
	w.history = &historyState{AccountID: userStr, Device: enrollment.Device}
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
			rollbackCtx, rollbackCancel := context.WithTimeout(context.WithoutCancel(ctx), 10*time.Second)
			_ = w.saveHistory(rollbackCtx)
			rollbackCancel()
		}
		return err
	}
	w.historyMu.Lock()
	w.history = &historyState{AccountID: userStr, Device: device}
	w.historyMu.Unlock()
	w.historyDirty.Store(true)
	// Use a detached context so an almost-expired 90s recovery deadline cannot leave
	// a confirmed server enrollment stuck as pending on disk.
	saveCtx, saveCancel := context.WithTimeout(context.WithoutCancel(ctx), 15*time.Second)
	defer saveCancel()
	if err = w.saveHistory(saveCtx); err != nil {
		return err
	}
	w.historyDirty.Store(false)
	return nil
}

func (w *worker) historyReady() bool {
	userStr := strconv.FormatInt(w.getUserID(), 10)
	w.historyMu.Lock()
	ready := w.history != nil && w.history.AccountID == userStr && w.history.Device != nil && w.history.Device.ID != ""
	w.historyMu.Unlock()
	return ready
}

func (w *worker) startHistoryFor(threadID string) {
	if threadID != "" {
		w.historyPriorityID.Store(threadID)
	}
	w.startHistory()
}

func (w *worker) startHistory() {
	client := w.getClient()
	e2ee := w.getE2EE()
	if client == nil || e2ee == nil || !e2ee.IsConnected() {
		return
	}
	if !w.historyReady() {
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
	if w.interactiveWaiting.Load() > 0 {
		return
	}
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

type archiveProgress struct {
	before int64
	pages  int
}

// Advance only after consuming the whole page. Interruptions leave the
// last good cursor intact, including when an interactive request takes over.
func (p *archiveProgress) advance(ctx context.Context, fetch func(context.Context, int64) (*securehistory.MessageRange, error), consume func(*securehistory.MessageRange) error) (bool, error) {
	before := p.before
	if before == 0 {
		before = time.Now().Add(time.Minute).UnixMilli()
	}
	next, more, err := readDirectionalArchivePage(ctx, before, false, fetch, consume)
	if err != nil {
		return false, err
	}
	p.before, p.pages = next, p.pages+1
	return more && p.pages < 3, nil
}

// Claim initial batches once per login. Failed or timed-out attempts are released
// so clicking the conversation or reconnecting can retry them cleanly.
func (w *worker) initialHistoryTargets(threadID string) []archiveTarget {
	targets := w.archiveTargets(threadID)
	if threadID == "" {
		priority, _ := w.historyPriorityID.Swap("").(string)
		for i, target := range targets {
			if target.id == priority && i > 0 {
				copy(targets[1:i+1], targets[0:i])
				targets[0] = target
				break
			}
		}
	}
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

func (w *worker) releaseHistoryTargets(targets []archiveTarget) {
	if len(targets) == 0 {
		return
	}
	w.mu.Lock()
	for _, t := range targets {
		delete(w.historyRequested, t.id)
	}
	w.mu.Unlock()
}

func (w *worker) fetchKnownHistory(threadID string) {
	targets := w.initialHistoryTargets(threadID)
	if len(targets) == 0 {
		return
	}
	client := w.getClient()
	userID := w.getUserID()
	if client == nil || userID <= 0 || !w.historyReady() {
		w.releaseHistoryTargets(targets)
		return
	}
	if w.historyDirty.Load() {
		saveCtx, saveCancel := context.WithTimeout(w.baseContext(), 15*time.Second)
		if err := w.saveHistory(saveCtx); err == nil {
			w.historyDirty.Store(false)
		}
		saveCancel()
	}
	userStr := strconv.FormatInt(userID, 10)
	ctx, cancel := context.WithTimeout(w.baseContext(), 5*time.Minute)
	defer cancel()
	failed, skipped, completed := 0, 0, 0
	if w.historyProgress == nil {
		w.historyProgress = make(map[string]archiveProgress)
	}
	total := len(targets)
	// Give each conversation its newest page before filling older pages.
	for i := 0; i < len(targets); i++ {
		// A selection can change while the background batch is already running.
		if priority, _ := w.historyPriorityID.Swap("").(string); priority != "" {
			for j := i; j < len(targets); j++ {
				if targets[j].id == priority {
					targets[i], targets[j] = targets[j], targets[i]
					break
				}
			}
		}
		target := targets[i]
		if w.interactiveWaiting.Load() > 0 {
			// Yield promptly to an interactive scroll request and resume remaining threads afterward.
			w.releaseHistoryTargets(targets[i:])
			w.historyPending.Store(true)
			return
		}
		if ctx.Err() != nil {
			w.releaseHistoryTargets(targets[i:])
			if w.baseContext().Err() == nil && (completed > 0 || i > failed) {
				w.historyPending.Store(true)
			}
			break
		}
		progress := w.historyProgress[target.id]
		if progress.pages == 0 {
			status(fmt.Sprintf("Messenger: đang tải tin gần đây %d/%d…", i+1, total))
		}
		history := client.GetSecureHistoryClient()
		more, err := progress.advance(ctx, func(ctx context.Context, before int64) (*securehistory.MessageRange, error) {
			if w.interactiveWaiting.Load() > 0 {
				return nil, errInteractiveYield
			}
			w.historyMu.Lock()
			var device *securehistory.Device
			if w.history != nil {
				device = w.history.Device
			}
			w.historyMu.Unlock()
			if device == nil {
				return nil, errors.New("missing history device")
			}
			pageCtx, pageCancel := context.WithTimeout(ctx, 20*time.Second)
			defer pageCancel()
			return history.FetchMessages(pageCtx, device, target.id, true, before, 100)
		}, func(page *securehistory.MessageRange) error {
			updated, err := w.applyHistoryEpochs(ctx, userStr, page.Epochs)
			if err != nil {
				return err
			}
			messages := page.Decrypt(ctx, updated, target.id, userID, target.kind == table.ENCRYPTED_OVER_WA_GROUP)
			if len(messages) < len(page.Messages) {
				skipped += len(page.Messages) - len(messages)
			}
			for _, message := range messages {
				if ctx.Err() != nil {
					return ctx.Err()
				}
				decoded, reactions, err := decodeArchiveMessageWithReactions(message, target.id, target.kind, userID)
				if err != nil {
					skipped++
					continue
				}
				if decoded != nil {
					msgCtx := withArchiveMediaPaths(ctx, message.Attachments)
					w.emitE2EEMessageContext(msgCtx, decoded, true)
					for _, rx := range reactions {
						emit(map[string]any{
							"event":      "reaction",
							"thread_id":  target.id,
							"message_id": decoded.Info.ID,
							"sender_id":  rx.senderID,
							"emoji":      rx.emoji,
						})
					}
				}
			}
			return nil
		})
		if errors.Is(err, errInteractiveYield) {
			w.releaseHistoryTargets(targets[i:])
			w.historyPending.Store(true)
			return
		}
		if err != nil {
			w.releaseHistoryTargets([]archiveTarget{target})
			failed++
		} else if more {
			w.historyProgress[target.id] = progress
			targets = append(targets, target)
		} else {
			delete(w.historyProgress, target.id)
			completed++
		}
	}
	status(fmt.Sprintf("Messenger: đã tải phần gần đây của %d/%d hội thoại; %d tin chưa giải mã/hỗ trợ. Cuộn lên để tự lấy tin cũ hơn.", completed, total, skipped))
}

var errInteractiveYield = errors.New("yielding background backfill to interactive scroll")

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

func parseOpenCutoverCursor(cursor string) (openThreadID int64, isSubsequent bool, ok bool) {
	if !strings.HasPrefix(cursor, "open:") {
		return 0, false, false
	}
	rest := strings.TrimPrefix(cursor, "open:")
	if strings.HasSuffix(rest, ":fb") {
		isSubsequent = true
		rest = strings.TrimSuffix(rest, ":fb")
	}
	id, err := strconv.ParseInt(rest, 10, 64)
	if err != nil || id <= 0 {
		return 0, false, false
	}
	return id, isSubsequent, true
}

func (w *worker) getCutoverOpenThread(threadID string) int64 {
	w.mu.RLock()
	defer w.mu.RUnlock()
	if id := w.cutoverOpen[threadID]; id > 0 {
		return id
	}
	if src := w.metadata[threadID].sourceID; src != "" {
		return w.cutoverOpen[src]
	}
	return 0
}

func (w *worker) startOlderHistory(c command) {
	done := func(before int64, more bool, cursor, message string) {
		result := map[string]any{"event": "history_page", "thread_id": c.ThreadID, "request_id": c.RequestID, "before": before, "has_more": more, "error": message}
		if c.Newer {
			result["after"] = before
		}
		if cursor != "" {
			result["cursor"] = cursor
		}
		emit(result)
	}
	userID := w.getUserID()
	if !accountMatches(c.AccountID, userID) || c.ThreadID == "" || c.RequestID == "" || len(c.RequestID) > 100 || c.Before <= 0 || c.Before > time.Now().Add(24*time.Hour).UnixMilli() {
		done(0, false, "", "Yêu cầu lịch sử không hợp lệ.")
		return
	}
	// Pre-cutover open thread continuation for an E2EE thread.
	if !c.Newer {
		if openID, subsequent, ok := parseOpenCutoverCursor(c.Cursor); ok {
			refID := ""
			if subsequent {
				refID = c.ReferenceID
			}
			w.startPlainHistoryFor(c, openID, refID, fmt.Sprintf("open:%d:fb", openID))
			return
		}
	}
	w.mu.RLock()
	kind, known := w.kinds[c.ThreadID]
	w.mu.RUnlock()
	if !known && c.ThreadType != 0 {
		kind = table.ThreadType(c.ThreadType)
		known = true
	}
	if known && !kind.IsWhatsApp() {
		w.startPlainHistory(c)
		return
	}
	client := w.getClient()
	e2ee := w.getE2EE()
	if client == nil || e2ee == nil || !e2ee.IsConnected() {
		done(0, false, "", "Chờ Messenger kết nối rồi thử lại.")
		return
	}
	w.historyMu.Lock()
	ready := w.history != nil && w.history.AccountID == c.AccountID && w.history.Device != nil && w.history.Device.ID != ""
	w.historyMu.Unlock()
	if !ready {
		emit(map[string]any{"event": "history_page", "thread_id": c.ThreadID, "request_id": c.RequestID,
			"before": 0, "after": 0, "has_more": false, "pin_required": true,
			"error": "Cần mở bộ nhớ an toàn Messenger bằng PIN để xem lịch sử mã hóa."})
		if !w.historyLocked.Load() {
			go w.beginHistory(false)
		}
		return
	}
	targets := w.archiveTargets(c.ThreadID)
	if len(targets) != 1 {
		done(0, false, "", "Chưa có định danh mã hóa đã xác nhận cho hội thoại này.")
		return
	}

	// Acquire E2EE history lock, allowing background backfill a brief window to yield.
	go func() {
		w.interactiveWaiting.Add(1)
		acquired := w.historyBusy.CompareAndSwap(false, true)
		if !acquired {
			// A background FetchMessages call can take up to 20 seconds.
			deadline := time.Now().Add(22 * time.Second)
			for time.Now().Before(deadline) && w.baseContext().Err() == nil {
				time.Sleep(50 * time.Millisecond)
				if w.historyBusy.CompareAndSwap(false, true) {
					acquired = true
					break
				}
			}
		}
		remainingWaiters := w.interactiveWaiting.Add(-1)
		if !acquired {
			if remainingWaiters == 0 && w.historyPending.Load() && !w.historyBusy.Load() {
				w.scheduleHistory()
			}
			done(0, false, "", "Messenger đang tải lịch sử khác. Chờ hoàn tất rồi thử lại.")
			return
		}
		defer w.finishHistory()

		ctx, cancel := context.WithTimeout(w.baseContext(), 2*time.Minute)
		defer cancel()
		if strings.HasPrefix(c.RequestID, "media-") {
			ctx = context.WithValue(ctx, galleryPageKey{}, true)
		}
		target := targets[0]
		skipped := 0
		next, more, err := readDirectionalArchivePage(ctx, c.Before, c.Newer, func(ctx context.Context, before int64) (*securehistory.MessageRange, error) {
			w.historyMu.Lock()
			var device *securehistory.Device
			if w.history != nil {
				device = w.history.Device
			}
			w.historyMu.Unlock()
			if device == nil {
				return nil, errors.New("missing history device")
			}
			fetchCtx, fetchCancel := context.WithTimeout(ctx, 20*time.Second)
			defer fetchCancel()
			return client.GetSecureHistoryClient().FetchMessages(fetchCtx, device, target.id, !c.Newer, before, 100)
		}, func(page *securehistory.MessageRange) error {
			updated, err := w.applyHistoryEpochs(ctx, c.AccountID, page.Epochs)
			if err != nil {
				return err
			}
			messages := page.Decrypt(ctx, updated, target.id, userID, target.kind == table.ENCRYPTED_OVER_WA_GROUP)
			skipped = max(len(page.Messages)-len(messages), 0)
			for _, message := range messages {
				if ctx.Err() != nil {
					return ctx.Err()
				}
				decoded, reactions, err := decodeArchiveMessageWithReactions(message, target.id, target.kind, userID)
				if err != nil {
					skipped++
					continue
				}
				if decoded == nil {
					continue
				}
				msgCtx := withArchiveMediaPaths(ctx, message.Attachments)
				if ctx.Value(galleryPageKey{}) == true {
					media := w.extractE2EEMessageDetailed(msgCtx, decoded.Message)
					recalled := media.isEditOrRevoke && media.text == "[Tin nhắn đã được thu hồi]"
					if recalled || len(media.attachments) > 0 || strings.Contains(strings.ToLower(media.text), "http") {
						id := string(decoded.Info.ID)
						if recalled {
							id = media.targetMsgID
						}
						emit(map[string]any{
							"event": "message", "history_page": true, "request_id": c.RequestID,
							"thread_id": c.ThreadID, "id": id, "timestamp": decoded.Info.Timestamp.UnixMilli(),
							"attachments": media.attachments, "recalled": recalled, "text": media.text,
						})
					}
					continue
				}
				w.emitE2EEMessageTo(msgCtx, decoded, true, func(event map[string]any) {
					event["history_page"] = true
					event["request_id"] = c.RequestID
					emit(event)
				})
				for _, rx := range reactions {
					emit(map[string]any{
						"event":      "reaction",
						"thread_id":  target.id,
						"message_id": decoded.Info.ID,
						"sender_id":  rx.senderID,
						"emoji":      rx.emoji,
					})
				}
			}
			return ctx.Err()
		})
		if err != nil {
			done(0, false, "", "Chưa tải được trang lịch sử. Kiểm tra kết nối rồi thử lại; phần đang xem được giữ nguyên.")
			return
		}
		outCursor := ""
		if !c.Newer && !more {
			if openID := w.getCutoverOpenThread(c.ThreadID); openID > 0 {
				more = true
				outCursor = fmt.Sprintf("open:%d", openID)
				if next <= 0 {
					next = c.Before
				}
			}
		}
		done(next, more, outCursor, "")
		if ctx.Value(galleryPageKey{}) == true {
			return
		}
		label := "lịch sử cũ"
		if c.Newer {
			label = "lịch sử mới hơn"
		}
		status(fmt.Sprintf("Messenger: đã tải trang %s; %d tin chưa giải mã/hỗ trợ trên trang này.", label, skipped))
	}()
}

type plainHistoryPage struct {
	command          command
	sourceThreadID   string
	targetThreadID   string
	outCursor        string
	done             chan struct{}
	minimum, maximum int64
	count            int
	seen             map[string]bool
	hasMore          bool
	rangeSeen        bool
	rangeMin         int64
	rangeMax         int64
	messages         []map[string]any
}

func newPlainHistoryPage(c command) *plainHistoryPage {
	return &plainHistoryPage{
		command:        c,
		sourceThreadID: c.ThreadID,
		targetThreadID: c.ThreadID,
		done:           make(chan struct{}, 1),
		rangeSeen:      c.ReferenceID != "",
		rangeMin:       c.Before,
		rangeMax:       c.Before,
		hasMore:        true,
	}
}

func (p *plainHistoryPage) sourceID() string {
	if p.sourceThreadID != "" {
		return p.sourceThreadID
	}
	return p.command.ThreadID
}

func (p *plainHistoryPage) targetID() string {
	if p.targetThreadID != "" {
		return p.targetThreadID
	}
	return p.command.ThreadID
}

func plainMessageLess(a, b map[string]any) bool {
	tsA, _ := a["timestamp"].(int64)
	tsB, _ := b["timestamp"].(int64)
	if tsA != tsB {
		return tsA < tsB
	}
	idA, _ := a["id"].(string)
	idB, _ := b["id"].(string)
	return idA < idB
}

func (w *worker) tagPlainHistory(event map[string]any) bool {
	w.mu.Lock()
	defer w.mu.Unlock()
	p := w.plainHistory
	if p == nil || event["thread_id"] != p.sourceID() {
		return false
	}
	ts, _ := event["timestamp"].(int64)
	if (!p.command.Newer && ts > p.command.Before) || (p.command.Newer && ts < p.command.Before) {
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
	event["thread_id"] = p.targetID()
	event["history_page"] = true
	event["request_id"] = p.command.RequestID
	for i, existing := range p.messages {
		if existing["id"] == id {
			p.messages[i] = event
			return true
		}
	}
	// Ordered insertion avoids O(N^2 log N) re-sorting on large batches and breaks timestamp ties deterministically.
	idx := sort.Search(len(p.messages), func(i int) bool {
		return !plainMessageLess(p.messages[i], event)
	})
	p.messages = append(p.messages, nil)
	copy(p.messages[idx+1:], p.messages[idx:])
	p.messages[idx] = event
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
	sourceID := p.sourceID()
	for _, r := range t.LSInsertNewMessageRange {
		if strconv.FormatInt(r.ThreadKey, 10) != sourceID {
			continue
		}
		if (!p.command.Newer && r.MinTimestampMs > p.command.Before) || (p.command.Newer && r.MaxTimestampMs < p.command.Before) {
			continue
		}
		if p.count == 0 && p.command.ReferenceID != "" {
			if !p.command.Newer && (r.MinTimestampMs != p.command.Before || r.MinMessageId != p.command.ReferenceID) {
				continue
			}
			if p.command.Newer && (r.MaxTimestampMs != p.command.Before || r.MaxMessageId != p.command.ReferenceID) {
				continue
			}
		}
		p.rangeSeen = true
		p.rangeMin = r.MinTimestampMs
		p.rangeMax = r.MaxTimestampMs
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
		targetTS := p.rangeMin
		if p.command.Newer {
			targetTS = p.rangeMax
		}
		if strconv.FormatInt(r.ThreadKey, 10) != sourceID || !p.rangeSeen || r.TimestampMS != targetTS {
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
	id, err := strconv.ParseInt(c.ThreadID, 10, 64)
	if err != nil || id <= 0 {
		emit(map[string]any{"event": "history_page", "thread_id": c.ThreadID, "request_id": c.RequestID, "before": int64(0), "after": int64(0), "has_more": false, "error": "Messenger chưa kết nối hội thoại này."})
		return
	}
	w.startPlainHistoryFor(c, id, c.ReferenceID, "")
}

func (w *worker) startPlainHistoryFor(c command, sourceThreadID int64, refID, outCursor string) {
	done := func(before, after int64, more bool, cursor, message string) {
		ev := map[string]any{"event": "history_page", "thread_id": c.ThreadID, "request_id": c.RequestID, "before": before, "after": after, "has_more": more, "error": message}
		if cursor != "" && more {
			ev["cursor"] = cursor
		}
		emit(ev)
	}
	client := w.getClient()
	if sourceThreadID <= 0 || client == nil || !client.IsConnected() {
		done(0, 0, false, "", "Messenger chưa kết nối hội thoại này.")
		return
	}
	if !w.plainHistoryBusy.CompareAndSwap(false, true) {
		done(0, 0, false, "", "Messenger đang tải lịch sử. Chờ một chút để tải tiếp.")
		return
	}
	reqCmd := c
	reqCmd.ReferenceID = refID
	p := newPlainHistoryPage(reqCmd)
	p.sourceThreadID = strconv.FormatInt(sourceThreadID, 10)
	p.targetThreadID = c.ThreadID
	p.outCursor = outCursor
	w.mu.Lock()
	w.plainHistory = p
	w.mu.Unlock()
	go func() {
		defer w.plainHistoryBusy.Store(false)
		ctx, cancel := context.WithTimeout(w.baseContext(), 30*time.Second)
		defer cancel()
		direction := int64(0)
		if c.Newer {
			direction = 1
		}
		var task socket.Task = &socket.FetchMessagesTask{
			ThreadKey:            sourceThreadID,
			Direction:            direction,
			ReferenceTimestampMs: c.Before,
			ReferenceMessageId:   refID,
			SyncGroup:            1,
			Cursor:               w.getCursor(1),
		}
		if refID == "" {
			task = &socket.CreateThreadTask{ThreadFBID: sourceThreadID, SyncGroup: 1, MetadataOnly: 0, PreviewOnly: 0}
		}
		tbl, err := client.ExecuteTasks(ctx, task)
		if err == nil && tbl != nil {
			w.syncTable(ctx, tbl, true, true, true)
		}
		if err == nil {
			// When opening an empty thread via CreateThreadTask (no ReferenceID), Meta may
			// return thread metadata with no LSInsertNewMessageRange; avoid hanging 30s.
			if refID == "" {
				grace := time.NewTimer(3 * time.Second)
				select {
				case <-p.done:
					grace.Stop()
				case <-grace.C:
					w.mu.Lock()
					if !p.rangeSeen && p.count == 0 {
						p.hasMore = false
					}
					w.mu.Unlock()
				case <-ctx.Done():
					grace.Stop()
					err = ctx.Err()
				}
			} else {
				select {
				case <-p.done:
				case <-ctx.Done():
					err = ctx.Err()
				}
			}
		}
		w.mu.Lock()
		w.plainHistory = nil
		minimum, maximum, more, messages := p.minimum, p.maximum, p.hasMore, p.messages
		w.mu.Unlock()
		if err != nil {
			done(0, 0, false, "", "Chưa tải được trang lịch sử Messenger tiếp theo. Đang giữ nguyên các tin hiển thị.")
			return
		}
		if minimum == 0 {
			minimum = c.Before
		}
		if maximum == 0 {
			maximum = c.Before
		}
		if more && (len(messages) == 0 || (!c.Newer && minimum > c.Before) || (c.Newer && maximum < c.Before)) {
			done(0, 0, false, "", "Messenger chưa trả về con trỏ lịch sử tiếp theo.")
			return
		}
		for _, message := range messages {
			emit(message)
		}
		done(minimum, maximum, more, p.outCursor, "")
	}()
}

type archiveReaction struct {
	senderID string
	emoji    string
	ts       int64
}

func decodeArchiveMessage(archived *securehistory.DecryptedMessage, threadID string, kind table.ThreadType, self int64) (*events.FBMessage, error) {
	decoded, _, err := decodeArchiveMessageWithReactions(archived, threadID, kind, self)
	return decoded, err
}

func decodeArchiveMessageWithReactions(archived *securehistory.DecryptedMessage, threadID string, kind table.ThreadType, self int64) (*events.FBMessage, []archiveReaction, error) {
	if archived == nil || archived.Message == nil || archived.Message.Message == nil {
		return nil, nil, errors.New("missing archive message")
	}
	backup := archived.Message.Message
	payload, ok := backup.GetPayload().(*waArmadilloBackupMessage.BackupMessage_EncryptedTransportMessage)
	if !ok {
		return nil, nil, nil
	}
	metadata := backup.GetMetadata()
	if metadata.GetMessageID() == "" || metadata.GetSenderID() == "" || archived.Message.TimestampMS < 0 {
		return nil, nil, errors.New("missing archive metadata")
	}
	if id, err := strconv.ParseInt(metadata.GetSenderID(), 10, 64); err != nil || id <= 0 {
		return nil, nil, errors.New("invalid archive sender")
	}
	var application waMsgApplication.MessageApplication
	if err := proto.Unmarshal(payload.EncryptedTransportMessage, &application); err != nil {
		return nil, nil, err
	}
	decoded, err := whatsmeow.DecodeFBApplication(&application)
	if err != nil {
		return nil, nil, err
	}
	server := waTypes.MessengerServer
	if kind == table.ENCRYPTED_OVER_WA_GROUP {
		server = waTypes.GroupServer
	}
	decoded.Info = waTypes.MessageInfo{
		MessageSource: waTypes.MessageSource{
			Chat:     waTypes.NewJID(threadID, server),
			Sender:   waTypes.NewJID(metadata.GetSenderID(), waTypes.MessengerServer),
			IsFromMe: metadata.GetSenderID() == strconv.FormatInt(self, 10),
			IsGroup:  server == waTypes.GroupServer,
		},
		ID:        metadata.GetMessageID(),
		Timestamp: time.UnixMilli(archived.Message.TimestampMS),
	}
	// Apply the most recent valid text edit and collect final per-actor reactions.
	var latest *waConsumerApplication.ConsumerApplication_EditMessage
	var latestTS int64
	reactionsByActor := make(map[string]archiveReaction)
	for _, supplemental := range archived.Supplementals {
		if supplemental == nil || supplemental.Message == nil {
			continue
		}
		nested := &securehistory.DecryptedMessage{Message: supplemental}
		child, _, err := decodeArchiveMessageWithReactions(nested, threadID, kind, self)
		if err != nil || child == nil {
			continue
		}
		consumer, ok := child.Message.(*waConsumerApplication.ConsumerApplication)
		if !ok {
			continue
		}
		childTS := child.Info.Timestamp.UnixMilli()
		if metaTS := supplemental.Message.GetMetadata().GetTimestampMS(); metaTS > 0 {
			childTS = metaTS
		}
		content := consumer.GetPayload().GetContent()
		if edit := content.GetEditMessage(); edit != nil && edit.GetMessage() != nil && edit.GetKey().GetID() == decoded.Info.ID && child.Info.Sender == decoded.Info.Sender && (latest == nil || childTS > latestTS) {
			latest = edit
			latestTS = childTS
		} else if react := content.GetReactionMessage(); react != nil {
			target := react.GetKey().GetID()
			if target != "" && target != decoded.Info.ID {
				continue
			}
			actor := child.Info.Sender.User
			prev, exists := reactionsByActor[actor]
			if !exists || childTS > prev.ts || (childTS == prev.ts && react.GetText() == "") {
				reactionsByActor[actor] = archiveReaction{senderID: actor, emoji: react.GetText(), ts: childTS}
			}
		}
	}
	if latest != nil {
		decoded.Message = makeTextMessage(latest.GetMessage().GetText())
	}
	var reactions []archiveReaction
	for _, rx := range reactionsByActor {
		if rx.emoji != "" {
			reactions = append(reactions, rx)
		}
	}
	sort.Slice(reactions, func(i, j int) bool { return reactions[i].senderID < reactions[j].senderID })
	return &decoded, reactions, nil
}

func marshalSentFBMessage(message armadillo.RealMessageApplicationSub, metadata *waMsgApplication.MessageApplication_Metadata) ([]byte, error) {
	var subproto waMsgApplication.MessageApplication_SubProtocolPayload
	subproto.FutureProof = waCommon.FutureProofBehavior_PLACEHOLDER.Enum()
	switch typedMsg := message.(type) {
	case *waConsumerApplication.ConsumerApplication:
		payload, err := proto.Marshal(typedMsg)
		if err != nil {
			return nil, err
		}
		subproto.SubProtocol = &waMsgApplication.MessageApplication_SubProtocolPayload_ConsumerMessage{
			ConsumerMessage: &waCommon.SubProtocol{Payload: payload, Version: proto.Int32(whatsmeow.FBConsumerMessageVersion)},
		}
	case *waArmadilloApplication.Armadillo:
		payload, err := proto.Marshal(typedMsg)
		if err != nil {
			return nil, err
		}
		subproto.SubProtocol = &waMsgApplication.MessageApplication_SubProtocolPayload_Armadillo{
			Armadillo: &waCommon.SubProtocol{Payload: payload, Version: proto.Int32(whatsmeow.FBArmadilloMessageVersion)},
		}
	default:
		return nil, fmt.Errorf("unsupported message type %T", message)
	}
	return proto.Marshal(&waMsgApplication.MessageApplication{
		Payload: &waMsgApplication.MessageApplication_Payload{
			Content: &waMsgApplication.MessageApplication_Payload_SubProtocol{SubProtocol: &subproto},
		},
		Metadata: metadata,
	})
}

func (w *worker) getHistoryBackupID(ctx context.Context, historyClient *securehistory.Client) (string, error) {
	w.historyUploadMu.Lock()
	defer w.historyUploadMu.Unlock()
	w.historyMu.Lock()
	if w.history != nil && w.history.Device != nil && w.history.Device.BackupID != "" {
		backupID := w.history.Device.BackupID
		w.historyMu.Unlock()
		return backupID, nil
	}
	w.historyMu.Unlock()
	if w.historyBackupID != "" || (!w.historyBackupCheckedAt.IsZero() && time.Since(w.historyBackupCheckedAt) < time.Hour) {
		return w.historyBackupID, nil
	}
	backup, err := historyClient.GetBackup(ctx)
	if errors.Is(err, securehistory.ErrNoPINBackup) {
		w.historyBackupCheckedAt = time.Now()
		return "", nil
	}
	if err != nil {
		return "", err
	}
	w.historyBackupID = backup.ID
	w.historyBackupCheckedAt = time.Now()
	return backup.ID, nil
}

func (w *worker) uploadSentE2EEToHistory(chat waTypes.JID, messageID string, message armadillo.RealMessageApplicationSub, metadata *waMsgApplication.MessageApplication_Metadata) {
	if chat.Server != waTypes.MessengerServer || metadata == nil || len(metadata.GetFrankingKey()) == 0 {
		return
	}
	client := w.getClient()
	e2ee := w.getE2EE()
	userID := w.getUserID()
	if client == nil || e2ee == nil || e2ee.Store == nil || e2ee.Store.IdentityKey == nil || userID <= 0 {
		return
	}
	historyClient := client.GetSecureHistoryClient()
	if historyClient.AppID == "" {
		return
	}
	identity := e2ee.Store.IdentityKey
	go func() {
		ctx, cancel := context.WithTimeout(w.baseContext(), 60*time.Second)
		defer cancel()
		backupID, err := w.getHistoryBackupID(ctx, historyClient)
		if err != nil || backupID == "" {
			return
		}
		otherUserID, err := strconv.ParseInt(chat.User, 10, 64)
		if err != nil || otherUserID <= 0 {
			return
		}
		otid, err := strconv.ParseInt(messageID, 10, 64)
		if err != nil {
			return
		}
		transportBytes, err := marshalSentFBMessage(message, metadata)
		if err != nil {
			return
		}
		franking := hmac.New(sha256.New, metadata.GetFrankingKey())
		franking.Write(transportBytes)
		_ = historyClient.UploadSentMessage(ctx, &securehistory.MinosSentMessage{
			BackupID:       backupID,
			SenderID:       userID,
			OtherUserID:    otherUserID,
			MessageID:      messageID,
			TimestampMS:    otid >> 22,
			TransportBytes: transportBytes,
			FrankingTag:    franking.Sum(nil),
			IdentityPriv:   identity.Priv,
			IdentityPub:    identity.Pub,
		})
	}()
}
