// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"time"

	"github.com/coder/websocket"
	"github.com/coder/websocket/wsjson"
	"go.mau.fi/mautrix-meta/pkg/messagix/cookies"
	metaTypes "go.mau.fi/mautrix-meta/pkg/messagix/types"
)

var errBrowserNotReady = errors.New("browser login not complete")
var endpointPath = regexp.MustCompile(`^/devtools/browser/[A-Za-z0-9-]+$`)

type browserStartError struct{ code string }

func (e *browserStartError) Error() string { return e.code }

func browserStartupMessage(err error) string {
	code := "browser_endpoint"
	var stage *browserStartError
	if errors.As(err, &stage) {
		code = stage.code
	}
	var text string
	switch code {
	case "browser_missing":
		text = "Không tìm thấy Microsoft Edge hoặc Google Chrome trên máy."
	case "browser_profile":
		text = "Không chuẩn bị được thư mục đăng nhập riêng. Đóng cửa sổ ChatHub cũ rồi mở lại ứng dụng."
	case "browser_spawn":
		text = "Windows chưa khởi động được cửa sổ trình duyệt đăng nhập."
	case "browser_bridge":
		text = "Trình duyệt đã mở nhưng cầu nối với ChatHub chưa sẵn sàng. Hãy bấm Kết nối Messenger để mở lại lượt đăng nhập."
	case "browser_exit":
		text = "Cửa sổ đăng nhập đã kết thúc trước khi cầu nối sẵn sàng. Hãy bấm Kết nối Messenger để thử lại."
	default:
		text = "Cầu nối trình duyệt chưa sẵn sàng trong thời gian chờ. Hãy bấm Kết nối Messenger để thử lại."
	}
	return text + " Mã lỗi: " + code + "."
}

func waitBrowserReady(ctx context.Context, exited <-chan struct{}, attempt func(context.Context) (*devTools, error)) (*devTools, error) {
	timer := time.NewTicker(150 * time.Millisecond)
	defer timer.Stop()
	var last error = &browserStartError{code: "browser_endpoint"}
	launcherExited := false
	exitWatch := exited
wait:
	for {
		if ctx.Err() != nil {
			break
		}
		tools, err := attempt(ctx)
		if err == nil {
			return tools, nil
		}
		last = err
		select {
		case <-ctx.Done():
			break wait
		case <-exitWatch:
			// Edge's launcher can exit after handing off to its browser child.
			launcherExited = true
			exitWatch = nil
		case <-timer.C:
		}
	}
	select {
	case <-exited:
		launcherExited = true
	default:
	}
	var stage *browserStartError
	if launcherExited && errors.As(last, &stage) && stage.code == "browser_endpoint" {
		return nil, &browserStartError{code: "browser_exit"}
	}
	return nil, last
}

func debugEndpoint(value string) (string, error) {
	parts := strings.Split(strings.TrimSpace(value), "\n")
	if len(parts) != 2 {
		return "", errors.New("invalid browser endpoint")
	}
	port, err := strconv.Atoi(strings.TrimSpace(parts[0]))
	path := strings.TrimSpace(parts[1])
	if err != nil || port < 1 || port > 65535 || !endpointPath.MatchString(path) {
		return "", errors.New("invalid browser endpoint")
	}
	return "ws://127.0.0.1:" + strconv.Itoa(port) + path, nil
}

func browserPageAllowed(value string) bool {
	u, err := url.Parse(value)
	if err != nil || u.Scheme != "https" || u.User != nil || u.Port() != "" {
		return false
	}
	switch strings.ToLower(u.Hostname()) {
	case "facebook.com", "www.facebook.com", "m.facebook.com", "web.facebook.com", "messenger.com", "www.messenger.com":
	default:
		return false
	}
	path := strings.ToLower(u.Path)
	for _, prefix := range []string{"/login", "/checkpoint", "/two_step", "/recover", "/auth", "/privacy/consent"} {
		if strings.HasPrefix(path, prefix) {
			return false
		}
	}
	return true
}

type browserCookie struct {
	Name    string  `json:"name"`
	Value   string  `json:"value"`
	Domain  string  `json:"domain"`
	Expires float64 `json:"expires"`
}

