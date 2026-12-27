// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"image"
	"image/jpeg"
	"io"
	"mime"
	"mime/multipart"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/coder/websocket"
	"github.com/coder/websocket/wsjson"
	"go.mau.fi/mautrix-meta/pkg/messagix/cookies"
)

// Exercise production attachment and navigation against existing cookie-seeding fixture.
func navigateTestCallBridge(ctx context.Context, tools *devTools, ck *cookies.Cookies, target string) error {
	b, err := newCallBridge(ctx, command{Mode: "video"}, false)
	if err != nil {
		return err
	}
	defer b.close()
	b.startCDP(tools)
	if err = b.attach(ctx, "call-tab", ""); err != nil {
		return err
	}
	if err = seedFacebookCookiesCDP(ctx, tools, b.sessionID, ck); err != nil {
		return err
	}
	return tools.call(ctx, "Page.navigate", map[string]any{"url": target}, b.sessionID, nil)
}

func TestCallBridgeVideoServer(t *testing.T) {
	b, err := newCallBridge(context.Background(), command{CallID: "test"}, false)
	if err != nil {
		t.Fatal(err)
	}
	defer b.close()
	if len(b.token) != 64 {
		t.Fatal("token must contain 32 random bytes")
	}
	var jpegData bytes.Buffer
	if err = jpeg.Encode(&jpegData, image.NewRGBA(image.Rect(0, 0, 8, 6)), nil); err != nil {
		t.Fatal(err)
	}
	payload, _ := json.Marshal(map[string]string{"kind": "remote", "b64": base64.StdEncoding.EncodeToString(jpegData.Bytes())})
	client := &http.Client{Timeout: 2 * time.Second}
	for _, path := range []string{"/remote", "/local", "/snapshot/remote", "/snapshot/local"} {
		for _, token := range []string{"", "wrong"} {
			response, err := client.Get(b.baseURL + path + "?token=" + token)
			if err != nil {
				t.Fatal(err)
			}
			response.Body.Close()
			if response.StatusCode != http.StatusForbidden {
				t.Fatalf("%s allowed invalid token", path)
			}
		}
		if strings.Contains(path, "snapshot") {
			response, err := client.Get(b.baseURL + path + "?token=" + b.token)
			if err != nil {
				t.Fatal(err)
			}
			response.Body.Close()
			if response.StatusCode != http.StatusNoContent {
				t.Fatal("empty snapshot should return 204")
			}
		}
	}
	b.acceptFrame(string(payload))
	localPayload, _ := json.Marshal(map[string]string{"kind": "local", "b64": base64.StdEncoding.EncodeToString(jpegData.Bytes())})
	b.acceptFrame(string(localPayload))
	for _, kind := range []string{"remote", "local"} {
		response, err := client.Get(b.baseURL + "/snapshot/" + kind + "?token=" + b.token)
		if err != nil {
			t.Fatal(err)
		}
		data, _ := io.ReadAll(response.Body)
		response.Body.Close()
		if response.Header.Get("Content-Type") != "image/jpeg" || !bytes.Equal(data, jpegData.Bytes()) {
			t.Fatal("snapshot JPEG changed")
		}
		response, err = client.Get(b.baseURL + "/" + kind + "?token=" + b.token)
		if err != nil {
			t.Fatal(err)
		}
		_, params, err := mime.ParseMediaType(response.Header.Get("Content-Type"))
		if err != nil {
			t.Fatal(err)
		}
		part, err := multipart.NewReader(response.Body, params["boundary"]).NextPart()
		if err != nil {
			t.Fatal(err)
		}
		data, err = io.ReadAll(part)
		response.Body.Close()
		if err != nil || !bytes.Equal(data, jpegData.Bytes()) {
			t.Fatal("invalid MJPEG frame")
		}
	}
	b.acceptFrame(`{"kind":"remote","b64":"not a jpeg"}`)
	b.close()
	if response, err := client.Get(b.baseURL + "/remote?token=" + b.token); err == nil {
		response.Body.Close()
		t.Fatal("closed bridge still serves HTTP")
	}
}

