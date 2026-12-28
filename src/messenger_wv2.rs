#![allow(unsafe_op_in_unsafe_fn)]
//! Embedded Microsoft Edge WebView2 host for Messenger in-app login and hidden in-app calling.
//!
//! Runs directly inside `ChatHub.exe` via `EmbeddedBrowserWebView.dll` so ChatHub NEVER launches
//! an external Microsoft Edge (`msedge.exe`) browser window for either Messenger login or calls.
//!
//! Every COM IID, vtable index, and enum value below was verified against the official
//! Microsoft.Web.WebView2 1.0.2903.40 `WebView2.h` header.

use serde_json::{Value, json};
use std::{
    ffi::c_void,
    fs::{self, OpenOptions},
    io::Write,
    mem,
    net::TcpStream,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    rc::Rc,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::Sender,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::*,
    UI::WindowsAndMessaging::*,
};

const CALL_BRIDGE_JS: &str = include_str!("../workers/messenger/call_bridge.js");

const DWMWA_CLOAK: u32 = 13;
const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const LWA_ALPHA_FLAG: u32 = 0x0000_0002;
const S_OK: i32 = 0;
const E_POINTER: i32 = -2147467261i32;
const E_NOINTERFACE: i32 = -2147467262i32;

// COREWEBVIEW2_PERMISSION_KIND (from WebView2.h)
const PERMISSION_KIND_MICROPHONE: i32 = 1;
const PERMISSION_KIND_CAMERA: i32 = 2;
const PERMISSION_KIND_AUTOPLAY: i32 = 9;

// COREWEBVIEW2_PERMISSION_STATE (from WebView2.h)
const PERMISSION_STATE_ALLOW: i32 = 1;
const PERMISSION_STATE_DENY: i32 = 2;

// COREWEBVIEW2_COOKIE_SAME_SITE_KIND (from WebView2.h)
const COOKIE_SAME_SITE_NONE: i32 = 0;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct ComGuid(u32, u16, u16, [u8; 8]);

// Verified IIDs from Microsoft.Web.WebView2 1.0.2903.40 WebView2.h:
const IID_IUNKNOWN: ComGuid =
    ComGuid(0x0000_0000, 0x0000, 0x0000, [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46]);
const IID_IAGILE_OBJECT: ComGuid =
    ComGuid(0x94EA_2B94, 0xE9CC, 0x49E0, [0xC0, 0xFF, 0xEE, 0x64, 0xCA, 0x8F, 0x5B, 0x90]);
const IID_WV2_ENV_COMPLETED: ComGuid =
    ComGuid(0x4E8A_3389, 0xC9D8, 0x4BD2, [0xB6, 0xB5, 0x12, 0x4F, 0xEE, 0x6C, 0xC1, 0x4D]);
const IID_WV2_CTRL_COMPLETED: ComGuid =
    ComGuid(0x6C48_19F3, 0xC9B7, 0x4260, [0x81, 0x27, 0xC9, 0xF5, 0xBD, 0xE7, 0xF6, 0x8C]);
// ICoreWebView2_2: 9E8F0CF8-E670-4B5E-B2BC-73E061E3184C
const IID_COREWEBVIEW2_2: ComGuid =
    ComGuid(0x9E8F_0CF8, 0xE670, 0x4B5E, [0xB2, 0xBC, 0x73, 0xE0, 0x61, 0xE3, 0x18, 0x4C]);
// ICoreWebView2GetCookiesCompletedHandler: 5a4f5069-5c15-47c3-8646-f4de1c116670
const IID_GET_COOKIES_COMPLETED: ComGuid =
    ComGuid(0x5A4F_5069, 0x5C15, 0x47C3, [0x86, 0x46, 0xF4, 0xDE, 0x1C, 0x11, 0x66, 0x70]);
// ICoreWebView2NavigationCompletedEventHandler: d33a35bf-1c49-4f98-93ab-006e0533fe1c
const IID_NAV_COMPLETED: ComGuid =
    ComGuid(0xD33A_35BF, 0x1C49, 0x4F98, [0x93, 0xAB, 0x00, 0x6E, 0x05, 0x33, 0xFE, 0x1C]);
// ICoreWebView2PermissionRequestedEventHandler: 15e1c6a3-c72a-4df3-91d7-d097fbec6bfd
const IID_PERMISSION_REQUESTED: ComGuid =
    ComGuid(0x15E1_C6A3, 0xC72A, 0x4DF3, [0x91, 0xD7, 0xD0, 0x97, 0xFB, 0xEC, 0x6B, 0xFD]);
// ICoreWebView2NewWindowRequestedEventHandler: d4c185fe-c81c-4989-97af-2d3fa7ab5651
const IID_NEW_WINDOW_REQUESTED: ComGuid =
    ComGuid(0xD4C1_85FE, 0xC81C, 0x4989, [0x97, 0xAF, 0x2D, 0x3F, 0xA7, 0xAB, 0x56, 0x51]);
// ICoreWebView2WebMessageReceivedEventHandler: 57213f19-00e6-49fa-8e07-898ea01ecbd2
const IID_WEB_MESSAGE_RECEIVED: ComGuid =
    ComGuid(0x5721_3F19, 0x00E6, 0x49FA, [0x8E, 0x07, 0x89, 0x8E, 0xA0, 0x1E, 0xCB, 0xD2]);

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *const c_void, coinit: u32) -> i32;
    fn CoTaskMemFree(pv: *mut c_void);
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(hwnd: HWND, attribute: u32, value: *const c_void, size: u32) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn SetLayeredWindowAttributes(hwnd: HWND, cr_key: u32, b_alpha: u8, dw_flags: u32) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn take_co_wide(ptr: *mut u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.add(len) != 0 && len < 65_536 {
        len += 1;
    }
    let slice = std::slice::from_raw_parts(ptr, len);
    let out = String::from_utf16_lossy(slice);
    CoTaskMemFree(ptr.cast());
    out
}

unsafe fn com_add_ref(ptr: *mut c_void) {
    if !ptr.is_null() {
        let vtbl = *(ptr as *const *const usize);
        let add_ref: unsafe extern "system" fn(*mut c_void) -> u32 = mem::transmute(*vtbl.add(1));
        add_ref(ptr);
    }
}

unsafe fn com_release(ptr: *mut c_void) {
    if !ptr.is_null() {
        let vtbl = *(ptr as *const *const usize);
        let release: unsafe extern "system" fn(*mut c_void) -> u32 = mem::transmute(*vtbl.add(2));
        release(ptr);
    }
}

unsafe fn com_query_interface(ptr: *mut c_void, iid: &ComGuid) -> *mut c_void {
    if ptr.is_null() {
        return null_mut();
    }
    let vtbl = *(ptr as *const *const usize);
    let qi: unsafe extern "system" fn(*mut c_void, *const ComGuid, *mut *mut c_void) -> i32 =
        mem::transmute(*vtbl.add(0));
    let mut out: *mut c_void = null_mut();
    if qi(ptr, iid, &mut out) == S_OK {
        out
    } else {
        null_mut()
    }
}

fn parse_version_key(name: &str) -> (Vec<u32>, String) {
    let nums = name
        .split('.')
        .map(|part| part.parse::<u32>().ok())
        .collect::<Option<Vec<u32>>>()
        .unwrap_or_default();
    (nums, name.to_owned())
}

pub unsafe fn find_webview2_dll() -> Option<PathBuf> {
    let roots = [
        r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application",
        r"C:\Program Files\Microsoft\EdgeWebView\Application",
    ];
    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut candidates: Vec<((Vec<u32>, String), PathBuf)> = entries
            .filter_map(|e| {
                let entry = e.ok()?;
                let ver_name = entry.file_name().to_string_lossy().into_owned();
                let dll = entry
                    .path()
                    .join(r"EBWebView\x64\EmbeddedBrowserWebView.dll");
                dll.exists().then_some((parse_version_key(&ver_name), dll))
            })
            .collect();
        candidates.sort_by(|a, b| a.0.cmp(&b.0));
        if let Some((_, best)) = candidates.pop() {
            return Some(best);
        }
    }
    None
}

type CreateEnvFn = unsafe extern "system" fn(u8, i32, *const u16, *mut c_void, *mut c_void) -> i32;

unsafe fn load_create_env_fn() -> Option<CreateEnvFn> {
    let dll_path = find_webview2_dll()?;
    let _ = CoInitializeEx(null(), 2); // COINIT_APARTMENTTHREADED
    let hmod = LoadLibraryW(wide(&dll_path.to_string_lossy()).as_ptr());
    if hmod.is_null() {
        return None;
    }
    let proc = GetProcAddress(
        hmod,
        c"CreateWebViewEnvironmentWithOptionsInternal"
            .as_ptr()
            .cast(),
    )?;
    Some(mem::transmute::<unsafe extern "system" fn() -> isize, CreateEnvFn>(proc))
}

fn diag_log(data_dir: &Path, line: &str) {
    let path = data_dir.join("mcall-diag.log");
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "[{ts}] {line}");
    }
}

// ================= PUBLIC TYPES =================

#[derive(Clone, Debug, PartialEq)]
pub struct Wv2Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub expires: f64,
}

impl Wv2Cookie {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "value": self.value,
            "domain": self.domain,
            "expires": self.expires,
        })
    }
}

#[derive(Clone, Debug)]
pub enum MessengerWv2Event {
    LoginCookiesReady(Vec<Wv2Cookie>),
    LoginNotReady,
    LoginWindowClosed,
    LoginFailed(String),
    Ring { generation: u64, id: String, caller: String, video: bool, ended: bool },
    CallState {
        call_id: String,
        thread_id: String,
        state: String,
        detail: String,
    },
    ScreenShare {
        call_id: String,
        id: String,
        answer: Option<String>,
        sharing: Option<bool>,
        via_camera: bool,
        detail: String,
    },
    CallEnded {
        call_id: String,
        thread_id: String,
    },
}