func facebookCookies(values []browserCookie) (*cookies.Cookies, error) {
	selected := map[cookies.MetaCookieName]string{}
	now := float64(time.Now().Unix())
	for _, c := range values {
		domain := strings.TrimPrefix(strings.ToLower(c.Domain), ".")
		if domain != "facebook.com" || c.Value == "" || (c.Expires > 0 && c.Expires < now) {
			continue
		}
		switch c.Name {
		case "c_user", "xs", "datr", "sb", "fr":
			selected[cookies.MetaCookieName(c.Name)] = c.Value
		}
	}
	c := &cookies.Cookies{Platform: metaTypes.Facebook}
	c.UpdateValues(selected)
	if len(c.GetMissingCookieNames()) > 0 || c.GetUserID() <= 0 {
		return nil, errBrowserNotReady
	}
	return c, nil
}

type devTools struct {
	conn   *websocket.Conn
	next   int
	invoke func(context.Context, string, any, string, any) error
}

func (d *devTools) call(ctx context.Context, method string, params any, sessionID string, out any) error {
	if d.invoke != nil {
		return d.invoke(ctx, method, params, sessionID, out)
	}
	d.next++
	request := map[string]any{"id": d.next, "method": method, "params": params}
	if sessionID != "" {
		request["sessionId"] = sessionID
	}
	if wsjson.Write(ctx, d.conn, request) != nil {
		return errors.New("browser command failed")
	}
	for {
		var response struct {
			ID     int             `json:"id"`
			Result json.RawMessage `json:"result"`
			Error  json.RawMessage `json:"error"`
		}
		if wsjson.Read(ctx, d.conn, &response) != nil {
			return errors.New("browser response failed")
		}
		if response.ID != d.next {
			continue
		}
		if len(response.Error) > 0 {
			return errors.New("browser refused command")
		}
		if out != nil && json.Unmarshal(response.Result, out) != nil {
			return errors.New("invalid browser response")
		}
		return nil
	}
}

func collectFacebookSession(ctx context.Context, d *devTools) (*cookies.Cookies, error) {
	var targets struct {
		Targets []struct {
			ID   string `json:"targetId"`
			Type string `json:"type"`
			URL  string `json:"url"`
		} `json:"targetInfos"`
	}
	if err := d.call(ctx, "Target.getTargets", map[string]any{}, "", &targets); err != nil {
		return nil, err
	}
	var lastErr error = errBrowserNotReady
	for _, t := range targets.Targets {
		if t.Type != "page" || !browserPageAllowed(t.URL) {
			continue
		}
		var attached struct {
			ID string `json:"sessionId"`
		}
		if err := d.call(ctx, "Target.attachToTarget", map[string]any{"targetId": t.ID, "flatten": true}, "", &attached); err != nil {
			return nil, err
		}
		if attached.ID == "" {
			return nil, errors.New("missing browser session")
		}
		var result struct {
			Cookies []browserCookie `json:"cookies"`
		}
		err := d.call(ctx, "Network.getCookies", map[string]any{"urls": []string{"https://www.facebook.com/"}}, attached.ID, &result)
		// Detach even if the user has not completed sign-in or ctx expired; no page scripts are evaluated.
		detachCtx, detachCancel := context.WithTimeout(context.WithoutCancel(ctx), 2*time.Second)
		_ = d.call(detachCtx, "Target.detachFromTarget", map[string]any{"sessionId": attached.ID}, "", nil)
		detachCancel()
		if err != nil {
			return nil, err
		}
		c, cookieErr := facebookCookies(result.Cookies)
		if cookieErr == nil {
			return c, nil
		}
		lastErr = cookieErr
	}
	return nil, lastErr
}

type browserLogin struct {
	process *exec.Cmd
	done    chan struct{}
	profile string
	tools   *devTools
}

func browserProfile(data, owned string) (string, error) {
	if data == "" || !filepath.IsAbs(data) {
		return "", errors.New("missing private directory")
	}
	if owned == "" {
		return os.MkdirTemp(data, "messenger-login-")
	}
	relative, err := filepath.Rel(data, owned)
	if err != nil || strings.ContainsAny(relative, "/\\") || !strings.HasPrefix(relative, "messenger-login-") {
		return "", errors.New("invalid owned profile")
	}
	if info, err := os.Lstat(owned); os.IsNotExist(err) {
		if err = os.Mkdir(owned, 0700); err != nil {
			return "", err
		}
	} else if err != nil || !info.IsDir() || info.Mode()&os.ModeSymlink != 0 {
		return "", errors.New("invalid profile directory")
	}
	entries, err := os.ReadDir(owned)
	if err != nil || len(entries) != 0 {
		return "", errors.New("profile is not fresh")
	}
	return owned, nil
}

