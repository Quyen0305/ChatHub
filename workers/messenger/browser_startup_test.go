package main

import (
    "context"
    "errors"
    "net/http"
    "net/http/httptest"
    "os"
    "path/filepath"
    "strings"
    "testing"
    "time"
    "github.com/coder/websocket"
    "github.com/coder/websocket/wsjson"
)

func TestBrowserStartupRetriesWhileLauncherHandsOff(t *testing.T) {
    ctx,cancel:=context.WithTimeout(context.Background(),time.Second);defer cancel()
    exited:=make(chan struct{});close(exited)
    attempts:=0
    expected:=&devTools{}
    got,err:=waitBrowserReady(ctx,exited,func(context.Context)(*devTools,error){
        attempts++
        if attempts<3 {return nil,errors.New("endpoint not fully ready")}
        return expected,nil
    })
    if err!=nil||got!=expected||attempts!=3 {t.Fatal("browser startup failed during transient readiness or launcher handoff")}
}

func TestBrowserStartupWaitIsBounded(t *testing.T) {
    ctx,cancel:=context.WithTimeout(context.Background(),40*time.Millisecond);defer cancel()
    started:=time.Now()
    if _,err:=waitBrowserReady(ctx,make(chan struct{}),func(context.Context)(*devTools,error){return nil,errors.New("not ready")});err==nil {t.Fatal("accepted unusable startup")}
    if time.Since(started)>time.Second {t.Fatal("startup ignored its deadline")}
}

func TestBrowserStartupDeadlineClassifiesExitedLauncher(t *testing.T) {
    ctx,cancel:=context.WithCancel(context.Background());cancel()
    exited:=make(chan struct{});close(exited)
    _,err:=waitBrowserReady(ctx,exited,func(context.Context)(*devTools,error){t.Fatal("attempt after deadline");return nil,nil})
    var stage *browserStartError
    if !errors.As(err,&stage)||stage.code!="browser_exit" {t.Fatal("lost launcher exit at deadline")}
}

func TestFailedBrowserCloseAfterLauncherExitKeepsProfileForJobCleanup(t *testing.T) {
    srv:=httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter,r *http.Request){
        conn,err:=websocket.Accept(w,r,nil);if err!=nil {return};defer conn.CloseNow()
        var request struct{ID int `json:"id"`}
        if wsjson.Read(r.Context(),conn,&request)!=nil {return}
        _=wsjson.Write(r.Context(),conn,map[string]any{"id":request.ID,"error":map[string]any{"code":-1,"message":"fixture close refused"}})
    }));defer srv.Close()
    ctx,cancel:=context.WithTimeout(context.Background(),3*time.Second);defer cancel()
    conn,_,err:=websocket.Dial(ctx,"ws"+strings.TrimPrefix(srv.URL,"http"),nil);if err!=nil {t.Fatal(err)}
    data:=t.TempDir();t.Setenv("CHATHUB_DATA",data)
    profile:=filepath.Join(data,"messenger-login-fixture")
    if err=os.Mkdir(profile,0700);err!=nil {t.Fatal(err)}
    exited:=make(chan struct{});close(exited)
    b:=&browserLogin{done:exited,profile:profile,tools:&devTools{conn:conn}}
    if b.Close() {t.Fatal("accepted failed browser shutdown after launcher exit")}
    if _,err=os.Stat(profile);err!=nil {t.Fatal("discarded profile before browser tree shutdown")}
}

func TestBrowserStartupMessagesIdentifyStageWithoutSecrets(t *testing.T) {
    for _,code:=range []string{"browser_missing","browser_profile","browser_spawn","browser_endpoint","browser_bridge"} {
        message:=browserStartupMessage(&browserStartError{code:code})
        if !strings.Contains(message,code) {t.Fatal("lost startup stage")}
    }
    if strings.Contains(browserStartupMessage(errors.New("xs=secret-cookie")),"secret-cookie") {t.Fatal("startup error leaked raw data")}
}

// Explicit opt-in: opens a fresh about:blank profile, never an auth page/account.
func TestInstalledBrowserStartupBlankPage(t *testing.T) {
    if os.Getenv("CHATHUB_BROWSER_SMOKE")!="1" {t.Skip("requires installed browser, opens blank window")}
    data:=t.TempDir()
    owned:=filepath.Join(data,"messenger-login-smoke")
    if err:=os.Mkdir(owned,0700);err!=nil {t.Fatal(err)}
    t.Setenv("CHATHUB_DATA",data)
    t.Setenv("CHATHUB_BROWSER_PROFILE",owned)
    ctx,cancel:=context.WithTimeout(context.Background(),8*time.Second);defer cancel()
    b,err:=startLoginBrowserAt(ctx,data,"about:blank")
    if err!=nil {t.Fatalf("blank browser startup: %v",err)}
    defer func(){if !b.Close(){t.Error("blank browser shutdown was not confirmed")}}()
    var version struct{Product string `json:"product"`}
    if err=b.tools.call(ctx,"Browser.getVersion",map[string]any{},"",&version);err!=nil {t.Fatal("browser connection not usable")}
    if version.Product=="" {t.Fatal("browser version response empty")}
}
