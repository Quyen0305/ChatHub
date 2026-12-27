// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"

	"go.mau.fi/mautrix-meta/pkg/messagix/table"
	"golang.org/x/net/html"
)

const maxProfileHTML = 8 << 20

func profileCoverURL(page io.Reader, peerID string) string {
	// Profile pages embed Relay data inside application/json scripts.
	tokens := html.NewTokenizer(io.LimitReader(page, maxProfileHTML))
	var jsonScript bool
	for {
		switch tokens.Next() {
		case html.ErrorToken:
			return ""
		case html.StartTagToken:
			token := tokens.Token()
			jsonScript = false
			if token.Data == "script" {
				for _, attr := range token.Attr {
					jsonScript = jsonScript || attr.Key == "type" && attr.Val == "application/json"
				}
			}
		case html.EndTagToken:
			jsonScript = false
		case html.TextToken:
			if !jsonScript || !bytes.Contains(tokens.Raw(), []byte(`"cover_photo"`)) {
				continue
			}
			var data any
			if json.Unmarshal(tokens.Raw(), &data) == nil {
				if cover := findProfileCover(data, peerID); cover != "" {
					return cover
				}
			}
		}
	}
}

func findProfileCover(value any, peerID string) string {
	switch node := value.(type) {
	case map[string]any:
		if node["id"] == peerID {
			cover, _ := node["cover_photo"].(map[string]any)
			photo, _ := cover["photo"].(map[string]any)
			image, _ := photo["image"].(map[string]any)
			raw, _ := image["uri"].(string)
			u, err := url.Parse(raw)
			if err == nil && u.Scheme == "https" && u.User == nil && u.Port() == "" &&
				strings.HasSuffix(strings.ToLower(u.Hostname()), ".fbcdn.net") && u.Path != "" {
				return u.String()
			}
		}
		for _, child := range node {
			if cover := findProfileCover(child, peerID); cover != "" {
				return cover
			}
		}
	case []any:
		for _, child := range node {
			if cover := findProfileCover(child, peerID); cover != "" {
				return cover
			}
		}
	}
	return ""
}

func fetchProfileCover(ctx context.Context, headers http.Header, peerID string) string {
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, "https://www.facebook.com/profile.php?id="+url.QueryEscape(peerID), nil)
	if err != nil {
		return ""
	}
	request.Header = headers
	client := http.Client{
		CheckRedirect: func(next *http.Request, via []*http.Request) error {
			if len(via) >= 4 || next.URL.Scheme != "https" || next.URL.Host != "www.facebook.com" ||
				next.URL.User != nil || !browserPageAllowed(next.URL.String()) {
				return errors.New("invalid Facebook profile redirect")
			}
			return nil
		},
	}
	response, err := client.Do(request)
	if err != nil {
		return ""
	}
	defer response.Body.Close()
	if response.StatusCode != http.StatusOK || !strings.HasPrefix(response.Header.Get("Content-Type"), "text/html") {
		return ""
	}
	return profileCoverURL(response.Body, peerID)
}

func (w *worker) requestProfileCover(c command) {
	userID := w.getUserID()
	if !accountMatches(c.AccountID, userID) {
		return
	}
	reply := func(cover string) {
		if accountMatches(c.AccountID, w.getUserID()) {
			emit(map[string]any{"event": "thread_cover", "thread_id": c.ThreadID, "cover_url": cover})
		}
	}
	client := w.getClient()
	if client == nil {
		reply("")
		return
	}
	w.mu.Lock()
	kind, known := w.kinds[c.ThreadID]
	if !known {
		kind = table.ThreadType(c.ThreadType)
	}
	peerID := firstNonempty(w.metadata[c.ThreadID].peerID, c.ThreadID)
	peer, err := strconv.ParseInt(peerID, 10, 64)
	if w.coverRequests[c.ThreadID] {
		w.mu.Unlock()
		return
	}
	if (kind != 0 && !kind.IsOneToOne()) || err != nil || peer <= 0 || peer == userID || len(w.coverRequests) >= 4 {
		w.mu.Unlock()
		reply("")
		return
	}
	if w.coverRequests == nil {
		w.coverRequests = make(map[string]bool)
	}
	w.coverRequests[c.ThreadID] = true
	w.mu.Unlock()

	go func() {
		ctx, cancel := context.WithTimeout(w.baseContext(), 8*time.Second)
		defer cancel()
		headers := client.GetHTTP().BuildHeaders(true, true)
		cover := fetchProfileCover(ctx, headers, peerID)
		w.mu.Lock()
		delete(w.coverRequests, c.ThreadID)
		w.mu.Unlock()
		reply(cover)
	}()
}
