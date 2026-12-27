// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/subtle"
	_ "embed"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"image/jpeg"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/coder/websocket/wsjson"
	"go.mau.fi/mautrix-meta/pkg/messagix/cookies"
)

//go:embed call_bridge.js
var callBridgeScript string

type cdpMessage struct {
	ID        int             `json:"id"`
	Method    string          `json:"method"`
	SessionID string          `json:"sessionId"`
	Params    json.RawMessage `json:"params"`
	Result    json.RawMessage `json:"result"`
	Error     json.RawMessage `json:"error"`
}

type messengerCallBridge struct {
	mu                                              sync.Mutex
	callID, threadID, mode, state                   string
	isIncoming, muted, cameraEnabled, screenSharing bool
	tools                                           *devTools
	sessionID                                       string
	sessions                                        map[string]bool
	process                                         *exec.Cmd
	processDone                                     chan struct{}
	killTree                                        func()
	ctx                                             context.Context
	cancel                                          context.CancelFunc
	closeOnce                                       sync.Once
	server                                          *http.Server
	token, baseURL                                  string
	frames                                          [2][]byte
	// One reader owns CDP; replies and asynchronous events must never consume each other.
	pendingMu sync.Mutex
	pending   map[int]chan cdpMessage
	next      int
	events    chan cdpMessage
}

func newCallBridge(parent context.Context, c command, incoming bool) (*messengerCallBridge, error) {
	ctx, cancel := context.WithCancel(parent)
	b := &messengerCallBridge{ctx: ctx, cancel: cancel, callID: c.CallID, threadID: c.ThreadID,
		mode: "audio", state: "connecting", isIncoming: incoming, sessions: make(map[string]bool),
		pending: make(map[int]chan cdpMessage), events: make(chan cdpMessage, 128)}
	if c.Mode == "video" {
		b.mode = "video"
		b.cameraEnabled = true
	}
	secret := make([]byte, 32)
	if _, err := rand.Read(secret); err != nil {
		cancel()
		return nil, err
	}
	b.token = hex.EncodeToString(secret)
	if b.callID == "" {
		b.callID = "chathub-" + strconv.FormatInt(time.Now().UnixNano(), 10)
	}
	listener, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		cancel()
		return nil, err
	}
	b.baseURL = "http://" + listener.Addr().String()
	b.server = &http.Server{Handler: http.HandlerFunc(b.serveVideo), ReadHeaderTimeout: 5 * time.Second}
	go func() { _ = b.server.Serve(listener) }()
	return b, nil
}

func (b *messengerCallBridge) serveVideo(w http.ResponseWriter, r *http.Request) {
	if subtle.ConstantTimeCompare([]byte(r.URL.Query().Get("token")), []byte(b.token)) != 1 {
		http.Error(w, "Forbidden", http.StatusForbidden)
		return
	}
	if r.Method != http.MethodGet {
		w.WriteHeader(http.StatusMethodNotAllowed)
		return
	}
	kind := 0
	path := strings.TrimPrefix(r.URL.Path, "/snapshot")
	if path == "/local" {
		kind = 1
	} else if path != "/remote" {
		http.NotFound(w, r)
		return
	}
	w.Header().Set("Cache-Control", "no-store")
	w.Header().Set("X-Content-Type-Options", "nosniff")
	// Token authenticates requests from ChatHub's native webview, including snapshots.
	w.Header().Set("Access-Control-Allow-Origin", "*")
	snapshot := strings.HasPrefix(r.URL.Path, "/snapshot/")
	if snapshot {
		b.mu.Lock()
		frame := b.frames[kind]
		b.mu.Unlock()
		if len(frame) == 0 {
			w.WriteHeader(http.StatusNoContent)
			return
		}
		w.Header().Set("Content-Type", "image/jpeg")
		_, _ = w.Write(frame)
		return
	}
	w.Header().Set("Content-Type", "multipart/x-mixed-replace; boundary=frame")
	w.WriteHeader(http.StatusOK)
	flusher, ok := w.(http.Flusher)
	if !ok {
		return
	}
	flusher.Flush()
	ticker := time.NewTicker(time.Second / 14)
	defer ticker.Stop()
	for {
		select {
		case <-r.Context().Done():
			return
		case <-b.ctx.Done():
			return
		case <-ticker.C:
			b.mu.Lock()
			frame := b.frames[kind]
			b.mu.Unlock()
			if len(frame) == 0 {
				continue
			}
			_ = http.NewResponseController(w).SetWriteDeadline(time.Now().Add(3 * time.Second))
			if _, err := fmt.Fprintf(w, "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: %d\r\n\r\n", len(frame)); err != nil {
				return
			}
			if _, err := w.Write(frame); err != nil {
				return
			}
			if _, err := w.Write([]byte("\r\n")); err != nil {
				return
			}
			flusher.Flush()
		}
	}
}