func TestHiddenCallBrowserArgs(t *testing.T) {
	args := hiddenCallBrowserArgs("private-profile")
	joined := strings.Join(args, " ")
	for _, required := range []string{"--remote-debugging-address=127.0.0.1", "--remote-debugging-port=0", "--window-position=-32000,-32000", "--window-size=960,720", "--use-fake-ui-for-media-stream", "--autoplay-policy=no-user-gesture-required"} {
		if !strings.Contains(joined, required) {
			t.Fatalf("missing %s", required)
		}
	}
	for _, arg := range args {
		if strings.HasPrefix(arg, "--app") || strings.HasPrefix(arg, "--mute-audio") || strings.HasPrefix(arg, "--use-fake-device") {
			t.Fatalf("unsafe call flag %s", arg)
		}
	}
	if args[len(args)-1] != "about:blank" {
		t.Fatal("browser must start blank")
	}
}

func TestCallBridgeControlsAndCleanup(t *testing.T) {
	for _, stop := range []string{"end", "shutdown", "account_switch", "remote"} {
		t.Run(stop, func(t *testing.T) {
			w := newWorker()
			w.userID = 111
			b, err := newCallBridge(w.baseContext(), command{CallID: "call-1", ThreadID: "222", Mode: "video"}, false)
			if err != nil {
				t.Fatal(err)
			}
			b.sessions["call-session"] = true
			var expressions []string
			killed := false
			b.killTree = func() { killed = true }
			b.tools = &devTools{invoke: func(ctx context.Context, method string, params any, session string, out any) error {
				if method == "Runtime.evaluate" {
					expressions = append(expressions, params.(map[string]any)["expression"].(string))
				}
				return nil
			}}
			w.callBridge = b
			yes, no := true, false
			events := captureMetadataEvents(t, func() {
				w.setCallMute(command{CallID: "wrong", Muted: &yes})
				if len(expressions) != 0 {
					t.Fatal("stale call controlled current call")
				}
				w.setCallMute(command{CallID: "call-1", Muted: &yes})
				w.setCallCamera(command{CallID: "call-1", Enabled: &no})
				w.setCallScreenShare(command{CallID: "call-1", Enabled: &yes})
				if !b.muted || b.cameraEnabled || b.screenSharing {
					t.Fatal("incorrect control state")
				}
				switch stop {
				case "end":
					w.endCall(command{CallID: "call-1"})
				case "shutdown":
					w.close()
				case "account_switch":
					w.stopCallBridge("account_switch")
				case "remote":
					w.emitCallEnded("call-1", "222")
				}
				w.close()
			})
			if !killed || w.callBridge != nil {
				t.Fatal("browser tree not cleaned up")
			}
			if !strings.Contains(strings.Join(expressions, " "), "setMute(true)") || !strings.Contains(strings.Join(expressions, " "), "setCamera(false)") || !strings.Contains(strings.Join(expressions, " "), "hangup()") {
				t.Fatal("controls did not reach CDP")
			}
			var ends int
			for _, ev := range events {
				if ev["event"] == "call_ended" {
					ends++
					if stop == "end" && ev["reason"] != "local_ended" {
						t.Fatal("wrong local end reason")
					}
				}
			}
			if ends != 1 {
				t.Fatalf("expected one end event, got %d", ends)
			}
		})
	}
}

