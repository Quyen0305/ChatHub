package main

import (
    "context"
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

func TestBrowserProfileCannotReuseExistingOrUnrelatedData(t *testing.T) {
    data:=t.TempDir()
    owned:=filepath.Join(data,"messenger-login-owned")
    if err:=os.Mkdir(owned,0700);err!=nil {t.Fatal(err)}
    if got,err:=browserProfile(data,owned);err!=nil||got!=owned {t.Fatal("rejected newly created private profile")}
    if err:=os.WriteFile(filepath.Join(owned,"Cookies"),[]byte("fixture"),0600);err!=nil {t.Fatal(err)}
    if _,err:=browserProfile(data,owned);err==nil {t.Fatal("reused existing browser data")}
    if _,err:=browserProfile(data,filepath.Join(t.TempDir(),"messenger-login-outside"));err==nil {t.Fatal("accepted profile outside private directory")}
    if _,err:=browserProfile(data,data);err==nil {t.Fatal("accepted private data root as a browser profile")}
}

func TestDebugEndpointIsStrictlyLoopback(t *testing.T) {
    for _,input:=range []string{"0\n/devtools/browser/test", "65536\n/devtools/browser/test", "9222\n//attacker.example/", "9222\n/devtools/browser/id?token=leak", "9222\n/devtools/page/id", "9222\n/devtools/browser/id\nextra"} {
        if _,err:=debugEndpoint(input);err==nil {t.Fatal("accepted invalid debugging endpoint")}
    }
    if got,err:=debugEndpoint("9222\n/devtools/browser/test-id\n");err!=nil||got!="ws://127.0.0.1:9222/devtools/browser/test-id" {t.Fatal("rejected valid dedicated browser endpoint")}
}

func TestBrowserTargetsAndCookieScope(t *testing.T) {
    for _,url:=range []string{"http://www.facebook.com/","https://facebook.com.attacker.example/","https://attacker.example/","https://www.facebook.com/checkpoint/123","https://www.facebook.com/login.php"} {
        if browserPageAllowed(url) {t.Fatal("accepted non-ready or unrelated browser page")}
    }
    if !browserPageAllowed("https://www.facebook.com/messages/") {t.Fatal("rejected Facebook inbox")}
    valid:=[]browserCookie{{Name:"c_user",Value:"123",Domain:".facebook.com"},{Name:"xs",Value:"fixture",Domain:".facebook.com"},{Name:"datr",Value:"device",Domain:".facebook.com"}}
    c,err:=facebookCookies(append(valid,browserCookie{Name:"password",Value:"not-exported",Domain:".facebook.com"},browserCookie{Name:"xs",Value:"wrong",Domain:"attacker.example"}))
    if err!=nil||c.GetUserID()!=123||len(c.GetAll())!=3||c.Get("xs")!="fixture" {t.Fatal("failed scoped cookie import")}
    if _,err=facebookCookies(valid[:2]);err==nil {t.Fatal("accepted incomplete login")}
    expired:=append([]browserCookie{},valid...);expired[1].Expires=float64(time.Now().Add(-time.Minute).Unix())
    if _,err=facebookCookies(expired);err==nil {t.Fatal("accepted expired session")}
    wrongID:=append([]browserCookie{},valid...);wrongID[0].Value="not-an-id"
    if _,err=facebookCookies(wrongID);err==nil {t.Fatal("accepted invalid account identity")}
}

func TestExplicitImportUsesOnlyFacebookPageAndScopedCookieRequest(t *testing.T) {
    serverErrors:=make(chan string,1)
    srv:=httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter,r *http.Request){
        conn,err:=websocket.Accept(w,r,nil);if err!=nil {serverErrors<-"accept failed";return};defer conn.CloseNow()
        for _,method:=range []string{"Target.getTargets","Target.attachToTarget","Network.getCookies","Target.detachFromTarget"} {
            var request struct{ID int `json:"id"`; Method string `json:"method"`; Params map[string]any `json:"params"`;SessionID string `json:"sessionId"`}
            if wsjson.Read(r.Context(),conn,&request)!=nil {serverErrors<-"read failed";return}
            if request.Method!=method {serverErrors<-"unexpected CDP command";return}
            var result any=map[string]any{}
            switch method {
            case "Target.getTargets": result=map[string]any{"targetInfos":[]map[string]any{{"type":"page","url":"https://attacker.example/","targetId":"wrong"},{"type":"page","url":"https://www.facebook.com/","targetId":"fb"}}}
            case "Target.attachToTarget":
                if request.Params["targetId"]!="fb"||request.Params["flatten"]!=true {serverErrors<-"attached to wrong page";return}
                result=map[string]string{"sessionId":"fb-session"}
            case "Network.getCookies":
                urls,ok:=request.Params["urls"].([]any)
                if !ok||len(urls)!=1||urls[0]!="https://www.facebook.com/"||request.SessionID!="fb-session" {serverErrors<-"cookie request was not Facebook-scoped";return}
                result=map[string]any{"cookies":[]browserCookie{{Name:"xs",Value:"fixture",Domain:".facebook.com"},{Name:"c_user",Value:"123",Domain:".facebook.com"},{Name:"datr",Value:"device",Domain:".facebook.com"}}}
            }
            if wsjson.Write(r.Context(),conn,map[string]any{"id":request.ID,"result":result})!=nil {serverErrors<-"write failed";return}
        }
        serverErrors<-""
    }));defer srv.Close()
    ctx,cancel:=context.WithTimeout(context.Background(),3*time.Second);defer cancel()
    conn,_,err:=websocket.Dial(ctx,"ws"+strings.TrimPrefix(srv.URL,"http"),nil);if err!=nil {t.Fatal("cannot connect fixture")};defer conn.CloseNow()
    c,err:=collectFacebookSession(ctx,&devTools{conn:conn})
    if err!=nil||c.GetUserID()!=123 {t.Fatal("explicit cookie handoff failed")}
    if message:=<-serverErrors;message!="" {t.Fatal(message)}
}