func (b *messengerCallBridge) acceptFrame(payload string) {
	var frame struct {
		Kind string `json:"kind"`
		Data string `json:"b64"`
	}
	if len(payload) > 4<<20 || json.Unmarshal([]byte(payload), &frame) != nil {
		return
	}
	kind := 0
	if frame.Kind == "local" {
		kind = 1
	} else if frame.Kind != "remote" {
		return
	}
	data, err := base64.StdEncoding.DecodeString(frame.Data)
	if err != nil {
		return
	}
	cfg, err := jpeg.DecodeConfig(bytes.NewReader(data))
	if err != nil || cfg.Width > 1920 || cfg.Height > 1920 {
		return
	}
	b.mu.Lock()
	b.frames[kind] = data
	b.mu.Unlock()
}

func (b *messengerCallBridge) startCDP(tools *devTools) {
	b.tools = tools
	tools.conn.SetReadLimit(4 << 20)
	tools.invoke = b.cdpCall
	go func() {
		defer b.cancel()
		for {
			var msg cdpMessage
			if wsjson.Read(b.ctx, tools.conn, &msg) != nil {
				return
			}
			if msg.ID != 0 {
				b.pendingMu.Lock()
				ch := b.pending[msg.ID]
				b.pendingMu.Unlock()
				if ch != nil {
					ch <- msg
				}
				continue
			}
			if msg.Method == "Runtime.bindingCalled" {
				var binding struct {
					Name    string `json:"name"`
					Payload string `json:"payload"`
				}
				if json.Unmarshal(msg.Params, &binding) == nil && binding.Name == "__chathubVideoFrame" {
					b.acceptFrame(binding.Payload)
					continue
				}
			}
			select {
			case b.events <- msg:
			case <-b.ctx.Done():
				return
			}
		}
	}()
}

func (b *messengerCallBridge) cdpCall(ctx context.Context, method string, params any, sessionID string, out any) error {
	b.pendingMu.Lock()
	b.next++
	id := b.next
	ch := make(chan cdpMessage, 1)
	b.pending[id] = ch
	b.pendingMu.Unlock()
	defer func() { b.pendingMu.Lock(); delete(b.pending, id); b.pendingMu.Unlock() }()
	request := map[string]any{"id": id, "method": method, "params": params}
	if sessionID != "" {
		request["sessionId"] = sessionID
	}
	if wsjson.Write(ctx, b.tools.conn, request) != nil {
		return errors.New("call bridge write failed")
	}
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-b.ctx.Done():
		return errors.New("call bridge closed")
	case reply := <-ch:
		if len(reply.Error) > 0 {
			return errors.New("call bridge command refused")
		}
		if out != nil {
			return json.Unmarshal(reply.Result, out)
		}
		return nil
	}
}

func (b *messengerCallBridge) hideTarget(ctx context.Context, targetID string) error {
	var window struct {
		ID int `json:"windowId"`
	}
	if err := b.tools.call(ctx, "Browser.getWindowForTarget", map[string]any{"targetId": targetID}, "", &window); err != nil {
		return err
	}
	// CDP forbids geometry together with minimized windowState. Move first, then minimize.
	for _, bounds := range []map[string]any{{"windowState": "normal"}, {"left": -32000, "top": -32000, "width": 960, "height": 720}, {"windowState": "minimized"}} {
		if err := b.tools.call(ctx, "Browser.setWindowBounds", map[string]any{"windowId": window.ID, "bounds": bounds}, "", nil); err != nil {
			return err
		}
	}
	return nil
}