// ================= URL & COOKIE VALIDATION (PURE) =================

pub fn is_meta_https_host(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host_part = rest.split('/').next().unwrap_or("");
    if host_part.is_empty() || host_part.contains('@') || host_part.contains(':') {
        return false;
    }
    matches!(
        host_part.to_ascii_lowercase().as_str(),
        "facebook.com"
            | "www.facebook.com"
            | "m.facebook.com"
            | "web.facebook.com"
            | "messenger.com"
            | "www.messenger.com"
    )
}

pub fn is_facebook_login_ready_url(url: &str) -> bool {
    if !is_meta_https_host(url) {
        return false;
    }
    let rest = url.strip_prefix("https://").unwrap_or("");
    let path = match rest.find('/') {
        Some(idx) => &rest[idx..],
        None => "/",
    };
    let path_lower = path.to_ascii_lowercase();
    for blocked in [
        "/login",
        "/checkpoint",
        "/two_step",
        "/recover",
        "/auth",
        "/privacy/consent",
        "/reg",
        "/r.php",
    ] {
        if path_lower.starts_with(blocked) {
            return false;
        }
    }
    true
}

pub fn filter_facebook_session_cookies(raw: &[Wv2Cookie], now_unix_secs: f64) -> Option<Vec<Wv2Cookie>> {
    let mut selected: Vec<Wv2Cookie> = Vec::new();
    let mut has_c_user = false;
    let mut has_xs = false;
    let mut has_datr = false;

    for c in raw {
        let domain = c.domain.trim_start_matches('.').to_ascii_lowercase();
        if domain != "facebook.com" || c.value.is_empty() {
            continue;
        }
        if c.expires > 0.0 && c.expires < now_unix_secs {
            continue;
        }
        if !matches!(c.name.as_str(), "c_user" | "xs" | "datr" | "sb" | "fr") {
            continue;
        }
        if c.name == "c_user" {
            if c.value.parse::<i64>().map(|id| id > 0).unwrap_or(false) {
                has_c_user = true;
            } else {
                continue;
            }
        } else if c.name == "xs" {
            has_xs = true;
        } else if c.name == "datr" {
            has_datr = true;
        }
        if let Some(existing) = selected.iter_mut().find(|e| e.name == c.name) {
            *existing = c.clone();
        } else {
            selected.push(c.clone());
        }
    }

    if has_c_user && has_xs && has_datr {
        Some(selected)
    } else {
        None
    }
}

// ================= BASE64 + JPEG VALIDATION + MJPEG VIDEO HUB =================

pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || bytes.len() > 4 * 1024 * 1024 {
        return None;
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for &b in bytes {
        let val = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b' ' | b'\r' | b'\n' | b'\t' => continue,
            _ => return None,
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

pub fn decode_valid_jpeg_base64(b64: &str) -> Option<Vec<u8>> {
    let data = decode_base64(b64)?;
    if data.len() < 4 || data.len() > 3 * 1024 * 1024 {
        return None;
    }
    if data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    if data[data.len() - 2] != 0xFF || data[data.len() - 1] != 0xD9 {
        return None;
    }
    Some(data)
}

struct FrameSlot {
    last_frame: Option<Instant>,
    seq: u64,
    jpeg: Arc<Vec<u8>>,
}

struct VideoHubInner {
    generation: u64,
    active: bool,
    remote: FrameSlot,
    local: FrameSlot,
}

pub struct McallVideoHub {
    inner: Mutex<VideoHubInner>,
    cv: Condvar,
}

impl McallVideoHub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(VideoHubInner {
                generation: 0,
                active: false,
                remote: FrameSlot {
                    last_frame: None,
                    seq: 0,
                    jpeg: Arc::new(Vec::new()),
                },
                local: FrameSlot {
                    last_frame: None,
                    seq: 0,
                    jpeg: Arc::new(Vec::new()),
                },
            }),
            cv: Condvar::new(),
        })
    }

    pub fn begin_session(&self) -> u64 {
        let mut g = self.inner.lock().unwrap();
        g.generation = g.generation.wrapping_add(1).max(1);
        g.active = true;
        g.remote = FrameSlot {
            last_frame: None,
            seq: 0,
            jpeg: Arc::new(Vec::new()),
        };
        g.local = FrameSlot {
            last_frame: None,
            seq: 0,
            jpeg: Arc::new(Vec::new()),
        };
        let gen_id = g.generation;
        self.cv.notify_all();
        gen_id
    }

    pub fn end_session(&self, generation: u64) {
        let mut g = self.inner.lock().unwrap();
        if g.generation == generation {
            g.active = false;
            g.remote.jpeg = Arc::new(Vec::new());
            g.local.jpeg = Arc::new(Vec::new());
            self.cv.notify_all();
        }
    }

    pub fn push_frame(&self, generation: u64, is_local: bool, jpeg: Vec<u8>) {
        let mut g = self.inner.lock().unwrap();
        if !g.active || g.generation != generation {
            return;
        }
        let slot = if is_local { &mut g.local } else { &mut g.remote };
        slot.last_frame = Some(Instant::now());
        slot.seq = slot.seq.wrapping_add(1);
        slot.jpeg = Arc::new(jpeg);
        self.cv.notify_all();
    }

    pub fn live_streams(&self, now: Instant) -> (bool, bool) {
        let g = self.inner.lock().unwrap();
        let live = |s: &FrameSlot| g.active && s.last_frame.is_some_and(|t|
            now.saturating_duration_since(t) <= Duration::from_secs(2));
        (live(&g.local), live(&g.remote))
    }

    pub fn serve_mjpeg(&self, stream: &mut TcpStream, is_local: bool, generation: u64) {
        let _ = stream.set_nodelay(true);
        let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
        let head = b"HTTP/1.1 200 OK\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nAccess-Control-Allow-Origin: *\r\nContent-Type: multipart/x-mixed-replace; boundary=chathubframe\r\nConnection: close\r\n\r\n";
        if stream.write_all(head).is_err() {
            return;
        }
        let _ = stream.flush();

        let mut last_seq = 0u64;
        let mut out_buf: Vec<u8> = Vec::with_capacity(96 * 1024);

        loop {
            let frame_opt: Option<Arc<Vec<u8>>> = {
                let mut g = self.inner.lock().unwrap();
                let wait_res = self
                    .cv
                    .wait_timeout_while(g, Duration::from_millis(250), |st| {
                        if !st.active || st.generation != generation {
                            return false;
                        }
                        let slot = if is_local { &st.local } else { &st.remote };
                        slot.seq == last_seq
                    })
                    .unwrap();
                g = wait_res.0;
                if !g.active {
                    return;
                }
                if g.generation != generation { return; }
                let slot = if is_local { &g.local } else { &g.remote };
                if slot.seq != last_seq && !slot.jpeg.is_empty() {
                    last_seq = slot.seq;
                    Some(Arc::clone(&slot.jpeg))
                } else if slot.last_frame.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
                    return;
                } else {
                    None
                }
            };

            if let Some(jpeg) = frame_opt {
                out_buf.clear();
                let hdr = format!(
                    "--chathubframe\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
                    jpeg.len()
                );
                out_buf.extend_from_slice(hdr.as_bytes());
                out_buf.extend_from_slice(&jpeg);
                out_buf.extend_from_slice(b"\r\n");
                if stream.write_all(&out_buf).is_err() {
                    return;
                }
                let _ = stream.flush();
            }
        }
    }
}

// ================= GENERIC COM EVENT/COMPLETION HANDLER =================

#[repr(C)]
struct GenericHandlerVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const ComGuid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    invoke: unsafe extern "system" fn(*mut c_void, usize, usize) -> i32,
}

#[repr(C)]
struct GenericComHandler {
    vtbl: *const GenericHandlerVtbl,
    ref_count: AtomicU32,
    iid: ComGuid,
    callback: Box<dyn FnMut(usize, usize)>,
}

static GENERIC_HANDLER_VTBL: GenericHandlerVtbl = GenericHandlerVtbl {
    query_interface: gh_qi,
    add_ref: gh_add_ref,
    release: gh_release,
    invoke: gh_invoke,
};

unsafe extern "system" fn gh_qi(
    this: *mut c_void,
    riid: *const ComGuid,
    ppv: *mut *mut c_void,
) -> i32 {
    if ppv.is_null() {
        return E_POINTER;
    }
    if !riid.is_null() {
        let h = &*(this as *const GenericComHandler);
        let iid = *riid;
        if iid == IID_IUNKNOWN || iid == IID_IAGILE_OBJECT || iid == h.iid {
            gh_add_ref(this);
            *ppv = this;
            return S_OK;
        }
    }
    *ppv = null_mut();
    E_NOINTERFACE
}