func findLoginBrowser() (string, error) {
	for _, root := range []string{os.Getenv("ProgramFiles(x86)"), os.Getenv("ProgramFiles"), os.Getenv("LOCALAPPDATA")} {
		if root == "" {
			continue
		}
		for _, name := range []string{"Microsoft/Edge/Application/msedge.exe", "Google/Chrome/Application/chrome.exe"} {
			candidate := filepath.Join(root, filepath.FromSlash(name))
			if info, err := os.Stat(candidate); err == nil && !info.IsDir() {
				return candidate, nil
			}
		}
	}
	return "", errors.New("no supported browser")
}

func startLoginBrowser(ctx context.Context, data string) (*browserLogin, error) {
	return startLoginBrowserAt(ctx, data, "https://www.facebook.com/")
}

func startLoginBrowserAt(ctx context.Context, data, startURL string) (*browserLogin, error) {
	if data == "" || !filepath.IsAbs(data) {
		return nil, &browserStartError{code: "browser_profile"}
	}
	executable, err := findLoginBrowser()
	if err != nil {
		return nil, &browserStartError{code: "browser_missing"}
	}
	// A new directory is always used. Existing browser profiles are never opened.
	profile, err := browserProfile(data, os.Getenv("CHATHUB_BROWSER_PROFILE"))
	if err != nil {
		return nil, &browserStartError{code: "browser_profile"}
	}
	b := &browserLogin{profile: profile, done: make(chan struct{})}
	privateMode := "--incognito"
	if strings.EqualFold(filepath.Base(executable), "msedge.exe") {
		privateMode = "--inprivate"
	}
	b.process = exec.Command(executable, "--user-data-dir="+profile, "--remote-debugging-address=127.0.0.1", "--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check", "--disable-background-mode", "--disable-sync", privateMode, "--new-window", startURL)
	// Browser stderr/stdout deliberately discarded: no credential-bearing console logs.
	if err = b.process.Start(); err != nil {
		close(b.done)
		b.Close()
		return nil, &browserStartError{code: "browser_spawn"}
	}
	go func() {
		_ = b.process.Wait()
		close(b.done)
	}()
	// Reuse a single proxy-free HTTP transport across startup readiness probes.
	transport := &http.Transport{Proxy: nil}
	defer transport.CloseIdleConnections()
	httpClient := &http.Client{Transport: transport}
	b.tools, err = waitBrowserReady(ctx, b.done, func(parent context.Context) (*devTools, error) {
		content, readErr := os.ReadFile(filepath.Join(profile, "DevToolsActivePort"))
		if os.IsPermission(readErr) {
			return nil, &browserStartError{code: "browser_profile"}
		}
		if readErr != nil {
			return nil, &browserStartError{code: "browser_endpoint"}
		}
		endpoint, parseErr := debugEndpoint(string(content))
		if parseErr != nil {
			return nil, &browserStartError{code: "browser_endpoint"}
		}
		attempt, cancel := context.WithTimeout(parent, time.Second)
		defer cancel()
		conn, _, dialErr := websocket.Dial(attempt, endpoint, &websocket.DialOptions{HTTPClient: httpClient})
		if dialErr != nil {
			return nil, &browserStartError{code: "browser_bridge"}
		}
		conn.SetReadLimit(1 << 20)
		return &devTools{conn: conn}, nil
	})
	if err != nil {
		b.Close()
		return nil, err
	}
	return b, nil
}

func removeOwnedProfileWithRetry(profile string) {
	parent := os.Getenv("CHATHUB_DATA")
	relative, err := filepath.Rel(parent, profile)
	if err != nil || parent == "" || !filepath.IsAbs(parent) || strings.ContainsAny(relative, "/\\") || !strings.HasPrefix(relative, "messenger-login-") {
		return
	}
	for attempt := 0; attempt < 10; attempt++ {
		if err := os.RemoveAll(profile); err == nil || os.IsNotExist(err) {
			return
		}
		time.Sleep(150 * time.Millisecond)
	}
}

