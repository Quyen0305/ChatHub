#![allow(unsafe_op_in_unsafe_fn)]
use chat_hub::{model::{Message, Model}, secure};
use serde_json::{Value, json};
use std::{collections::HashMap, ffi::c_void, io::{BufRead, BufReader, Read, Write}, mem, net::TcpListener, os::windows::{io::AsRawHandle, process::CommandExt}, path::PathBuf, process::{Child, Command, Stdio}, ptr::{null, null_mut}, sync::{Arc, Mutex, mpsc::{self, Receiver, Sender, SyncSender}}, thread};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, Security::{*, Authorization::*}, System::{JobObjects::*, LibraryLoader::*, Memory::*, Threading::*}, UI::{Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*}};

const EMBEDDED_UI_HTML: &str = include_str!("ui.html");

const TIMER: usize = 1;
const CONNECT_ZALO: usize = 101;
const CONNECT_META: usize = 102;
const SEND: usize = 103;
const THREADS: usize = 104;
const CHAT_VIEW: usize = 105;
const COMPOSE_EDIT: usize = 106;
const SEARCH_EDIT: usize = 112;
const FILTER_ALL: usize = 113;
const FILTER_META: usize = 114;
const FILTER_ZALO: usize = 115;
const AUTH_SUBMIT: usize = 201;
const AUTH_CANCEL: usize = 202;
const CREATE_NO_WINDOW_FLAG: u32 = 0x08000000;

const fn rgb(r: u8, g: u8, b: u8) -> u32 { (r as u32) | ((g as u32) << 8) | ((b as u32) << 16) }
const fn argb(a: u8, r: u8, g: u8, b: u8) -> u32 { ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32) }
const fn c2a(c: u32, a: u8) -> u32 { argb(a, (c & 0xff) as u8, ((c >> 8) & 0xff) as u8, ((c >> 16) & 0xff) as u8) }

const WHITE: u32 = rgb(255, 255, 255);
const CHAT_BG: u32 = rgb(238, 242, 246);
const SUBTLE_BG: u32 = rgb(248, 250, 252);
const INPUT_BG: u32 = rgb(241, 245, 249);
const SELECTED_BG: u32 = rgb(232, 243, 255);
const SELECTED_BORDER: u32 = rgb(147, 197, 253);

const INK: u32 = rgb(15, 23, 42);
const INK_SECOND: u32 = rgb(51, 65, 85);
const MUTED: u32 = rgb(100, 116, 139);
const MUTED_LIGHT: u32 = rgb(148, 163, 184);

const BORDER: u32 = rgb(226, 232, 240);
const BORDER_STRONG: u32 = rgb(203, 213, 225);

const BRAND: u32 = rgb(37, 99, 235);
const BRAND_DARK: u32 = rgb(29, 78, 216);
const BRAND_TINT: u32 = rgb(239, 246, 255);
const BRAND_BORDER: u32 = rgb(191, 219, 254);

const META_BLUE: u32 = rgb(0, 120, 255);
const ZALO_BLUE: u32 = rgb(0, 104, 255);
const BUBBLE_OUT_META: u32 = rgb(15, 98, 254);
const BUBBLE_OUT_ZALO: u32 = rgb(0, 104, 255);
const BUBBLE_OUT_MUTED: u32 = rgb(219, 234, 254);

const ONLINE_GREEN: u32 = rgb(16, 185, 129);
const ONLINE_TEXT: u32 = rgb(5, 150, 105);
const ONLINE_BG: u32 = rgb(236, 253, 245);
const ONLINE_BORDER: u32 = rgb(167, 243, 208);

const WARN_AMBER: u32 = rgb(245, 158, 11);
const WARN_TEXT: u32 = rgb(180, 83, 9);
const WARN_BG: u32 = rgb(255, 251, 235);
const WARN_BORDER: u32 = rgb(253, 230, 138);

const ERR_RED: u32 = rgb(239, 68, 68);

const AVATAR_PALETTE: [u32; 7] = [
    rgb(37, 99, 235),
    rgb(124, 58, 237),
    rgb(5, 150, 105),
    rgb(217, 119, 6),
    rgb(225, 29, 72),
    rgb(8, 145, 178),
    rgb(79, 70, 229),
];

fn avatar_color(name: &str) -> u32 {
    let hash = name.bytes().fold(5381usize, |acc, b| acc.wrapping_mul(33).wrapping_add(b as usize));
    AVATAR_PALETTE[hash % AVATAR_PALETTE.len()]
}

fn initials(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().filter(|w| !w.is_empty()).collect();
    if let Some(last) = words.last() {
        last.chars().next().unwrap_or('?').to_uppercase().to_string()
    } else {
        name.chars().find(|c| !c.is_whitespace()).unwrap_or('?').to_uppercase().to_string()
    }
}

#[repr(C)]
struct SystemTime { year: u16, month: u16, day_of_week: u16, day: u16, hour: u16, minute: u16, second: u16, milliseconds: u16 }
#[link(name="kernel32")]
unsafe extern "system" {
    fn FileTimeToLocalFileTime(ft: *const u64, local: *mut u64) -> i32;
    fn FileTimeToSystemTime(ft: *const u64, st: *mut SystemTime) -> i32;
}
#[link(name="ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *const c_void, coinit: u32) -> i32;
}

unsafe fn format_time(ts_ms: i64) -> String {
    if ts_ms <= 100_000_000_000 { return String::new(); }
    let ft: u64 = (ts_ms as u64).saturating_mul(10_000).saturating_add(116_444_736_000_000_000);
    let mut local_ft: u64 = 0;
    let mut st: SystemTime = mem::zeroed();
    if FileTimeToLocalFileTime(&ft, &mut local_ft) != 0 && FileTimeToSystemTime(&local_ft, &mut st) != 0 {
        format!("{:02}:{:02}", st.hour, st.minute)
    } else {
        String::new()
    }
}

#[repr(C)]
struct GdiStartup { version: u32, callback: *const c_void, suppress_thread: i32, suppress_codecs: i32 }
#[link(name="gdiplus")]
unsafe extern "system" {
    fn GdiplusStartup(token: *mut usize, input: *const GdiStartup, output: *mut c_void) -> i32;
    fn GdiplusShutdown(token: usize);
    fn GdipCreateBitmapFromFile(path: *const u16, bitmap: *mut *mut c_void) -> i32;
    fn GdipCreateHBITMAPFromBitmap(bitmap: *mut c_void, handle: *mut HBITMAP, background: u32) -> i32;
    fn GdipDisposeImage(image: *mut c_void) -> i32;
    fn GdipCreateFromHDC(hdc: HDC, graphics: *mut *mut c_void) -> i32;
    fn GdipDeleteGraphics(graphics: *mut c_void) -> i32;
    fn GdipSetSmoothingMode(graphics: *mut c_void, mode: i32) -> i32;
    fn GdipCreateSolidFill(color: u32, brush: *mut *mut c_void) -> i32;
    fn GdipDeleteBrush(brush: *mut c_void) -> i32;
    fn GdipCreatePen1(color: u32, width: f32, unit: i32, pen: *mut *mut c_void) -> i32;
    fn GdipDeletePen(pen: *mut c_void) -> i32;
    fn GdipCreatePath(brush_mode: i32, path: *mut *mut c_void) -> i32;
    fn GdipDeletePath(path: *mut c_void) -> i32;
    fn GdipAddPathArc(path: *mut c_void, x: f32, y: f32, width: f32, height: f32, start_angle: f32, sweep_angle: f32) -> i32;
    fn GdipAddPathLine(path: *mut c_void, x1: f32, y1: f32, x2: f32, y2: f32) -> i32;
    fn GdipClosePathFigure(path: *mut c_void) -> i32;
    fn GdipFillPath(graphics: *mut c_void, brush: *mut c_void, path: *mut c_void) -> i32;
    fn GdipDrawPath(graphics: *mut c_void, pen: *mut c_void, path: *mut c_void) -> i32;
    fn GdipFillEllipse(graphics: *mut c_void, brush: *mut c_void, x: f32, y: f32, width: f32, height: f32) -> i32;
    fn GdipDrawEllipse(graphics: *mut c_void, pen: *mut c_void, x: f32, y: f32, width: f32, height: f32) -> i32;
    fn GdipDrawLine(graphics: *mut c_void, pen: *mut c_void, x1: f32, y1: f32, x2: f32, y2: f32) -> i32;
}
#[link(name="dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(hwnd: HWND, attribute: u32, value: *const c_void, size: u32) -> i32;
}
#[link(name="user32")]
unsafe extern "system" {
    fn OpenClipboard(hwnd: HWND) -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(format: u32, mem: HANDLE) -> HANDLE;
    fn CloseClipboard() -> i32;
}

// ================= WEBVIEW2 EMBEDDED COM HOST =================
#[repr(C)]
struct ComHandlerVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const u32, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    invoke: unsafe extern "system" fn(*mut c_void, i32, *mut c_void) -> i32,
}

#[repr(C)]
struct WebViewHost {
    vtbl: *const ComHandlerVtbl,
    stage: u8, // 0 = waiting env, 1 = waiting controller, 2 = active
    hwnd: HWND,
    controller: *mut c_void,
    webview: *mut c_void,
    url: Vec<u16>,
    fallback_controls: Vec<HWND>,
}

static WV_VTBL: ComHandlerVtbl = ComHandlerVtbl {
    query_interface: wv_query_interface,
    add_ref: wv_add_ref,
    release: wv_release,
    invoke: wv_invoke,
};

unsafe extern "system" fn wv_query_interface(this: *mut c_void, riid: *const u32, ppv: *mut *mut c_void) -> i32 {
    if ppv.is_null() { return -2147467261i32; } // E_POINTER
    if !riid.is_null() {
        let d1 = *riid;
        // IUnknown, IAgileObject, ICoreWebView2EnvironmentCompletedHandler, ICoreWebView2ControllerCompletedHandler
        if matches!(d1, 0x00000000 | 0x94EA2B94 | 0x4E8A3389 | 0x6C4819F3) {
            *ppv = this;
            return 0;
        }
    }
    *ppv = null_mut();
    -2147467262i32 // E_NOINTERFACE
}
unsafe extern "system" fn wv_add_ref(_this: *mut c_void) -> u32 { 2 }
unsafe extern "system" fn wv_release(_this: *mut c_void) -> u32 { 1 }

unsafe extern "system" fn wv_invoke(this: *mut c_void, hr: i32, ptr: *mut c_void) -> i32 {
    let host = &mut *(this as *mut WebViewHost);
    if hr != 0 || ptr.is_null() { return 0; }
    if host.stage == 0 {
        host.stage = 1;
        let vtbl = *(ptr as *const *const usize);
        let create_ctrl: unsafe extern "system" fn(*mut c_void, HWND, *mut c_void) -> i32 = mem::transmute(*vtbl.add(3));
        create_ctrl(ptr, host.hwnd, this);
    } else if host.stage == 1 {
        host.stage = 2;
        let vtbl = *(ptr as *const *const usize);
        let add_ref: unsafe extern "system" fn(*mut c_void) -> u32 = mem::transmute(*vtbl.add(1));
        let put_vis: unsafe extern "system" fn(*mut c_void, i32) -> i32 = mem::transmute(*vtbl.add(4));
        let put_bounds: unsafe extern "system" fn(*mut c_void, RECT) -> i32 = mem::transmute(*vtbl.add(6));
        let get_wv: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = mem::transmute(*vtbl.add(25));
        add_ref(ptr);
        host.controller = ptr;
        for ctrl in &host.fallback_controls { ShowWindow(*ctrl, SW_HIDE); }
        let mut r: RECT = mem::zeroed();
        GetClientRect(host.hwnd, &mut r);
        put_bounds(ptr, r);
        put_vis(ptr, 1);
        let mut wv: *mut c_void = null_mut();
        if get_wv(ptr, &mut wv) == 0 && !wv.is_null() {
            host.webview = wv;
            let wv_vtbl = *(wv as *const *const usize);
            let navigate: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 = mem::transmute(*wv_vtbl.add(5));
            navigate(wv, host.url.as_ptr());
        }
    }
    0
}

unsafe fn find_webview2_dll() -> Option<PathBuf> {
    let roots = [
        r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application",
        r"C:\Program Files\Microsoft\EdgeWebView\Application",
    ];
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else { continue };
        let mut candidates: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path().join(r"EBWebView\x64\EmbeddedBrowserWebView.dll")))
            .filter(|p| p.exists())
            .collect();
        candidates.sort();
        if let Some(best) = candidates.pop() { return Some(best); }
    }
    None
}

unsafe fn init_webview2(hwnd: HWND, user_data: &PathBuf, url: &str, fallback_controls: Vec<HWND>) -> *mut WebViewHost {
    let Some(dll_path) = find_webview2_dll() else { return null_mut() };
    let _ = CoInitializeEx(null(), 2); // COINIT_APARTMENTTHREADED
    let hmod = LoadLibraryW(wide(&dll_path.to_string_lossy()).as_ptr());
    if hmod.is_null() { return null_mut(); }
    let Some(proc) = GetProcAddress(hmod, b"CreateWebViewEnvironmentWithOptionsInternal\0".as_ptr()) else { return null_mut() };
    type CreateEnvFn = unsafe extern "system" fn(u8, i32, *const u16, *mut c_void, *mut c_void) -> i32;
    let create_env: CreateEnvFn = mem::transmute(proc);

    let host = Box::into_raw(Box::new(WebViewHost {
        vtbl: &WV_VTBL,
        stage: 0,
        hwnd,
        controller: null_mut(),
        webview: null_mut(),
        url: wide(url),
        fallback_controls,
    }));
    let ud_wide = wide(&user_data.to_string_lossy());
    if create_env(1, 0, ud_wide.as_ptr(), null_mut(), host as *mut c_void) != 0 {
        drop(Box::from_raw(host));
        return null_mut();
    }
    host
}

unsafe fn resize_webview2(host: *mut WebViewHost, hwnd: HWND) {
    if host.is_null() { return; }
    let h = &*host;
    if h.stage == 2 && !h.controller.is_null() {
        let mut r: RECT = mem::zeroed();
        GetClientRect(hwnd, &mut r);
        let vtbl = *(h.controller as *const *const usize);
        let put_bounds: unsafe extern "system" fn(*mut c_void, RECT) -> i32 = mem::transmute(*vtbl.add(6));
        put_bounds(h.controller, r);
    }
}

unsafe fn close_webview2(host: *mut WebViewHost) {
    if host.is_null() { return; }
    let h = Box::from_raw(host);
    if !h.controller.is_null() {
        let vtbl = *(h.controller as *const *const usize);
        let close_fn: unsafe extern "system" fn(*mut c_void) -> i32 = mem::transmute(*vtbl.add(24));
        let release_fn: unsafe extern "system" fn(*mut c_void) -> u32 = mem::transmute(*vtbl.add(2));
        close_fn(h.controller);
        release_fn(h.controller);
    }
}