unsafe extern "system" fn gh_add_ref(this: *mut c_void) -> u32 {
    let h = &*(this as *const GenericComHandler);
    h.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn gh_release(this: *mut c_void) -> u32 {
    let h = this as *mut GenericComHandler;
    let prev = (*h).ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(h));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "system" fn gh_invoke(this: *mut c_void, a: usize, b: usize) -> i32 {
    if this.is_null() {
        return S_OK;
    }
    let h = &mut *(this as *mut GenericComHandler);
    (h.callback)(a, b);
    S_OK
}

unsafe fn make_com_handler(
    iid: ComGuid,
    callback: impl FnMut(usize, usize) + 'static,
) -> *mut c_void {
    Box::into_raw(Box::new(GenericComHandler {
        vtbl: &GENERIC_HANDLER_VTBL,
        ref_count: AtomicU32::new(1),
        iid,
        callback: Box::new(callback),
    })) as *mut c_void
}

// ================= WEBVIEW2 LOW-LEVEL HELPERS =================

unsafe fn wv_get_source(webview: *mut c_void) -> String {
    if webview.is_null() {
        return String::new();
    }
    let vtbl = *(webview as *const *const usize);
    let get_source: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
        mem::transmute(*vtbl.add(4));
    let mut ptr: *mut u16 = null_mut();
    if get_source(webview, &mut ptr) == S_OK {
        take_co_wide(ptr)
    } else {
        String::new()
    }
}

unsafe fn wv_navigate(webview: *mut c_void, url: &str) {
    if webview.is_null() {
        return;
    }
    let vtbl = *(webview as *const *const usize);
    let navigate: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
        mem::transmute(*vtbl.add(5));
    let w = wide(url);
    navigate(webview, w.as_ptr());
}

unsafe fn wv_add_script_on_doc_created(webview: *mut c_void, script: &str) {
    if webview.is_null() {
        return;
    }
    let vtbl = *(webview as *const *const usize);
    let add_script: unsafe extern "system" fn(*mut c_void, *const u16, *mut c_void) -> i32 =
        mem::transmute(*vtbl.add(27));
    let w = wide(script);
    add_script(webview, w.as_ptr(), null_mut());
}

unsafe fn wv_execute_script(webview: *mut c_void, script: &str) {
    if webview.is_null() {
        return;
    }
    let vtbl = *(webview as *const *const usize);
    let exec: unsafe extern "system" fn(*mut c_void, *const u16, *mut c_void) -> i32 =
        mem::transmute(*vtbl.add(29));
    let w = wide(script);
    exec(webview, w.as_ptr(), null_mut());
}

unsafe fn wv_get_cookie_manager(webview: *mut c_void) -> *mut c_void {
    let wv2 = com_query_interface(webview, &IID_COREWEBVIEW2_2);
    if wv2.is_null() {
        return null_mut();
    }
    let vtbl = *(wv2 as *const *const usize);
    // ICoreWebView2_2::get_CookieManager is vtbl[66] (verified from WebView2.h).
    let get_cm: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
        mem::transmute(*vtbl.add(66));
    let mut cm: *mut c_void = null_mut();
    let hr = get_cm(wv2, &mut cm);
    com_release(wv2);
    if hr == S_OK { cm } else { null_mut() }
}

unsafe fn wv_seed_facebook_cookies(webview: *mut c_void, cookies: &[Wv2Cookie]) {
    let cm = wv_get_cookie_manager(webview);
    if cm.is_null() {
        return;
    }
    let cm_vtbl = *(cm as *const *const usize);
    // ICoreWebView2CookieManager::CreateCookie = [3], AddOrUpdateCookie = [6]
    let create_cookie: unsafe extern "system" fn(
        *mut c_void,
        *const u16,
        *const u16,
        *const u16,
        *const u16,
        *mut *mut c_void,
    ) -> i32 = mem::transmute(*cm_vtbl.add(3));
    let add_cookie: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
        mem::transmute(*cm_vtbl.add(6));

    let domain_w = wide(".facebook.com");
    let path_w = wide("/");
    for c in cookies {
        if c.name.is_empty() || c.value.is_empty() {
            continue;
        }
        let name_w = wide(&c.name);
        let val_w = wide(&c.value);
        let mut ck: *mut c_void = null_mut();
        if create_cookie(
            cm,
            name_w.as_ptr(),
            val_w.as_ptr(),
            domain_w.as_ptr(),
            path_w.as_ptr(),
            &mut ck,
        ) == S_OK
            && !ck.is_null()
        {
            let ck_vtbl = *(ck as *const *const usize);
            // ICoreWebView2Cookie: put_IsHttpOnly=[11], put_SameSite=[13], put_IsSecure=[15]
            let put_http_only: unsafe extern "system" fn(*mut c_void, i32) -> i32 =
                mem::transmute(*ck_vtbl.add(11));
            let put_same_site: unsafe extern "system" fn(*mut c_void, i32) -> i32 =
                mem::transmute(*ck_vtbl.add(13));
            let put_secure: unsafe extern "system" fn(*mut c_void, i32) -> i32 =
                mem::transmute(*ck_vtbl.add(15));
            let http_only = matches!(c.name.as_str(), "xs" | "datr" | "sb");
            let _ = put_http_only(ck, if http_only { 1 } else { 0 });
            let _ = put_same_site(ck, COOKIE_SAME_SITE_NONE);
            let _ = put_secure(ck, 1);
            let _ = add_cookie(cm, ck);
            com_release(ck);
        }
    }
    com_release(cm);
}

unsafe fn wv_read_cookie_list(cookie_list: *mut c_void) -> Vec<Wv2Cookie> {
    if cookie_list.is_null() {
        return Vec::new();
    }
    let list_vtbl = *(cookie_list as *const *const usize);
    // ICoreWebView2CookieList: get_Count=[3], GetValueAtIndex=[4]
    let get_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 =
        mem::transmute(*list_vtbl.add(3));
    let get_at: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
        mem::transmute(*list_vtbl.add(4));
    let mut count: u32 = 0;
    if get_count(cookie_list, &mut count) != S_OK || count == 0 {
        return Vec::new();
    }
    let bounded = count.min(256);
    let mut out = Vec::with_capacity(bounded as usize);
    for idx in 0..bounded {
        let mut ck: *mut c_void = null_mut();
        if get_at(cookie_list, idx, &mut ck) != S_OK || ck.is_null() {
            continue;
        }
        let ck_vtbl = *(ck as *const *const usize);
        // ICoreWebView2Cookie: get_Name=[3], get_Value=[4], get_Domain=[6], get_Expires=[8]
        let get_name: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
            mem::transmute(*ck_vtbl.add(3));
        let get_value: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
            mem::transmute(*ck_vtbl.add(4));
        let get_domain: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
            mem::transmute(*ck_vtbl.add(6));
        let get_expires: unsafe extern "system" fn(*mut c_void, *mut f64) -> i32 =
            mem::transmute(*ck_vtbl.add(8));
        let mut name_p: *mut u16 = null_mut();
        let mut val_p: *mut u16 = null_mut();
        let mut dom_p: *mut u16 = null_mut();
        let mut exp: f64 = -1.0;
        let _ = get_name(ck, &mut name_p);
        let _ = get_value(ck, &mut val_p);
        let _ = get_domain(ck, &mut dom_p);
        let _ = get_expires(ck, &mut exp);
        let name = take_co_wide(name_p);
        let value = take_co_wide(val_p);
        let domain = take_co_wide(dom_p);
        com_release(ck);
        if !name.is_empty() && !value.is_empty() {
            out.push(Wv2Cookie {
                name,
                value,
                domain,
                expires: if exp.is_finite() { exp } else { -1.0 },
            });
        }
    }
    out
}

unsafe fn close_controller_and_wv(controller: &mut *mut c_void, webview: &mut *mut c_void) {
    if !(*webview).is_null() {
        let wv = *webview;
        *webview = null_mut();
        com_release(wv);
    }
    if !(*controller).is_null() {
        let ctrl = *controller;
        *controller = null_mut();
        let vtbl = *(ctrl as *const *const usize);
        let close_fn: unsafe extern "system" fn(*mut c_void) -> i32 = mem::transmute(*vtbl.add(24));
        let _ = close_fn(ctrl);
        com_release(ctrl);
    }
}

fn remove_dir_async(path: PathBuf) {
    thread::spawn(move || {
        for _ in 0..15 {
            if fs::remove_dir_all(&path).is_ok() || !path.exists() {
                return;
            }
            thread::sleep(Duration::from_millis(200));
        }
    });
}

// ================= 1. IN-APP MESSENGER LOGIN WEBVIEW2 WINDOW =================

const LOGIN_WINDOW_CLASS: &str = "ChatHubMessengerLoginWv2";
static LOGIN_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

struct LoginState {
    closed: AtomicBool,
    in_flight_check: AtomicBool,
    hwnd: HWND,
    main_hwnd: isize,
    wake_timer_id: usize,
    env: *mut c_void,
    controller: *mut c_void,
    webview: *mut c_void,
    profile_dir: PathBuf,
    events: Sender<MessengerWv2Event>,
}

impl LoginState {
    fn emit(&self, ev: MessengerWv2Event) {
        let _ = self.events.send(ev);
        if self.main_hwnd != 0 {
            unsafe {
                PostMessageW(self.main_hwnd as HWND, WM_TIMER, self.wake_timer_id, 0);
            }
        }
    }
}

pub struct MessengerLoginHost {
    state: Rc<Mutex<LoginState>>,
    last_poll: Instant,
}

unsafe extern "system" fn login_window_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    if msg == WM_DPICHANGED { return crate::ui::apply_dpi_rect(hwnd, lp); }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Mutex<LoginState>;
    if !ptr.is_null() {
        match msg {
            WM_SIZE => {
                if let Ok(st) = (*ptr).lock()
                    && !st.closed.load(Ordering::Acquire) && !st.controller.is_null()
                {
                    let mut r: RECT = mem::zeroed();
                    GetClientRect(hwnd, &mut r);
                    let vtbl = *(st.controller as *const *const usize);
                    let put_bounds: unsafe extern "system" fn(*mut c_void, RECT) -> i32 =
                        mem::transmute(*vtbl.add(6));
                    let _ = put_bounds(st.controller, r);
                }
                return 0;
            }
            WM_CLOSE => {
                if let Ok(st) = (*ptr).lock()
                    && !st.closed.load(Ordering::Acquire)
                {
                    st.emit(MessengerWv2Event::LoginWindowClosed);
                }
                ShowWindow(hwnd, SW_HIDE);
                return 0;
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe fn ensure_login_class() -> bool {
    if LOGIN_CLASS_REGISTERED.load(Ordering::Acquire) {
        return true;
    }
    let class_w = wide(LOGIN_WINDOW_CLASS);
    let mut wc: WNDCLASSW = mem::zeroed();
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.hInstance = GetModuleHandleW(null());
    wc.lpszClassName = class_w.as_ptr();
    wc.hIcon = crate::ui::app_icon();
    wc.lpfnWndProc = Some(login_window_proc);
    wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
    wc.hbrBackground = (COLOR_WINDOW + 1) as HBRUSH;
    if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
        return false;
    }
    LOGIN_CLASS_REGISTERED.store(true, Ordering::Release);
    true
}

impl MessengerLoginHost {
    pub unsafe fn open(
        owner_hwnd: HWND,
        wake_timer_id: usize,
        data_dir: &Path,
        events: Sender<MessengerWv2Event>,
    ) -> Result<Self, String> {
        let Some(create_env) = load_create_env_fn() else {
            return Err("Không tìm thấy Microsoft Edge WebView2 Runtime trên máy.".to_owned());
        };
        if !ensure_login_class() {
            return Err("Không khởi tạo được cửa sổ đăng nhập trong ChatHub.".to_owned());
        }

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let profile_dir = data_dir.join(format!("messenger-login-wv2-{}-{stamp}", std::process::id()));
        if fs::create_dir_all(&profile_dir).is_err() {
            return Err("Không tạo được thư mục đăng nhập tạm cho Messenger.".to_owned());
        }

        // Center owned login window over ChatHub main window.
        let mut owner_rect: RECT = mem::zeroed();
        let (x, y, w, h) = if !owner_hwnd.is_null() && GetWindowRect(owner_hwnd, &mut owner_rect) != 0 {
            let POINT { x: w, y: h } = crate::ui::window_size(owner_hwnd, 520, 680);
            let cx = owner_rect.left + ((owner_rect.right - owner_rect.left) - w) / 2;
            let cy = owner_rect.top + ((owner_rect.bottom - owner_rect.top) - h) / 2;
            (cx.max(40), cy.max(40), w, h)
        } else {
            (CW_USEDEFAULT, CW_USEDEFAULT, 520, 680)
        };

        let class_w = wide(LOGIN_WINDOW_CLASS);
        let title_w = wide("Đăng nhập Messenger — ChatHub");
        let hwnd = CreateWindowExW(
            0,
            class_w.as_ptr(),
            title_w.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            owner_hwnd,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if hwnd.is_null() {
            remove_dir_async(profile_dir);
            return Err("Không mở được cửa sổ đăng nhập Messenger trong ChatHub.".to_owned());
        }

        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const i32).cast(),
            mem::size_of::<i32>() as u32,
        );

        let state = Rc::new(Mutex::new(LoginState {
            closed: AtomicBool::new(false),
            in_flight_check: AtomicBool::new(false),
            hwnd,
            main_hwnd: owner_hwnd as isize,
            wake_timer_id,
            env: null_mut(),
            controller: null_mut(),
            webview: null_mut(),
            profile_dir: profile_dir.clone(),
            events,
        }));

        // Keep a strong reference in GWLP_USERDATA; freed cleanly on close().
        let user_ptr = Rc::into_raw(Rc::clone(&state));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, user_ptr as isize);
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        let _ = SetForegroundWindow(hwnd);

        let env_state = Rc::clone(&state);
        let env_handler = make_com_handler(IID_WV2_ENV_COMPLETED, move |hr_u, env_u| {
            let hr = hr_u as i32;
            let env = env_u as *mut c_void;
            if hr != S_OK || env.is_null() {
                if let Ok(st) = env_state.lock()
                    && !st.closed.load(Ordering::Acquire)
                {
                    st.emit(MessengerWv2Event::LoginFailed(
                        "WebView2 không khởi tạo được môi trường đăng nhập Messenger.".to_owned(),
                    ));
                }
                return;
            }
            let hwnd_local = {
                let Ok(mut st) = env_state.lock() else { return };
                if st.closed.load(Ordering::Acquire) || IsWindow(st.hwnd) == 0 {
                    return;
                }
                com_add_ref(env);
                st.env = env;
                st.hwnd
            };
            let ctrl_state = Rc::clone(&env_state);
            let ctrl_handler = make_com_handler(IID_WV2_CTRL_COMPLETED, move |hr2_u, ctrl_u| {
                let hr2 = hr2_u as i32;
                let ctrl = ctrl_u as *mut c_void;
                if hr2 != S_OK || ctrl.is_null() {
                    if let Ok(st) = ctrl_state.lock()
                        && !st.closed.load(Ordering::Acquire)
                    {
                        st.emit(MessengerWv2Event::LoginFailed(
                            "WebView2 không tạo được khung đăng nhập Messenger.".to_owned(),
                        ));
                    }
                    return;
                }
                let mut wv_ptr: *mut c_void = null_mut();
                let hwnd_c = {
                    let Ok(mut st) = ctrl_state.lock() else {
                        return;
                    };
                    if st.closed.load(Ordering::Acquire) || IsWindow(st.hwnd) == 0 {
                        let vtbl = *(ctrl as *const *const usize);
                        let close_fn: unsafe extern "system" fn(*mut c_void) -> i32 =
                            mem::transmute(*vtbl.add(24));
                        let _ = close_fn(ctrl);
                        return;
                    }
                    com_add_ref(ctrl);
                    st.controller = ctrl;
                    let vtbl = *(ctrl as *const *const usize);
                    let put_vis: unsafe extern "system" fn(*mut c_void, i32) -> i32 =
                        mem::transmute(*vtbl.add(4));
                    let put_bounds: unsafe extern "system" fn(*mut c_void, RECT) -> i32 =
                        mem::transmute(*vtbl.add(6));
                    let get_wv: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                        mem::transmute(*vtbl.add(25));
                    let mut r: RECT = mem::zeroed();
                    GetClientRect(st.hwnd, &mut r);
                    let _ = put_bounds(ctrl, r);
                    let _ = put_vis(ctrl, 1);
                    if get_wv(ctrl, &mut wv_ptr) == S_OK && !wv_ptr.is_null() {
                        st.webview = wv_ptr;
                    }
                    st.hwnd
                };
                let _ = hwnd_c;
                if wv_ptr.is_null() {
                    return;
                }

                // Intercept any popup links during Facebook login so Edge never opens.
                let nw_handler = make_com_handler(IID_NEW_WINDOW_REQUESTED, move |sender_u, args_u| {
                    let sender = sender_u as *mut c_void;
                    let args = args_u as *mut c_void;
                    if args.is_null() {
                        return;
                    }
                    let vtbl = *(args as *const *const usize);
                    let get_uri: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
                        mem::transmute(*vtbl.add(3));
                    let put_handled: unsafe extern "system" fn(*mut c_void, i32) -> i32 =
                        mem::transmute(*vtbl.add(6));
                    let mut uri_p: *mut u16 = null_mut();
                    let _ = get_uri(args, &mut uri_p);
                    let uri = take_co_wide(uri_p);
                    let _ = put_handled(args, 1);
                    if !sender.is_null() && is_meta_https_host(&uri) {
                        wv_navigate(sender, &uri);
                    }
                });
                let wv_vtbl = *(wv_ptr as *const *const usize);
                let add_nw: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32 =
                    mem::transmute(*wv_vtbl.add(44));
                let mut nw_tok: i64 = 0;
                let _ = add_nw(wv_ptr, nw_handler, &mut nw_tok);
                com_release(nw_handler);

                // Check Facebook session cookies automatically after each navigation.
                let nav_state = Rc::clone(&ctrl_state);
                let nav_handler = make_com_handler(IID_NAV_COMPLETED, move |_sender_u, _args_u| {
                    check_login_cookies_internal(&nav_state, false);
                });
                let add_nav: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32 =
                    mem::transmute(*wv_vtbl.add(15));
                let mut nav_tok: i64 = 0;
                let _ = add_nav(wv_ptr, nav_handler, &mut nav_tok);
                com_release(nav_handler);

                wv_navigate(
                    wv_ptr,
                    "https://www.facebook.com/login/?next=https%3A%2F%2Fwww.facebook.com%2Fmessages%2F",
                );
            });
            let env_vtbl = *(env as *const *const usize);
            let create_ctrl: unsafe extern "system" fn(*mut c_void, HWND, *mut c_void) -> i32 =
                mem::transmute(*env_vtbl.add(3));
            let _ = create_ctrl(env, hwnd_local, ctrl_handler);
            com_release(ctrl_handler);
        });

        let ud_wide = wide(&profile_dir.to_string_lossy());
        let hr = create_env(1, 0, ud_wide.as_ptr(), null_mut(), env_handler);
        com_release(env_handler);
        if hr != S_OK {
            let mut host = Self {
                state,
                last_poll: Instant::now(),
            };
            host.close();
            return Err(format!(
                "Không khởi động được trình đăng nhập nhúng WebView2 (hr=0x{:08x}).",
                hr as u32
            ));
        }

        Ok(Self {
            state,
            last_poll: Instant::now(),
        })
    }

    pub unsafe fn focus(&self) {
        let Ok(st) = self.state.lock() else { return };
        let hwnd = st.hwnd;
        if st.closed.load(Ordering::Acquire) || IsWindow(hwnd) == 0 {
            return;
        }
        // ShowWindow may synchronously dispatch WM_SIZE, which locks the same state.
        drop(st);
        ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }

    pub unsafe fn poll_if_due(&mut self) {
        if self.last_poll.elapsed() < Duration::from_millis(1200) {
            return;
        }
        self.last_poll = Instant::now();
        check_login_cookies_internal(&self.state, false);
    }

    pub unsafe fn trigger_cookie_check(&self) {
        check_login_cookies_internal(&self.state, true);
    }

    pub unsafe fn close(&mut self) {
        let (hwnd, env_ptr, profile_dir) = {
            let Ok(mut st) = self.state.lock() else {
                return;
            };
            if st.closed.swap(true, Ordering::AcqRel) {
                return;
            }
            let st = &mut *st;
            close_controller_and_wv(&mut st.controller, &mut st.webview);
            let env_ptr = st.env;
            st.env = null_mut();
            let hwnd = st.hwnd;
            st.hwnd = null_mut();
            (hwnd, env_ptr, st.profile_dir.clone())
        };
        if !env_ptr.is_null() {
            com_release(env_ptr);
        }
        if !hwnd.is_null() && IsWindow(hwnd) != 0 {
            let old = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const Mutex<LoginState>;
            DestroyWindow(hwnd);
            if !old.is_null() {
                drop(Rc::from_raw(old));
            }
        }
        remove_dir_async(profile_dir);
    }
}

impl Drop for MessengerLoginHost {
    fn drop(&mut self) {
        unsafe {
            self.close();
        }
    }
}

unsafe fn check_login_cookies_internal(state: &Rc<Mutex<LoginState>>, force_report: bool) {
    let wv = {
        let Ok(st) = state.lock() else { return };
        if st.closed.load(Ordering::Acquire) || st.webview.is_null() {
            if force_report {
                st.emit(MessengerWv2Event::LoginNotReady);
            }
            return;
        }
        if st.in_flight_check.swap(true, Ordering::AcqRel) {
            return;
        }
        st.webview
    };

    let url = wv_get_source(wv);
    if !is_facebook_login_ready_url(&url) {
        if let Ok(st) = state.lock() {
            st.in_flight_check.store(false, Ordering::Release);
            if force_report {
                st.emit(MessengerWv2Event::LoginNotReady);
            }
        }
        return;
    }

    let cm = wv_get_cookie_manager(wv);
    if cm.is_null() {
        if let Ok(st) = state.lock() {
            st.in_flight_check.store(false, Ordering::Release);
            if force_report {
                st.emit(MessengerWv2Event::LoginNotReady);
            }
        }
        return;
    }

    let cb_state = Rc::clone(state);
    let handler = make_com_handler(IID_GET_COOKIES_COMPLETED, move |hr_u, list_u| {
        let hr = hr_u as i32;
        let list = list_u as *mut c_void;
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        let ready = if hr == S_OK && !list.is_null() {
            let raw = wv_read_cookie_list(list);
            filter_facebook_session_cookies(&raw, now_secs)
        } else {
            None
        };
        if let Ok(st) = cb_state.lock() {
            st.in_flight_check.store(false, Ordering::Release);
            if !st.closed.load(Ordering::Acquire) {
                if let Some(cookies) = ready {
                    st.emit(MessengerWv2Event::LoginCookiesReady(cookies));
                } else if force_report {
                    st.emit(MessengerWv2Event::LoginNotReady);
                }
            }
        }
    });

    let cm_vtbl = *(cm as *const *const usize);
    // ICoreWebView2CookieManager::GetCookies = [5]
    let get_cookies: unsafe extern "system" fn(*mut c_void, *const u16, *mut c_void) -> i32 =
        mem::transmute(*cm_vtbl.add(5));
    let uri_w = wide("https://www.facebook.com/");
    let hr = get_cookies(cm, uri_w.as_ptr(), handler);
    com_release(handler);
    com_release(cm);
    if hr != S_OK
        && let Ok(st) = state.lock()
    {
        st.in_flight_check.store(false, Ordering::Release);
        if force_report {
            st.emit(MessengerWv2Event::LoginNotReady);
        }
    }
}

// ================= 2. HIDDEN IN-APP MESSENGER CALL WEBVIEW2 HOST =================

const CALL_HOST_CLASS: &str = "ChatHubMessengerCallWv2";
static CALL_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

struct CallWebViewSlot {
    hwnd: HWND,
    controller: *mut c_void,
    webview: *mut c_void,
}

struct CallHostState {
    closed: AtomicBool,
    call_id: String,
    thread_id: String,
    mode: String,
    incoming: bool,
    listening: bool,
    muted: bool,
    camera_enabled: bool,
    target_url: String,
    cookies: Vec<Wv2Cookie>,
    video_gen: u64,
    video_hub: Arc<McallVideoHub>,
    data_dir: PathBuf,
    main_hwnd: isize,
    wake_timer_id: usize,
    events: Sender<MessengerWv2Event>,
    env: *mut c_void,
    slots: Vec<CallWebViewSlot>,
    connected_webview: *mut c_void,
    leaving: bool,
    pending_leave: usize,
    remote_frames: AtomicU64,
    local_frames: AtomicU64,
}

impl CallHostState {
    fn emit(&self, ev: MessengerWv2Event) {
        let _ = self.events.send(ev);
        if self.main_hwnd != 0 {
            unsafe {
                PostMessageW(self.main_hwnd as HWND, WM_TIMER, self.wake_timer_id, 0);
            }
        }
    }

    fn init_script(&self) -> String {
        let cfg = json!({
            "mode": self.mode,
            "incoming": self.incoming,
            "listening": self.listening,
            "muted": self.muted,
            "cameraEnabled": self.camera_enabled,
        });
        format!("window.__chathubCallConfig={cfg};\n{CALL_BRIDGE_JS}")
    }
}

pub struct MessengerCallHost {
    pub call_id: String,
    pub thread_id: String,
    pub video_gen: u64,
    state: Rc<Mutex<CallHostState>>,
}

unsafe extern "system" fn call_host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe fn ensure_call_host_class() {
    if CALL_CLASS_REGISTERED.load(Ordering::Acquire) {
        return;
    }
    let class_w = wide(CALL_HOST_CLASS);
    let mut wc: WNDCLASSW = mem::zeroed();
    wc.hInstance = GetModuleHandleW(null());
    wc.lpszClassName = class_w.as_ptr();
    wc.lpfnWndProc = Some(call_host_wnd_proc);
    let _ = RegisterClassW(&wc);
    CALL_CLASS_REGISTERED.store(true, Ordering::Release);
}

/// Creates a 960x720 off-UI DWM-cloaked + alpha=0 tool window so WebView2 renders `<video>` and
/// runs WebRTC at full FPS with ZERO visible window, ZERO taskbar icon, and ZERO focus steal.
unsafe fn create_hidden_call_hwnd() -> HWND {
    ensure_call_host_class();
    let class_w = wide(CALL_HOST_CLASS);
    let title_w = wide("ChatHubCallEngine");
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
        class_w.as_ptr(),
        title_w.as_ptr(),
        WS_POPUP,
        0,
        0,
        960,
        720,
        null_mut(),
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    if !hwnd.is_null() {
        // Belt-and-suspenders invisibility: 0 alpha + Windows 11 DWM cloaking.
        let _ = SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA_FLAG);
        let cloak: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&cloak as *const i32).cast(),
            mem::size_of::<i32>() as u32,
        );
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    hwnd
}