func TestCallBridgePersistentCDPPopup(t *testing.T) {
	var mu sync.Mutex
	var methods, expressions []string
	var windowBounds []map[string]any
	var serverConn *websocket.Conn
	ready := make(chan struct{})
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		conn, err := websocket.Accept(w, r, nil)
		if err != nil {
			return
		}
		defer conn.CloseNow()
		serverConn = conn
		close(ready)
		for {
			var req struct {
				ID      int            `json:"id"`
				Method  string         `json:"method"`
				Params  map[string]any `json:"params"`
				Session string         `json:"sessionId"`
			}
			if wsjson.Read(r.Context(), conn, &req) != nil {
				return
			}
			mu.Lock()
			methods = append(methods, req.Method)
			if req.Method == "Runtime.evaluate" {
				expressions = append(expressions, req.Session)
			}
			if req.Method == "Browser.setWindowBounds" {
				windowBounds = append(windowBounds, req.Params["bounds"].(map[string]any))
			}
			mu.Unlock()
			var result any = map[string]any{}
			if req.Method == "Target.attachToTarget" {
				result = map[string]string{"sessionId": "thread-session"}
			}
			if req.Method == "Browser.getWindowForTarget" {
				result = map[string]int{"windowId": 7}
			}
			// Interleave event before command response: old devTools.call would silently discard it.
			if req.Method == "Page.navigate" {
				_ = wsjson.Write(r.Context(), conn, map[string]any{"method": "Target.attachedToTarget", "params": map[string]any{"sessionId": "popup-session", "targetInfo": map[string]string{"targetId": "popup", "type": "page", "url": "https://www.facebook.com/groupcall/123"}}})
			}
			if wsjson.Write(r.Context(), conn, map[string]any{"id": req.ID, "result": result}) != nil {
				return
			}
		}
	}))
	defer srv.Close()
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	conn, _, err := websocket.Dial(ctx, "ws"+strings.TrimPrefix(srv.URL, "http"), nil)
	if err != nil {
		t.Fatal(err)
	}
	<-ready
	w := newWorker()
	b, err := newCallBridge(w.baseContext(), command{CallID: "popup-call", ThreadID: "222"}, true)
	if err != nil {
		t.Fatal(err)
	}
	b.startCDP(&devTools{conn: conn})
	w.callBridge = b
	if err = b.attach(ctx, "thread", ""); err != nil {
		t.Fatal(err)
	}
	if err = b.tools.call(ctx, "Page.navigate", map[string]any{"url": "https://www.facebook.com/messages/t/222"}, b.sessionID, nil); err != nil {
		t.Fatal(err)
	}
	go w.watchCallBridge(b)
	for {
		b.mu.Lock()
		attached := b.sessions["popup-session"]
		b.mu.Unlock()
		mu.Lock()
		resumed := false
		for _, method := range methods {
			if method == "Runtime.runIfWaitingForDebugger" {
				resumed = true
			}
		}
		mu.Unlock()
		if attached && resumed {
			break
		}
		select {
		case <-ctx.Done():
			t.Fatal("popup did not attach")
		case <-time.After(5 * time.Millisecond):
		}
	}
	// Wait for popup injection, not merely session registration.
	if err = b.control(ctx, "setMute(true)"); err != nil {
		t.Fatal(err)
	}
	done := make(chan struct{})
	captureMetadataEvents(t, func() {
		if err := wsjson.Write(ctx, serverConn, map[string]any{"method": "Runtime.bindingCalled", "sessionId": "popup-session", "params": map[string]string{"name": "__chathubCallEvent", "payload": `{"state":"open"}`}}); err != nil {
			t.Fatal(err)
		}
		for {
			b.mu.Lock()
			opened := b.state == "open"
			b.mu.Unlock()
			if opened {
				break
			}
			select {
			case <-ctx.Done():
				t.Fatal("state event lost")
			case <-time.After(5 * time.Millisecond):
			}
		}
		w.close()
		close(done)
	})
	<-done
	mu.Lock()
	defer mu.Unlock()
	for _, method := range methods {
		if method == "Page.bringToFront" {
			t.Fatal("call focused browser")
		}
	}
	if len(windowBounds) < 6 {
		t.Fatal("thread and popup were not hidden and minimized")
	}
	foundPopup := false
	for _, session := range expressions {
		if session == "popup-session" {
			foundPopup = true
		}
	}
	if !foundPopup {
		t.Fatal("popup bridge not injected")
	}
}
func TestCallBridgeLaunchFailureCleansResources(t *testing.T) {
	w := newWorker()
	defer w.close()
	w.userID = 111
	ck := &cookies.Cookies{}
	w.sessionCookies = ck
	var bridge *messengerCallBridge
	w.callLauncher = func(context.Context, string, string, *cookies.Cookies, string) error {
		w.callBridgeMu.Lock()
		bridge = w.callBridge
		w.callBridgeMu.Unlock()
		return fmt.Errorf("xs=private-cookie must never reach output")
	}
	events := captureMetadataEvents(t, func() { w.openCall(command{ThreadID: "222", Mode: "audio"}) })
	if bridge == nil || w.callBridge != nil {
		t.Fatal("failed startup retained bridge")
	}
	select {
	case <-bridge.ctx.Done():
	default:
		t.Fatal("failed startup retained active context")
	}
	client := &http.Client{Timeout: time.Second}
	if response, err := client.Get(bridge.baseURL + "/remote?token=" + bridge.token); err == nil {
		response.Body.Close()
		t.Fatal("failed startup retained video server")
	}
	status := metadataEvent(t, events, "call_status", "thread_id", "222")
	if status["ok"] != false || status["state"] != "failed" {
		t.Fatal("missing failed status")
	}
	encoded, _ := json.Marshal(events)
	if strings.Contains(string(encoded), "private-cookie") {
		t.Fatal("startup leaked raw error")
	}
}