// ================= LOOPBACK HTTP SERVER FOR HTML/CSS UI =================
fn start_ui_server(root: PathBuf, data_dir: PathBuf, token: String, shared_state: Arc<Mutex<Value>>, tx: Sender<Value>, hwnd_val: isize) -> Option<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").ok()?;
    let port = listener.local_addr().ok()?.port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
            let mut reader = BufReader::new(&stream);
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).is_err() || req_line.is_empty() { continue; }
            let parts: Vec<&str> = req_line.split_whitespace().collect();
            if parts.len() < 2 { continue; }
            let (method, target) = (parts[0], parts[1]);

            let mut content_len = 0usize;
            let mut header_token = String::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() { break; }
                let lower = line.to_ascii_lowercase();
                if let Some(rest) = lower.strip_prefix("content-length:") {
                    content_len = rest.trim().parse().unwrap_or(0);
                } else if lower.starts_with("x-chathub-token:") {
                    header_token = line["x-chathub-token:".len()..].trim().to_string();
                }
            }

            let query_token_ok = target.contains(&format!("token={token}"));
            let auth_ok = query_token_ok || header_token == token;
            if !auth_ok {
                let mut w = &stream;
                let _ = w.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                continue;
            }

            let path = target.split('?').next().unwrap_or("/");
            if method == "GET" && path == "/" {
                let html = std::fs::read_to_string(root.join("src/ui.html")).unwrap_or_else(|_| EMBEDDED_UI_HTML.to_string());
                let bytes = html.as_bytes();
                let header = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len());
                let mut w = &stream;
                let _ = w.write_all(header.as_bytes());
                let _ = w.write_all(bytes);
            } else if method == "GET" && path == "/api/state" {
                let body = shared_state.lock().map(|s| s.to_string()).unwrap_or_else(|_| "{}".into());
                let bytes = body.as_bytes();
                let header = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len());
                let mut w = &stream;
                let _ = w.write_all(header.as_bytes());
                let _ = w.write_all(bytes);
            } else if method == "GET" && path == "/api/qr" {
                let qr_path = data_dir.join("zalo-qr.png");
                if let Ok(bytes) = std::fs::read(qr_path) {
                    let header = format!("HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len());
                    let mut w = &stream;
                    let _ = w.write_all(header.as_bytes());
                    let _ = w.write_all(&bytes);
                } else {
                    let mut w = &stream;
                    let _ = w.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
            } else if method == "POST" && path == "/api/action" {
                let mut body = vec![0u8; content_len.min(65536)];
                if reader.read_exact(&mut body).is_ok() {
                    if let Ok(val) = serde_json::from_slice::<Value>(&body) {
                        let _ = tx.send(json!({"event": "_ui_action", "payload": val}));
                        unsafe { PostMessageW(hwnd_val as HWND, WM_TIMER, TIMER, 0); }
                    }
                }
                let mut w = &stream;
                let _ = w.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}");
            } else {
                let mut w = &stream;
                let _ = w.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        }
    });
    Some(port)
}

// ================= GDI+ FALLBACK HELPERS =================
unsafe fn create_rounded_path(x: f32, y: f32, w: f32, h: f32, tl: f32, tr: f32, br: f32, bl: f32) -> *mut c_void {
    let mut path = null_mut();
    if GdipCreatePath(0, &mut path) != 0 || path.is_null() { return null_mut(); }
    let max_r = (w.min(h) * 0.5).max(0.0);
    let (tl, tr, br, bl) = (tl.min(max_r), tr.min(max_r), br.min(max_r), bl.min(max_r));
    if tl > 0.5 { GdipAddPathArc(path, x, y, tl * 2.0, tl * 2.0, 180.0, 90.0); }
    else { GdipAddPathLine(path, x, y, x, y); }
    if tr > 0.5 { GdipAddPathArc(path, x + w - tr * 2.0, y, tr * 2.0, tr * 2.0, 270.0, 90.0); }
    else { GdipAddPathLine(path, x + w, y, x + w, y); }
    if br > 0.5 { GdipAddPathArc(path, x + w - br * 2.0, y + h - br * 2.0, br * 2.0, br * 2.0, 0.0, 90.0); }
    else { GdipAddPathLine(path, x + w, y + h, x + w, y + h); }
    if bl > 0.5 { GdipAddPathArc(path, x, y + h - bl * 2.0, bl * 2.0, bl * 2.0, 90.0, 90.0); }
    else { GdipAddPathLine(path, x, y + h, x, y + h); }
    GdipClosePathFigure(path);
    path
}

unsafe fn aa_box_corners(dc: HDC, r: RECT, fill: Option<u32>, border: Option<(u32, f32)>, tl: f32, tr: f32, br: f32, bl: f32) {
    let w = (r.right - r.left) as f32;
    let h = (r.bottom - r.top) as f32;
    if w <= 0.0 || h <= 0.0 { return; }
    let mut g = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() { return; }
    GdipSetSmoothingMode(g, 4);
    let path = create_rounded_path(r.left as f32 + 0.5, r.top as f32 + 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0), tl, tr, br, bl);
    if !path.is_null() {
        if let Some(color) = fill {
            let mut brush = null_mut();
            if GdipCreateSolidFill(c2a(color, 255), &mut brush) == 0 && !brush.is_null() {
                GdipFillPath(g, brush, path);
                GdipDeleteBrush(brush);
            }
        }
        if let Some((color, width)) = border {
            let mut pen = null_mut();
            if GdipCreatePen1(c2a(color, 255), width, 2, &mut pen) == 0 && !pen.is_null() {
                GdipDrawPath(g, pen, path);
                GdipDeletePen(pen);
            }
        }
        GdipDeletePath(path);
    }
    GdipDeleteGraphics(g);
}

unsafe fn aa_round(dc: HDC, r: RECT, fill: Option<u32>, border: Option<(u32, f32)>, radius: i32) {
    let rad = radius as f32;
    aa_box_corners(dc, r, fill, border, rad, rad, rad, rad);
}

unsafe fn aa_circle(dc: HDC, r: RECT, fill: u32, border: Option<(u32, f32)>) {
    let w = (r.right - r.left) as f32;
    let h = (r.bottom - r.top) as f32;
    if w <= 0.0 || h <= 0.0 { return; }
    let mut g = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() { return; }
    GdipSetSmoothingMode(g, 4);
    let mut brush = null_mut();
    if GdipCreateSolidFill(c2a(fill, 255), &mut brush) == 0 && !brush.is_null() {
        GdipFillEllipse(g, brush, r.left as f32 + 0.5, r.top as f32 + 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0));
        GdipDeleteBrush(brush);
    }
    if let Some((bcol, bw)) = border {
        let mut pen = null_mut();
        if GdipCreatePen1(c2a(bcol, 255), bw, 2, &mut pen) == 0 && !pen.is_null() {
            GdipDrawEllipse(g, pen, r.left as f32 + 0.5, r.top as f32 + 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0));
            GdipDeletePen(pen);
        }
    }
    GdipDeleteGraphics(g);
}

unsafe fn draw_search_icon(dc: HDC, cx: i32, cy: i32, color: u32) {
    let mut g = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() { return; }
    GdipSetSmoothingMode(g, 4);
    let mut pen = null_mut();
    if GdipCreatePen1(c2a(color, 255), scale(2).max(1) as f32, 2, &mut pen) == 0 && !pen.is_null() {
        let r = scale(5) as f32;
        GdipDrawEllipse(g, pen, cx as f32 - r, cy as f32 - r, r * 2.0, r * 2.0);
        let d = r * 0.72;
        let l = scale(4) as f32;
        GdipDrawLine(g, pen, cx as f32 + d, cy as f32 + d, cx as f32 + d + l, cy as f32 + d + l);
        GdipDeletePen(pen);
    }
    GdipDeleteGraphics(g);
}

unsafe fn fill_rect_color(dc: HDC, r: RECT, color: u32) {
    SetDCBrushColor(dc, color);
    FillRect(dc, &r, GetStockObject(DC_BRUSH) as HBRUSH);
}

unsafe fn draw_label(dc: HDC, value: &str, mut r: RECT, color: u32, flags: u32) {
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, color);
    DrawTextW(dc, wide(value).as_ptr(), -1, &mut r, flags | DT_NOPREFIX);
}