unsafe fn wire_call_webview(state: &Rc<Mutex<CallHostState>>, wv: *mut c_void, init_script: &str) {
    let wv_vtbl = *(wv as *const *const usize);

    // 1. Auto-grant Microphone / Camera / Autoplay ONLY for facebook.com & messenger.com.
    let perm_state = Rc::clone(state);
    let perm_handler = make_com_handler(IID_PERMISSION_REQUESTED, move |_sender_u, args_u| {
        let args = args_u as *mut c_void;
        if args.is_null() {
            return;
        }
        let vtbl = *(args as *const *const usize);
        // ICoreWebView2PermissionRequestedEventArgs: get_Uri=[3], get_PermissionKind=[4], put_State=[7]
        let get_uri: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
            mem::transmute(*vtbl.add(3));
        let get_kind: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
            mem::transmute(*vtbl.add(4));
        let put_state: unsafe extern "system" fn(*mut c_void, i32) -> i32 =
            mem::transmute(*vtbl.add(7));
        let mut uri_p: *mut u16 = null_mut();
        let mut kind: i32 = 0;
        let _ = get_uri(args, &mut uri_p);
        let _ = get_kind(args, &mut kind);
        let uri = take_co_wide(uri_p);
        let allow = is_meta_https_host(&uri)
            && perm_state.lock().is_ok_and(|st| !st.listening && !st.leaving && !st.closed.load(Ordering::Acquire))
            && matches!(
                kind,
                PERMISSION_KIND_MICROPHONE | PERMISSION_KIND_CAMERA | PERMISSION_KIND_AUTOPLAY
            );
        let _ = put_state(args, if allow { PERMISSION_STATE_ALLOW } else { PERMISSION_STATE_DENY });
        if let Ok(st) = perm_state.lock() {
            diag_log(&st.data_dir, &format!("perm kind={kind} allow={allow}"));
        }
    });
    let add_perm: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32 =
        mem::transmute(*wv_vtbl.add(23));
    let mut tok: i64 = 0;
    let _ = add_perm(wv, perm_handler, &mut tok);
    com_release(perm_handler);

    // 2. Receive call events & video frames via window.chrome.webview.postMessage(...).
    let msg_state = Rc::clone(state);
    let msg_handler = make_com_handler(IID_WEB_MESSAGE_RECEIVED, move |_sender_u, args_u| {
        // The slot holds this reference for the entire controller lifetime.
        let sender = wv;
        let args = args_u as *mut c_void;
        if args.is_null() {
            return;
        }
        let vtbl = *(args as *const *const usize);
        // ICoreWebView2WebMessageReceivedEventArgs: TryGetWebMessageAsString=[5], get_WebMessageAsJson=[4]
        let try_str: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
            mem::transmute(*vtbl.add(5));
        let mut msg_p: *mut u16 = null_mut();
        let text = if try_str(args, &mut msg_p) == S_OK && !msg_p.is_null() {
            take_co_wide(msg_p)
        } else {
            let get_json: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
                mem::transmute(*vtbl.add(4));
            let mut jp: *mut u16 = null_mut();
            if get_json(args, &mut jp) == S_OK && !jp.is_null() {
                take_co_wide(jp)
            } else {
                return;
            }
        };
        handle_call_web_message(&msg_state, sender, &text);
    });
    let add_msg: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32 =
        mem::transmute(*wv_vtbl.add(34));
    let mut msg_tok: i64 = 0;
    let _ = add_msg(wv, msg_handler, &mut msg_tok);
    com_release(msg_handler);

    // 3. Intercept Facebook call popups (window.open('/groupcall/...')) into a SECOND hidden
    //    DWM-cloaked WebView2 controller on the same environment — ZERO visible popup window!
    let nw_state = Rc::clone(state);
    let nw_handler = make_com_handler(IID_NEW_WINDOW_REQUESTED, move |_sender_u, args_u| {
        let args = args_u as *mut c_void;
        if args.is_null() {
            return;
        }
        let vtbl = *(args as *const *const usize);
        // ICoreWebView2NewWindowRequestedEventArgs:
        // get_Uri=[3], put_NewWindow=[4], put_Handled=[6], GetDeferral=[9]
        let get_uri: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
            mem::transmute(*vtbl.add(3));
        let put_handled: unsafe extern "system" fn(*mut c_void, i32) -> i32 =
            mem::transmute(*vtbl.add(6));
        let get_deferral: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            mem::transmute(*vtbl.add(9));

        let mut uri_p: *mut u16 = null_mut();
        let _ = get_uri(args, &mut uri_p);
        let uri = take_co_wide(uri_p);
        let allowed = uri.is_empty() || uri == "about:blank" || is_meta_https_host(&uri);
        if !allowed {
            let _ = put_handled(args, 1);
            return;
        }

        let (env_ptr, data_dir_log) = {
            let Ok(st) = nw_state.lock() else { return };
            if st.listening || st.leaving || st.closed.load(Ordering::Acquire) || st.env.is_null() || st.slots.len() >= 4 {
                let _ = put_handled(args, 1);
                return;
            }
            com_add_ref(st.env);
            (st.env, st.data_dir.clone())
        };
        diag_log(&data_dir_log, "popup_requested creating hidden popup webview");

        let mut deferral: *mut c_void = null_mut();
        if get_deferral(args, &mut deferral) != S_OK || deferral.is_null() {
            com_release(env_ptr);
            let _ = put_handled(args, 1);
            return;
        }
        com_add_ref(args);

        let popup_hwnd = create_hidden_call_hwnd();
        if popup_hwnd.is_null() {
            let def_vtbl = *(deferral as *const *const usize);
            let complete: unsafe extern "system" fn(*mut c_void) -> i32 =
                mem::transmute(*def_vtbl.add(3));
            let _ = put_handled(args, 1);
            let _ = complete(deferral);
            com_release(deferral);
            com_release(args);
            com_release(env_ptr);
            return;
        }

        let pop_state = Rc::clone(&nw_state);
        let args_usize = args as usize;
        let def_usize = deferral as usize;
        let popup_hwnd_usize = popup_hwnd as usize;
        let pop_handler = make_com_handler(IID_WV2_CTRL_COMPLETED, move |hr_u, ctrl_u| {
            let hr = hr_u as i32;
            let ctrl = ctrl_u as *mut c_void;
            let args_p = args_usize as *mut c_void;
            let def_p = def_usize as *mut c_void;
            let hwnd_p = popup_hwnd_usize as HWND;

            let a_vtbl = *(args_p as *const *const usize);
            let put_nw: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
                mem::transmute(*a_vtbl.add(4));
            let put_h: unsafe extern "system" fn(*mut c_void, i32) -> i32 =
                mem::transmute(*a_vtbl.add(6));

            if hr == S_OK && !ctrl.is_null() {
                let c_vtbl = *(ctrl as *const *const usize);
                let put_vis: unsafe extern "system" fn(*mut c_void, i32) -> i32 =
                    mem::transmute(*c_vtbl.add(4));
                let put_bounds: unsafe extern "system" fn(*mut c_void, RECT) -> i32 =
                    mem::transmute(*c_vtbl.add(6));
                let get_wv: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                    mem::transmute(*c_vtbl.add(25));
                let mut r: RECT = mem::zeroed();
                GetClientRect(hwnd_p, &mut r);
                let _ = put_bounds(ctrl, r);
                let _ = put_vis(ctrl, 1);
                let mut wv_p: *mut c_void = null_mut();
                if get_wv(ctrl, &mut wv_p) == S_OK && !wv_p.is_null() {
                    let init_js_opt = {
                        let Ok(mut st) = pop_state.lock() else {
                            let _ = put_h(args_p, 1);
                            return;
                        };
                        if st.leaving || st.closed.load(Ordering::Acquire) {
                            None
                        } else {
                            com_add_ref(ctrl);
                            st.slots.push(CallWebViewSlot {
                                hwnd: hwnd_p,
                                controller: ctrl,
                                webview: wv_p,
                            });
                            diag_log(&st.data_dir, &format!("popup_ready slots={}", st.slots.len()));
                            Some(st.init_script())
                        }
                    };
                    if let Some(js) = init_js_opt {
                        wire_call_webview(&pop_state, wv_p, &js);
                        let _ = put_nw(args_p, wv_p);
                        let _ = put_h(args_p, 1);
                    } else {
                        let close_fn: unsafe extern "system" fn(*mut c_void) -> i32 =
                            mem::transmute(*c_vtbl.add(24));
                        let _ = close_fn(ctrl);
                        com_release(wv_p);
                        DestroyWindow(hwnd_p);
                        let _ = put_h(args_p, 1);
                    }
                } else {
                    DestroyWindow(hwnd_p);
                    let _ = put_h(args_p, 1);
                }
            } else {
                DestroyWindow(hwnd_p);
                let _ = put_h(args_p, 1);
            }

            let def_vtbl = *(def_p as *const *const usize);
            let complete: unsafe extern "system" fn(*mut c_void) -> i32 =
                mem::transmute(*def_vtbl.add(3));
            let _ = complete(def_p);
            com_release(def_p);
            com_release(args_p);
        });

        let env_vtbl = *(env_ptr as *const *const usize);
        let create_ctrl: unsafe extern "system" fn(*mut c_void, HWND, *mut c_void) -> i32 =
            mem::transmute(*env_vtbl.add(3));
        let _ = create_ctrl(env_ptr, popup_hwnd, pop_handler);
        com_release(pop_handler);
        com_release(env_ptr);
    });
    let add_nw: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> i32 =
        mem::transmute(*wv_vtbl.add(44));
    let mut nw_tok: i64 = 0;
    let _ = add_nw(wv, nw_handler, &mut nw_tok);
    com_release(nw_handler);

    // 4. Inject call_bridge.js on every new document in this WebView (and run now too).
    wv_add_script_on_doc_created(wv, init_script);
    wv_execute_script(wv, init_script);
}

