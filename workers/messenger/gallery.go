// SPDX-License-Identifier: AGPL-3.0-or-later
package main

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"errors"
	"mime"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"sync"
	"time"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waMediaTransport"
	"google.golang.org/protobuf/proto"
)

type galleryPageKey struct{}

// Browser range requests must never put video bytes in the line-delimited worker protocol.
type galleryFile struct {
	key  string
	name string
	mime string
	load func(context.Context) ([]byte, error)
}

type galleryServer struct {
	mu         sync.Mutex
	server     *http.Server
	closed     bool
	files      map[string]galleryFile
	paths      map[string]string
	loading    map[string]chan struct{}
	order      []string
	slots      chan struct{}
	images     map[string][]byte
	imageOrder []string
	imageBytes int
	lastPath   string
	lastVideo  []byte
}

func (s *galleryServer) add(file galleryFile) string {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.closed {
		return ""
	}
	if s.server == nil {
		listener, err := net.Listen("tcp4", "127.0.0.1:0")
		if err != nil {
			return ""
		}
		s.files = make(map[string]galleryFile)
		s.paths = make(map[string]string)
		s.loading = make(map[string]chan struct{})
		s.images = make(map[string][]byte)
		s.slots = make(chan struct{}, 3)
		s.server = &http.Server{Addr: listener.Addr().String(), Handler: s, ReadHeaderTimeout: 5 * time.Second, IdleTimeout: 30 * time.Second}
		go s.server.Serve(listener)
	}
	if path := s.paths[file.key]; path != "" {
		// The same attachment may arrive through both the chat and gallery,
		// with a refreshed download path. Keep its local URL stable.
		s.files[path] = file
		return "http://" + s.server.Addr + path
	}
	path := "/media/" + rand.Text()
	if len(s.order) >= 50000 {
		delete(s.paths, s.files[s.order[0]].key)
		delete(s.files, s.order[0])
		s.order = s.order[1:]
	}
	if file.key != "" {
		s.paths[file.key] = path
	}
	s.order = append(s.order, path)
	s.files[path] = file
	return "http://" + s.server.Addr + path
}

func (s *galleryServer) close() {
	s.mu.Lock()
	s.closed = true
	server := s.server
	s.files = nil
	s.paths = nil
	s.order = nil
	s.lastVideo = nil
	s.images = nil
	s.imageOrder = nil
	s.imageBytes = 0
	s.mu.Unlock()
	if server != nil {
		_ = server.Close()
	}
}

func (s *galleryServer) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	for {
		s.mu.Lock()
		file, ok := s.files[r.URL.Path]
		data := s.images[r.URL.Path]
		if s.lastPath == r.URL.Path {
			data = s.lastVideo
		}
		if !ok || r.Host != s.server.Addr || (r.Method != "GET" && r.Method != "HEAD") {
			s.mu.Unlock()
			http.NotFound(w, r)
			return
		}
		if data == nil {
			if pending := s.loading[r.URL.Path]; pending != nil {
				s.mu.Unlock()
				select {
				case <-pending:
					continue
				case <-r.Context().Done():
					return
				}
			}
			pending := make(chan struct{})
			s.loading[r.URL.Path] = pending
			defer func() {
				s.mu.Lock()
				delete(s.loading, r.URL.Path)
				close(pending)
				s.mu.Unlock()
			}()
		}
		s.mu.Unlock()
		if origin, err := url.Parse(r.Header.Get("Origin")); err == nil && origin.Scheme == "http" && origin.Hostname() == "127.0.0.1" && origin.Port() != "" && origin.User == nil {
			w.Header().Set("Access-Control-Allow-Origin", "http://"+origin.Host)
			w.Header().Set("Vary", "Origin")
		}
		s.serveFile(w, r, file, data)
		return
	}
}

func (s *galleryServer) serveFile(w http.ResponseWriter, r *http.Request, file galleryFile, data []byte) {
	if data == nil {
		select {
		case s.slots <- struct{}{}:
			defer func() { <-s.slots }()
		case <-r.Context().Done():
			return
		}
		ctx, cancel := context.WithTimeout(r.Context(), 90*time.Second)
		defer cancel()
		var err error
		data, err = file.load(ctx)
		if err != nil || len(data) == 0 || len(data) > 256<<20 {
			http.Error(w, "Media unavailable", http.StatusBadGateway)
			return
		}
		if strings.HasPrefix(file.mime, "image/") && len(data) <= 8<<20 {
			s.mu.Lock()
			if !s.closed && s.images[r.URL.Path] == nil {
				for len(s.imageOrder) >= 512 || s.imageBytes+len(data) > 48<<20 {
					old := s.imageOrder[0]
					s.imageOrder = s.imageOrder[1:]
					s.imageBytes -= len(s.images[old])
					delete(s.images, old)
				}
				s.imageOrder = append(s.imageOrder, r.URL.Path)
				s.images[r.URL.Path] = data
				s.imageBytes += len(data)
			}
			s.mu.Unlock()
		}
		if strings.HasPrefix(file.mime, "video/") {
			s.mu.Lock()
			if !s.closed {
				s.lastPath, s.lastVideo = r.URL.Path, data
			}
			s.mu.Unlock()
		}
	}
	if file.name != "" {
		w.Header().Set("Content-Disposition", mime.FormatMediaType("attachment", map[string]string{"filename": file.name}))
	}
	w.Header().Set("Content-Type", file.mime)
	w.Header().Set("X-Content-Type-Options", "nosniff")
	w.Header().Set("Cache-Control", "private, no-store")
	http.ServeContent(w, r, "", time.Time{}, bytes.NewReader(data))
}