func (b *browserLogin) Close() bool {
	if b == nil {
		return true
	}
	closed := b.process == nil || b.process.Process == nil
	if b.tools != nil {
		ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
		closed = b.tools.call(ctx, "Browser.close", map[string]any{}, "", nil) == nil
		cancel()
		_ = b.tools.conn.CloseNow()
		b.tools = nil
	}
	select {
	case <-b.done:
	case <-time.After(3 * time.Second):
		if b.process != nil && b.process.Process != nil {
			_ = b.process.Process.Kill()
		}
		select {
		case <-b.done:
		case <-time.After(time.Second):
			return false
		}
	}
	// A launcher exit does not prove its browser child stopped. On a failed
	// CDP close the caller must exit the worker; Rust then closes its tree job.
	if !closed {
		return false
	}
	// Only remove the exact mkdtemp directory owned by this login, retrying briefly
	// in case a handed-off browser child is still releasing Windows file locks.
	removeOwnedProfileWithRetry(b.profile)
	return true
}

func (w *worker) browserPrompt(text string) {
	emit(map[string]any{"event": "login", "step": map[string]any{"type": "browser", "instructions": text, "submit_label": "Tôi đã đăng nhập", "user_input": map[string]any{"fields": []any{}}}})
}

func (w *worker) beginWebViewLogin() bool {
	if w.browser != nil {
		_ = w.browser.Close()
		w.browser = nil
	}
	status("Messenger: đang mở cửa sổ đăng nhập trong ChatHub…")
	w.browserPrompt("Đăng nhập Facebook trong cửa sổ của ChatHub vừa mở và hoàn tất xác minh. Khi vào được Facebook/Messenger, ChatHub sẽ tự động kết nối (hoặc bấm “Tôi đã đăng nhập” bên dưới).")
	return true
}

func (w *worker) finishWebViewLogin(rawCookies []browserCookie) bool {
	c, err := facebookCookies(rawCookies)
	if errors.Is(err, errBrowserNotReady) {
		w.browserPrompt("Chưa xác nhận đăng nhập xong. Hãy hoàn tất mật khẩu, mã xác minh và các yêu cầu của Facebook trong cửa sổ đăng nhập của ChatHub rồi bấm “Tôi đã đăng nhập” lại.")
		return true
	}
	if err != nil {
		fail("Phiên đăng nhập Messenger chưa hợp lệ. Hãy bấm Kết nối Messenger để thử lại.")
		return false
	}
	w.startConnect(&session{Cookies: c})
	return true
}

func (w *worker) beginBrowserLogin() bool {
	if w.browser != nil {
		closed := w.browser.Close()
		w.browser = nil
		if !closed {
			fail("Không xác nhận được cửa sổ đăng nhập đã đóng. Bấm Kết nối Messenger để thử lại. Mã lỗi: browser_shutdown.")
			return false
		}
	}
	status("Messenger: đang mở trình duyệt để bạn đăng nhập…")
	ctx, cancel := context.WithTimeout(w.baseContext(), 25*time.Second)
	defer cancel()
	var err error
	w.browser, err = startLoginBrowser(ctx, os.Getenv("CHATHUB_DATA"))
	if err != nil {
		fail(browserStartupMessage(err))
		return false
	}
	w.browserPrompt("Đăng nhập Facebook trong cửa sổ Edge/Chrome vừa mở và hoàn tất xác minh. Sau khi thấy trang Facebook, bấm “Tôi đã đăng nhập” bên dưới để kết nối ChatHub. Cửa sổ này chỉ dùng để đăng nhập, không dùng làm trình duyệt hằng ngày.")
	return true
}

func (w *worker) finishBrowserLogin() bool {
	if w.browser == nil {
		fail("Cửa sổ đăng nhập chưa mở. Bấm Kết nối Messenger để thử lại.")
		return false
	}
	ctx, cancel := context.WithTimeout(w.baseContext(), 12*time.Second)
	defer cancel()
	c, err := collectFacebookSession(ctx, w.browser.tools)
	if errors.Is(err, errBrowserNotReady) {
		w.browserPrompt("Chưa xác nhận đăng nhập xong. Hãy hoàn tất mật khẩu, mã xác minh và các yêu cầu của Facebook trong trình duyệt. Khi đã vào trang Facebook, bấm “Tôi đã đăng nhập” lại.")
		return true
	}
	if err != nil {
		w.browser.Close()
		w.browser = nil
		fail("Không đọc được phiên từ cửa sổ đăng nhập riêng. Bấm Kết nối Messenger để mở lại. Mã lỗi: browser_handoff.")
		return false
	}
	closed := w.browser.Close()
	w.browser = nil
	if !closed {
		fail("Không xác nhận được cửa sổ đăng nhập đã đóng. Bấm Kết nối Messenger để thử lại. Mã lỗi: browser_shutdown.")
		return false
	}
	w.startConnect(&session{Cookies: c})
	return true
}