unsafe fn handle_call_web_message(
    state: &Rc<Mutex<CallHostState>>,
    sender_wv: *mut c_void,
    raw: &str,
) {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return;
    };
    let channel = val["__chathub"].as_str().unwrap_or("");
    if state.lock().is_ok_and(|st| st.leaving) {
        if channel == "event" && val["kind"] == "diag"
            && let Some(msg @ ("hangup_clicked" | "hangup_button_missing" | "hangup_complete")) = val["msg"].as_str()
            && let Ok(mut st) = state.lock()
        {
            diag_log(&st.data_dir, msg);
            if msg == "hangup_complete" { st.pending_leave = st.pending_leave.saturating_sub(1); }
        }
        return;
    }
    if let Ok(st) = state.lock() && st.listening {
        if channel != "event" || st.closed.load(Ordering::Acquire)
            || st.slots.first().is_none_or(|s| s.webview != sender_wv) { return; }
        match val["kind"].as_str() {
            Some(kind @ ("ring" | "ring_end")) if is_meta_https_host(&wv_get_source(sender_wv)) => {
                let Some(id) = val["id"].as_str().filter(|id| id.starts_with("web-") && id.len() == 40
                    && id.bytes().skip(4).all(|b| b.is_ascii_hexdigit() || b == b'-')) else { return };
                diag_log(&st.data_dir, kind);
                st.emit(MessengerWv2Event::Ring {
                    generation: st.video_gen, id: id.into(), ended: kind == "ring_end",
                    caller: val["caller"].as_str().unwrap_or("Messenger").chars().take(120).collect(),
                    video: val["video"] == true,
                });
            }
            Some("waiting") if is_meta_https_host(&wv_get_source(sender_wv)) => diag_log(&st.data_dir, "listener_ready"),
            Some("diag") if val["msg"] == "login_redirect" => diag_log(&st.data_dir, "listener_login_redirect"),
            _ => {}
        }
        return;
    }
    if channel == "frame" {
        let kind = val["kind"].as_str().unwrap_or("");
        let b64 = val["b64"].as_str().unwrap_or("");
        let is_local = match kind {
            "local" => true,
            "remote" => false,
            _ => return,
        };
        let Some(jpeg) = decode_valid_jpeg_base64(b64) else {
            return;
        };
        if let Ok(st) = state.lock() {
            if st.closed.load(Ordering::Acquire) {
                return;
            }
            st.video_hub.push_frame(st.video_gen, is_local, jpeg);
            let n = if is_local {
                st.local_frames.fetch_add(1, Ordering::Relaxed) + 1
            } else {
                st.remote_frames.fetch_add(1, Ordering::Relaxed) + 1
            };
            if n == 1 || n % 120 == 0 {
                diag_log(&st.data_dir, &format!("video_frame kind={kind} count={n}"));
            }
        }
        return;
    }

    if channel != "event" {
        return;
    }
    let kind = val["kind"].as_str().unwrap_or("");
    if kind == "diag" {
        if let Ok(st) = state.lock() {
            let msg = val["msg"].as_str().unwrap_or("");
            diag_log(&st.data_dir, &format!("js_diag {msg}"));
        }
        return;
    }
    if kind == "share" {
        if let Ok(st) = state.lock()
            && !st.closed.load(Ordering::Acquire) && st.connected_webview == sender_wv
            && let Some(id) = val["id"].as_str()
        {
            st.emit(MessengerWv2Event::ScreenShare {
                call_id: st.call_id.clone(),
                id: id.to_owned(),
                answer: val["answer"].as_str().filter(|s| s.len() <= 65536).map(str::to_owned),
                sharing: val["sharing"].as_bool(),
                via_camera: val["via_camera"] == true,
                detail: val["detail"].as_str().unwrap_or("").chars().take(180).collect(),
            });
        }
        return;
    }
    if kind == "ready" {
        let sync_js = {
            let Ok(st) = state.lock() else { return };
            if st.closed.load(Ordering::Acquire) {
                return;
            }
            format!(
                "window.__chathubBridge && (window.__chathubBridge.setMute({}), window.__chathubBridge.setCamera({}))",
                st.muted, st.camera_enabled
            )
        };
        if !sender_wv.is_null() {
            wv_execute_script(sender_wv, &sync_js);
        }
        return;
    }

    let ev_state = val["state"].as_str().unwrap_or("");
    let detail = val["detail"].as_str().unwrap_or("").to_owned();
    if ev_state.is_empty() {
        return;
    }
    if let Ok(mut st) = state.lock() {
        if st.closed.load(Ordering::Acquire) {
            return;
        }
        if !st.connected_webview.is_null()
            && (sender_wv != st.connected_webview || matches!(ev_state, "connecting" | "ringing" | "failed"))
        {
            return;
        }
        if ev_state == "open" {
            st.connected_webview = sender_wv;
        }
        diag_log(&st.data_dir, &format!("bridge_state state={ev_state}"));
        if ev_state == "ended" {
            st.emit(MessengerWv2Event::CallEnded {
                call_id: st.call_id.clone(),
                thread_id: st.thread_id.clone(),
            });
        } else if matches!(ev_state, "connecting" | "ringing" | "open" | "failed") {
            st.emit(MessengerWv2Event::CallState {
                call_id: st.call_id.clone(),
                thread_id: st.thread_id.clone(),
                state: ev_state.to_owned(),
                detail,
            });
        }
    }
}

