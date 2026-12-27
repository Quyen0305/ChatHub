//! Loopback-only, token-gated MJPEG previews. Every thread is joined on shutdown.
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};
const LOCAL: usize = 0;
const REMOTE: usize = 1;
const SCREEN: usize = 2;

#[derive(Default)]
struct Frames {
    jpeg: [Option<Arc<Vec<u8>>>; 3],
    version: [u64; 3],
    stopped: bool,
}
struct Shared {
    frames: Mutex<Frames>,
    changed: Condvar,
}
pub struct VideoFrameHub {
    shared: Arc<Shared>,
    token: String,
    address: String,
    join: Mutex<Option<JoinHandle<()>>>,
}
impl VideoFrameHub {
    pub fn new() -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let address = listener
            .local_addr()
            .map_err(|e| e.to_string())?
            .to_string();
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| "video token generation failed")?;
        let token = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let shared = Arc::new(Shared {
            frames: Mutex::new(Frames::default()),
            changed: Condvar::new(),
        });
        let state = shared.clone();
        let key = token.clone();
        let join = thread::Builder::new()
            .name("video-http".into())
            .spawn(move || {
                let mut clients: Vec<JoinHandle<()>> = Vec::new();
                while !state.frames.lock().unwrap().stopped {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            // Bound resource usage even with valid local clients that never read.
                            if clients.len() < 32 {
                                let state = state.clone();
                                let key = key.clone();
                                if let Ok(j) = thread::Builder::new()
                                    .name("video-client".into())
                                    .spawn(move || serve(stream, &key, &state))
                                {
                                    clients.push(j);
                                }
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            let guard = state.frames.lock().unwrap();
                            let _ = state.changed.wait_timeout(guard, Duration::from_millis(20));
                        }
                        Err(_) => break,
                    }
                    let mut i = 0;
                    while i < clients.len() {
                        if clients[i].is_finished() {
                            let _ = clients.swap_remove(i).join();
                        } else {
                            i += 1;
                        }
                    }
                }
                for j in clients {
                    let _ = j.join();
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            shared,
            token,
            address,
            join: Mutex::new(Some(join)),
        })
    }
    pub fn remote_url(&self) -> String {
        format!("http://{}/remote?token={}", self.address, self.token)
    }
    pub fn local_url(&self) -> String {
        format!("http://{}/local?token={}", self.address, self.token)
    }
    pub fn screen_url(&self) -> String {
        format!("http://{}/screen?token={}", self.address, self.token)
    }
    pub fn push_screen_jpeg(&self, jpeg: Vec<u8>) {
        self.update(SCREEN, Some(jpeg));
    }
    pub fn clear_screen(&self) {
        self.update(SCREEN, None);
    }
    pub fn push_remote_jpeg(&self, jpeg: Vec<u8>) {
        self.update(REMOTE, Some(jpeg));
    }
    pub fn push_local_jpeg(&self, jpeg: Vec<u8>) {
        self.update(LOCAL, Some(jpeg));
    }
    pub fn clear_local(&self) {
        self.update(LOCAL, None);
    }
    pub fn clear_remote(&self) {
        self.update(REMOTE, None);
    }
    fn update(&self, slot: usize, jpeg: Option<Vec<u8>>) {
        let mut f = self.shared.frames.lock().unwrap();
        if f.stopped {
            return;
        }
        f.jpeg[slot] = jpeg.map(Arc::new);
        f.version[slot] = f.version[slot].wrapping_add(1);
        self.shared.changed.notify_all();
    }
    pub fn shutdown(&self) {
        {
            let mut f = self.shared.frames.lock().unwrap();
            f.stopped = true;
            f.jpeg.fill(None);
            self.shared.changed.notify_all();
        }
        if let Some(j) = self.join.lock().unwrap().take() {
            let _ = j.join();
        }
    }
}
impl Drop for VideoFrameHub {
    fn drop(&mut self) {
        self.shutdown();
    }
}
fn response(stream: &mut TcpStream, status: &str, kind: &str, body: &[u8]) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
}
fn serve(mut stream: TcpStream, token: &str, state: &Shared) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
    let mut request = Vec::new();
    let mut buffer = [0; 1024];
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        if state.frames.lock().unwrap().stopped || request.len() >= 8192 {
            return;
        }
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(n) => request.extend_from_slice(&buffer[..n]),
        }
    }
    let Ok(request) = std::str::from_utf8(&request) else {
        return;
    };
    let Some(line) = request.lines().next() else {
        return;
    };
    let fields: Vec<_> = line.split_whitespace().collect();
    if fields.len() != 3 || fields[0] != "GET" || fields[2] != "HTTP/1.1" {
        let _ = response(&mut stream, "400 Bad Request", "text/plain", b"");
        return;
    }
    let Some((path, query)) = fields[1].split_once('?') else {
        let _ = response(&mut stream, "403 Forbidden", "text/plain", b"");
        return;
    };
    // Exact query match: no prefixes, duplicate tokens, extra parameters, or decoding ambiguity.
    if query != format!("token={token}") {
        let _ = response(&mut stream, "403 Forbidden", "text/plain", b"");
        return;
    }
    let slot = match path {
        "/local" | "/snapshot/local" => LOCAL,
        "/remote" | "/snapshot/remote" => REMOTE,
        "/screen" | "/snapshot/screen" => SCREEN,
        _ => {
            let _ = response(&mut stream, "404 Not Found", "text/plain", b"");
            return;
        }
    };
    if path.starts_with("/snapshot/") {
        let f = state.frames.lock().unwrap();
        let jpeg = f.jpeg[slot].clone();
        drop(f);
        let _ = match jpeg {
            Some(jpeg) => response(&mut stream, "200 OK", "image/jpeg", &jpeg),
            None => response(&mut stream, "204 No Content", "image/jpeg", b""),
        };
        return;
    }
    if stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=frame\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n").is_err() {return;}
    let mut version = None;
    let mut frame_buf: Vec<u8> = Vec::with_capacity(65536);
    loop {
        let mut f = state.frames.lock().unwrap();
        let current = f.version[slot];
        if !f.stopped && version == Some(current) {
            f = state
                .changed
                .wait_timeout(f, Duration::from_millis(200))
                .unwrap()
                .0;
        }
        if f.stopped {
            break;
        }
        let current = f.version[slot];
        let jpeg = if version != Some(current) {
            f.jpeg[slot].clone()
        } else {
            None
        };
        version = Some(current);
        drop(f);
        if let Some(jpeg) = jpeg {
            frame_buf.clear();
            let _ = write!(
                frame_buf,
                "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
                jpeg.len()
            );
            frame_buf.extend_from_slice(&jpeg);
            frame_buf.extend_from_slice(b"\r\n");
            if stream.write_all(&frame_buf).is_err() {
                break;
            }
        } else {
            let _ = stream.set_nonblocking(true);
            let disconnected = matches!(stream.peek(&mut [0]), Ok(0))
                || stream.take_error().ok().flatten().is_some();
            let _ = stream.set_nonblocking(false);
            if disconnected {
                break;
            }
        }
    }
    let _ = stream.write_all(b"--frame--\r\n");
}