func (w *worker) galleryURL(integral *waMediaTransport.WAMediaTransport_Integral, mediaType whatsmeow.MediaType, mime string) string {
	return w.galleryFileURL(integral, mediaType, mime, "")
}

func (w *worker) galleryFileURL(integral *waMediaTransport.WAMediaTransport_Integral, mediaType whatsmeow.MediaType, mime, name string) string {
	if integral.GetDirectPath() == "" {
		return ""
	}
	owner := w.getUserID()
	key := ""
	if hash := integral.GetFileEncSHA256(); len(hash) == sha256.Size {
		key = strconv.FormatInt(owner, 10) + ":" + mime + ":" + name + ":" + string(hash)
	}
	return w.media.add(galleryFile{key: key, name: name, mime: mime, load: func(request context.Context) ([]byte, error) {
		client := w.getE2EE()
		if client == nil || owner != w.getUserID() {
			return nil, errors.New("account unavailable")
		}
		return client.DownloadFB(request, integral, mediaType)
	}})
}

func (w *worker) galleryAttachment(ctx context.Context, tr *waMediaTransport.WAMediaTransport, video bool) map[string]any {
	if tr == nil {
		return nil
	}
	anc := tr.GetAncillary()
	kind, mediaType, mime := "image", whatsmeow.MediaImage, "image/jpeg"
	if video {
		kind, mediaType, mime = "video", whatsmeow.MediaVideo, "video/mp4"
	}
	switch mt := strings.ToLower(anc.GetMimetype()); mt {
	case "video/mp4", "video/webm", "video/quicktime", "image/jpeg", "image/png", "image/webp", "image/gif":
		if strings.HasPrefix(mt, kind+"/") {
			mime = mt
		}
	}
	paths := archiveMediaPaths(ctx)
	preview := ""
	if thumb := anc.GetThumbnail().GetJPEGThumbnail(); len(thumb) > 0 && len(thumb) <= maxThumbBytes {
		// Small embedded thumbnails can be shown before reconnecting to the media worker.
		if (!video && ctx.Value(galleryPageKey{}) != true && len(thumb) <= 12<<10) ||
			(ctx.Value(galleryPageKey{}) == true && len(thumb) <= 6<<10) {
			preview = "data:image/jpeg;base64," + base64.StdEncoding.EncodeToString(thumb)
		} else {
			digest := sha256.Sum256(thumb)
			preview = w.media.add(galleryFile{key: "preview:" + string(digest[:]), mime: "image/jpeg", load: func(context.Context) ([]byte, error) {
				return thumb, nil
			}})
		}
	} else if dt := anc.GetThumbnail().GetDownloadableThumbnail(); dt != nil {
		preview = w.galleryURL(&waMediaTransport.WAMediaTransport_Integral{
			FileSHA256: dt.GetFileSHA256(), FileEncSHA256: dt.GetFileEncSHA256(), MediaKey: dt.GetMediaKey(),
			DirectPath: proto.String(firstNonempty(paths[dt.GetObjectID()], dt.GetDirectPath())),
		}, whatsmeow.MediaImage, "image/jpeg")
	}
	var src string
	if tr.GetIntegral() != nil && anc.GetFileLength() <= 256<<20 {
		integral := proto.CloneOf(tr.GetIntegral())
		if path := paths[anc.GetObjectID()]; path != "" {
			integral.DirectPath = proto.String(path)
		}
		src = w.galleryURL(integral, mediaType, mime)
	}
	if src == "" && preview == "" {
		return nil
	}
	return map[string]any{"kind": kind, "url": src, "preview_url": preview}
}

func (w *worker) galleryDocument(ctx context.Context, tr *waMediaTransport.WAMediaTransport, name string) map[string]any {
	if tr.GetIntegral() == nil || tr.GetAncillary().GetFileLength() > 256<<20 {
		return nil
	}
	integral := proto.CloneOf(tr.GetIntegral())
	if path := archiveMediaPaths(ctx)[tr.GetAncillary().GetObjectID()]; path != "" {
		integral.DirectPath = proto.String(path)
	}
	url := w.galleryFileURL(integral, whatsmeow.MediaDocument, "application/octet-stream", name)
	if url == "" {
		return nil
	}
	return map[string]any{"kind": "file", "name": name, "url": url}
}