pub struct MessengerCallStartParams {
    pub call_id: String,
    pub thread_id: String,
    pub account_id: String,
    pub mode: String,
    pub incoming: bool,
    pub listening: bool,
    pub target_url: String,
    pub cookies: Vec<Wv2Cookie>,
}

impl MessengerCallHost {
    pub unsafe fn start(
        main_hwnd: HWND,
        wake_timer_id: usize,
        data_dir: &Path,
        video_hub: Arc<McallVideoHub>,
        events: Sender<MessengerWv2Event>,
        params: MessengerCallStartParams,
    ) -> Result<Self, String> {
        let Some(create_env) = load_create_env_fn() else {
            return Err("Không tìm thấy Microsoft Edge WebView2 Runtime trên máy.".to_owned());
        };
        if !is_meta_https_host(&params.target_url) {
            return Err("Đường dẫn cuộc gọi Messenger không hợp lệ.".to_owned());
        }

        // Per-account persistent WebView2 profile so Facebook E2EE keys & call prefs stay warm.
        let safe_acct: String = params
            .account_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .take(40)
            .collect();
        let profile_dir = data_dir.join(format!(
            "messenger-call-wv2-{}",
            if safe_acct.is_empty() { "default" } else { &safe_acct }
        ));
        if fs::create_dir_all(&profile_dir).is_err() {
            return Err("Không tạo được thư mục cuộc gọi Messenger.".to_owned());
        }

        let main_call_hwnd = create_hidden_call_hwnd();
        if main_call_hwnd.is_null() {
            return Err("Không khởi tạo được bộ xử lý cuộc gọi Messenger ẩn.".to_owned());
        }

        let video_gen = video_hub.begin_session();
        let camera_enabled = params.mode == "video";
        if params.listening {
            diag_log(data_dir, "listener_start");
        } else {
            diag_log(data_dir, &format!("call_start mode={} incoming={}", params.mode, params.incoming));
        }

        let state = Rc::new(Mutex::new(CallHostState {
            closed: AtomicBool::new(false),
            call_id: params.call_id.clone(),
            thread_id: params.thread_id.clone(),
            mode: params.mode,
            incoming: params.incoming,
            listening: params.listening,
            muted: false,
            camera_enabled,
            target_url: params.target_url,
            cookies: params.cookies,
            video_gen,
            video_hub: Arc::clone(&video_hub),
            data_dir: data_dir.to_path_buf(),
            main_hwnd: main_hwnd as isize,
            wake_timer_id,
            events,
            env: null_mut(),
            slots: Vec::new(),
            connected_webview: null_mut(),
            leaving: false,
            pending_leave: 0,
            remote_frames: AtomicU64::new(0),
            local_frames: AtomicU64::new(0),
        }));

        let env_state = Rc::clone(&state);
        let hwnd_usize = main_call_hwnd as usize;
        let env_handler = make_com_handler(IID_WV2_ENV_COMPLETED, move |hr_u, env_u| {
            let hr = hr_u as i32;
            let env = env_u as *mut c_void;
            let hwnd_c = hwnd_usize as HWND;
            if hr != S_OK || env.is_null() {
                if let Ok(st) = env_state.lock()
                    && !st.closed.load(Ordering::Acquire)
                {
                    diag_log(&st.data_dir, &format!("env_create_failed hr={hr:#x}"));
                    st.emit(MessengerWv2Event::CallState {
                        call_id: st.call_id.clone(),
                        thread_id: st.thread_id.clone(),
                        state: "failed".to_owned(),
                        detail: "Không khởi tạo được WebView2 cho cuộc gọi Messenger.".to_owned(),
                    });
                }
                if !hwnd_c.is_null() && IsWindow(hwnd_c) != 0 {
                    DestroyWindow(hwnd_c);
                }
                return;
            }
            {
                let Ok(mut st) = env_state.lock() else { return };
                if st.closed.load(Ordering::Acquire) {
                    if !hwnd_c.is_null() && IsWindow(hwnd_c) != 0 {
                        DestroyWindow(hwnd_c);
                    }
                    return;
                }
                com_add_ref(env);
                st.env = env;
            }

            let ctrl_state = Rc::clone(&env_state);
            let ctrl_handler = make_com_handler(IID_WV2_CTRL_COMPLETED, move |hr2_u, ctrl_u| {
                let hr2 = hr2_u as i32;
                let ctrl = ctrl_u as *mut c_void;
                if hr2 != S_OK || ctrl.is_null() {
                    if let Ok(st) = ctrl_state.lock()
                        && !st.closed.load(Ordering::Acquire)
                    {
                        diag_log(&st.data_dir, &format!("ctrl_create_failed hr={hr2:#x}"));
                        st.emit(MessengerWv2Event::CallState {
                            call_id: st.call_id.clone(),
                            thread_id: st.thread_id.clone(),
                            state: "failed".to_owned(),
                            detail: "Không mở được phiên gọi Messenger ẩn trong ChatHub.".to_owned(),
                        });
                    }
                    if !hwnd_c.is_null() && IsWindow(hwnd_c) != 0 {
                        DestroyWindow(hwnd_c);
                    }
                    return;
                }
                let c_vtbl = *(ctrl as *const *const usize);
                let put_vis: unsafe extern "system" fn(*mut c_void, i32) -> i32 =
                    mem::transmute(*c_vtbl.add(4));
                let put_bounds: unsafe extern "system" fn(*mut c_void, RECT) -> i32 =
                    mem::transmute(*c_vtbl.add(6));
                let get_wv: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                    mem::transmute(*c_vtbl.add(25));
                let mut r: RECT = mem::zeroed();
                GetClientRect(hwnd_c, &mut r);
                let _ = put_bounds(ctrl, r);
                let _ = put_vis(ctrl, 1);

                let mut wv_p: *mut c_void = null_mut();
                if get_wv(ctrl, &mut wv_p) != S_OK || wv_p.is_null() {
                    let close_fn: unsafe extern "system" fn(*mut c_void) -> i32 =
                        mem::transmute(*c_vtbl.add(24));
                    let _ = close_fn(ctrl);
                    DestroyWindow(hwnd_c);
                    return;
                }

                let setup = {
                    let Ok(mut st) = ctrl_state.lock() else {
                        return;
                    };
                    if st.leaving || st.closed.load(Ordering::Acquire) {
                        None
                    } else {
                        com_add_ref(ctrl);
                        st.slots.push(CallWebViewSlot {
                            hwnd: hwnd_c,
                            controller: ctrl,
                            webview: wv_p,
                        });
                        diag_log(&st.data_dir, "main_call_webview_ready");
                        Some((st.init_script(), st.cookies.clone(), st.target_url.clone()))
                    }
                };
                if let Some((js, cookies, url)) = setup {
                    wv_seed_facebook_cookies(wv_p, &cookies);
                    wire_call_webview(&ctrl_state, wv_p, &js);
                    wv_navigate(wv_p, &url);
                } else {
                    let close_fn: unsafe extern "system" fn(*mut c_void) -> i32 =
                        mem::transmute(*c_vtbl.add(24));
                    let _ = close_fn(ctrl);
                    com_release(wv_p);
                    DestroyWindow(hwnd_c);
                }
            });

            let env_vtbl = *(env as *const *const usize);
            let create_ctrl: unsafe extern "system" fn(*mut c_void, HWND, *mut c_void) -> i32 =
                mem::transmute(*env_vtbl.add(3));
            let _ = create_ctrl(env, hwnd_c, ctrl_handler);
            com_release(ctrl_handler);
        });

        let ud_wide = wide(&profile_dir.to_string_lossy());
        let prev_wv2_args = std::env::var_os("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS");
        std::env::set_var(
            "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
            "--autoplay-policy=no-user-gesture-required --disable-backgrounding-occluded-windows --disable-background-timer-throttling --disable-renderer-backgrounding --disable-notifications",
        );
        let hr = create_env(1, 0, ud_wide.as_ptr(), null_mut(), env_handler);
        match prev_wv2_args {
            Some(prev) => std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", prev),
            None => std::env::remove_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"),
        }
        com_release(env_handler);
        if hr != S_OK {
            DestroyWindow(main_call_hwnd);
            video_hub.end_session(video_gen);
            return Err(format!(
                "Không khởi chạy được WebView2 cho cuộc gọi Messenger (hr=0x{:08x}).",
                hr as u32
            ));
        }

        Ok(Self {
            call_id: params.call_id,
            thread_id: params.thread_id,
            video_gen,
            state,
        })
    }

