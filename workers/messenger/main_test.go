package main

import (
    "encoding/json"
    "errors"
    "strings"
    "testing"
    "go.mau.fi/mautrix-meta/pkg/messagix/cookies"
    metaTypes "go.mau.fi/mautrix-meta/pkg/messagix/types"
    "go.mau.fi/mautrix-meta/pkg/messagix/httpclient"
)

func TestSendValidationRejectsUnknownDestinationAndEmptyText(t *testing.T) {
    for _, c := range []command{
        {Cmd:"send", RequestID:"1", ThreadID:"not-a-thread", Text:"hello"},
        {Cmd:"send", RequestID:"1", ThreadID:"123", Text:"  "},
        {Cmd:"send", ThreadID:"123", Text:"hello"},
    } {
        if validateSend(c) == nil { t.Fatal("accepted invalid send request") }
    }
    if err := validateSend(command{Cmd:"send", RequestID:"1", ThreadID:"123", Text:"Tiếng Việt 👋"}); err != nil { t.Fatal(err) }
}

func TestNativeTextPayloadRoundTrip(t *testing.T) {
    const text = "Xin chào\n👋"
    if got := textFromMessage(makeTextMessage(text)); got != text { t.Fatalf("got %q", got) }
}

func TestCannotSendUnderDifferentAccount(t *testing.T) {
    if accountMatches("old",123) || accountMatches("",123) { t.Fatal("accepted wrong account") }
    if !accountMatches("123",123) { t.Fatal("rejected matching account") }
}

func TestSavedSessionPreservesFacebookPlatform(t *testing.T) {
    c:=&cookies.Cookies{Platform:metaTypes.Facebook}
    c.UpdateValues(map[cookies.MetaCookieName]string{"c_user":"123","xs":"fixture","datr":"device"})
    data,err:=json.Marshal(session{Cookies:c,DeviceJID:"123:7@msgr"})
    if err!=nil {t.Fatal("cannot encode fixture session")}
    var restored session
    if json.Unmarshal(data,&restored)!=nil {t.Fatal("cannot decode fixture session")}
    if restored.DeviceJID!="123:7@msgr" { t.Fatal("saved session lost the local Messenger device") }
    if restored.Cookies.Platform!=metaTypes.Facebook {t.Fatal("saved session lost platform and cannot be restored")}
}

func TestLoginFailureNeverDisplaysRawSecretBearingError(t *testing.T) {
    if got:=loginFailure(errors.New("xs=private-cookie"));got==""||strings.Contains(got,"private-cookie") {t.Fatal("unsafe login error")}
    if !strings.Contains(loginFailure(httpclient.ErrCheckpointRequired),"checkpoint") {t.Fatal("lost checkpoint category")}
    if !strings.Contains(loginFailure(httpclient.ErrRateLimited),"rate_limited") {t.Fatal("lost rate limit category")}
}