func (b *messengerCallBridge) attach(ctx context.Context, targetID, session string) error {
	if session == "" {
		var attached struct {
			ID string `json:"sessionId"`
		}
		if err := b.tools.call(ctx, "Target.attachToTarget", map[string]any{"targetId": targetID, "flatten": true}, "", &attached); err != nil {
			return err
		}
		session = attached.ID
	}
	if session == "" {
		return errors.New("missing call session")
	}
	if err := b.hideTarget(ctx, targetID); err != nil {
		return err
	}
	b.mu.Lock()
	b.sessions[session] = true
	b.sessionID = session
	b.mu.Unlock()
	for _, name := range []string{"__chathubCallEvent", "__chathubVideoFrame"} {
		if err := b.tools.call(ctx, "Runtime.addBinding", map[string]any{"name": name}, session, nil); err != nil {
			return err
		}
	}
	if err := b.tools.call(ctx, "Runtime.enable", map[string]any{}, session, nil); err != nil {
		return err
	}
	b.mu.Lock()
	config, _ := json.Marshal(map[string]any{"mode": b.mode, "incoming": b.isIncoming, "muted": b.muted, "cameraEnabled": b.cameraEnabled})
	b.mu.Unlock()
	script := "window.__chathubCallConfig=" + string(config) + ";\n" + callBridgeScript
	if err := b.tools.call(ctx, "Page.addScriptToEvaluateOnNewDocument", map[string]any{"source": script}, session, nil); err != nil {
		return err
	}
	if err := b.evaluate(ctx, session, script); err != nil {
		return err
	}
	return b.tools.call(ctx, "Runtime.runIfWaitingForDebugger", map[string]any{}, session, nil)
}

func (b *messengerCallBridge) evaluate(ctx context.Context, session, expression string) error {
	var result struct {
		Exception json.RawMessage `json:"exceptionDetails"`
	}
	if err := b.tools.call(ctx, "Runtime.evaluate", map[string]any{"expression": expression, "returnByValue": true, "awaitPromise": true}, session, &result); err != nil {
		return err
	}
	if len(result.Exception) > 0 {
		return errors.New("call bridge script failed")
	}
	return nil
}

// Chromium treats presence of --mute-audio as true, even with =false. Omit it for real call audio.
func hiddenCallBrowserArgs(profile string) []string {
	return []string{"--headless=new", "--disable-extensions", "--user-data-dir=" + profile, "--remote-debugging-address=127.0.0.1", "--remote-debugging-port=0",
		"--window-position=-32000,-32000", "--window-size=960,720", "--use-fake-ui-for-media-stream",
		"--autoplay-policy=no-user-gesture-required", "--disable-notifications", "--no-first-run", "--no-default-browser-check",
		"--disable-background-mode", "--disable-sync", "--disable-backgrounding-occluded-windows", "--disable-background-timer-throttling", "--disable-renderer-backgrounding", "about:blank"}
}