    pub unsafe fn respond(&mut self, id: &str, video: bool, accept: bool) -> Result<(), String> {
        let expired = || "Cuộc gọi đến đã kết thúc.".to_owned();
        let view = {
            let mut st = self.state.lock().map_err(|_| expired())?;
            let view = st.slots.first().ok_or_else(expired)?.webview;
            if !st.listening || st.closed.load(Ordering::Acquire) || !is_meta_https_host(&wv_get_source(view)) {
                return Err(expired());
            }
            if accept {
                st.listening = false;
                st.incoming = true;
                st.camera_enabled = video;
                st.mode = if video { "video" } else { "audio" }.into();
                self.call_id = id.into();
                self.thread_id = id.into();
                st.call_id = self.call_id.clone();
                st.thread_id = self.thread_id.clone();
            }
            view
        };
        wv_execute_script(view, &format!("window.__chathubBridge?.respond({},{accept})", json!(id)));
        Ok(())
    }

    pub unsafe fn set_mute(&self, muted: bool) {
        let wvs: Vec<*mut c_void> = {
            let Ok(mut st) = self.state.lock() else { return };
            if st.closed.load(Ordering::Acquire) {
                return;
            }
            st.muted = muted;
            st.slots.iter().map(|s| s.webview).filter(|p| !p.is_null()).collect()
        };
        let js = format!("window.__chathubBridge && window.__chathubBridge.setMute({muted})");
        for wv in wvs {
            wv_execute_script(wv, &js);
        }
    }