#[cfg(test)]
mod tests {
    use super::*;
    fn connect(url: &str, path: Option<&str>) -> TcpStream {
        let rest = url.strip_prefix("http://").unwrap();
        let (addr, route) = rest.split_once('/').unwrap();
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        write!(
            s,
            "GET /{} HTTP/1.1\r\nHost: localhost\r\n\r\n",
            path.unwrap_or(route)
        )
        .unwrap();
        s
    }
    fn request(url: &str, path: Option<&str>) -> Vec<u8> {
        let mut s = connect(url, path);
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        out
    }
    #[test]
    fn screen_and_camera_are_independent() {
        let hub = VideoFrameHub::new().unwrap();
        let screen = hub.screen_url().replace("/screen?", "/snapshot/screen?");
        let camera = hub.local_url().replace("/local?", "/snapshot/local?");
        assert!(request(&screen, Some("screen?token=bad")).starts_with(b"HTTP/1.1 403"));
        hub.push_local_jpeg(b"camera".to_vec());
        hub.push_screen_jpeg(b"display".to_vec());
        assert!(request(&screen, None).ends_with(b"display"));
        assert!(request(&camera, None).ends_with(b"camera"));
        hub.clear_local();
        assert!(request(&screen, None).ends_with(b"display"));
        hub.push_local_jpeg(b"camera2".to_vec());
        hub.clear_screen();
        assert!(request(&screen, None).starts_with(b"HTTP/1.1 204"));
        assert!(request(&camera, None).ends_with(b"camera2"));
    }
    #[test]
    fn snapshot_auth_and_clear() {
        let hub = VideoFrameHub::new().unwrap();
        assert!(hub.local_url().starts_with("http://127.0.0.1:"));
        assert_eq!(hub.token.len(), 64);
        for path in [
            "local",
            "remote?token=wrong",
            "snapshot/local?token=",
            &format!("local?token={}0", hub.token),
            &format!("local?token={}&other=1", hub.token),
        ] {
            assert!(request(&hub.local_url(), Some(path)).starts_with(b"HTTP/1.1 403 Forbidden"));
        }
        let local = format!("snapshot/local?token={}", hub.token);
        let remote = format!("snapshot/remote?token={}", hub.token);
        assert!(request(&hub.local_url(), Some(&local)).starts_with(b"HTTP/1.1 204 No Content"));
        hub.push_local_jpeg(vec![0xff, 0xd8, 1, 0xff, 0xd9]);
        hub.push_remote_jpeg(vec![0xff, 0xd8, 2, 0xff, 0xd9]);
        assert!(request(&hub.local_url(), Some(&local)).ends_with(&[0xff, 0xd8, 1, 0xff, 0xd9]));
        assert!(request(&hub.remote_url(), Some(&remote)).ends_with(&[0xff, 0xd8, 2, 0xff, 0xd9]));
        hub.clear_local();
        hub.clear_remote();
        assert!(request(&hub.local_url(), Some(&local)).starts_with(b"HTTP/1.1 204 No Content"));
        assert!(request(&hub.remote_url(), Some(&remote)).starts_with(b"HTTP/1.1 204 No Content"));
        hub.shutdown();
    }
    fn read_through(s: &mut TcpStream, needle: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = [0; 1024];
        while !out.windows(needle.len()).any(|v| v == needle) {
            let n = s.read(&mut buf).unwrap();
            assert!(n > 0, "unexpected EOF");
            out.extend_from_slice(&buf[..n]);
        }
        out
    }
    #[test]
    fn mjpeg_multi_client_updates_and_shutdown() {
        let hub = VideoFrameHub::new().unwrap();
        let mut remote = connect(&hub.remote_url(), None);
        let mut other = connect(&hub.remote_url(), None);
        let mut local = connect(&hub.local_url(), None);
        for s in [&mut remote, &mut other, &mut local] {
            let headers = read_through(s, b"\r\n\r\n");
            assert!(headers.starts_with(b"HTTP/1.1 200 OK"));
            assert!(String::from_utf8_lossy(&headers).contains("boundary=frame"));
        }
        hub.push_remote_jpeg(b"remote-one".to_vec());
        hub.push_local_jpeg(b"local-one".to_vec());
        assert!(
            read_through(&mut remote, b"remote-one")
                .windows(7)
                .any(|v| v == b"--frame")
        );
        read_through(&mut other, b"remote-one");
        read_through(&mut local, b"local-one");
        hub.push_remote_jpeg(b"remote-two".to_vec());
        read_through(&mut remote, b"remote-two");
        let start = std::time::Instant::now();
        hub.shutdown();
        assert!(start.elapsed() < Duration::from_secs(2));
        let mut rest = Vec::new();
        remote.read_to_end(&mut rest).unwrap();
        assert!(rest.ends_with(b"--frame--\r\n"));
        let address = hub.address.clone();
        drop(hub);
        assert!(TcpStream::connect(address).is_err());
    }
    #[test]
    fn drop_wakes_idle_stream_and_slow_header_client() {
        let hub = VideoFrameHub::new().unwrap();
        let mut idle = connect(&hub.local_url(), None);
        read_through(&mut idle, b"\r\n\r\n");
        let mut slow = TcpStream::connect(&hub.address).unwrap();
        slow.write_all(b"GET /").unwrap();
        let start = std::time::Instant::now();
        drop(hub);
        assert!(start.elapsed() < Duration::from_secs(2));
        let mut rest = Vec::new();
        idle.read_to_end(&mut rest).unwrap();
    }
}