func (b *messengerCallBridge) launch(ctx context.Context, dataDir, accountID string, ck *cookies.Cookies, targetURL string) error {
	executable, err := findLoginBrowser()
	if err != nil {
		return err
	}
	profile, err := ensureCallProfileForAccount(dataDir, accountID)
	if err != nil {
		return err
	}
	// Never hand off to an existing, potentially visible browser.
	if _, err = os.Stat(filepath.Join(profile, "DevToolsActivePort")); err == nil {
		transport := &http.Transport{Proxy: nil}
		defer transport.CloseIdleConnections()
		if old, e := dialExistingCallBrowser(ctx, profile, &http.Client{Transport: transport}); e == nil {
			_ = old.conn.CloseNow()
			return errors.New("call profile in use")
		}
		if err = os.Remove(filepath.Join(profile, "DevToolsActivePort")); err != nil {
			return err
		}
	}
	b.process = exec.Command(executable, hiddenCallBrowserArgs(profile)...)
	b.killTree, err = startHiddenCallProcess(b.process)
	if err != nil {
		return err
	}
	b.processDone = make(chan struct{})
	go func() { _ = b.process.Wait(); close(b.processDone) }()
	transport := &http.Transport{Proxy: nil}
	defer transport.CloseIdleConnections()
	tools, err := waitBrowserReady(ctx, b.processDone, func(parent context.Context) (*devTools, error) {
		return dialExistingCallBrowser(parent, profile, &http.Client{Transport: transport})
	})
	if err != nil {
		return err
	}
	b.startCDP(tools)
	for _, origin := range []string{"https://www.facebook.com", "https://www.messenger.com"} {
		if err = b.tools.call(ctx, "Browser.grantPermissions", map[string]any{"origin": origin, "permissions": []string{"audioCapture", "videoCapture"}}, "", nil); err != nil {
			return err
		}
	}
	var targets struct {
		Infos []struct {
			ID   string `json:"targetId"`
			Type string `json:"type"`
		} `json:"targetInfos"`
	}
	if err = b.tools.call(ctx, "Target.getTargets", map[string]any{}, "", &targets); err != nil {
		return err
	}
	var target string
	for _, t := range targets.Infos {
		if t.Type == "page" {
			target = t.ID
			break
		}
	}
	if target == "" {
		return errors.New("missing call page")
	}
	if err = b.attach(ctx, target, ""); err != nil {
		return err
	}
	b.mu.Lock()
	session := b.sessionID
	b.mu.Unlock()
	if err = seedFacebookCookiesCDP(ctx, b.tools, session, ck); err != nil {
		return err
	}
	if err = b.tools.call(ctx, "Target.setDiscoverTargets", map[string]any{"discover": true}, "", nil); err != nil {
		return err
	}
	// New call popups pause before scripts run; hide and inject before resuming them.
	if err = b.tools.call(ctx, "Target.setAutoAttach", map[string]any{"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}, "", nil); err != nil {
		return err
	}
	return b.tools.call(ctx, "Page.navigate", map[string]any{"url": targetURL}, session, nil)
}

func (b *messengerCallBridge) close() {
	b.closeOnce.Do(func() {
		if b.tools != nil {
			ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
			_ = b.control(ctx, "hangup()")
			_ = b.tools.call(ctx, "Browser.close", map[string]any{}, "", nil)
			cancel()
			if b.tools.conn != nil {
				_ = b.tools.conn.CloseNow()
			}
		}
		b.cancel()
		if b.server != nil {
			_ = b.server.Close()
		}
		if b.killTree != nil {
			b.killTree()
		}
		if b.processDone != nil {
			select {
			case <-b.processDone:
			case <-time.After(3 * time.Second):
			}
		}
	})
}

func (b *messengerCallBridge) control(ctx context.Context, expression string) error {
	b.mu.Lock()
	sessions := make([]string, 0, len(b.sessions))
	for session := range b.sessions {
		sessions = append(sessions, session)
	}
	b.mu.Unlock()
	if len(sessions) == 0 {
		return errors.New("call bridge not ready")
	}
	var last error
	applied := false
	for _, session := range sessions {
		if err := b.evaluate(ctx, session, "(() => { if (!window.__chathubBridge) throw new Error('bridge unavailable'); return window.__chathubBridge."+expression+"; })()"); err != nil {
			last = err
		} else {
			applied = true
		}
	}
	if applied {
		return nil
	}
	return last
}

func (b *messengerCallBridge) status(ok bool, detail string) {
	b.mu.Lock()
	defer b.mu.Unlock()
	message := "Đang kết nối cuộc gọi Messenger trong ChatHub…"
	switch b.state {
	case "ringing":
		message = "Đang đổ chuông…"
	case "open":
		message = "Đã kết nối cuộc gọi Messenger."
	case "failed":
		message = "Không kết nối được cuộc gọi Messenger trong ChatHub."
	}
	if detail != "" {
		message = detail
	}
	emit(map[string]any{"event": "call_status", "ok": ok, "call_id": b.callID, "thread_id": b.threadID, "mode": b.mode, "state": b.state,
		"muted": b.muted, "camera_enabled": b.cameraEnabled, "screen_sharing": b.screenSharing, "remote_video_url": b.baseURL + "/remote?token=" + b.token,
		"local_video_url": b.baseURL + "/local?token=" + b.token, "detail": detail, "message": message})
}

func (w *worker) openCall(c command) {
	w.callLaunchMu.Lock()
	defer w.callLaunchMu.Unlock()
	userID := w.getUserID()
	listening := c.Cmd == "listen_calls"
	failCall := func() {
		if listening {
			return
		}
		emit(map[string]any{"event": "call_status", "ok": false, "call_id": c.CallID, "thread_id": c.ThreadID, "mode": c.Mode, "state": "failed", "muted": false, "camera_enabled": false, "screen_sharing": false, "remote_video_url": "", "local_video_url": "", "detail": "Không kết nối được cuộc gọi Messenger trong ChatHub.", "message": "Không kết nối được cuộc gọi Messenger trong ChatHub."})
	}
	if w.baseContext().Err() != nil || (c.AccountID != "" && !accountMatches(c.AccountID, userID)) {
		failCall()
		return
	}
	w.mu.RLock()
	ck := w.sessionCookies
	incoming := c.Incoming
	if c.CallID == "" {
		for _, active := range w.activeCalls {
			if active.threadID == c.ThreadID {
				c.CallID = active.callID
				break
			}
		}
	}
	if active, ok := w.activeCalls[c.CallID]; ok && active.threadID == c.ThreadID {
		incoming = true
		if c.Mode == "" {
			c.Mode = active.mode
		}
	}
	w.mu.RUnlock()
	if ck == nil || userID <= 0 {
		failCall()
		return
	}
	embedded := os.Getenv("CHATHUB_EMBEDDED_CALL") == "1" && w.callLauncher == nil
	targetURL := "https://www.facebook.com/"
	if listening {
		w.callBridgeMu.Lock()
		busy := w.embeddedCallID != ""
		w.callBridgeMu.Unlock()
		if !embedded || busy {
			return
		}
	} else if embedded && c.Incoming && strings.HasPrefix(c.CallID, "web-") && c.ThreadID == c.CallID {
		// The open WebView owns this invitation. Rust answers it in place.
		w.stopCallBridgeLocked("replaced")
	} else {
		var err error
		targetURL, err = w.resolveCallURL(c.ThreadID, c.CallURL)
		if err != nil {
			failCall()
			return
		}
		w.stopCallBridgeLocked("replaced")
	}
	if embedded {
		callID := c.CallID
		if callID == "" {
			callID = "chathub-" + strconv.FormatInt(time.Now().UnixNano(), 10)
		}
		mode := "audio"
		if c.Mode == "video" {
			mode = "video"
		}
		cookieList := make([]map[string]any, 0, 5)
		allCookies := ck.GetAll()
		for _, name := range []cookies.MetaCookieName{
			cookies.FBCookieCUser,
			cookies.FBCookieXS,
			cookies.MetaCookieDatr,
			cookies.FBCookieSB,
			cookies.FBCookieFR,
		} {
			if val := allCookies[name]; val != "" {
				cookieList = append(cookieList, map[string]any{
					"name":    string(name),
					"value":   val,
					"domain":  ".facebook.com",
					"expires": -1,
				})
			}
		}
		if !listening {
			w.callBridgeMu.Lock()
			w.embeddedCallID = callID
			w.embeddedThreadID = c.ThreadID
			w.callBridgeMu.Unlock()
		}
		emit(map[string]any{
			"event":      "mcall_host_open",
			"listening":  listening,
			"call_id":    callID,
			"thread_id":  c.ThreadID,
			"account_id": strconv.FormatInt(userID, 10),
			"mode":       mode,
			"incoming":   incoming,
			"url":        targetURL,
			"cookies":    cookieList,
		})
		return
	}
	b, err := newCallBridge(w.baseContext(), c, incoming)
	if err != nil {
		failCall()
		return
	}
	w.callBridgeMu.Lock()
	w.callBridge = b
	w.callBridgeMu.Unlock()
	ctx, cancel := context.WithTimeout(b.ctx, 20*time.Second)
	defer cancel()
	if w.callLauncher != nil {
		err = w.callLauncher(ctx, os.Getenv("CHATHUB_DATA"), strconv.FormatInt(userID, 10), ck, targetURL)
	} else {
		err = b.launch(ctx, os.Getenv("CHATHUB_DATA"), strconv.FormatInt(userID, 10), ck, targetURL)
	}
	if err != nil {
		b.mu.Lock()
		b.state = "failed"
		b.mu.Unlock()
		b.status(false, "")
		w.stopCallBridgeLocked("failed")
		return
	}
	b.status(true, "")
	go w.watchCallBridge(b)
}

func (w *worker) stopCallBridge(reason string) {
	w.callLaunchMu.Lock()
	defer w.callLaunchMu.Unlock()
	w.stopCallBridgeLocked(reason)
}
func (w *worker) stopCallBridgeLocked(reason string) {
	w.callBridgeMu.Lock()
	b := w.callBridge
	w.callBridge = nil
	embID := w.embeddedCallID
	embThread := w.embeddedThreadID
	w.embeddedCallID = ""
	w.embeddedThreadID = ""
	w.callBridgeMu.Unlock()
	if embID != "" {
		emit(map[string]any{"event": "mcall_host_close", "call_id": embID, "thread_id": embThread})
		w.emitCallEndedEvent(embID, embThread, reason)
	}
	if b == nil {
		return
	}
	b.close()
	w.emitCallEndedEvent(b.callID, b.threadID, reason)
}
func (w *worker) matchingBridge(c command) *messengerCallBridge {
	if c.AccountID != "" && !accountMatches(c.AccountID, w.getUserID()) {
		return nil
	}
	w.callBridgeMu.Lock()
	defer w.callBridgeMu.Unlock()
	b := w.callBridge
	if b == nil || (c.CallID != "" && c.CallID != b.callID) || (c.ThreadID != "" && c.ThreadID != b.threadID) {
		return nil
	}
	return b
}
func (w *worker) endCall(c command) {
	w.callLaunchMu.Lock()
	defer w.callLaunchMu.Unlock()
	w.callBridgeMu.Lock()
	embMatch := w.embeddedCallID != "" &&
		(c.CallID == "" || c.CallID == w.embeddedCallID) &&
		(c.ThreadID == "" || c.ThreadID == w.embeddedThreadID)
	w.callBridgeMu.Unlock()
	if embMatch || w.matchingBridge(c) != nil {
		w.stopCallBridgeLocked("local_ended")
	}
}
func (w *worker) setCallMute(c command)        { w.updateCallControl(c, "mute") }
func (w *worker) setCallCamera(c command)      { w.updateCallControl(c, "camera") }
func (w *worker) setCallScreenShare(c command) { w.updateCallControl(c, "screen") }
func (w *worker) updateCallControl(c command, kind string) {
	w.callLaunchMu.Lock()
	defer w.callLaunchMu.Unlock()
	w.callBridgeMu.Lock()
	embID := w.embeddedCallID
	embThread := w.embeddedThreadID
	w.callBridgeMu.Unlock()
	if embID != "" && (c.CallID == "" || c.CallID == embID) && (c.ThreadID == "" || c.ThreadID == embThread) {
		// The foreground WebView2 owns the display picker and passes the
		// selected video directly to the embedded call host.
		return
	}
	b := w.matchingBridge(c)
	if b == nil {
		return
	}
	if kind == "screen" {
		b.status(true, "Cần WebView2 để chọn màn hình chia sẻ trong Messenger.")
		return
	}
	var expression string
	if kind == "mute" {
		if c.Muted == nil {
			b.status(true, "Thiếu trạng thái micrô.")
			return
		}
		expression = fmt.Sprintf("setMute(%t)", *c.Muted)
	} else {
		if c.Enabled == nil {
			b.status(true, "Thiếu trạng thái camera.")
			return
		}
		expression = fmt.Sprintf("setCamera(%t)", *c.Enabled)
	}
	ctx, cancel := context.WithTimeout(b.ctx, 3*time.Second)
	defer cancel()
	if err := b.control(ctx, expression); err != nil {
		b.status(true, "Không cập nhật được điều khiển cuộc gọi Messenger.")
		return
	}
	b.mu.Lock()
	if kind == "mute" {
		b.muted = *c.Muted
	} else {
		b.cameraEnabled = *c.Enabled
	}
	b.mu.Unlock()
	b.status(true, "")
}

func (w *worker) watchCallBridge(b *messengerCallBridge) {
	for {
		select {
		case <-b.ctx.Done():
			w.callLaunchMu.Lock()
			if w.matchingBridge(command{CallID: b.callID}) == b {
				w.stopCallBridgeLocked("bridge_closed")
			}
			w.callLaunchMu.Unlock()
			return
		case msg := <-b.events:
			if b.ctx.Err() != nil {
				continue
			}
			if msg.Method == "Target.attachedToTarget" {
				var p struct {
					Session string `json:"sessionId"`
					Target  struct {
						ID   string `json:"targetId"`
						Type string `json:"type"`
					} `json:"targetInfo"`
				}
				if json.Unmarshal(msg.Params, &p) != nil {
					continue
				}
				b.mu.Lock()
				known := b.sessions[p.Session]
				b.mu.Unlock()
				if known {
					continue
				}
				ctx, cancel := context.WithTimeout(b.ctx, 5*time.Second)
				var err error
				if p.Target.Type == "page" {
					err = b.attach(ctx, p.Target.ID, p.Session)
				} else {
					err = b.tools.call(ctx, "Runtime.runIfWaitingForDebugger", map[string]any{}, p.Session, nil)
				}
				cancel()
				if err != nil {
					b.cancel()
				}
			}
			if msg.Method == "Target.detachedFromTarget" {
				var p struct {
					Session string `json:"sessionId"`
				}
				_ = json.Unmarshal(msg.Params, &p)
				b.mu.Lock()
				delete(b.sessions, p.Session)
				empty := len(b.sessions) == 0
				b.mu.Unlock()
				if empty {
					b.cancel()
				}
			}
			if msg.Method != "Runtime.bindingCalled" {
				continue
			}
			var p struct {
				Name    string `json:"name"`
				Payload string `json:"payload"`
			}
			if json.Unmarshal(msg.Params, &p) != nil || p.Name != "__chathubCallEvent" {
				continue
			}
			var event struct {
				Kind  string `json:"kind"`
				State string `json:"state"`
			}
			if json.Unmarshal([]byte(p.Payload), &event) != nil {
				continue
			}
			if event.Kind == "ready" {
				b.mu.Lock()
				muted, camera := b.muted, b.cameraEnabled
				b.mu.Unlock()
				ctx, cancel := context.WithTimeout(b.ctx, 3*time.Second)
				// New document/popup inherits current native controls, including tracks acquired later.
				_ = b.evaluate(ctx, msg.SessionID, fmt.Sprintf("window.__chathubBridge && (window.__chathubBridge.setMute(%t), window.__chathubBridge.setCamera(%t))", muted, camera))
				cancel()
				continue
			}
			if event.State == "ended" {
				w.callLaunchMu.Lock()
				if w.matchingBridge(command{CallID: b.callID}) == b {
					w.stopCallBridgeLocked("remote_ended")
				}
				w.callLaunchMu.Unlock()
				return
			}
			switch event.State {
			case "connecting", "ringing", "open", "failed":
			default:
				continue
			}
			w.callLaunchMu.Lock()
			if b.ctx.Err() != nil || w.matchingBridge(command{CallID: b.callID}) != b {
				w.callLaunchMu.Unlock()
				continue
			}
			b.mu.Lock()
			if b.state == "open" && (event.State == "connecting" || event.State == "ringing" || event.State == "failed") {
				b.mu.Unlock()
				w.callLaunchMu.Unlock()
				continue
			}
			changed := b.state != event.State
			b.state = event.State
			b.mu.Unlock()
			if changed {
				b.status(event.State != "failed", "")
			}
			if event.State == "failed" {
				b.cancel()
			}
			w.callLaunchMu.Unlock()
		}
	}
}