    pub unsafe fn set_camera(&self, enabled: bool) {
        let wvs: Vec<*mut c_void> = {
            let Ok(mut st) = self.state.lock() else { return };
            if st.closed.load(Ordering::Acquire) {
                return;
            }
            st.camera_enabled = enabled;
            st.slots.iter().map(|s| s.webview).filter(|p| !p.is_null()).collect()
        };
        let js = format!("window.__chathubBridge && window.__chathubBridge.setCamera({enabled})");
        for wv in wvs {
            wv_execute_script(wv, &js);
        }
    }

    pub unsafe fn screen_share(&self, id: &str, offer: Option<&str>, via_camera: bool) -> Result<(), String> {
        let wv = self.state.lock().ok()
            .filter(|s| !s.leaving && !s.closed.load(Ordering::Acquire))
            .map(|s| s.connected_webview)
            .unwrap_or(null_mut());
        if wv.is_null() || !is_meta_https_host(&wv_get_source(wv)) {
            return Err("Chờ cuộc gọi Messenger kết nối trước khi chia sẻ.".into());
        }
        let js = match offer {
            Some(sdp) => format!("window.__chathubBridge?.startShare({},{},{via_camera})", json!(id), json!(sdp)),
            None => format!("window.__chathubBridge?.stopShare({})", json!(id)),
        };
        wv_execute_script(wv, &js);
        Ok(())
    }

    // ExecuteScript only queues work. Keep the controllers alive and pump UI
    // messages until the bridge has let Messenger signal the remote endpoint.
    pub unsafe fn begin_hangup(&self) {
        let views: Vec<_> = {
            let Ok(mut st) = self.state.lock() else { return };
            if st.leaving || st.closed.load(Ordering::Acquire) { return; }
            st.leaving = true;
            st.pending_leave = st.slots.len();
            st.video_hub.end_session(st.video_gen);
            st.slots.iter().rev().map(|s| s.webview).collect()
        };
        for view in views {
            wv_execute_script(view, "window.__chathubBridge?.hangup()");
        }
    }

    pub fn hangup_complete(&self) -> bool {
        self.state.lock().is_ok_and(|s| s.leaving && s.pending_leave == 0)
    }

    pub unsafe fn close(&mut self) {
        let (slots, env_ptr, video_hub, video_gen, data_dir) = {
            let Ok(mut st) = self.state.lock() else {
                return;
            };
            if st.closed.swap(true, Ordering::AcqRel) {
                return;
            }
            let slots = mem::take(&mut st.slots);
            let env = st.env;
            st.env = null_mut();
            (
                slots,
                env,
                Arc::clone(&st.video_hub),
                st.video_gen,
                st.data_dir.clone(),
            )
        };
        diag_log(&data_dir, &format!("call_close slots={}", slots.len()));
        video_hub.end_session(video_gen);
        for mut slot in slots {
            close_controller_and_wv(&mut slot.controller, &mut slot.webview);
            if !slot.hwnd.is_null() && IsWindow(slot.hwnd) != 0 {
                DestroyWindow(slot.hwnd);
            }
        }
        if !env_ptr.is_null() {
            com_release(env_ptr);
        }
    }
}

impl Drop for MessengerCallHost {
    fn drop(&mut self) {
        unsafe {
            self.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_streams_wait_for_frames_and_expire_across_camera_off_or_redial() {
        let hub = McallVideoHub::new();
        let first = hub.begin_session();
        assert_eq!(hub.live_streams(Instant::now()), (false, false));
        hub.push_frame(first, true, vec![1]);
        assert_eq!(hub.live_streams(Instant::now()), (true, false));
        hub.push_frame(first, false, vec![2]);
        assert_eq!(hub.live_streams(Instant::now()), (true, true));
        assert_eq!(hub.live_streams(Instant::now() + Duration::from_secs(3)), (false, false));
        let second = hub.begin_session();
        hub.push_frame(first, true, vec![1]);
        hub.end_session(first);
        hub.push_frame(second, false, vec![2]);
        assert_eq!(hub.live_streams(Instant::now()), (false, true));
        hub.end_session(second);
        assert_eq!(hub.live_streams(Instant::now()), (false, false));
    }

    #[test]
    fn meta_https_host_validation() {
        assert!(is_meta_https_host("https://www.facebook.com/messages/t/123/"));
        assert!(is_meta_https_host("https://www.messenger.com/t/123"));
        assert!(is_meta_https_host("https://m.facebook.com/"));
        assert!(!is_meta_https_host("http://www.facebook.com/"));
        assert!(!is_meta_https_host("https://facebook.com.evil.example/"));
        assert!(!is_meta_https_host("https://www.facebook.com:8443/"));
        assert!(!is_meta_https_host("https://user@www.facebook.com/"));
    }

    #[test]
    fn login_ready_url_blocks_auth_and_checkpoint_paths() {
        assert!(is_facebook_login_ready_url("https://www.facebook.com/messages/"));
        assert!(is_facebook_login_ready_url("https://www.facebook.com/"));
        assert!(!is_facebook_login_ready_url("https://www.facebook.com/login/"));
        assert!(!is_facebook_login_ready_url("https://www.facebook.com/login.php?next=1"));
        assert!(!is_facebook_login_ready_url("https://www.facebook.com/checkpoint/123"));
        assert!(!is_facebook_login_ready_url("https://www.facebook.com/two_step_verification/"));
        assert!(!is_facebook_login_ready_url("https://www.facebook.com/privacy/consent/"));
    }

    #[test]
    fn cookie_filter_enforces_domain_expiry_and_required_fields() {
        let now = 1_700_000_000.0;
        let raw = vec![
            Wv2Cookie {
                name: "c_user".into(),
                value: "100012345".into(),
                domain: ".facebook.com".into(),
                expires: -1.0,
            },
            Wv2Cookie {
                name: "xs".into(),
                value: "token_xs".into(),
                domain: ".facebook.com".into(),
                expires: now + 3600.0,
            },
            Wv2Cookie {
                name: "datr".into(),
                value: "token_datr".into(),
                domain: "facebook.com".into(),
                expires: now + 3600.0,
            },
            Wv2Cookie {
                name: "xs".into(),
                value: "attacker".into(),
                domain: "attacker.example".into(),
                expires: now + 3600.0,
            },
            Wv2Cookie {
                name: "other".into(),
                value: "ignored".into(),
                domain: ".facebook.com".into(),
                expires: -1.0,
            },
        ];
        let got = filter_facebook_session_cookies(&raw, now).expect("valid facebook cookies");
        assert_eq!(got.len(), 3);
        assert_eq!(got.iter().find(|c| c.name == "xs").unwrap().value, "token_xs");

        // Expired xs fails
        let mut expired = raw.clone();
        expired[1].expires = now - 60.0;
        assert!(filter_facebook_session_cookies(&expired, now).is_none());

        // Non-numeric c_user fails
        let mut bad_user = raw.clone();
        bad_user[0].value = "not_num".into();
        assert!(filter_facebook_session_cookies(&bad_user, now).is_none());
    }

    #[test]
    fn base64_jpeg_validator_accepts_soi_eoi_and_rejects_garbage() {
        // Minimal valid SOI+EOI bytes: FF D8 FF E0 00 02 FF D9 -> /9j/4AAC/9k=
        let valid = decode_valid_jpeg_base64("/9j/4AAC/9k=").expect("valid jpeg");
        assert_eq!(valid, vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x02, 0xFF, 0xD9]);
        assert!(decode_valid_jpeg_base64("not-a-jpeg!!!").is_none());
        assert!(decode_valid_jpeg_base64("SGVsbG8=").is_none()); // "Hello"
    }
}