func TestEmbeddedCallHostModeEmitsHostEventsWithoutEdge(t *testing.T) {
	t.Setenv("CHATHUB_EMBEDDED_CALL", "1")
	w := newWorker()
	defer w.close()
	w.userID = 111
	ck := &cookies.Cookies{}
	ck.UpdateValues(map[cookies.MetaCookieName]string{
		cookies.FBCookieCUser:  "111",
		cookies.FBCookieXS:     "xs-val",
		cookies.MetaCookieDatr: "datr-val",
	})
	w.sessionCookies = ck
	events := captureMetadataEvents(t, func() {
		w.openCall(command{ThreadID: "222", Mode: "video"})
		yes := true
		w.setCallMute(command{ThreadID: "222", Muted: &yes})
		w.setCallScreenShare(command{ThreadID: "222", Enabled: &yes})
		w.endCall(command{ThreadID: "222"})
	})
	openEv := metadataEvent(t, events, "mcall_host_open", "thread_id", "222")
	if openEv["mode"] != "video" || openEv["url"] != "https://www.facebook.com/messages/t/222/" {
		t.Fatalf("unexpected mcall_host_open payload: %v", openEv)
	}
	_ = metadataEvent(t, events, "mcall_host_close", "thread_id", "222")
	endEv := metadataEvent(t, events, "call_ended", "thread_id", "222")
	if endEv["reason"] != "local_ended" {
		t.Fatalf("expected local_ended, got %v", endEv["reason"])
	}
}

func TestIncomingListenerDoesNotDialOrReplaceAnActiveCall(t *testing.T) {
	t.Setenv("CHATHUB_EMBEDDED_CALL", "1")
	w := newWorker()
	defer w.close()
	w.userID = 111
	w.sessionCookies = &cookies.Cookies{}
	out := captureMetadataEvents(t, func() {
		w.openCall(command{Cmd: "listen_calls", AccountID: "111"})
		if w.embeddedCallID != "" {
			t.Fatal("listener registered as call")
		}
		w.openCall(command{Cmd: "open_call", AccountID: "111", CallID: "web-123", ThreadID: "web-123", Incoming: true, Mode: "video"})
		w.openCall(command{Cmd: "listen_calls", AccountID: "111"})
		w.endCall(command{CallID: "web-123"})
	})
	if len(out) != 4 || out[0]["listening"] != true || out[1]["incoming"] != true || out[1]["call_id"] != "web-123" ||
		out[2]["event"] != "mcall_host_close" || out[3]["event"] != "call_ended" {
		t.Fatal("unexpected order of listener, answer and hangup")
	}
}

func TestWebViewLoginPromptMentionsNoEdge(t *testing.T) {
	w := newWorker()
	defer w.close()
	events := captureMetadataEvents(t, func() {
		if !w.beginWebViewLogin() {
			t.Fatal("beginWebViewLogin failed")
		}
		if !w.finishWebViewLogin([]browserCookie{{Name: "c_user", Value: "123", Domain: ".facebook.com"}}) {
			t.Fatal("incomplete cookies should keep prompt alive")
		}
	})
	encoded, _ := json.Marshal(events)
	if strings.Contains(string(encoded), "Edge/Chrome") {
		t.Fatalf("webview login prompt still mentions Edge/Chrome: %s", string(encoded))
	}
}