unsafe fn draw_avatar_with_badge(dc: HDC, r: RECT, name: &str, platform: &str, fonts: &UiFonts) {
    let col = avatar_color(name);
    aa_circle(dc, r, col, None);
    let old = SelectObject(dc, fonts.bold as HGDIOBJ);
    draw_label(dc, &initials(name), r, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    if !platform.is_empty() {
        let bsize = scale(15);
        let badge = RECT { left: r.right - bsize + scale(1), top: r.bottom - bsize + scale(1), right: r.right + scale(1), bottom: r.bottom + scale(1) };
        let is_zalo = platform.eq_ignore_ascii_case("zalo") || platform.starts_with("Zalo");
        aa_circle(dc, badge, if is_zalo { ZALO_BLUE } else { META_BLUE }, Some((WHITE, scale(2).max(1) as f32)));
        SelectObject(dc, fonts.tiny as HGDIOBJ);
        draw_label(dc, if is_zalo { "Z" } else { "M" }, badge, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }
    SelectObject(dc, old);
}

unsafe fn dpi() -> i32 {
    let dc = GetDC(null_mut());
    let value = GetDeviceCaps(dc, LOGPIXELSX as i32).max(96);
    ReleaseDC(null_mut(), dc);
    value
}
unsafe fn scale(value: i32) -> i32 { value * dpi() / 96 }
unsafe fn ui_font(size: i32, weight: i32) -> HFONT {
    CreateFontW(-scale(size), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, CLEARTYPE_QUALITY as u32, 0, wide("Segoe UI").as_ptr())
}

#[derive(Clone, Copy)]
struct UiFonts {
    hero: HFONT,
    title: HFONT,
    section: HFONT,
    bold: HFONT,
    body: HFONT,
    small: HFONT,
    small_bold: HFONT,
    tiny: HFONT,
}

struct ChatViewState {
    fonts: UiFonts,
    has_thread: bool,
    platform: String,
    title: String,
    account: String,
    online: bool,
    meta_state: u8,
    zalo_state: u8,
    banner_status: String,
    search_empty: bool,
    total_threads: usize,
    messages: Vec<Message>,
    scroll_y: i32,
    content_height: i32,
    selected_msg: Option<usize>,
    copied_msg: Option<usize>,
    bubble_rects: Vec<(usize, RECT)>,
}

unsafe fn get_chat_state(hwnd_main_or_chat: HWND) -> Option<&'static mut ChatViewState> {
    let chat_hwnd = if GetDlgCtrlID(hwnd_main_or_chat) == CHAT_VIEW as i32 {
        hwnd_main_or_chat
    } else {
        GetDlgItem(hwnd_main_or_chat, CHAT_VIEW as i32)
    };
    if chat_hwnd.is_null() { return None; }
    let ptr = GetWindowLongPtrW(chat_hwnd, GWLP_USERDATA) as *mut ChatViewState;
    if ptr.is_null() { None } else { Some(&mut *ptr) }
}

unsafe fn copy_to_clipboard(hwnd: HWND, text_str: &str) -> bool {
    if OpenClipboard(hwnd) == 0 { return false; }
    EmptyClipboard();
    let utf16 = wide(text_str);
    let bytes = utf16.len() * 2;
    let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
    let mut ok = false;
    if !hmem.is_null() {
        let dst = GlobalLock(hmem);
        if !dst.is_null() {
            std::ptr::copy_nonoverlapping(utf16.as_ptr() as *const u8, dst as *mut u8, bytes);
            GlobalUnlock(hmem);
            if !SetClipboardData(13, hmem).is_null() { ok = true; }
        }
        if !ok { GlobalFree(hmem); }
    }
    CloseClipboard();
    ok
}

unsafe fn paint_main_window(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = mem::zeroed();
    let screen_dc = BeginPaint(hwnd, &mut ps);
    let mut r: RECT = mem::zeroed();
    GetClientRect(hwnd, &mut r);
    let (width, height) = (r.right.max(1), r.bottom.max(1));

    let dc = CreateCompatibleDC(screen_dc);
    let bmp = CreateCompatibleBitmap(screen_dc, width, height);
    let old_bmp = SelectObject(dc, bmp as HGDIOBJ);

    let side = scale(348);
    fill_rect_color(dc, RECT { left: 0, top: 0, right: side, bottom: height }, WHITE);
    fill_rect_color(dc, RECT { left: side, top: 0, right: side + scale(1).max(1), bottom: height }, BORDER);
    fill_rect_color(dc, RECT { left: side + scale(1).max(1), top: 0, right: width, bottom: height }, WHITE);

    if let Some(st) = get_chat_state(hwnd) {
        let fonts = st.fonts;
        let old_font = SelectObject(dc, fonts.body as HGDIOBJ);

        let logo_r = RECT { left: scale(18), top: scale(16), right: scale(56), bottom: scale(54) };
        aa_round(dc, logo_r, Some(BRAND), None, scale(12));
        SelectObject(dc, fonts.section as HGDIOBJ);
        draw_label(dc, "CH", logo_r, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

        SelectObject(dc, fonts.title as HGDIOBJ);
        draw_label(dc, "ChatHub", RECT { left: scale(66), top: scale(14), right: side - scale(108), bottom: scale(36) }, INK, DT_SINGLELINE);
        SelectObject(dc, fonts.small as HGDIOBJ);
        draw_label(dc, "Messenger & Zalo cá nhân", RECT { left: scale(66), top: scale(36), right: side - scale(96), bottom: scale(54) }, MUTED, DT_SINGLELINE);

        let active_count = (st.meta_state == 2) as u8 + (st.zalo_state == 2) as u8;
        let badge_r = RECT { left: side - scale(98), top: scale(22), right: side - scale(18), bottom: scale(46) };
        let (b_bg, b_bd, b_fg, b_txt) = if active_count > 0 {
            (ONLINE_BG, ONLINE_BORDER, ONLINE_TEXT, format!("● {active_count}/2 kênh"))
        } else {
            (INPUT_BG, BORDER, MUTED, "0/2 kênh".to_string())
        };
        aa_round(dc, badge_r, Some(b_bg), Some((b_bd, 1.0)), scale(12));
        SelectObject(dc, fonts.tiny as HGDIOBJ);
        draw_label(dc, &b_txt, badge_r, b_fg, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

        let search_r = RECT { left: scale(18), top: scale(134), right: side - scale(18), bottom: scale(172) };
        aa_round(dc, search_r, Some(INPUT_BG), Some((BORDER, 1.0)), scale(10));
        draw_search_icon(dc, scale(34), scale(153), MUTED);

        let track_r = RECT { left: scale(18), top: scale(180), right: side - scale(18), bottom: scale(216) };
        aa_round(dc, track_r, Some(INPUT_BG), Some((BORDER, 1.0)), scale(10));

        if st.search_empty {
            let card_r = RECT { left: scale(22), top: scale(242), right: side - scale(22), bottom: scale(430).min(height - scale(56)) };
            if card_r.bottom > card_r.top + scale(100) {
                aa_round(dc, card_r, Some(SUBTLE_BG), Some((BORDER, 1.0)), scale(14));
                let icon_r = RECT { left: (side - scale(48)) / 2, top: card_r.top + scale(24), right: (side + scale(48)) / 2, bottom: card_r.top + scale(72) };
                aa_circle(dc, icon_r, BRAND_TINT, Some((BRAND_BORDER, 1.0)));
                SelectObject(dc, fonts.section as HGDIOBJ);
                draw_label(dc, "💬", icon_r, BRAND, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

                SelectObject(dc, fonts.bold as HGDIOBJ);
                let empty_title = if st.total_threads == 0 { "Chưa có cuộc trò chuyện" } else { "Không tìm thấy hội thoại" };
                draw_label(dc, empty_title, RECT { left: card_r.left + scale(14), top: card_r.top + scale(84), right: card_r.right - scale(14), bottom: card_r.top + scale(108) }, INK, DT_CENTER | DT_SINGLELINE);

                SelectObject(dc, fonts.small as HGDIOBJ);
                let empty_sub = if st.total_threads == 0 {
                    "Bấm vào thẻ Messenger hoặc Zalo ở trên để đăng nhập và đồng bộ tin nhắn."
                } else {
                    "Thử từ khóa khác hoặc chuyển bộ lọc sang tab Tất cả."
                };
                draw_label(dc, empty_sub, RECT { left: card_r.left + scale(18), top: card_r.top + scale(112), right: card_r.right - scale(18), bottom: card_r.bottom - scale(16) }, MUTED, DT_CENTER | DT_WORDBREAK);
            }
        }

        let foot_top = height - scale(38);
        fill_rect_color(dc, RECT { left: 0, top: foot_top, right: side, bottom: foot_top + scale(1).max(1) }, BORDER);
        fill_rect_color(dc, RECT { left: 0, top: foot_top + scale(1).max(1), right: side, bottom: height }, SUBTLE_BG);
        let dot_col = if active_count > 0 { ONLINE_GREEN } else if st.meta_state == 1 || st.zalo_state == 1 { WARN_AMBER } else { MUTED_LIGHT };
        aa_circle(dc, RECT { left: scale(18), top: foot_top + scale(15), right: scale(26), bottom: foot_top + scale(23) }, dot_col, None);
        SelectObject(dc, fonts.tiny as HGDIOBJ);
        draw_label(dc, &st.banner_status, RECT { left: scale(34), top: foot_top + scale(2), right: side - scale(14), bottom: height }, MUTED, DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);

        let hdr_h = scale(72);
        fill_rect_color(dc, RECT { left: side + 1, top: hdr_h, right: width, bottom: hdr_h + scale(1).max(1) }, BORDER);
        if st.has_thread {
            let av_r = RECT { left: side + scale(22), top: scale(14), right: side + scale(66), bottom: scale(58) };
            draw_avatar_with_badge(dc, av_r, &st.title, &st.platform, &fonts);

            SelectObject(dc, fonts.section as HGDIOBJ);
            let title_str = if st.account.is_empty() { st.title.clone() } else { format!("{} · {}", st.title, st.account) };
            draw_label(dc, &title_str, RECT { left: side + scale(78), top: scale(13), right: width - scale(24), bottom: scale(38) }, INK, DT_SINGLELINE | DT_END_ELLIPSIS);

            let is_zalo = st.platform == "zalo";
            let plat_name = if is_zalo { "Zalo" } else { "Messenger" };
            let pill_w = if is_zalo { scale(46) } else { scale(76) };
            let pill_r = RECT { left: side + scale(78), top: scale(40), right: side + scale(78) + pill_w, bottom: scale(59) };
            aa_round(dc, pill_r, Some(BRAND_TINT), Some((BRAND_BORDER, 1.0)), scale(6));
            SelectObject(dc, fonts.tiny as HGDIOBJ);
            draw_label(dc, plat_name, pill_r, if is_zalo { ZALO_BLUE } else { META_BLUE }, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

            let status_x = pill_r.right + scale(10);
            let dot_r = RECT { left: status_x, top: scale(46), right: status_x + scale(7), bottom: scale(53) };
            aa_circle(dc, dot_r, if st.online { ONLINE_GREEN } else { WARN_AMBER }, None);
            SelectObject(dc, fonts.small as HGDIOBJ);
            let sub_info = format!("{}  ·  {} tin nhắn trong phiên", if st.online { "Đang kết nối trực tiếp" } else { "Chưa kết nối kênh này" }, st.messages.len());
            draw_label(dc, &sub_info, RECT { left: status_x + scale(13), top: scale(39), right: width - scale(24), bottom: scale(60) }, MUTED, DT_SINGLELINE | DT_END_ELLIPSIS);
        } else {
            let icon_r = RECT { left: side + scale(22), top: scale(15), right: side + scale(64), bottom: scale(57) };
            aa_round(dc, icon_r, Some(BRAND_TINT), Some((BRAND_BORDER, 1.0)), scale(12));
            SelectObject(dc, fonts.section as HGDIOBJ);
            draw_label(dc, "✦", icon_r, BRAND, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

            SelectObject(dc, fonts.section as HGDIOBJ);
            draw_label(dc, "Không gian trò chuyện hợp nhất", RECT { left: side + scale(76), top: scale(14), right: width - scale(24), bottom: scale(38) }, INK, DT_SINGLELINE | DT_END_ELLIPSIS);
            SelectObject(dc, fonts.small as HGDIOBJ);
            draw_label(dc, "Chọn một hội thoại bên trái hoặc kết nối tài khoản để bắt đầu nhắn tin", RECT { left: side + scale(76), top: scale(39), right: width - scale(24), bottom: scale(60) }, MUTED, DT_SINGLELINE | DT_END_ELLIPSIS);
        }

        let comp_top = height - scale(92);
        fill_rect_color(dc, RECT { left: side + 1, top: comp_top, right: width, bottom: comp_top + scale(1).max(1) }, BORDER);
        fill_rect_color(dc, RECT { left: side + 1, top: comp_top + scale(1).max(1), right: width, bottom: height }, WHITE);

        SelectObject(dc, fonts.tiny as HGDIOBJ);
        let hint_left = if st.has_thread {
            "Soạn tin nhắn  ·  Enter để xuống dòng  ·  Alt+G để gửi"
        } else {
            "Chọn một cuộc trò chuyện để mở khung soạn tin nhắn"
        };
        draw_label(dc, hint_left, RECT { left: side + scale(24), top: comp_top + scale(7), right: width - scale(330), bottom: comp_top + scale(25) }, MUTED, DT_SINGLELINE | DT_END_ELLIPSIS);
        draw_label(dc, "Nhấp đúp bong bóng hoặc Ctrl+C để sao chép", RECT { left: width - scale(330), top: comp_top + scale(7), right: width - scale(20), bottom: comp_top + scale(25) }, MUTED_LIGHT, DT_RIGHT | DT_SINGLELINE);

        let pill_r = RECT { left: side + scale(20), top: height - scale(62), right: width - scale(126), bottom: height - scale(14) };
        aa_round(dc, pill_r, Some(INPUT_BG), Some((if st.has_thread { BORDER_STRONG } else { BORDER }, 1.0)), scale(12));

        SelectObject(dc, old_font);
    }

    BitBlt(screen_dc, 0, 0, width, height, dc, 0, 0, SRCCOPY);
    SelectObject(dc, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(dc);
    EndPaint(hwnd, &ps);
}

unsafe fn paint_chat_view(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = mem::zeroed();
    let screen_dc = BeginPaint(hwnd, &mut ps);
    let mut client: RECT = mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let (width, height) = (client.right.max(1), client.bottom.max(1));

    let dc = CreateCompatibleDC(screen_dc);
    let bmp = CreateCompatibleBitmap(screen_dc, width, height);
    let old_bmp = SelectObject(dc, bmp as HGDIOBJ);

    fill_rect_color(dc, RECT { left: 0, top: 0, right: width, bottom: height }, CHAT_BG);

    if let Some(st) = get_chat_state(hwnd) {
        let fonts = st.fonts;
        let old_font = SelectObject(dc, fonts.body as HGDIOBJ);
        st.bubble_rects.clear();

        if !st.has_thread {
            let card_w = scale(570).min(width - scale(40)).max(scale(280));
            let card_h = scale(390).min(height - scale(24)).max(scale(260));
            let cx = (width - card_w) / 2;
            let cy = ((height - card_h) / 2).max(scale(12));
            let card_r = RECT { left: cx, top: cy, right: cx + card_w, bottom: cy + card_h };
            aa_round(dc, card_r, Some(WHITE), Some((BORDER_STRONG, 1.0)), scale(20));

            let mid = cx + card_w / 2;
            let b1 = RECT { left: mid - scale(38), top: cy + scale(20), right: mid + scale(4), bottom: cy + scale(62) };
            let b2 = RECT { left: mid - scale(4), top: cy + scale(20), right: mid + scale(38), bottom: cy + scale(62) };
            aa_circle(dc, b1, META_BLUE, Some((WHITE, scale(2) as f32)));
            SelectObject(dc, fonts.section as HGDIOBJ);
            draw_label(dc, "M", b1, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            aa_circle(dc, b2, ZALO_BLUE, Some((WHITE, scale(2) as f32)));
            draw_label(dc, "Z", b2, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

            SelectObject(dc, fonts.hero as HGDIOBJ);
            draw_label(dc, "Mọi cuộc trò chuyện, một nơi duy nhất", RECT { left: cx + scale(20), top: cy + scale(72), right: cx + card_w - scale(20), bottom: cy + scale(102) }, INK, DT_CENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            SelectObject(dc, fonts.small as HGDIOBJ);
            draw_label(dc, "Giao diện hiện đại cho Messenger & Zalo cá nhân — kết nối trực tiếp, bảo mật.", RECT { left: cx + scale(24), top: cy + scale(104), right: cx + card_w - scale(24), bottom: cy + scale(128) }, MUTED, DT_CENTER | DT_SINGLELINE | DT_END_ELLIPSIS);

            let prev_r = RECT { left: cx + scale(24), top: cy + scale(138), right: cx + card_w - scale(24), bottom: cy + card_h - scale(70) };
            if prev_r.bottom > prev_r.top + scale(90) {
                aa_round(dc, prev_r, Some(CHAT_BG), Some((BORDER, 1.0)), scale(14));

                let av = RECT { left: prev_r.left + scale(14), top: prev_r.top + scale(16), right: prev_r.left + scale(46), bottom: prev_r.top + scale(48) };
                draw_avatar_with_badge(dc, av, "Nguyễn An", "zalo", &fonts);
                let in_bub = RECT { left: prev_r.left + scale(56), top: prev_r.top + scale(14), right: (prev_r.left + prev_r.right) / 2 + scale(80), bottom: prev_r.top + scale(78) };
                aa_box_corners(dc, in_bub, Some(WHITE), Some((BORDER_STRONG, 1.0)), scale(4) as f32, scale(14) as f32, scale(14) as f32, scale(14) as f32);
                SelectObject(dc, fonts.tiny as HGDIOBJ);
                draw_label(dc, "Nguyễn An  ·  Zalo", RECT { left: in_bub.left + scale(12), top: in_bub.top + scale(8), right: in_bub.right - scale(12), bottom: in_bub.top + scale(24) }, ZALO_BLUE, DT_SINGLELINE);
                SelectObject(dc, fonts.small as HGDIOBJ);
                draw_label(dc, "Giao diện bong bóng chat mới nhìn trực quan và dễ đọc hơn hẳn! 👋", RECT { left: in_bub.left + scale(12), top: in_bub.top + scale(26), right: in_bub.right - scale(48), bottom: in_bub.bottom - scale(6) }, INK, DT_WORDBREAK);
                SelectObject(dc, fonts.tiny as HGDIOBJ);
                draw_label(dc, "12:30", RECT { left: in_bub.right - scale(46), top: in_bub.bottom - scale(20), right: in_bub.right - scale(10), bottom: in_bub.bottom - scale(5) }, MUTED_LIGHT, DT_RIGHT | DT_SINGLELINE);

                let out_bub = RECT { left: prev_r.left + scale(96), top: in_bub.bottom + scale(10), right: prev_r.right - scale(16), bottom: in_bub.bottom + scale(64) };
                if out_bub.bottom <= prev_r.bottom - scale(8) {
                    aa_box_corners(dc, out_bub, Some(BUBBLE_OUT_META), None, scale(14) as f32, scale(14) as f32, scale(4) as f32, scale(14) as f32);
                    SelectObject(dc, fonts.small as HGDIOBJ);
                    draw_label(dc, "Đã tích hợp tìm kiếm, lọc nhanh và trạng thái trực tiếp.", RECT { left: out_bub.left + scale(12), top: out_bub.top + scale(9), right: out_bub.right - scale(12), bottom: out_bub.bottom - scale(20) }, WHITE, DT_SINGLELINE | DT_END_ELLIPSIS);
                    SelectObject(dc, fonts.tiny as HGDIOBJ);
                    draw_label(dc, "12:31  ·  ✓ Đã gửi", RECT { left: out_bub.left + scale(12), top: out_bub.bottom - scale(20), right: out_bub.right - scale(12), bottom: out_bub.bottom - scale(5) }, BUBBLE_OUT_MUTED, DT_RIGHT | DT_SINGLELINE);
                }
            }

            let pill_y = cy + card_h - scale(52);
            let p1 = RECT { left: cx + scale(24), top: pill_y, right: mid - scale(6), bottom: pill_y + scale(34) };
            let p2 = RECT { left: mid + scale(6), top: pill_y, right: cx + card_w - scale(24), bottom: pill_y + scale(34) };
            let m_on = st.meta_state == 2;
            let z_on = st.zalo_state == 2;
            aa_round(dc, p1, Some(if m_on { ONLINE_BG } else { SUBTLE_BG }), Some((if m_on { ONLINE_BORDER } else { BORDER }, 1.0)), scale(10));
            aa_round(dc, p2, Some(if z_on { ONLINE_BG } else { SUBTLE_BG }), Some((if z_on { ONLINE_BORDER } else { BORDER }, 1.0)), scale(10));
            SelectObject(dc, fonts.small_bold as HGDIOBJ);
            draw_label(dc, if m_on { "● Messenger: Đã kết nối" } else { "○ Messenger: Bấm thẻ bên trái" }, p1, if m_on { ONLINE_TEXT } else { INK_SECOND }, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            draw_label(dc, if z_on { "● Zalo: Đã kết nối" } else { "○ Zalo: Bấm thẻ bên trái" }, p2, if z_on { ONLINE_TEXT } else { INK_SECOND }, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        } else if st.messages.is_empty() {
            let card_w = scale(400).min(width - scale(40));
            let card_h = scale(210);
            let cx = (width - card_w) / 2;
            let cy = ((height - card_h) / 2).max(scale(20));
            let card_r = RECT { left: cx, top: cy, right: cx + card_w, bottom: cy + card_h };
            aa_round(dc, card_r, Some(WHITE), Some((BORDER_STRONG, 1.0)), scale(18));

            let av_r = RECT { left: cx + (card_w - scale(56)) / 2, top: cy + scale(22), right: cx + (card_w + scale(56)) / 2, bottom: cy + scale(78) };
            draw_avatar_with_badge(dc, av_r, &st.title, &st.platform, &fonts);

            SelectObject(dc, fonts.section as HGDIOBJ);
            draw_label(dc, &st.title, RECT { left: cx + scale(20), top: cy + scale(90), right: cx + card_w - scale(20), bottom: cy + scale(116) }, INK, DT_CENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            SelectObject(dc, fonts.small as HGDIOBJ);
            draw_label(dc, "Chưa có tin nhắn trong phiên này.\nHãy nhập nội dung bên dưới để bắt đầu trò chuyện!", RECT { left: cx + scale(24), top: cy + scale(124), right: cx + card_w - scale(24), bottom: cy + card_h - scale(16) }, MUTED, DT_CENTER | DT_WORDBREAK);
        } else {
            let max_bubble_w = (width * 66 / 100).clamp(scale(220), scale(560));
            let pad_x = scale(14);
            let pad_y = scale(10);
            let max_text_w = (max_bubble_w - pad_x * 2).max(scale(100));
            let is_zalo = st.platform == "zalo";

            struct BubbleLayout {
                rect: RECT,
                text_rect: RECT,
                show_sender: bool,
                show_avatar: bool,
                sender_label: String,
                meta_label: String,
                is_err: bool,
            }
            let mut layouts = Vec::with_capacity(st.messages.len());
            let mut y = scale(18);

            for (i, m) in st.messages.iter().enumerate() {
                let prev_same = i > 0 && st.messages[i - 1].own == m.own && st.messages[i - 1].sender == m.sender;
                if i > 0 { y += if prev_same { scale(6) } else { scale(14) }; }
                let show_sender = !m.own && !prev_same;
                let show_avatar = !m.own && !prev_same;
                let sender_name = if m.own { "Bạn" } else if m.sender.is_empty() { &st.title } else { &m.sender };
                let sender_label = sender_name.to_string();

                let time_s = format_time(m.timestamp);
                let mut meta_parts = Vec::new();
                if !time_s.is_empty() { meta_parts.push(time_s); }
                if !m.status.is_empty() {
                    let s_label = if m.status == "Đã gửi" { "✓ Đã gửi" } else if m.status == "Đang gửi" { "⏳ Đang gửi..." } else { "⚠ Chưa xác nhận gửi" };
                    meta_parts.push(s_label.to_string());
                }
                if st.copied_msg == Some(i) { meta_parts.push("✓ Đã sao chép".to_string()); }
                let meta_label = meta_parts.join("  ·  ");
                let is_err = m.status == "Chưa xác nhận gửi";

                SelectObject(dc, fonts.body as HGDIOBJ);
                let mut calc = RECT { left: 0, top: 0, right: max_text_w, bottom: 0 };
                let clean_text = if m.text.is_empty() { " " } else { &m.text };
                DrawTextW(dc, wide(clean_text).as_ptr(), -1, &mut calc, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX | DT_EDITCONTROL);
                let text_w = (calc.right - calc.left).max(scale(24));
                let text_h = (calc.bottom - calc.top).max(scale(20));

                let mut sender_w = 0;
                let sender_h = if show_sender {
                    SelectObject(dc, fonts.small_bold as HGDIOBJ);
                    let mut sc = RECT { left: 0, top: 0, right: max_text_w, bottom: 0 };
                    DrawTextW(dc, wide(&sender_label).as_ptr(), -1, &mut sc, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
                    sender_w = sc.right - sc.left;
                    scale(20)
                } else { 0 };

                let mut meta_w = 0;
                let meta_h = if !meta_label.is_empty() {
                    SelectObject(dc, fonts.tiny as HGDIOBJ);
                    let mut mc = RECT { left: 0, top: 0, right: max_text_w, bottom: 0 };
                    DrawTextW(dc, wide(&meta_label).as_ptr(), -1, &mut mc, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
                    meta_w = mc.right - mc.left + scale(8);
                    scale(18)
                } else { scale(4) };

                let inner_w = text_w.max(sender_w).max(meta_w).min(max_text_w);
                let bubble_w = inner_w + pad_x * 2;
                let bubble_h = pad_y * 2 + sender_h + text_h + meta_h;

                let left = if m.own { width - scale(18) - bubble_w } else { scale(58) };
                let rect = RECT { left, top: y, right: left + bubble_w, bottom: y + bubble_h };
                let text_rect = RECT { left: left + pad_x, top: y + pad_y + sender_h, right: left + pad_x + inner_w, bottom: y + pad_y + sender_h + text_h };
                layouts.push(BubbleLayout { rect, text_rect, show_sender, show_avatar, sender_label, meta_label, is_err });
                y += bubble_h;
            }
            y += scale(20);
            st.content_height = y;
            let max_scroll = (st.content_height - height).max(0);
            st.scroll_y = st.scroll_y.clamp(0, max_scroll);

            let scroll = st.scroll_y;
            for (i, (m, lay)) in st.messages.iter().zip(layouts.iter()).enumerate() {
                let mut br = lay.rect;
                br.top -= scroll;
                br.bottom -= scroll;
                if br.bottom < -scale(20) || br.top > height + scale(20) { continue; }

                st.bubble_rects.push((i, br));
                let is_selected = st.selected_msg == Some(i);

                if !m.own && lay.show_avatar {
                    let av_r = RECT { left: scale(16), top: br.top + scale(2), right: scale(50), bottom: br.top + scale(36) };
                    aa_circle(dc, av_r, avatar_color(&lay.sender_label), None);
                    SelectObject(dc, fonts.small_bold as HGDIOBJ);
                    draw_label(dc, &initials(&lay.sender_label), av_r, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                }

                let r_big = scale(16) as f32;
                let r_small = scale(4) as f32;
                if m.own {
                    let fill_col = if lay.is_err { ERR_RED } else if is_zalo { BUBBLE_OUT_ZALO } else { BUBBLE_OUT_META };
                    let border = if is_selected { Some((INK, scale(2) as f32)) } else { None };
                    aa_box_corners(dc, br, Some(fill_col), border, r_big, r_big, r_small, r_big);
                } else {
                    let border = if is_selected { (BRAND, scale(2) as f32) } else { (BORDER_STRONG, 1.0) };
                    aa_box_corners(dc, br, Some(WHITE), Some(border), r_small, r_big, r_big, r_big);
                }

                if lay.show_sender {
                    SelectObject(dc, fonts.small_bold as HGDIOBJ);
                    let sr = RECT { left: br.left + pad_x, top: br.top + pad_y, right: br.right - pad_x, bottom: br.top + pad_y + scale(18) };
                    draw_label(dc, &lay.sender_label, sr, avatar_color(&lay.sender_label), DT_SINGLELINE | DT_END_ELLIPSIS);
                }

                let mut tr = lay.text_rect;
                tr.top -= scroll;
                tr.bottom -= scroll;
                SelectObject(dc, fonts.body as HGDIOBJ);
                draw_label(dc, &m.text, tr, if m.own { WHITE } else { INK }, DT_WORDBREAK | DT_EDITCONTROL);

                if !lay.meta_label.is_empty() {
                    SelectObject(dc, fonts.tiny as HGDIOBJ);
                    let mr = RECT { left: br.left + pad_x, top: br.bottom - pad_y - scale(15), right: br.right - pad_x, bottom: br.bottom - pad_y + scale(2) };
                    let meta_col = if m.own { BUBBLE_OUT_MUTED } else { MUTED_LIGHT };
                    draw_label(dc, &lay.meta_label, mr, meta_col, DT_RIGHT | DT_SINGLELINE);
                }
            }
        }
        SelectObject(dc, old_font);
    }

    BitBlt(screen_dc, 0, 0, width, height, dc, 0, 0, SRCCOPY);
    SelectObject(dc, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(dc);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn chat_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => { paint_chat_view(hwnd); return 0; }
        WM_ERASEBKGND => return 1,
        WM_GETDLGCODE => return DLGC_WANTARROWS as isize,
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            SetFocus(hwnd);
            let x = (lp & 0xffff) as i16 as i32;
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            let mut to_copy: Option<String> = None;
            if let Some(st) = get_chat_state(hwnd) {
                let hit = st.bubble_rects.iter().find(|(_, r)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom).map(|(i, _)| *i);
                st.selected_msg = hit;
                if msg == WM_LBUTTONDBLCLK {
                    if let Some(idx) = hit {
                        if let Some(m) = st.messages.get(idx) {
                            to_copy = Some(m.text.clone());
                            st.copied_msg = Some(idx);
                        }
                    }
                }
            }
            if let Some(txt) = to_copy { let _ = copy_to_clipboard(hwnd, &txt); }
            InvalidateRect(hwnd, null(), 0);
            return 0;
        }
        WM_MOUSEWHEEL => {
            let z = ((wp >> 16) & 0xffff) as i16 as i32;
            let step = -z * scale(56) / 120;
            let mut r: RECT = mem::zeroed();
            GetClientRect(hwnd, &mut r);
            if let Some(st) = get_chat_state(hwnd) {
                let max_s = (st.content_height - r.bottom).max(0);
                st.scroll_y = (st.scroll_y + step).clamp(0, max_s);
            }
            InvalidateRect(hwnd, null(), 0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe fn draw_item(item: &DRAWITEMSTRUCT) {
    let screen_dc = item.hDC;
    let r_item = item.rcItem;
    let w = (r_item.right - r_item.left).max(1);
    let h = (r_item.bottom - r_item.top).max(1);

    let dc = CreateCompatibleDC(screen_dc);
    let bmp = CreateCompatibleBitmap(screen_dc, w, h);
    let old_bmp = SelectObject(dc, bmp as HGDIOBJ);
    let r = RECT { left: 0, top: 0, right: w, bottom: h };

    let parent = GetParent(item.hwndItem);
    let fonts_opt = get_chat_state(parent).map(|s| s.fonts);
    let default_font = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0) as HFONT;
    let old_font = SelectObject(dc, default_font as HGDIOBJ);

    let id = item.CtlID as usize;
    let selected = item.itemState & ODS_SELECTED != 0;
    let disabled = item.itemState & ODS_DISABLED != 0;
    let focused = item.itemState & ODS_FOCUS != 0;

    if item.CtlType == ODT_BUTTON {
        if id == CONNECT_META || id == CONNECT_ZALO {
            fill_rect_color(dc, r, WHITE);
            let state = GetWindowLongPtrW(item.hwndItem, GWLP_USERDATA) as u8;
            let is_zalo = id == CONNECT_ZALO;
            let (bg, bd) = if selected {
                (BRAND_TINT, BRAND)
            } else if state == 2 {
                (ONLINE_BG, ONLINE_BORDER)
            } else if state == 1 {
                (WARN_BG, WARN_BORDER)
            } else {
                (SUBTLE_BG, BORDER_STRONG)
            };
            aa_round(dc, r, Some(bg), Some((bd, if focused { 2.0 } else { 1.0 })), scale(12));

            let icon_r = RECT { left: scale(10), top: (h - scale(30)) / 2, right: scale(40), bottom: (h + scale(30)) / 2 };
            aa_circle(dc, icon_r, if is_zalo { ZALO_BLUE } else { META_BLUE }, None);
            if let Some(f) = fonts_opt { SelectObject(dc, f.bold as HGDIOBJ); }
            draw_label(dc, if is_zalo { "Z" } else { "M" }, icon_r, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

            let tx = scale(48);
            if let Some(f) = fonts_opt { SelectObject(dc, f.small_bold as HGDIOBJ); }
            draw_label(dc, if is_zalo { "Zalo" } else { "Messenger" }, RECT { left: tx, top: scale(8), right: w - scale(6), bottom: scale(26) }, INK, DT_SINGLELINE | DT_END_ELLIPSIS);

            let (dot_c, st_txt, st_col) = match state {
                2 => (ONLINE_GREEN, "Đã kết nối", ONLINE_TEXT),
                1 => (WARN_AMBER, "Đang mở...", WARN_TEXT),
                _ => (BRAND, "+ Kết nối", BRAND),
            };
            aa_circle(dc, RECT { left: tx, top: scale(33), right: tx + scale(7), bottom: scale(40) }, dot_c, None);
            if let Some(f) = fonts_opt { SelectObject(dc, f.tiny as HGDIOBJ); }
            draw_label(dc, st_txt, RECT { left: tx + scale(11), top: scale(27), right: w - scale(6), bottom: scale(46) }, st_col, DT_SINGLELINE | DT_END_ELLIPSIS);
        } else if matches!(id, FILTER_ALL | FILTER_META | FILTER_ZALO) {
            fill_rect_color(dc, r, INPUT_BG);
            let active = GetWindowLongPtrW(item.hwndItem, GWLP_USERDATA) != 0;
            if active {
                let pill = RECT { left: scale(1), top: scale(1), right: w - scale(1), bottom: h - scale(1) };
                aa_round(dc, pill, Some(WHITE), Some((BORDER_STRONG, 1.0)), scale(8));
            }
            if let Some(f) = fonts_opt { SelectObject(dc, if active { f.small_bold } else { f.small } as HGDIOBJ); }
            let lbl = input(item.hwndItem).replace('&', "");
            draw_label(dc, &lbl, r, if active { BRAND } else { MUTED }, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        } else {
            let is_primary = matches!(id, SEND | AUTH_SUBMIT);
            let bg_clear = if id == SEND { WHITE } else { SUBTLE_BG };
            fill_rect_color(dc, r, bg_clear);
            let (fill_c, border_c, txt_c) = if disabled {
                (INPUT_BG, Some((BORDER, 1.0)), MUTED_LIGHT)
            } else if is_primary {
                (if selected { BRAND_DARK } else { BRAND }, None, WHITE)
            } else {
                (if selected { BORDER } else { WHITE }, Some((BORDER_STRONG, 1.0)), INK_SECOND)
            };
            aa_round(dc, r, Some(fill_c), border_c, scale(12));
            if let Some(f) = fonts_opt { SelectObject(dc, f.bold as HGDIOBJ); }
            let lbl = input(item.hwndItem).replace('&', "");
            draw_label(dc, &lbl, r, txt_c, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }
    } else if item.CtlType == ODT_LISTBOX && item.itemID != u32::MAX {
        fill_rect_color(dc, r, WHITE);
        let len = SendMessageW(item.hwndItem, LB_GETTEXTLEN, item.itemID as usize, 0);
        if len >= 0 && len < 200_000 {
            let mut value = vec![0u16; len as usize + 1];
            SendMessageW(item.hwndItem, LB_GETTEXT, item.itemID as usize, value.as_mut_ptr() as isize);
            let value = String::from_utf16_lossy(&value[..len as usize]);
            let mut parts = value.splitn(5, '\n');
            let title = parts.next().unwrap_or("");
            let channel = parts.next().unwrap_or("");
            let time_s = parts.next().unwrap_or("");
            let status_flag = parts.next().unwrap_or("");
            let preview = parts.next().unwrap_or("");

            let card = RECT { left: scale(4), top: scale(3), right: w - scale(4), bottom: h - scale(3) };
            if selected {
                aa_round(dc, card, Some(SELECTED_BG), Some((SELECTED_BORDER, 1.0)), scale(12));
                let bar = RECT { left: card.left + scale(4), top: card.top + scale(16), right: card.left + scale(8), bottom: card.bottom - scale(16) };
                aa_round(dc, bar, Some(BRAND), None, scale(2));
            } else {
                fill_rect_color(dc, RECT { left: scale(68), top: h - 1, right: w - scale(12), bottom: h }, SUBTLE_BG);
            }

            let avatar = RECT { left: scale(16), top: (h - scale(44)) / 2, right: scale(60), bottom: (h + scale(44)) / 2 };
            if let Some(f) = fonts_opt {
                draw_avatar_with_badge(dc, avatar, title, channel, &f);
            } else {
                aa_circle(dc, avatar, avatar_color(title), None);
                draw_label(dc, &initials(title), avatar, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            }

            let left = scale(72);
            let right = w - scale(14);
            let time_w = if time_s.is_empty() { 0 } else { scale(44) };

            if let Some(f) = fonts_opt { SelectObject(dc, f.bold as HGDIOBJ); }
            draw_label(dc, title, RECT { left, top: scale(13), right: right - time_w, bottom: scale(35) }, if selected { BRAND_DARK } else { INK }, DT_SINGLELINE | DT_END_ELLIPSIS);

            if !time_s.is_empty() {
                if let Some(f) = fonts_opt { SelectObject(dc, f.tiny as HGDIOBJ); }
                draw_label(dc, time_s, RECT { left: right - time_w, top: scale(15), right, bottom: scale(34) }, if selected { BRAND } else { MUTED_LIGHT }, DT_RIGHT | DT_SINGLELINE);
            }

            if let Some(f) = fonts_opt { SelectObject(dc, f.small as HGDIOBJ); }
            let prev_col = if status_flag == "err" { ERR_RED } else if selected { INK_SECOND } else { MUTED };
            draw_label(dc, &format!("{channel}  ·  {preview}"), RECT { left, top: scale(37), right, bottom: scale(59) }, prev_col, DT_SINGLELINE | DT_END_ELLIPSIS);
        }
    }

    if focused && item.CtlType == ODT_BUTTON {
        let mut focus = r;
        InflateRect(&mut focus, -scale(3), -scale(3));
        DrawFocusRect(dc, &focus);
    }

    BitBlt(screen_dc, r_item.left, r_item.top, w, h, dc, 0, 0, SRCCOPY);
    SelectObject(dc, old_font);
    SelectObject(dc, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(dc);
}

fn wide(s: &str) -> Vec<u16> { s.replace('\0', "").encode_utf16().chain(Some(0)).collect() }
unsafe fn text(hwnd: HWND, value: &str) { SetWindowTextW(hwnd, wide(value).as_ptr()); }
unsafe fn input(hwnd: HWND) -> String {
    let n = GetWindowTextLengthW(hwnd).max(0) as usize;
    let mut buf = vec![0u16; n + 1];
    let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
    String::from_utf16_lossy(&buf[..n])
}
unsafe fn control(parent: HWND, class: &str, label: &str, style: u32, id: usize) -> HWND {
    CreateWindowExW(0, wide(class).as_ptr(), wide(label).as_ptr(), WS_CHILD | WS_VISIBLE | style,
        0, 0, 100, 30, parent, id as HMENU, GetModuleHandleW(null()), null())
}
unsafe fn message(parent: HWND, value: &str) { MessageBoxW(parent, wide(value).as_ptr(), wide("Chat Hub").as_ptr(), MB_OK | MB_ICONINFORMATION); }

struct Worker { child: Child, commands: SyncSender<Value>, generation: u64, job: usize, profile: Option<PathBuf> }
unsafe fn worker_job(process: HANDLE) -> std::io::Result<HANDLE> {
    let job = CreateJobObjectW(null(), null());
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = mem::zeroed();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if job.is_null() { return Err(std::io::Error::last_os_error()) }
    if SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), mem::size_of_val(&limits) as u32) == 0 || AssignProcessToJobObject(job, process) == 0 {
        let error = std::io::Error::last_os_error(); CloseHandle(job); return Err(error)
    }
    Ok(job)
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.commands.try_send(json!({"cmd":"shutdown"}));
        for _ in 0..80 {
            if matches!(self.child.try_wait(), Ok(Some(_))) { break }
            thread::sleep(std::time::Duration::from_millis(50));
        }
        unsafe { if self.job != 0 { CloseHandle(self.job as HANDLE); self.job = 0; } }
        let _ = self.child.kill(); let _ = self.child.wait();
        if let Some(path) = &self.profile {
            if path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("messenger-login-")) {
                if let Some(parent) = path.parent().and_then(|p| p.canonicalize().ok()) {
                    for _ in 0..20 {
                        let Ok(resolved) = path.canonicalize() else { break };
                        if resolved.parent() != Some(parent.as_path()) { break }
                        if std::fs::remove_dir_all(path).is_ok() { break }
                        thread::sleep(std::time::Duration::from_millis(100));
                    }
                }
            }
        }
    }
}

struct Auth {
    hwnd: HWND,
    open: bool,
    seq: u64,
    platform: String,
    browser: bool,
    history: bool,
    account_id: String,
    is_qr: bool,
    is_error: bool,
    instructions: String,
    submit_label: String,
    fields_json: Vec<Value>,
    edits: Vec<(String, HWND)>,
    children: Vec<HWND>,
    bitmap: HBITMAP,
}

struct App {
    hwnd: HWND, list: HWND, chat: HWND, compose: HWND, search: HWND,
    zalo_button: HWND, meta_button: HWND, send_button: HWND,
    filter_all_btn: HWND, filter_meta_btn: HWND, filter_zalo_btn: HWND,
    filter_mode: u8,
    visible_threads: Vec<usize>,
    webview_host: *mut WebViewHost,
    shared_state: Arc<Mutex<Value>>,
    model: Model, selected: Option<usize>, workers: HashMap<String, Worker>, reaping: Vec<thread::JoinHandle<()>>, statuses: HashMap<String, String>, online: HashMap<String, bool>,
    tx: Sender<Value>, rx: Receiver<Value>, root: PathBuf, data: PathBuf, job: HANDLE,
    font: HFONT, extra_fonts: Vec<HFONT>, auth: Auth, generation: u64, request: u64, gdiplus: usize, dirty: bool,
}

impl Drop for App {
    fn drop(&mut self) {
        self.workers.clear();
        unsafe {
            close_webview2(self.webview_host);
            self.webview_host = null_mut();
            let state_ptr = GetWindowLongPtrW(self.chat, GWLP_USERDATA) as *mut ChatViewState;
            if !state_ptr.is_null() {
                SetWindowLongPtrW(self.chat, GWLP_USERDATA, 0);
                drop(Box::from_raw(state_ptr));
            }
            if !self.job.is_null() { CloseHandle(self.job); }
            for cleanup in self.reaping.drain(..) { let _ = cleanup.join(); }
            if !self.auth.bitmap.is_null() { DeleteObject(self.auth.bitmap); }
            if !self.font.is_null() { DeleteObject(self.font); }
            for font in &self.extra_fonts { DeleteObject(*font); }
            if self.gdiplus != 0 { GdiplusShutdown(self.gdiplus); }
        }
        let _ = std::fs::remove_file(self.data.join("zalo-qr.png"));
    }
}

unsafe fn private_data_dir() -> std::io::Result<PathBuf> {
    let data = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or_else(|| std::io::Error::other("LOCALAPPDATA missing"))?).join("ChatHub");
    std::fs::create_dir_all(&data)?;
    let mut token = null_mut();
    if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 { return Err(std::io::Error::last_os_error()); }
    let mut needed = 0;
    GetTokenInformation(token, TokenUser, null_mut(), 0, &mut needed);
    let mut buffer = vec![0usize; (needed as usize).div_ceil(mem::size_of::<usize>())];
    let result = GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), needed, &mut needed);
    CloseHandle(token);
    if result == 0 { return Err(std::io::Error::last_os_error()); }
    let user = &*(buffer.as_ptr() as *const TOKEN_USER);
    let mut sid = null_mut();
    if ConvertSidToStringSidW(user.User.Sid, &mut sid) == 0 { return Err(std::io::Error::last_os_error()); }
    let mut n = 0; while *sid.add(n) != 0 { n += 1; }
    let sid_text = String::from_utf16_lossy(std::slice::from_raw_parts(sid, n));
    LocalFree(sid.cast());
    let sddl = wide(&format!("D:P(A;OICI;FA;;;{sid_text})(A;OICI;FA;;;SY)"));
    let mut descriptor = null_mut();
    if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut descriptor, null_mut()) == 0 { return Err(std::io::Error::last_os_error()); }
    let result = SetFileSecurityW(wide(&data.to_string_lossy()).as_ptr(), DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION, descriptor);
    LocalFree(descriptor);
    if result == 0 { return Err(std::io::Error::last_os_error()); }
    Ok(data)
}

impl App {
    unsafe fn webview_active(&self) -> bool {
        !self.webview_host.is_null() && (*self.webview_host).stage == 2
    }

    unsafe fn sync_web_snapshot(&self) {
        let m_state: u8 = if self.online.get("messenger").copied().unwrap_or(false) { 2 } else if self.workers.contains_key("messenger") { 1 } else { 0 };
        let z_state: u8 = if self.online.get("zalo").copied().unwrap_or(false) { 2 } else if self.workers.contains_key("zalo") { 1 } else { 0 };
        let m_txt = self.statuses.get("messenger").map(String::as_str).unwrap_or("Messenger: chưa kết nối");
        let z_txt = self.statuses.get("zalo").map(String::as_str).unwrap_or("Zalo: chưa kết nối");
        let banner = format!("{m_txt}   ·   {z_txt}");

        let threads_json: Vec<Value> = self.model.threads.iter().map(|t| {
            let encode_messages = |messages: &[Message]| -> Vec<Value> { messages.iter().map(|m| {
                let atts: Vec<Value> = m.attachments.iter().map(|a| json!({
                    "kind": a.kind,
                    "url": a.url,
                    "preview_url": a.preview_url,
                    "name": a.name,
                })).collect();
                let reacts: Vec<Value> = m.reactions.iter().map(|r| json!({
                    "sender_id": r.sender_id,
                    "emoji": r.emoji,
                })).collect();
                json!({
                    "id": m.id,
                    "sender_id": m.sender_id,
                    "sender": m.sender,
                    "sender_avatar": m.sender_avatar,
                    "text": m.text,
                    "own": m.own,
                    "timestamp": m.timestamp,
                    "status": m.status,
                    "attachments": atts,
                    "reactions": reacts,
                })
            }).collect() };
            let msgs = encode_messages(&t.messages);
            json!({
                "platform": t.platform,
                "account_id": t.account_id,
                "id": t.id,
                "kind": t.kind,
                "title": t.title,
                "avatar_url": t.avatar_url,
                "snippet": t.snippet,
                "timestamp": t.timestamp,
                "draft": t.draft,
                "messages": msgs,
                "history": {"active":t.history.active,"loading":t.history.loading,"loaded":t.history.loaded,"before":t.history.before,
                    "after":t.history.after,"cursor":t.history.cursor,"newer":t.history.newer,"newer_end":t.history.newer_end,"request_id":t.history.request_id,
                    "has_more":t.history.has_more,"error":t.history.error,"messages":encode_messages(&t.history.messages)},
            })
        }).collect();

        let snap = json!({
            "threads": threads_json,
            "meta_state": m_state,
            "zalo_state": z_state,
            "meta_generation": self.workers.get("messenger").map(|w|w.generation).unwrap_or(0),
            "zalo_generation": self.workers.get("zalo").map(|w|w.generation).unwrap_or(0),
            "banner_status": banner,
            "auth": {
                "open": self.auth.open,
                "seq": self.auth.seq,
                "platform": self.auth.platform,
                "browser": self.auth.browser,
                "history": self.auth.history,
                "is_qr": self.auth.is_qr,
                "is_error": self.auth.is_error,
                "instructions": self.auth.instructions,
                "submit_label": self.auth.submit_label,
                "fields": self.auth.fields_json,
            }
        });
        if let Ok(mut guard) = self.shared_state.lock() {
            *guard = snap;
        }
    }

    unsafe fn sync_connection_badges(&self) {
        let m_state: u8 = if self.online.get("messenger").copied().unwrap_or(false) { 2 } else if self.workers.contains_key("messenger") { 1 } else { 0 };
        let z_state: u8 = if self.online.get("zalo").copied().unwrap_or(false) { 2 } else if self.workers.contains_key("zalo") { 1 } else { 0 };
        SetWindowLongPtrW(self.meta_button, GWLP_USERDATA, m_state as isize);
        SetWindowLongPtrW(self.zalo_button, GWLP_USERDATA, z_state as isize);
        let m_txt = self.statuses.get("messenger").map(String::as_str).unwrap_or("Messenger: chưa kết nối");
        let z_txt = self.statuses.get("zalo").map(String::as_str).unwrap_or("Zalo: chưa kết nối");
        let banner = format!("{m_txt}   ·   {z_txt}");
        if let Some(st) = get_chat_state(self.chat) {
            st.meta_state = m_state;
            st.zalo_state = z_state;
            st.banner_status = banner;
        }
        self.sync_web_snapshot();
        if !self.webview_active() {
            InvalidateRect(self.meta_button, null(), 0);
            InvalidateRect(self.zalo_button, null(), 0);
            InvalidateRect(self.hwnd, null(), 0);
            InvalidateRect(self.chat, null(), 0);
        }
    }

    unsafe fn set_banner(&mut self, msg: &str) {
        if let Some(st) = get_chat_state(self.chat) {
            st.banner_status = msg.to_string();
        }
        self.sync_web_snapshot();
        if !self.webview_active() { InvalidateRect(self.hwnd, null(), 0); }
    }

    unsafe fn update_status(&mut self, platform: &str, value: &str) {
        let label = if platform == "zalo" { "Zalo" } else { "Messenger" };
        let clean: String = value.chars().take(240).collect();
        self.statuses.insert(platform.into(), format!("{label}: {clean}"));
        self.sync_connection_badges();
    }

    unsafe fn layout(&self) {
        resize_webview2(self.webview_host, self.hwnd);
        if self.webview_active() { return; }

        let mut r: RECT = mem::zeroed();
        GetClientRect(self.hwnd, &mut r);
        let width = r.right.max(scale(920));
        let height = r.bottom.max(scale(640));
        let side = scale(348);

        let card_w = (side - scale(36) - scale(10)) / 2;
        MoveWindow(self.meta_button, scale(18), scale(68), card_w, scale(54), 0);
        MoveWindow(self.zalo_button, scale(18) + card_w + scale(10), scale(68), card_w, scale(54), 0);
        MoveWindow(self.search, scale(48), scale(143), side - scale(76), scale(22), 0);

        let tab_w = (side - scale(42)) / 3;
        MoveWindow(self.filter_all_btn, scale(21), scale(183), tab_w, scale(28), 0);
        MoveWindow(self.filter_meta_btn, scale(21) + tab_w, scale(183), tab_w, scale(28), 0);
        MoveWindow(self.filter_zalo_btn, scale(21) + tab_w * 2, scale(183), side - scale(42) - tab_w * 2, scale(28), 0);

        MoveWindow(self.list, scale(10), scale(224), side - scale(20), (height - scale(268)).max(1), 0);
        MoveWindow(self.chat, side + scale(1).max(1), scale(73), (width - side - scale(1).max(1)).max(1), (height - scale(165)).max(1), 0);
        MoveWindow(self.compose, side + scale(32), height - scale(54), (width - side - scale(172)).max(1), scale(32), 0);
        MoveWindow(self.send_button, width - scale(116), height - scale(62), scale(96), scale(48), 0);

        InvalidateRect(self.hwnd, null(), 0);
        InvalidateRect(self.chat, null(), 0);
        InvalidateRect(self.list, null(), 0);
    }

    unsafe fn render(&mut self) {
        self.sync_web_snapshot();
        if self.webview_active() { return; }

        let query = input(self.search).trim().to_lowercase();
        let all_count = self.model.threads.len();
        let meta_count = self.model.threads.iter().filter(|t| t.platform == "messenger").count();
        let zalo_count = self.model.threads.iter().filter(|t| t.platform == "zalo").count();

        text(self.filter_all_btn, &format!("Tất cả ({all_count})"));
        text(self.filter_meta_btn, &format!("Messenger ({meta_count})"));
        text(self.filter_zalo_btn, &format!("Zalo ({zalo_count})"));
        SetWindowLongPtrW(self.filter_all_btn, GWLP_USERDATA, (self.filter_mode == 0) as isize);
        SetWindowLongPtrW(self.filter_meta_btn, GWLP_USERDATA, (self.filter_mode == 1) as isize);
        SetWindowLongPtrW(self.filter_zalo_btn, GWLP_USERDATA, (self.filter_mode == 2) as isize);
        InvalidateRect(self.filter_all_btn, null(), 0);
        InvalidateRect(self.filter_meta_btn, null(), 0);
        InvalidateRect(self.filter_zalo_btn, null(), 0);

        let first = SendMessageW(self.list, LB_GETTOPINDEX, 0, 0);
        SendMessageW(self.list, WM_SETREDRAW, 0, 0);
        SendMessageW(self.list, LB_RESETCONTENT, 0, 0);
        self.visible_threads.clear();

        for real_idx in self.model.inbox_order() {
            let thread = &self.model.threads[real_idx];
            if self.filter_mode == 1 && thread.platform != "messenger" { continue; }
            if self.filter_mode == 2 && thread.platform != "zalo" { continue; }
            let preview_raw = thread.messages.last().map(|m| {
                let body = m.text.replace(['\r', '\n'], " ");
                if m.own { format!("Bạn: {body}") } else { body }
            }).unwrap_or_else(|| "Chưa có tin nhắn".into());
            if !query.is_empty() {
                let match_title = thread.title.to_lowercase().contains(&query);
                let match_prev = preview_raw.to_lowercase().contains(&query);
                if !match_title && !match_prev { continue; }
            }

            let multiple_accounts = self.model.threads.iter().any(|t| t.platform == thread.platform && t.account_id != thread.account_id);
            let account = if multiple_accounts { format!(" [{}]", thread.account_id) } else { String::new() };
            let time_s = thread.messages.last().map(|m| format_time(m.timestamp)).unwrap_or_default();
            let last_status = thread.messages.last().map(|m| m.status.as_str()).unwrap_or("");
            let status_flag = if last_status == "Chưa xác nhận gửi" { "err" } else { "ok" };
            let plat_label = format!("{}{}", if thread.platform == "zalo" { "Zalo" } else { "Messenger" }, account);
            let label = format!("{}\n{}\n{}\n{}\n{}",
                thread.title.replace(['\r', '\n'], " "),
                plat_label,
                time_s,
                status_flag,
                preview_raw.chars().take(160).collect::<String>());
            SendMessageW(self.list, LB_ADDSTRING, 0, wide(&label).as_ptr() as isize);
            self.visible_threads.push(real_idx);
        }

        if let Some(sel_real) = self.selected {
            if let Some(lb_idx) = self.visible_threads.iter().position(|&idx| idx == sel_real) {
                SendMessageW(self.list, LB_SETCURSEL, lb_idx, 0);
            }
            self.render_chat(false);
        } else {
            self.render_chat(false);
        }

        SendMessageW(self.list, LB_SETTOPINDEX, first.max(0) as usize, 0);
        SendMessageW(self.list, WM_SETREDRAW, 1, 0);

        let is_empty = self.visible_threads.is_empty();
        if let Some(st) = get_chat_state(self.chat) {
            st.search_empty = is_empty;
            st.total_threads = all_count;
        }
        ShowWindow(self.list, if is_empty { SW_HIDE } else { SW_SHOW });
        InvalidateRect(self.list, null(), 0);
        InvalidateRect(self.hwnd, null(), 0);
    }

    unsafe fn render_chat(&mut self, restore_draft: bool) {
        self.sync_web_snapshot();
        if self.webview_active() { return; }

        if let Some(thread) = self.selected.and_then(|i| self.model.threads.get(i)) {
            EnableWindow(self.compose, 1);
            let multiple_accounts = self.model.threads.iter().any(|t| t.platform == thread.platform && t.account_id != thread.account_id);
            let account = if multiple_accounts { thread.account_id.clone() } else { String::new() };
            let online = self.online.get(&thread.platform).copied().unwrap_or(false);

            if let Some(st) = get_chat_state(self.chat) {
                let thread_changed = !st.has_thread || st.title != thread.title || st.platform != thread.platform;
                let msg_added = thread.messages.len() != st.messages.len();
                st.has_thread = true;
                st.platform = thread.platform.clone();
                st.title = thread.title.clone();
                st.account = account;
                st.online = online;
                st.messages = thread.messages.clone();
                if thread_changed {
                    st.selected_msg = None;
                    st.copied_msg = None;
                }
                if thread_changed || msg_added {
                    st.scroll_y = 1_000_000;
                }
            }
            if restore_draft { text(self.compose, &thread.draft); }
            EnableWindow(self.send_button, (!thread.messages.iter().any(|m| m.status == "Đang gửi")) as i32);
        } else {
            EnableWindow(self.compose, 0);
            EnableWindow(self.send_button, 0);
            if let Some(st) = get_chat_state(self.chat) {
                st.has_thread = false;
                st.messages.clear();
                st.scroll_y = 0;
            }
        }
        InvalidateRect(self.chat, null(), 0);
        InvalidateRect(self.send_button, null(), 0);
        InvalidateRect(self.hwnd, null(), 0);
    }

    unsafe fn save_draft(&mut self) {
        if self.webview_active() { return; }
        if let Some(thread) = self.selected.and_then(|i| self.model.threads.get_mut(i)) { thread.draft = input(self.compose); }
    }
    fn write(&mut self, platform: &str, value: &Value) -> std::io::Result<()> {
        let worker = self.workers.get_mut(platform).ok_or_else(|| std::io::Error::other("Connector not started"))?;
        worker.commands.try_send(value.clone()).map_err(|_| std::io::Error::other("Connector queue unavailable"))
    }
    unsafe fn start(&mut self, platform: &str, resume: bool) {
        self.save_draft();
        self.model.fail_pending(platform);
        self.online.insert(platform.into(), false);
        self.render_chat(false);
        if let Some(old) = self.workers.remove(platform) {
            self.reaping.retain(|cleanup| !cleanup.is_finished());
            self.reaping.push(thread::spawn(move || drop(old)));
        }
        self.generation += 1;
        let generation = self.generation;
        let mut command = if platform == "zalo" {
            let mut c = Command::new("node.exe");
            c.arg(self.root.join("workers/zalo/worker.mjs")); c
        } else { Command::new(self.root.join("bin/messenger-browser.exe")) };
        command.current_dir(&self.root).env("CHATHUB_DATA", &self.data)
            .creation_flags(CREATE_NO_WINDOW_FLAG).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let profile = if platform == "messenger" {
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
            let path = self.data.join(format!("messenger-login-{}-{stamp}", std::process::id()));
            if std::fs::create_dir(&path).is_err() { self.update_status(platform, "Không tạo được thư mục đăng nhập riêng."); return }
            command.env("CHATHUB_BROWSER_PROFILE", &path); Some(path)
        } else { None };
        let Ok(mut child) = command.spawn() else { if let Some(p) = profile { let _ = std::fs::remove_dir(p); } self.update_status(platform, "Không chạy được bộ kết nối; xem README và chạy build.ps1."); return };
        if AssignProcessToJobObject(self.job, child.as_raw_handle()) == 0 {
            let _ = child.kill(); let _ = child.wait(); if let Some(p) = profile { let _ = std::fs::remove_dir(p); } self.update_status(platform, "Không bảo vệ được vòng đời bộ kết nối; đã dừng."); return
        }
        let Ok(job) = worker_job(child.as_raw_handle()) else { let _ = child.kill(); let _ = child.wait(); if let Some(p) = profile { let _ = std::fs::remove_dir(p); } self.update_status(platform, "Không tạo được nhóm tiến trình đăng nhập riêng."); return };
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { CloseHandle(job); let _ = child.kill(); let _ = child.wait(); if let Some(p) = profile { let _ = std::fs::remove_dir(p); } return };
        let (commands, command_rx) = mpsc::sync_channel::<Value>(16);
        self.workers.insert(platform.into(), Worker { child, commands, generation, job: job as usize, profile });
        let writer_events = self.tx.clone(); let writer_name = platform.to_owned();
        thread::spawn(move || {
            for command in command_rx {
                let result = serde_json::to_writer(&mut stdin, &command).map_err(std::io::Error::other)
                    .and_then(|_| stdin.write_all(b"\n")).and_then(|_| stdin.flush());
                if result.is_err() {
                    let _ = writer_events.send(json!({"event":"worker_exit","platform":writer_name,"_generation":generation}));
                    break
                }
            }
        });
        let sender = self.tx.clone(); let name = platform.to_owned();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut frame = Vec::new();
                let read = (&mut reader).take(2_000_001).read_until(b'\n', &mut frame);
                match read {
                    Ok(0) | Err(_) => break,
                    Ok(n) if n > 2_000_000 || frame.last() != Some(&b'\n') => {
                        let _ = sender.send(json!({"event":"error","platform":name,"text":"Bộ kết nối trả dữ liệu quá lớn hoặc lỗi giao thức.","_generation":generation})); break;
                    }
                    _ => {}
                }
                if let Ok(mut value) = serde_json::from_slice::<Value>(&frame) {
                    if !value.is_object() { continue }
                    value["platform"] = json!(name);
                    value["_generation"] = json!(generation);
                    if sender.send(value).is_err() { break }
                }
            }
            let _ = sender.send(json!({"event":"worker_exit","platform":name,"_generation":generation}));
        });
        let session = self.data.join(format!("{platform}.session"));
        let value = if resume {
            match secure::load(&session).and_then(|data| serde_json::from_slice::<Value>(&data).map_err(std::io::Error::other)) {
                Ok(session) => json!({"cmd":"resume","session":session}),
                Err(_) => { self.update_status(platform, "Không đọc được phiên đã lưu. Bấm nút kết nối để đăng nhập lại."); return }
            }
        } else { json!({"cmd":"login"}) };
        if self.write(platform, &value).is_err() { self.update_status(platform, "Không gửi được lệnh đăng nhập."); }
        else { self.update_status(platform, "Đang mở kết nối trực tiếp…"); }
    }
    unsafe fn close_auth(&mut self) {
        self.auth.open = false;
        ShowWindow(self.auth.hwnd, SW_HIDE);
        for hwnd in self.auth.children.drain(..) { DestroyWindow(hwnd); }
        self.auth.edits.clear();
        if !self.auth.bitmap.is_null() { DeleteObject(self.auth.bitmap); self.auth.bitmap = null_mut(); }
        self.sync_web_snapshot();
    }
    unsafe fn cancel_auth(&mut self) {
        if self.auth.browser { let _ = self.write("messenger", &json!({"cmd":"cancel_login"})); }
        self.close_auth();
    }
    unsafe fn auth_view(&mut self, platform: &str, event: &Value) {
        self.close_auth();
        self.auth.open = true;
        self.auth.seq += 1;
        self.auth.platform = platform.into();
        self.auth.browser = event["step"]["type"] == "browser";
        self.auth.history = event["history"].as_bool().unwrap_or(false);
        self.auth.account_id = event["account_id"].as_str().unwrap_or("").to_string();
        self.auth.is_qr = event["event"] == "qr";
        self.auth.is_error = event["event"] == "error" || event["step"]["type"] == "notice";
        self.auth.instructions = event["text"].as_str().or(event["step"]["instructions"].as_str()).unwrap_or("Đăng nhập trực tiếp; không gửi mật khẩu qua chat.").to_string();
        self.auth.submit_label = event["step"]["submit_label"].as_str().unwrap_or("Tôi đã đăng nhập").to_string();
        self.auth.fields_json = event["step"]["user_input"]["fields"].as_array().cloned().unwrap_or_default();
        self.sync_web_snapshot();

        if self.webview_active() { return; }

        let p_label = if platform == "zalo" { "Zalo" } else { "Messenger" };
        text(self.auth.hwnd, &if self.auth.history {"Khôi phục lịch sử Messenger — ChatHub".into()} else {format!("Đăng nhập {p_label} — ChatHub")});
        if self.auth.is_qr {
            let path = self.data.join("zalo-qr.png");
            let mut image = null_mut();
            if GdipCreateBitmapFromFile(wide(&path.to_string_lossy()).as_ptr(), &mut image) == 0 {
                let mut bitmap = null_mut();
                if GdipCreateHBITMAPFromBitmap(image, &mut bitmap, 0xffffffff) == 0 {
                    let qr = control(self.auth.hwnd, "STATIC", "", 14 | 0x200, 0);
                    MoveWindow(qr, scale(145), scale(210), scale(280), scale(280), 1);
                    SendMessageW(qr, STM_SETIMAGE, IMAGE_BITMAP as usize, bitmap as isize);
                    self.auth.bitmap = bitmap; self.auth.children.push(qr);
                }
                GdipDisposeImage(image);
            }
        } else if !self.auth.is_error {
            let mut y = 204;
            if let Some(fields) = event["step"]["user_input"]["fields"].as_array() {
                if fields.len() > 6 { self.update_status(platform, "Bước đăng nhập có quá nhiều trường; bản thử chưa hỗ trợ."); return }
                for field in fields {
                    let id = field["id"].as_str().unwrap_or("");
                    if id.is_empty() { continue }
                    let name = field["name"].as_str().unwrap_or(id);
                    let label = control(self.auth.hwnd, "STATIC", name, 0, 0);
                    MoveWindow(label, scale(32), scale(y), scale(506), scale(22), 1); self.auth.children.push(label);
                    let mut style = WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32;
                    if field["type"].as_str().unwrap_or("").contains("password") { style |= ES_PASSWORD as u32; }
                    let edit = control(self.auth.hwnd, "EDIT", field["default_value"].as_str().unwrap_or(""), style, 210 + self.auth.edits.len());
                    MoveWindow(edit, scale(32), scale(y + 24), scale(506), scale(30), 1);
                    SendMessageW(edit, EM_SETLIMITTEXT, 4096, 0);
                    self.auth.children.push(edit); self.auth.edits.push((id.into(), edit)); y += 62;
                }
            }
            let submit = control(self.auth.hwnd, "BUTTON", &self.auth.submit_label, WS_TABSTOP | BS_OWNERDRAW as u32, AUTH_SUBMIT);
            MoveWindow(submit, scale(32), scale(522), scale(210), scale(42), 1); self.auth.children.push(submit);
        }
        let cancel = control(self.auth.hwnd, "BUTTON", "Đóng", WS_TABSTOP | BS_OWNERDRAW as u32, AUTH_CANCEL);
        MoveWindow(cancel, scale(418), scale(522), scale(120), scale(42), 1); self.auth.children.push(cancel);
        for child in &self.auth.children { SendMessageW(*child, WM_SETFONT, self.font as usize, 1); }
        InvalidateRect(self.auth.hwnd, null(), 1);
        if self.auth.browser { ShowWindow(self.auth.hwnd, SW_SHOWNOACTIVATE); } else { ShowWindow(self.auth.hwnd, SW_SHOW); SetForegroundWindow(self.auth.hwnd); }
        if let Some((_, edit)) = self.auth.edits.first() { SetFocus(*edit); }
    }
    unsafe fn handle_ui_action(&mut self, payload: &Value) {
        match payload["action"].as_str().unwrap_or("") {
            "restore_history" => {let _ = self.write("messenger", &json!({"cmd":"history"}));}
            "refresh_avatars" => {let _ = self.write("messenger", &json!({"cmd":"refresh_metadata"}));}
            "fetch_older" | "history_latest" => {
                let platform = payload["platform"].as_str().unwrap_or("messenger");
                let account = payload["account_id"].as_str().unwrap_or("");
                let id = payload["thread_id"].as_str().unwrap_or("");
                let valid = self.model.threads.iter().any(|t| t.platform == platform && t.account_id == account && t.id == id);
                if !valid { return; }
                let mut command = payload.clone();
                command["platform"] = json!(platform);
                command["thread_type"] = json!(self.model.threads.iter().find(|t|t.platform==platform && t.account_id==account && t.id==id).unwrap().kind);
                if payload["action"] == "history_latest" {
                    command["event"] = json!("history_latest");
                    let _ = self.model.apply(&command);
                } else {
                    let before = payload["before"].as_i64().unwrap_or(0);
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
                    if before <= 0 || before > now + 86_400_000 { return; }
                    if self.model.threads.iter().any(|t| t.history.loading) { return; }
                    self.request += 1;
                    command["request_id"] = json!(format!("older-{}-{}",std::process::id(),self.request));
                    command["event"] = json!("history_page_start");
                    let _ = self.model.apply(&command);
                    command["cmd"] = json!("fetch_older");
                    if self.write(platform, &command).is_err() {
                        command["event"] = json!("history_page");
                        command["error"] = json!("Kênh nhắn tin chưa kết nối. Đang giữ nguyên lịch sử.");
                        let _ = self.model.apply(&command);
                    }
                }
                self.sync_web_snapshot();
            }
            "fetch_history" => {
                if let Some(idx) = payload["index"].as_u64().map(|i| i as usize) {
                    if let Some(t) = self.model.threads.get(idx) {
                        let platform=t.platform.clone();
                        let cmd=json!({"cmd":"fetch_history","account_id":t.account_id,"thread_id":t.id,"thread_type":t.kind});
                        let _ = self.write(&platform, &cmd);
                    }
                }
            }
            "connect" => {
                let platform = payload["platform"].as_str().unwrap_or("");
                if matches!(platform, "zalo" | "messenger") { self.start(platform, false); }
            }
            "draft" => {
                if let Some(idx) = payload["index"].as_u64().map(|i| i as usize) {
                    if let Some(t) = self.model.threads.get_mut(idx) {
                        t.draft = payload["text"].as_str().unwrap_or("").to_string();
                        self.sync_web_snapshot();
                    }
                }
            }
            "send" => {
                if let Some(idx) = payload["index"].as_u64().map(|i| i as usize) {
                    self.selected = Some(idx);
                    let txt = payload["text"].as_str().unwrap_or("");
                    self.send_text(idx, txt);
                }
            }
            "auth_submit" => {
                if !self.auth.open || payload["seq"].as_u64() != Some(self.auth.seq) { return; }
                let fields = payload["fields"].clone();
                let platform = self.auth.platform.clone();
                let cmd = if self.auth.history { "restore_history" } else { "auth" };
                if self.write(&platform, &json!({"cmd":cmd,"account_id":self.auth.account_id,"fields":fields})).is_err() {
                    self.update_status(&platform, "Không gửi được bước đăng nhập. Hãy thử lại.");
                    return;
                }
                self.close_auth();
                self.update_status(&platform, "Đang xác minh đăng nhập…");
            }
            "auth_cancel" => self.cancel_auth(),
            "copy" => {
                if let Some(txt) = payload["text"].as_str() {
                    let _ = copy_to_clipboard(self.hwnd, txt);
                }
            }
            _ => {}
        }
    }
    unsafe fn event(&mut self, event: Value) {
        if event["event"] == "_ui_action" {
            self.handle_ui_action(&event["payload"]);
            return;
        }
        let platform = event["platform"].as_str().unwrap_or("").to_owned();
        if event["_generation"].as_u64() != self.workers.get(&platform).map(|w| w.generation) { return }
        let online = chat_hub::model::connection_state(self.online.get(&platform).copied().unwrap_or(false), event["event"].as_str().unwrap_or(""));
        self.online.insert(platform.clone(), online);
        match event["event"].as_str().unwrap_or("") {
            "message" | "thread" | "contact" | "reaction" | "history_page" | "history_available" => {
                if self.model.apply(&event).is_ok() { self.dirty = true; }
            }
            "session" => {
                let mut saved = false;
                if let Ok(data) = serde_json::to_vec(&event["session"]) {
                    saved = secure::save(&self.data.join(format!("{platform}.session")), &data).is_ok();
                    if !saved { self.update_status(&platform, "Đã nhận phiên nhưng không lưu được an toàn; lần sau cần đăng nhập lại."); }
                }
                if let Some(request) = event["request_id"].as_str() {
                    let _ = self.write(&platform,&json!({"cmd":"session_saved","request_id":request,"account_id":event["account_id"],"success":saved}));
                }
            }
            "history_done" => {
                if self.auth.history && self.auth.platform == platform { self.close_auth(); }
                self.update_status(&platform,event["text"].as_str().unwrap_or("Đã mở bộ nhớ an toàn."));
            }
            "qr" | "login" => self.auth_view(&platform, &event),
            "connected" => {
                if self.auth.platform == platform { self.close_auth(); }
                if platform == "zalo" { let _ = std::fs::remove_file(self.data.join("zalo-qr.png")); }
                self.update_status(&platform, event["text"].as_str().unwrap_or("Đã kết nối."));
                self.render_chat(false);
            }
            "status" | "error" | "offline" => {
                self.update_status(&platform, event["text"].as_str().unwrap_or("Lỗi kết nối."));
                if platform == "messenger" && event["event"] == "error" { self.auth_view(&platform, &event); }
                self.render_chat(false);
            }
            "sent" | "send_error" => {
                self.save_draft();
                let request = event["request_id"].as_str().unwrap_or("");
                self.model.ack(request, if event["event"] == "sent" { event["id"].as_str() } else { None });
                self.dirty = true;
                self.render_chat(true);
                if event["event"] == "send_error" { self.update_status(&platform, event["text"].as_str().unwrap_or("Chưa xác nhận gửi.")); }
            }
            "worker_exit" => {
                self.save_draft();
                if self.auth.platform == platform && (platform != "messenger" || self.auth.browser) { self.close_auth(); }
                if let Some(worker) = self.workers.remove(&platform) {
                    self.reaping.retain(|cleanup| !cleanup.is_finished());
                    self.reaping.push(thread::spawn(move || drop(worker)));
                }
                self.update_status(&platform, "Bộ kết nối đã dừng. Bấm kết nối để đăng nhập lại.");
                self.model.fail_pending(&platform);
                self.dirty = true;
                self.render_chat(true);
            }
            _ => {}
        }
    }
    unsafe fn send_text(&mut self, index: usize, value: &str) {
        let Some(t) = self.model.threads.get(index) else { self.set_banner("Chọn một hội thoại bên trái trước khi gửi tin nhắn."); return };
        let platform = t.platform.clone();
        if !self.online.get(&platform).copied().unwrap_or(false) {
            self.set_banner("Kênh này chưa kết nối. Hãy đăng nhập và chờ kết nối trước khi gửi."); return
        }
        self.request += 1;
        let request_id = format!("send-{}-{}", std::process::id(), self.request);
        match self.model.queue(index, &request_id, value) {
            Ok(command) => {
                let platform = command["platform"].as_str().unwrap_or("");
                if self.write(platform, &command).is_err() {
                    self.model.ack(&request_id, None);
                    self.update_status(platform, "Chưa kết nối; giữ bản nháp. Bấm nút nền tảng để đăng nhập.");
                } else if !self.webview_active() {
                    text(self.compose, "");
                }
                self.dirty = true;
                self.render_chat(false);
            }
            Err(error) => self.set_banner(error),
        }
    }
    unsafe fn send(&mut self) {
        let Some(index) = self.selected else { self.set_banner("Chọn một hội thoại bên trái trước khi gửi tin nhắn."); return };
        let value = input(self.compose);
        self.send_text(index, &value);
    }
}

unsafe fn paint_auth_window(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = mem::zeroed();
    let screen_dc = BeginPaint(hwnd, &mut ps);
    let mut r: RECT = mem::zeroed();
    GetClientRect(hwnd, &mut r);
    let (w, h) = (r.right.max(1), r.bottom.max(1));

    let dc = CreateCompatibleDC(screen_dc);
    let bmp = CreateCompatibleBitmap(screen_dc, w, h);
    let old_bmp = SelectObject(dc, bmp as HGDIOBJ);

    fill_rect_color(dc, RECT { left: 0, top: 0, right: w, bottom: h }, SUBTLE_BG);
    fill_rect_color(dc, RECT { left: 0, top: 0, right: w, bottom: scale(80) }, WHITE);
    fill_rect_color(dc, RECT { left: 0, top: scale(80), right: w, bottom: scale(81) }, BORDER);
    fill_rect_color(dc, RECT { left: 0, top: scale(508), right: w, bottom: scale(509) }, BORDER);
    fill_rect_color(dc, RECT { left: 0, top: scale(509), right: w, bottom: h }, WHITE);

    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const App;
    if !app_ptr.is_null() {
        let app = &*app_ptr;
        let is_zalo = app.auth.platform == "zalo";
        let p_name = if is_zalo { "Zalo cá nhân" } else { "Messenger cá nhân" };
        let p_col = if is_zalo { ZALO_BLUE } else { META_BLUE };

        let badge = RECT { left: scale(24), top: scale(18), right: scale(68), bottom: scale(62) };
        aa_round(dc, badge, Some(p_col), None, scale(12));

        if let Some(st) = get_chat_state(app.chat) {
            let f = st.fonts;
            let old_f = SelectObject(dc, f.section as HGDIOBJ);
            draw_label(dc, if is_zalo { "Z" } else { "M" }, badge, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

            draw_label(dc, &format!("Kết nối tài khoản {p_name}"), RECT { left: scale(82), top: scale(18), right: w - scale(24), bottom: scale(42) }, INK, DT_SINGLELINE);
            SelectObject(dc, f.small as HGDIOBJ);
            draw_label(dc, "Xác thực trực tiếp và mã hóa phiên lưu cục bộ trên Windows", RECT { left: scale(82), top: scale(42), right: w - scale(24), bottom: scale(64) }, MUTED, DT_SINGLELINE);

            let info_r = RECT { left: scale(24), top: scale(94), right: w - scale(24), bottom: scale(190) };
            aa_round(dc, info_r, Some(BRAND_TINT), Some((BRAND_BORDER, 1.0)), scale(12));
            SelectObject(dc, f.body as HGDIOBJ);
            draw_label(dc, &app.auth.instructions, RECT { left: info_r.left + scale(16), top: info_r.top + scale(12), right: info_r.right - scale(16), bottom: info_r.bottom - scale(12) }, INK_SECOND, DT_WORDBREAK);

            if app.auth.is_qr {
                let qr_card = RECT { left: scale(133), top: scale(198), right: scale(437), bottom: scale(502) };
                aa_round(dc, qr_card, Some(WHITE), Some((p_col, 2.0)), scale(16));
            }
            SelectObject(dc, old_f);
        }
    }

    BitBlt(screen_dc, 0, 0, w, h, dc, 0, 0, SRCCOPY);
    SelectObject(dc, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(dc);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn auth_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_PAINT { paint_auth_window(hwnd); return 0; }
    if msg == WM_ERASEBKGND { return 1; }
    if msg == WM_DRAWITEM { draw_item(&*(lp as *const DRAWITEMSTRUCT)); return 1; }
    if msg == WM_CTLCOLORSTATIC {
        let dc = wp as HDC;
        SetTextColor(dc, INK_SECOND);
        SetBkColor(dc, SUBTLE_BG);
        SetDCBrushColor(dc, SUBTLE_BG);
        return GetStockObject(DC_BRUSH) as isize;
    }
    if msg != WM_CLOSE && !(msg == WM_COMMAND && matches!(wp & 0xffff, AUTH_CANCEL | AUTH_SUBMIT)) {
        return DefWindowProcW(hwnd, msg, wp, lp)
    }
    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if !app_ptr.is_null() {
        let app = &mut *app_ptr;
        match msg {
            WM_CLOSE => { app.cancel_auth(); return 0 }
            WM_COMMAND => {
                match wp & 0xffff {
                    AUTH_CANCEL => app.cancel_auth(),
                    AUTH_SUBMIT => {
                        let fields: serde_json::Map<String, Value> = app.auth.edits.iter().map(|(id, edit)| (id.clone(), json!(input(*edit)))).collect();
                        let platform = app.auth.platform.clone();
                        let cmd = if app.auth.history {"restore_history"} else {"auth"};
                        if app.write(&platform, &json!({"cmd":cmd,"account_id":app.auth.account_id,"fields":fields})).is_err() { app.update_status(&platform, "Không gửi được bước đăng nhập. Hãy thử lại."); return 0 }
                        for (_, edit) in &app.auth.edits { text(*edit, ""); }
                        app.close_auth();
                        app.update_status(&platform, "Đang xác minh đăng nhập…");
                    }
                    _ => {}
                }
                return 0
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_CLOSE { DestroyWindow(hwnd); return 0 }
    if msg == WM_DESTROY { KillTimer(hwnd, TIMER); PostQuitMessage(0); return 0 }
    if msg == WM_PAINT { paint_main_window(hwnd); return 0 }
    if msg == WM_ERASEBKGND { return 1 }
    if msg == WM_GETMINMAXINFO {
        let limits = &mut *(lp as *mut MINMAXINFO);
        limits.ptMinTrackSize = POINT { x: scale(920), y: scale(640) }; return 0
    }
    if msg == WM_MEASUREITEM {
        let item = &mut *(lp as *mut MEASUREITEMSTRUCT);
        if item.CtlID as usize == THREADS { item.itemHeight = scale(72) as u32; return 1 }
    }
    if msg == WM_DRAWITEM { draw_item(&*(lp as *const DRAWITEMSTRUCT)); return 1 }
    if matches!(msg, WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX) {
        let dc = wp as HDC;
        let id = GetDlgCtrlID(lp as HWND) as usize;
        let color = if matches!(id, COMPOSE_EDIT | SEARCH_EDIT) { INPUT_BG } else { WHITE };
        SetTextColor(dc, INK);
        SetBkColor(dc, color);
        SetDCBrushColor(dc, color);
        return GetStockObject(DC_BRUSH) as isize
    }
    let command = wp & 0xffff;
    let notify = (wp >> 16) as u32;
    let is_cmd = msg == WM_COMMAND && (
        matches!(command, CONNECT_ZALO | CONNECT_META | SEND | FILTER_ALL | FILTER_META | FILTER_ZALO)
        || (command == THREADS && notify == LBN_SELCHANGE)
        || (command == SEARCH_EDIT && notify == EN_CHANGE)
    );
    if !matches!(msg, WM_SIZE | WM_TIMER) && !is_cmd {
        return DefWindowProcW(hwnd, msg, wp, lp)
    }
    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if !app_ptr.is_null() {
        let app = &mut *app_ptr;
        match msg {
            WM_SIZE => { app.layout(); return 0 }
            WM_COMMAND => {
                match command {
                    CONNECT_ZALO => app.start("zalo", false),
                    CONNECT_META => app.start("messenger", false),
                    SEND => app.send(),
                    FILTER_ALL => { app.save_draft(); app.filter_mode = 0; app.render(); }
                    FILTER_META => { app.save_draft(); app.filter_mode = 1; app.render(); }
                    FILTER_ZALO => { app.save_draft(); app.filter_mode = 2; app.render(); }
                    SEARCH_EDIT if notify == EN_CHANGE => { app.save_draft(); app.render(); }
                    THREADS if notify == LBN_SELCHANGE => {
                        app.save_draft();
                        let lb_index = SendMessageW(app.list, LB_GETCURSEL, 0, 0);
                        app.selected = if lb_index < 0 { None } else { app.visible_threads.get(lb_index as usize).copied() };
                        app.render_chat(true);
                    }
                    _ => {}
                }
                return 0
            }
            WM_TIMER if wp == TIMER => {
                app.save_draft();
                for _ in 0..250 { match app.rx.try_recv() { Ok(event) => app.event(event), Err(_) => break } }
                if app.dirty { app.dirty = false; app.render(); }
                return 0
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

pub fn run() { unsafe { run_native(); } }

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use std::time::{Duration,Instant};

    #[test]
    #[ignore]
    fn worker_fixture() {
        let role=std::env::var("CHATHUB_FIXTURE_ROLE").unwrap_or_default();
        let marker=PathBuf::from(std::env::var_os("CHATHUB_FIXTURE_MARKER").unwrap());
        if role=="graceful" {
            for line in std::io::stdin().lock().lines() {
                if line.unwrap_or_default().contains("shutdown") {std::fs::write(marker,b"closed").unwrap();return}
            }
        } else {
            if role=="stuck" {
                let mut gate=String::new();std::io::stdin().read_line(&mut gate).unwrap();
                let leaf=Command::new(std::env::current_exe().unwrap()).args(["--ignored","--exact","ui::lifecycle_tests::worker_fixture","--nocapture"])
                    .env("CHATHUB_FIXTURE_ROLE","leaf").env("CHATHUB_FIXTURE_MARKER",marker.with_extension("leaf"))
                    .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
                std::fs::write(marker.with_extension("pid"),leaf.id().to_string()).unwrap();
            }
            std::fs::write(marker,b"ready").unwrap();
            thread::sleep(Duration::from_secs(30));
        }
    }

    #[test]
    fn stopping_worker_requests_shutdown_then_cleans_owned_profile() {unsafe{ check_stop(false); }}
    #[test]
    fn stuck_worker_is_terminated_and_owned_profile_is_cleaned() {unsafe{ check_stop(true); }}

    unsafe fn check_stop(stuck:bool) {
        let root=std::env::temp_dir().join(format!("chathub-lifecycle-{}-{}",std::process::id(),if stuck {"stuck"} else {"graceful"}));
        std::fs::create_dir_all(&root).unwrap();
        let profile=root.join("messenger-login-test");std::fs::create_dir(&profile).unwrap();
        let marker=root.join("marker");
        let mut child=Command::new(std::env::current_exe().unwrap()).args(["--ignored","--exact","ui::lifecycle_tests::worker_fixture","--nocapture"])
            .env("CHATHUB_FIXTURE_ROLE",if stuck {"stuck"} else {"graceful"}).env("CHATHUB_FIXTURE_MARKER",&marker)
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let job=worker_job(child.as_raw_handle()).unwrap();
        let process=OpenProcess(PROCESS_SYNCHRONIZE,0,child.id());
        let mut stdin=child.stdin.take().unwrap();
        if stuck {writeln!(stdin,"start").unwrap();}
        let (commands,rx)=mpsc::sync_channel::<Value>(16);
        thread::spawn(move||for value in rx {let _=writeln!(stdin,"{value}");});
        if stuck {let deadline=Instant::now()+Duration::from_secs(3);while !marker.exists()&&Instant::now()<deadline {thread::sleep(Duration::from_millis(10));}assert!(marker.exists());}
        let descendant=if stuck {let id=std::fs::read_to_string(marker.with_extension("pid")).unwrap().parse().unwrap();OpenProcess(PROCESS_SYNCHRONIZE,0,id)} else {null_mut()};
        let worker=Worker{child,commands,generation:0,job:job as usize,profile:Some(profile.clone())};
        drop(worker);
        assert_eq!(WaitForSingleObject(process,1000),WAIT_OBJECT_0,"worker survived shutdown");CloseHandle(process);
        if stuck {assert!(!descendant.is_null());assert_eq!(WaitForSingleObject(descendant,1000),WAIT_OBJECT_0,"browser descendant survived worker shutdown");CloseHandle(descendant);}
        assert!(!profile.exists(),"owned temporary browser profile remains");
        if !stuck {assert_eq!(std::fs::read(&marker).unwrap(),b"closed","graceful shutdown was skipped");}
        std::fs::remove_dir_all(root).unwrap();
    }
}

unsafe fn run_native() {
    SetProcessDPIAware();
    let instance = GetModuleHandleW(null());

    let main_class = wide("ChatHubNative");
    let auth_class = wide("ChatHubAuth");
    let chat_class = wide("ChatHubChatView");

    let mut wc: WNDCLASSW = mem::zeroed();
    wc.hInstance = instance;
    wc.lpszClassName = main_class.as_ptr();
    wc.lpfnWndProc = Some(window_proc);
    wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
    wc.hbrBackground = (COLOR_WINDOW + 1) as HBRUSH;
    if RegisterClassW(&wc) == 0 { return }

    wc.lpszClassName = auth_class.as_ptr();
    wc.lpfnWndProc = Some(auth_proc);
    if RegisterClassW(&wc) == 0 { return }

    wc.style = CS_DBLCLKS;
    wc.lpszClassName = chat_class.as_ptr();
    wc.lpfnWndProc = Some(chat_proc);
    if RegisterClassW(&wc) == 0 { return }

    let hwnd = CreateWindowExW(WS_EX_CONTROLPARENT, main_class.as_ptr(), wide("ChatHub — Messenger & Zalo").as_ptr(), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        CW_USEDEFAULT, CW_USEDEFAULT, scale(1180), scale(800), null_mut(), null_mut(), instance, null());
    if hwnd.is_null() { return }
    DwmSetWindowAttribute(hwnd, 35, (&WHITE as *const u32).cast(), 4);
    DwmSetWindowAttribute(hwnd, 36, (&INK as *const u32).cast(), 4);

    let mut gdiplus = 0;
    GdiplusStartup(&mut gdiplus, &GdiStartup { version: 1, callback: null(), suppress_thread: 0, suppress_codecs: 0 }, null_mut());

    let data = match private_data_dir() {
        Ok(data) => data,
        Err(_) => { message(hwnd, "Không tạo được thư mục dữ liệu riêng an toàn. Ứng dụng sẽ dừng."); DestroyWindow(hwnd); return }
    };
    let job = CreateJobObjectW(null(), null());
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = mem::zeroed();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if job.is_null() || SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), mem::size_of_val(&limits) as u32) == 0 {
        message(hwnd, "Không tạo được nhóm tiến trình an toàn."); if !job.is_null() { CloseHandle(job); } DestroyWindow(hwnd); return
    }

    let font = ui_font(15, 400);
    let hero_font = ui_font(22, 700);
    let title_font = ui_font(19, 700);
    let section_font = ui_font(17, 600);
    let bold_font = ui_font(15, 600);
    let small_font = ui_font(13, 400);
    let small_bold_font = ui_font(13, 600);
    let tiny_font = ui_font(11, 600);

    let fonts = UiFonts {
        hero: hero_font,
        title: title_font,
        section: section_font,
        bold: bold_font,
        body: font,
        small: small_font,
        small_bold: small_bold_font,
        tiny: tiny_font,
    };

    let meta_button = control(hwnd, "BUTTON", "Kết nối &Messenger", WS_TABSTOP | BS_OWNERDRAW as u32, CONNECT_META);
    let zalo_button = control(hwnd, "BUTTON", "Kết nối &Zalo", WS_TABSTOP | BS_OWNERDRAW as u32, CONNECT_ZALO);
    let search = control(hwnd, "EDIT", "", WS_TABSTOP | ES_AUTOHSCROLL as u32, SEARCH_EDIT);
    SendMessageW(search, EM_SETLIMITTEXT, 200, 0);

    let filter_all_btn = control(hwnd, "BUTTON", "Tất cả (0)", WS_TABSTOP | BS_OWNERDRAW as u32, FILTER_ALL);
    let filter_meta_btn = control(hwnd, "BUTTON", "Messenger (0)", WS_TABSTOP | BS_OWNERDRAW as u32, FILTER_META);
    let filter_zalo_btn = control(hwnd, "BUTTON", "Zalo (0)", WS_TABSTOP | BS_OWNERDRAW as u32, FILTER_ZALO);
    SetWindowLongPtrW(filter_all_btn, GWLP_USERDATA, 1);

    let list = control(hwnd, "LISTBOX", "Hội thoại Messenger và Zalo", WS_TABSTOP | WS_VSCROLL | LBS_NOTIFY as u32 | LBS_NOINTEGRALHEIGHT as u32 | LBS_OWNERDRAWFIXED as u32 | LBS_HASSTRINGS as u32, THREADS);
    ShowWindow(list, SW_HIDE);

    let chat = control(hwnd, "ChatHubChatView", "Khung nội dung tin nhắn", WS_TABSTOP, CHAT_VIEW);
    let chat_state = Box::new(ChatViewState {
        fonts,
        has_thread: false,
        platform: String::new(),
        title: String::new(),
        account: String::new(),
        online: false,
        meta_state: 0,
        zalo_state: 0,
        banner_status: "Messenger: chưa kết nối   ·   Zalo: chưa kết nối".into(),
        search_empty: true,
        total_threads: 0,
        messages: Vec::new(),
        scroll_y: 0,
        content_height: 0,
        selected_msg: None,
        copied_msg: None,
        bubble_rects: Vec::new(),
    });
    SetWindowLongPtrW(chat, GWLP_USERDATA, Box::into_raw(chat_state) as isize);

    let compose = control(hwnd, "EDIT", "", WS_TABSTOP | ES_MULTILINE as u32 | ES_AUTOVSCROLL as u32 | ES_WANTRETURN as u32, COMPOSE_EDIT);
    EnableWindow(compose, 0);
    SendMessageW(compose, EM_SETLIMITTEXT, 20_000, 0);

    let send_button = control(hwnd, "BUTTON", "&Gửi  ➤", WS_TABSTOP | BS_OWNERDRAW as u32, SEND);
    EnableWindow(send_button, 0);

    let auth_hwnd = CreateWindowExW(WS_EX_CONTROLPARENT, auth_class.as_ptr(), wide("Đăng nhập — ChatHub").as_ptr(), WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
        CW_USEDEFAULT, CW_USEDEFAULT, scale(570), scale(615), hwnd, null_mut(), instance, null());
    DwmSetWindowAttribute(auth_hwnd, 35, (&WHITE as *const u32).cast(), 4);
    DwmSetWindowAttribute(auth_hwnd, 36, (&INK as *const u32).cast(), 4);

    let (tx, rx) = mpsc::channel();
    let root = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)).unwrap_or_default();
    let shared_state = Arc::new(Mutex::new(json!({})));

    let token = format!("ch-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    let demo_flag = if std::env::args().any(|a| a == "--demo") { "&demo=1" } else { "" };
    let fallback_controls = vec![meta_button, zalo_button, search, filter_all_btn, filter_meta_btn, filter_zalo_btn, list, chat, compose, send_button];
    let webview_host = if !std::env::args().any(|a| a == "--native-only") {
        if let Some(port) = start_ui_server(root.clone(), data.clone(), token.clone(), Arc::clone(&shared_state), tx.clone(), hwnd as isize) {
            let url = format!("http://127.0.0.1:{port}/?token={token}{demo_flag}");
            let wv_data = data.join("webview2-ui");
            let _ = std::fs::create_dir_all(&wv_data);
            init_webview2(hwnd, &wv_data, &url, fallback_controls)
        } else { null_mut() }
    } else { null_mut() };

    let mut app = Box::new(App {
        hwnd, list, chat, compose, search, zalo_button, meta_button, send_button,
        filter_all_btn, filter_meta_btn, filter_zalo_btn, filter_mode: 0, visible_threads: Vec::new(),
        webview_host, shared_state,
        model: Model::default(), selected: None, workers: HashMap::new(), reaping: vec![], statuses: HashMap::new(), online: HashMap::new(),
        tx, rx, root, data, job, font,
        extra_fonts: vec![hero_font, title_font, section_font, bold_font, small_font, small_bold_font, tiny_font],
        auth: Auth { hwnd: auth_hwnd, open: false, seq: 0, platform: String::new(), browser: false, history: false, account_id: String::new(), is_qr: false, is_error: false, instructions: String::new(), submit_label: String::new(), fields_json: vec![], edits: vec![], children: vec![], bitmap: null_mut() },
        generation: 0, request: 0, gdiplus, dirty: false,
    });
    let app_ptr: *mut App = &mut *app;
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
    SetWindowLongPtrW(auth_hwnd, GWLP_USERDATA, app_ptr as isize);

    for child in [zalo_button, meta_button, search, filter_all_btn, filter_meta_btn, filter_zalo_btn, list, chat, compose, send_button] {
        SendMessageW(child, WM_SETFONT, font as usize, 1);
    }
    SendMessageW(search, WM_SETFONT, small_font as usize, 1);

    app.layout();
    app.render();
    ShowWindow(hwnd, SW_SHOW);
    SetTimer(hwnd, TIMER, 80, None);
    if !std::env::args().any(|a| a == "--no-resume") {
        for platform in ["messenger", "zalo"] { if app.data.join(format!("{platform}.session")).exists() { app.start(platform, true); } }
    }
    let mut msg: MSG = mem::zeroed();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        let target = if IsWindowVisible(auth_hwnd) != 0 { auth_hwnd } else { hwnd };
        if IsDialogMessageW(target, &msg) == 0 { TranslateMessage(&msg); DispatchMessageW(&msg); }
    }
    SetWindowLongPtrW(auth_hwnd, GWLP_USERDATA, 0);
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    drop(app);
}
