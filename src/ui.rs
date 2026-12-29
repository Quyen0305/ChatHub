#![allow(unsafe_op_in_unsafe_fn)]
use crate::messenger_wv2::{
    McallVideoHub, MessengerCallHost, MessengerCallStartParams, MessengerLoginHost,
    MessengerWv2Event, Wv2Cookie,
};
use chat_hub::{
    call::{
        CallHost, CallManager, CallMode, CallState, CallStatusUpdate, CallTarget,
        IncomingCallInput, build_zalo_call_uri,
    },
    model::{Attachment, CALL_SIGNAL_PREFIX, CoverState, Message, Model, is_call_signal},
    secure,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    ffi::c_void,
    io::{self, BufRead, BufReader, Read, Write},
    mem,
    net::{TcpListener, TcpStream},
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    Security::{Authorization::*, *},
    System::{JobObjects::*, LibraryLoader::*, Memory::*, Threading::*},
    UI::{Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[path = "ui_gallery.rs"]
mod gallery_cache;

const EMBEDDED_UI_HTML: &str = include_str!("ui.html");
const APPEARANCE_PREF: &str = "appearance.pref";
const LAST_CHAT_PREF: &str = "last-chat.pref";
const HOME_NAME_PREF: &str = "home-name.pref";

// The localhost WebView gets a new port (and localStorage origin) at each launch.
fn appearance_query(prefs: &Value) -> Option<String> {
    let theme = match prefs["theme"].as_str()? {
        choice @ ("light" | "dark" | "system") => choice,
        _ => return None,
    };
    let level = prefs["level"].as_u64().filter(|n| *n <= 100 && *n % 5 == 0)?;
    let effects = u8::from(prefs["effects"].as_bool()?);
    let reduce = u8::from(prefs["reduce"].as_bool()?);
    let alerts = u8::from(prefs["alerts"].as_bool()?);
    let mut query = format!("&theme={theme}&level={level}&effects={effects}&reduce={reduce}&alerts={alerts}");
    // Older builds saved just the five fields above.
    match prefs.as_object()?.len() {
        5 => {}
        count @ (9..=11) => {
            let clarity = prefs["clarity"].as_u64().filter(|n| *n <= 100)?;
            let volume = prefs["ambienceVolume"].as_u64().filter(|n| *n <= 100)?;
            let ambience = u8::from(prefs["ambienceOn"].as_bool()?);
            let track = match prefs["musicChoice"].as_str()? {
                choice @ ("sails" | "breeze" | "lights" | "sea") => choice,
                _ => return None,
            };
            query.push_str(&format!("&clarity={clarity}&volume={volume}&ambience={ambience}&track={track}"));
            if count >= 10 {
                let eco = u8::from(prefs["gpuSaver"].as_bool()?);
                query.push_str(&format!("&eco={eco}"));
            }
            if count == 11 {
                let resume = u8::from(prefs["resumeChat"].as_bool()?);
                query.push_str(&format!("&resumeChat={resume}"));
            }
        }
        _ => return None,
    }
    Some(query)
}

fn load_appearance_query(data: &Path) -> String {
    secure::load(&data.join(APPEARANCE_PREF)).ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .and_then(|prefs| appearance_query(&prefs))
        .unwrap_or_default()
}

pub(crate) unsafe fn app_icon() -> HICON {
    let icon = LoadIconW(GetModuleHandleW(null()), 101usize as *const u16);
    if icon.is_null() { LoadIconW(null_mut(), IDI_APPLICATION) } else { icon }
}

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
const TRAY_ICON_ID: u32 = 1;
const WM_TRAYICON: u32 = WM_APP + 1;
const WM_SHOW_CHAT_HUB: u32 = WM_APP + 2;
const WM_EXIT_CHAT_HUB: u32 = WM_APP + 3;
const NIN_BALLOONUSERCLICK: usize = (WM_USER + 5) as usize;
const NIM_ADD: u32 = 0x0000_0000;
const NIM_MODIFY: u32 = 0x0000_0001;
const NIM_DELETE: u32 = 0x0000_0002;
const NIF_MESSAGE: u32 = 0x0000_0001;
const NIF_ICON: u32 = 0x0000_0002;
const NIF_TIP: u32 = 0x0000_0004;
const NIF_INFO: u32 = 0x0000_0010;
const NIIF_INFO: u32 = 0x0000_0001;
const MSG_NOTIFY_COOLDOWN: Duration = Duration::from_millis(1500);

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
#[repr(C)]
struct NotifyIconDataW {
    cb_size: u32,
    hwnd: HWND,
    u_id: u32,
    u_flags: u32,
    u_callback_message: u32,
    h_icon: HICON,
    sz_tip: [u16; 128],
    dw_state: u32,
    dw_state_mask: u32,
    sz_info: [u16; 256],
    u_timeout_or_version: u32,
    sz_info_title: [u16; 64],
    dw_info_flags: u32,
    guid_item: ComGuid,
    h_balloon_icon: HICON,
}
#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        hwnd: HWND,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
    fn Shell_NotifyIconW(dw_message: u32, lp_data: *const NotifyIconDataW) -> i32;
}

type HInternet = *mut c_void;
const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_ADDREQ_FLAG_ADD: u32 = 0x2000_0000;
const WINHTTP_ADDREQ_FLAG_REPLACE: u32 = 0x8000_0000;
const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
const WINHTTP_OPTION_REDIRECT_POLICY_NEVER: u32 = 0;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_CONTENT_TYPE: u32 = 1;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
const MAX_MEDIA_PROXY_BYTES: usize = 8 * 1024 * 1024;

#[link(name = "winhttp")]
unsafe extern "system" {
    fn WinHttpOpen(
        psz_agent_w: *const u16,
        dw_access_type: u32,
        psz_proxy_w: *const u16,
        psz_proxy_bypass_w: *const u16,
        dw_flags: u32,
    ) -> HInternet;
    fn WinHttpSetTimeouts(
        h_internet: HInternet,
        n_resolve_timeout: i32,
        n_connect_timeout: i32,
        n_send_timeout: i32,
        n_receive_timeout: i32,
    ) -> i32;
    fn WinHttpConnect(
        h_session: HInternet,
        pswz_server_name: *const u16,
        n_server_port: u16,
        dw_reserved: u32,
    ) -> HInternet;
    fn WinHttpOpenRequest(
        h_connect: HInternet,
        pwsz_verb: *const u16,
        pwsz_object_name: *const u16,
        pwsz_version: *const u16,
        pwsz_referrer: *const u16,
        ppwsz_accept_types: *const *const u16,
        dw_flags: u32,
    ) -> HInternet;
    fn WinHttpSetOption(
        h_internet: HInternet,
        dw_option: u32,
        lp_buffer: *const c_void,
        dw_buffer_length: u32,
    ) -> i32;
    fn WinHttpAddRequestHeaders(
        h_request: HInternet,
        lpsz_headers: *const u16,
        dw_headers_length: u32,
        dw_modifiers: u32,
    ) -> i32;
    fn WinHttpSendRequest(
        h_request: HInternet,
        lpsz_headers: *const u16,
        dw_headers_length: u32,
        lp_optional: *const c_void,
        dw_optional_length: u32,
        dw_total_length: u32,
        dw_context: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(h_request: HInternet, lp_reserved: *mut c_void) -> i32;
    fn WinHttpQueryHeaders(
        h_request: HInternet,
        dw_info_level: u32,
        pwsz_name: *const u16,
        lp_buffer: *mut c_void,
        lpdw_buffer_length: *mut u32,
        lpdw_index: *mut u32,
    ) -> i32;
    fn WinHttpReadData(
        h_request: HInternet,
        lp_buffer: *mut c_void,
        dw_number_of_bytes_to_read: u32,
        lpdw_number_of_bytes_read: *mut u32,
    ) -> i32;
    fn WinHttpCloseHandle(h_internet: HInternet) -> i32;
}

fn write_utf16_fixed<const N: usize>(dst: &mut [u16; N], s: &str) {
    dst.fill(0);
    if N == 0 {
        return;
    }
    let mut pos = 0usize;
    let mut tmp = [0u16; 2];
    for ch in s.chars() {
        if ch == '\0' {
            continue;
        }
        let encoded = ch.encode_utf16(&mut tmp);
        if pos + encoded.len() >= N {
            break;
        }
        dst[pos..pos + encoded.len()].copy_from_slice(encoded);
        pos += encoded.len();
    }
    dst[pos] = 0;
}

fn format_window_title(total_unread: u32) -> String {
    if total_unread > 0 {
        format!("({total_unread}) ChatHub")
    } else {
        "ChatHub".to_owned()
    }
}

fn validate_external_web_url(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 4096
        || trimmed
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'"' | b'\'' | b'<' | b'>' | b'\\'))
    {
        return Err("Đường dẫn liên kết không hợp lệ.");
    }
    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else {
        return Err("Chỉ hỗ trợ mở liên kết HTTP/HTTPS.");
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.starts_with('.') || authority.ends_with('.') {
        return Err("Tên miền liên kết không hợp lệ.");
    }
    Ok(trimmed.to_owned())
}

unsafe fn launch_os_uri(hwnd: HWND, uri: &str) -> Result<(), String> {
    let op = wide("open");
    let target = wide(uri);
    let res = ShellExecuteW(
        hwnd,
        op.as_ptr(),
        target.as_ptr(),
        null(),
        null(),
        SW_SHOWNORMAL,
    );
    if res > 32 {
        Ok(())
    } else {
        Err("Không mở được ứng dụng tương ứng trên máy.".to_owned())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedMediaUrl {
    host: String,
    path_and_query: String,
    is_zalo_cdn: bool,
}

fn host_matches_suffix(host: &str, suffix: &str) -> bool {
    host == suffix
        || (host.len() > suffix.len()
            && host.ends_with(suffix)
            && host.as_bytes()[host.len() - suffix.len() - 1] == b'.')
}

fn validate_media_proxy_url(raw_url: &str) -> Result<ParsedMediaUrl, &'static str> {
    if raw_url.is_empty()
        || raw_url.len() > 2048
        || raw_url
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || b == b'\\' || b == b'#')
    {
        return Err("Đường dẫn ảnh không hợp lệ.");
    }
    let Some(rest) = raw_url.strip_prefix("https://") else {
        return Err("Chỉ cho phép tải ảnh qua HTTPS.");
    };
    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains(':')
        || authority.contains('[')
        || authority.contains(']')
    {
        return Err("Máy chủ ảnh không hợp lệ.");
    }
    let host = authority.to_ascii_lowercase();
    if host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || !host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
    {
        return Err("Tên miền ảnh không hợp lệ.");
    }
    let is_zalo_cdn = host_matches_suffix(&host, "zdn.vn")
        || host_matches_suffix(&host, "zadn.vn")
        || host_matches_suffix(&host, "zalo.me")
        || host_matches_suffix(&host, "zaloapp.com")
        || host_matches_suffix(&host, "zaloapp.com.vn");
    let is_meta_cdn =
        host_matches_suffix(&host, "fbcdn.net") || host_matches_suffix(&host, "fbsbx.com");
    if !is_zalo_cdn && !is_meta_cdn {
        return Err("Tên miền ảnh không nằm trong danh sách cho phép.");
    }
    Ok(ParsedMediaUrl {
        host,
        path_and_query: path_and_query.to_owned(),
        is_zalo_cdn,
    })
}

struct WinHttpHandle(HInternet);
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn fetch_allowlisted_media(parsed: &ParsedMediaUrl, download: bool) -> Result<(String, Vec<u8>), String> {
    unsafe {
        let agent = wide("Mozilla/5.0 (Windows NT 10.0; Win64; x64) ChatHub/1.0");
        let mut session = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        );
        if session.is_null() {
            session = WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                null(),
                null(),
                0,
            );
        }
        if session.is_null() {
            return Err("Không khởi tạo được WinHTTP.".to_owned());
        }
        let session = WinHttpHandle(session);
        let _ = WinHttpSetTimeouts(session.0, 8_000, 8_000, 8_000, 8_000);

        let host_w = wide(&parsed.host);
        let connect = WinHttpConnect(session.0, host_w.as_ptr(), 443, 0);
        if connect.is_null() {
            return Err("Không kết nối được máy chủ ảnh.".to_owned());
        }
        let connect = WinHttpHandle(connect);

        let verb_w = wide("GET");
        let path_w = wide(&parsed.path_and_query);
        let req = WinHttpOpenRequest(
            connect.0,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        );
        if req.is_null() {
            return Err("Không tạo được yêu cầu tải ảnh.".to_owned());
        }
        let req = WinHttpHandle(req);
        let _ = WinHttpSetTimeouts(req.0, 8_000, 8_000, 8_000, 8_000);

        // Disable automatic redirects to prevent open-redirect SSRF to non-allowlisted hosts.
        let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        let _ = WinHttpSetOption(
            req.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            (&redirect_policy as *const u32).cast(),
            mem::size_of::<u32>() as u32,
        );

        let headers = if parsed.is_zalo_cdn {
            "Referer: https://chat.zalo.me/\r\nAccept: image/avif,image/webp,image/apng,image/*,*/*;q=0.8\r\n"
        } else {
            "Accept: image/avif,image/webp,image/apng,image/*,*/*;q=0.8\r\n"
        };
        let headers_w = wide(headers);
        let _ = WinHttpAddRequestHeaders(
            req.0,
            headers_w.as_ptr(),
            u32::MAX,
            WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
        );

        if WinHttpSendRequest(req.0, null(), 0, null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(req.0, null_mut()) == 0
        {
            return Err("Không nhận được phản hồi từ máy chủ ảnh.".to_owned());
        }

        let mut status_code: u32 = 0;
        let mut status_size = mem::size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&mut status_code as *mut u32).cast(),
            &mut status_size,
            null_mut(),
        ) == 0
            || status_code != 200
        {
            return Err(format!("Máy chủ ảnh trả mã {status_code}."));
        }

        let mut ct_buf = [0u16; 128];
        let mut ct_bytes = (ct_buf.len() * 2) as u32;
        let content_type = if WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_CONTENT_TYPE,
            null(),
            ct_buf.as_mut_ptr().cast(),
            &mut ct_bytes,
            null_mut(),
        ) != 0
        {
            let count = (ct_bytes as usize / 2).min(ct_buf.len());
            String::from_utf16_lossy(&ct_buf[..count])
                .trim_matches('\0')
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        } else {
            "application/octet-stream".to_owned()
        };
        let valid_ct = (content_type.starts_with("image/") && !content_type.contains("svg"))
            || content_type == "application/octet-stream";
        if !valid_ct && (!download || content_type.contains("html") || content_type.contains("svg")
            || content_type.contains("javascript") || content_type.contains("xml") && content_type.starts_with("text/")) {
            return Err("Định dạng phản hồi không phải hình ảnh hợp lệ.".to_owned());
        }

        let mut body = Vec::new();
        let mut chunk = [0u8; 32 * 1024];
        loop {
            let mut read_bytes: u32 = 0;
            if WinHttpReadData(
                req.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read_bytes,
            ) == 0
            {
                return Err("Lỗi đọc dữ liệu ảnh.".to_owned());
            }
            if read_bytes == 0 {
                break;
            }
            if body.len() + read_bytes as usize > if download { 64 * 1024 * 1024 } else { MAX_MEDIA_PROXY_BYTES } {
                return Err("Tệp vượt giới hạn tải.".to_owned());
            }
            body.extend_from_slice(&chunk[..read_bytes as usize]);
        }
        Ok((content_type, body))
    }
}

struct AppCallHost<'a> {
    online: &'a HashMap<String, bool>,
    workers: &'a mut HashMap<String, Worker>,
}

impl CallHost for AppCallHost<'_> {
    fn is_online(&self, platform: &str) -> bool {
        self.online.get(platform).copied().unwrap_or(false)
    }

    fn send_worker(&mut self, platform: &str, command: &Value) -> Result<(), String> {
        let worker = self
            .workers
            .get_mut(platform)
            .ok_or_else(|| "Kênh nhắn tin chưa kết nối.".to_owned())?;
        let commands = worker
            .commands
            .as_ref()
            .ok_or_else(|| "Kênh nhắn tin đang đóng.".to_owned())?;
        commands
            .try_send(command.clone())
            .map_err(|_| "Không gửi được yêu cầu cuộc gọi.".to_owned())
    }
}

// ================= WEBVIEW2 EMBEDDED COM HOST =================
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct ComGuid(u32, u16, u16, [u8; 8]);

const IID_IUNKNOWN: ComGuid = ComGuid(0x0000_0000, 0x0000, 0x0000, [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46]);
const IID_IAGILE_OBJECT: ComGuid = ComGuid(0x94EA_2B94, 0xE9CC, 0x49E0, [0xC0, 0xFF, 0xEE, 0x64, 0xCA, 0x8F, 0x5B, 0x90]);
const IID_WV2_ENV_COMPLETED: ComGuid = ComGuid(0x4E8A_3389, 0xC9D8, 0x4BD2, [0xB6, 0xB5, 0x12, 0x4F, 0xEE, 0x6C, 0xC1, 0x4D]);
const IID_WV2_CTRL_COMPLETED: ComGuid = ComGuid(0x6C48_19F3, 0xC9B7, 0x4260, [0x81, 0x27, 0xC9, 0xF5, 0xBD, 0xE7, 0xF6, 0x8C]);

#[repr(C)]
struct ComHandlerVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const ComGuid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    invoke: unsafe extern "system" fn(*mut c_void, i32, *mut c_void) -> i32,
}

#[repr(C)]
struct WebViewHost {
    vtbl: *const ComHandlerVtbl,
    ref_count: AtomicU32,
    closed: AtomicBool,
    stage: u8, // 0 = waiting env, 1 = waiting controller, 2 = active, 3 = failed
    created: Instant,
    page_ready: bool,
    visible: bool,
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

unsafe extern "system" fn wv_query_interface(
    this: *mut c_void,
    riid: *const ComGuid,
    ppv: *mut *mut c_void,
) -> i32 {
    if ppv.is_null() {
        return -2147467261i32; // E_POINTER
    }
    if !riid.is_null() {
        let iid = *riid;
        if iid == IID_IUNKNOWN
            || iid == IID_IAGILE_OBJECT
            || iid == IID_WV2_ENV_COMPLETED
            || iid == IID_WV2_CTRL_COMPLETED
        {
            wv_add_ref(this);
            *ppv = this;
            return 0;
        }
    }
    *ppv = null_mut();
    -2147467262i32 // E_NOINTERFACE
}

unsafe extern "system" fn wv_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let host = &*(this as *const WebViewHost);
    host.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn wv_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let host = this as *mut WebViewHost;
    let prev = (*host).ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(host));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "system" fn wv_invoke(this: *mut c_void, hr: i32, ptr: *mut c_void) -> i32 {
    if this.is_null() {
        return 0;
    }
    let host = &mut *(this as *mut WebViewHost);
    if host.closed.load(Ordering::Acquire) || IsWindow(host.hwnd) == 0 {
        return 0;
    }
    if hr < 0 || ptr.is_null() {
        host.stage = 3;
        return 0;
    }
    if host.stage == 0 {
        host.stage = 1;
        let vtbl = *(ptr as *const *const usize);
        let create_ctrl: unsafe extern "system" fn(*mut c_void, HWND, *mut c_void) -> i32 =
            mem::transmute(*vtbl.add(3));
        if create_ctrl(ptr, host.hwnd, this) < 0 {
            host.stage = 3;
        }
    } else if host.stage == 1 {
        host.stage = 2;
        let vtbl = *(ptr as *const *const usize);
        let add_ref: unsafe extern "system" fn(*mut c_void) -> u32 = mem::transmute(*vtbl.add(1));
        let put_vis: unsafe extern "system" fn(*mut c_void, i32) -> i32 =
            mem::transmute(*vtbl.add(4));
        let put_bounds: unsafe extern "system" fn(*mut c_void, RECT) -> i32 =
            mem::transmute(*vtbl.add(6));
        let get_wv: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            mem::transmute(*vtbl.add(25));
        add_ref(ptr);
        host.controller = ptr;
        for ctrl in &host.fallback_controls {
            ShowWindow(*ctrl, SW_HIDE);
        }
        let mut r: RECT = mem::zeroed();
        GetClientRect(host.hwnd, &mut r);
        put_bounds(ptr, r);
        put_vis(ptr, 1);
        let mut wv: *mut c_void = null_mut();
        if get_wv(ptr, &mut wv) == 0 && !wv.is_null() {
            host.webview = wv;
            let wv_vtbl = *(wv as *const *const usize);
            let navigate: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
                mem::transmute(*wv_vtbl.add(5));
            if navigate(wv, host.url.as_ptr()) < 0 {
                host.stage = 3;
            }
        } else {
            host.stage = 3;
        }
    }
    0
}

fn parse_version_key(name: &str) -> (Vec<u32>, String) {
    let nums = name
        .split('.')
        .map(|part| part.parse::<u32>().ok())
        .collect::<Option<Vec<u32>>>()
        .unwrap_or_default();
    (nums, name.to_owned())
}

unsafe fn find_webview2_dll() -> Option<PathBuf> {
    let roots = [
        r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application",
        r"C:\Program Files\Microsoft\EdgeWebView\Application",
    ];
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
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

unsafe fn init_webview2(
    hwnd: HWND,
    user_data: &Path,
    url: &str,
    fallback_controls: Vec<HWND>,
    gpu_saver: bool,
) -> *mut WebViewHost {
    let Some(dll_path) = find_webview2_dll() else {
        return null_mut();
    };
    let _ = CoInitializeEx(null(), 2); // COINIT_APARTMENTTHREADED
    let hmod = LoadLibraryW(wide(&dll_path.to_string_lossy()).as_ptr());
    if hmod.is_null() {
        return null_mut();
    }
    let Some(proc) = GetProcAddress(
        hmod,
        c"CreateWebViewEnvironmentWithOptionsInternal"
            .as_ptr()
            .cast(),
    ) else {
        return null_mut();
    };
    type CreateEnvFn = unsafe extern "system" fn(u8, i32, *const u16, *mut c_void, *mut c_void) -> i32;
    let create_env: CreateEnvFn = mem::transmute(proc);

    let host = Box::into_raw(Box::new(WebViewHost {
        vtbl: &WV_VTBL,
        ref_count: AtomicU32::new(1),
        closed: AtomicBool::new(false),
        stage: 0,
        created: Instant::now(),
        page_ready: false,
        visible: true,
        hwnd,
        controller: null_mut(),
        webview: null_mut(),
        url: wide(url),
        fallback_controls,
    }));
    let ud_wide = wide(&user_data.to_string_lossy());
    // The Windows loader reads the arguments during CreateEnvironment. Only the
    // inbox starts here before worker launch. Leave video codecs and WebRTC alone.
    const ARGS: &str = "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS";
    let previous = std::env::var_os(ARGS);
    if gpu_saver {
        let mut args = previous.clone().unwrap_or_default();
        if !args.is_empty() { args.push(" "); }
        args.push("--disable-gpu-compositing --disable-gpu-rasterization --disable-smooth-scrolling");
        std::env::set_var(ARGS, args);
    }
    let hr = create_env(1, 0, ud_wide.as_ptr(), null_mut(), host.cast());
    if gpu_saver {
        match previous {
            Some(value) => std::env::set_var(ARGS, value),
            None => std::env::remove_var(ARGS),
        }
    }
    if hr != 0 {
        (*host).closed.store(true, Ordering::Release);
        wv_release(host.cast());
        return null_mut();
    }
    host
}

unsafe fn set_webview_visibility(host: *mut WebViewHost, visible: bool) {
    let Some(host) = host.as_mut() else { return };
    if host.closed.load(Ordering::Acquire) || host.stage != 2 || host.controller.is_null()
        || host.visible == visible {
        return;
    }
    host.visible = visible;
    let (controller, webview) = (host.controller, host.webview);
    let vtbl = *(controller as *const *const usize);
    let put_visible: unsafe extern "system" fn(*mut c_void, i32) -> i32 =
        mem::transmute(*vtbl.add(4));
    put_visible(controller, i32::from(visible));
    // Minimized WebViews can still report document.hidden=false. Mirror the HWND
    // state explicitly (ICoreWebView2::PostWebMessageAsString, WebView2.h 1.0.4402.50).
    if !webview.is_null() {
        let vtbl = *(webview as *const *const usize);
        let post: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
            mem::transmute(*vtbl.add(33));
        post(webview, wide(if visible { "window-shown" } else { "window-hidden" }).as_ptr());
    }
}

unsafe fn resize_webview2(host: *mut WebViewHost, hwnd: HWND) {
    if host.is_null() {
        return;
    }
    let h = &*host;
    if !h.closed.load(Ordering::Acquire) && h.stage == 2 && !h.controller.is_null() {
        let mut r: RECT = mem::zeroed();
        GetClientRect(hwnd, &mut r);
        let vtbl = *(h.controller as *const *const usize);
        let put_bounds: unsafe extern "system" fn(*mut c_void, RECT) -> i32 =
            mem::transmute(*vtbl.add(6));
        put_bounds(h.controller, r);
    }
}

unsafe fn focus_webview2(host: *mut WebViewHost, hwnd: HWND) {
    if !hwnd.is_null() && IsWindow(hwnd) != 0 {
        let _ = SetForegroundWindow(hwnd);
    }
    if host.is_null() {
        return;
    }
    let h = &*host;
    if !h.closed.load(Ordering::Acquire) && h.stage == 2 && !h.controller.is_null() {
        // ICoreWebView2Controller::MoveFocus = vtbl[12], reason 0 = COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC
        let vtbl = *(h.controller as *const *const usize);
        let move_focus: unsafe extern "system" fn(*mut c_void, i32) -> i32 =
            mem::transmute(*vtbl.add(12));
        let _ = move_focus(h.controller, 0);
    }
}

unsafe fn close_webview2(host: *mut WebViewHost) {
    if host.is_null() {
        return;
    }
    let h = &mut *host;
    h.closed.store(true, Ordering::Release);
    h.stage = 0;
    if !h.webview.is_null() {
        let wv = h.webview;
        h.webview = null_mut();
        let vtbl = *(wv as *const *const usize);
        let release_fn: unsafe extern "system" fn(*mut c_void) -> u32 =
            mem::transmute(*vtbl.add(2));
        release_fn(wv);
    }
    if !h.controller.is_null() {
        let ctrl = h.controller;
        h.controller = null_mut();
        let vtbl = *(ctrl as *const *const usize);
        let close_fn: unsafe extern "system" fn(*mut c_void) -> i32 =
            mem::transmute(*vtbl.add(24));
        let release_fn: unsafe extern "system" fn(*mut c_void) -> u32 =
            mem::transmute(*vtbl.add(2));
        close_fn(ctrl);
        release_fn(ctrl);
    }
    wv_release(host.cast());
}

// A separate, unowned top-level window can stay open when ChatHub is minimized.
// Its WebView only renders the call. Audio and signalling remain in their engine.
struct CallWindow {
    hwnd: HWND,
    view: *mut WebViewHost,
    ready: bool,
    created: Instant,
}

unsafe extern "system" fn call_window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_DPICHANGED => apply_dpi_rect(hwnd, lp),
        WM_GETMINMAXINFO => {
            let limits = &mut *(lp as *mut MINMAXINFO);
            limits.ptMinTrackSize = window_size(hwnd, 360, 330);
            0
        }
        WM_CLOSE => {
            ShowWindow(hwnd, SW_HIDE);
            0
        }
        WM_SIZE if wp != SIZE_MINIMIZED as usize => {
            resize_webview2(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WebViewHost, hwnd);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

impl CallWindow {
    unsafe fn create(data: &Path, port: u16, token: &str) -> Option<Self> {
        let class = wide("ChatHubCallWindow");
        let mut wc: WNDCLASSW = mem::zeroed();
        wc.hInstance = GetModuleHandleW(null());
        wc.lpszClassName = class.as_ptr();
        wc.lpfnWndProc = Some(call_window_proc);
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hbrBackground = GetStockObject(BLACK_BRUSH) as HBRUSH;
        wc.hIcon = app_icon();
        if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return None;
        }
        let hwnd = CreateWindowExW(WS_EX_APPWINDOW, class.as_ptr(), wide("Cuộc gọi — ChatHub").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT,
            scale(870), scale(640), null_mut(), null_mut(), wc.hInstance, null());
        if hwnd.is_null() { return None; }
        DwmSetWindowAttribute(hwnd, 35, (&rgb(16, 20, 33) as *const u32).cast(), 4);
        DwmSetWindowAttribute(hwnd, 36, (&WHITE as *const u32).cast(), 4);
        let prefs = load_appearance_query(data);
        let url = format!("http://127.0.0.1:{port}/?token={token}&callWindow=1{prefs}");
        // WebView2 shares a browser process (and renderer flags) within a profile.
        let view = init_webview2(hwnd, &data.join("webview2-call"), &url, Vec::new(), false);
        if view.is_null() {
            DestroyWindow(hwnd);
            return None;
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, view as isize);
        Some(Self { hwnd, view, ready: false, created: Instant::now() })
    }

    unsafe fn show(&self) {
        ShowWindow(self.hwnd, if IsIconic(self.hwnd) != 0 { SW_RESTORE } else { SW_SHOW });
        focus_webview2(self.view, self.hwnd);
    }
}

impl Drop for CallWindow {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            close_webview2(self.view);
            DestroyWindow(self.hwnd);
        }
    }
}

#[derive(Default)]
struct MessengerShare {
    id: String,
    answer: Option<String>,
    via_camera: bool,
    error: String,
    ended_id: String,
}

// ================= LOOPBACK HTTP SERVER FOR HTML/CSS UI =================
struct SnapshotCache {
    call_json: Arc<String>,
    rev: u64,
    json: Arc<String>,
}
type SharedState = Arc<Mutex<SnapshotCache>>;

struct ActionReply {
    ok: bool,
    rev: u64,
    error: String,
    client_id: Option<String>,
}

impl ActionReply {
    fn to_json(&self) -> Value {
        let mut obj = json!({
            "ok": self.ok,
            "rev": self.rev,
            "error": self.error,
        });
        if let Some(cid) = &self.client_id {
            obj["client_id"] = json!(cid);
        }
        obj
    }
}

#[derive(Default, Debug)]
struct ActionOutcome {
    client_id: Option<String>,
}

struct UploadAttachmentRequest {
    forward: bool,
    index: Option<usize>,
    platform: String,
    account_id: String,
    thread_id: String,
    file_path: PathBuf,
    filename: String,
    mime: String,
    caption: String,
    reply_to: String,
}

enum UiRequestKind {
    Action(Value),
    Upload(UploadAttachmentRequest),
}

struct UiActionRequest {
    kind: UiRequestKind,
    reply: SyncSender<ActionReply>,
}

const MAX_HTTP_HEADER_LINE: usize = 8 * 1024;
const MAX_HTTP_HEADERS: usize = 64;
const MAX_HTTP_ACTION_BODY: usize = 512 * 1024;
const MAX_HTTP_UPLOAD_BODY: usize = 16 * 1024 * 1024;
const MAX_HTTP_CONCURRENT_CONNS: usize = 32;

fn parse_query_param<'a>(target: &'a str, key: &str) -> Option<&'a str> {
    let (_, query) = target.split_once('?')?;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == key
        {
            return Some(v);
        }
    }
    None
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_impl(raw: &str, plus_as_space: bool) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if plus_as_space && bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
fn percent_decode(raw: &str) -> String {
    percent_decode_impl(raw, false)
}

fn percent_decode_query(raw: &str) -> String {
    percent_decode_impl(raw, true)
}

fn default_upload_name_for_mime(mime: &str) -> &'static str {
    let base = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    match base.as_str() {
        "image/png" => "image.png",
        "image/jpeg" | "image/jpg" => "image.jpg",
        "image/webp" => "image.webp",
        "image/gif" => "image.gif",
        "video/mp4" => "video.mp4",
        "video/webm" => "video.webm",
        "audio/mpeg" | "audio/mp3" => "audio.mp3",
        "audio/ogg" => "audio.ogg",
        "audio/wav" => "audio.wav",
        "application/pdf" => "document.pdf",
        _ => "attachment.bin",
    }
}

fn sanitize_upload_filename(raw: &str, mime: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .find(|seg| !seg.trim().is_empty())
        .unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        return default_upload_name_for_mime(mime).to_owned();
    }
    // Preserve file extension when truncating long names.
    let (stem, ext) = match trimmed.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() && e.len() <= 16 && e.is_ascii() => {
            (s.trim_end_matches('.'), Some(e))
        }
        _ => (trimmed, None),
    };
    let stem_clean: String = stem.chars().take(96).collect();
    let stem_clean = stem_clean.trim().trim_matches('.');
    if stem_clean.is_empty() {
        return default_upload_name_for_mime(mime).to_owned();
    }
    match ext {
        Some(e) => format!("{stem_clean}.{e}"),
        None => stem_clean.to_owned(),
    }
}

fn classify_attachment_kind(mime: &str, filename: &str) -> &'static str {
    let lower_mime = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let lower_ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if lower_mime.starts_with("image/")
        || matches!(
            lower_ext.as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"
        )
    {
        "image"
    } else if lower_mime.starts_with("video/")
        || matches!(lower_ext.as_str(), "mp4" | "mov" | "webm" | "mkv")
    {
        "video"
    } else if lower_mime.starts_with("audio/")
        || matches!(lower_ext.as_str(), "mp3" | "m4a" | "ogg" | "wav" | "aac")
    {
        "audio"
    } else {
        "file"
    }
}

fn is_owned_upload_path(data_dir: &Path, path: &Path) -> bool {
    let uploads_dir = data_dir.join("uploads");
    path.parent() == Some(uploads_dir.as_path())
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| !n.is_empty() && n != "." && n != ".." && !n.contains(['/', '\\']))
}

fn is_allowed_host(host: &str, port: u16) -> bool {
    if host.is_empty() {
        return true;
    }
    let lower = host.to_ascii_lowercase();
    lower == format!("127.0.0.1:{port}")
        || lower == format!("localhost:{port}")
        || lower == format!("[::1]:{port}")
}

fn read_bounded_line<R: BufRead>(reader: &mut R, max_bytes: usize) -> io::Result<Option<String>> {
    let mut buf = Vec::new();
    let n = reader.take((max_bytes + 1) as u64).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if n > max_bytes || buf.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "HTTP line too long",
        ));
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: Option<&str>,
    extra_headers: &str,
    body: &[u8],
) {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n"
    );
    if let Some(ct) = content_type {
        head.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    if !extra_headers.is_empty() {
        head.push_str(extra_headers);
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    let _ = stream.write_all(head.as_bytes());
    if !body.is_empty() {
        let _ = stream.write_all(body);
    }
}

#[link(name = "user32")]
unsafe extern "system" {
    fn PrintWindow(hwnd: HWND, hdc: HDC, flags: u32) -> i32;
}

fn encode_base64_standard(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn bgra_to_bmp_data_url(bgra: &[u8], w: u32, h: u32) -> Option<String> {
    if w == 0 || h == 0 || bgra.len() < (w as usize * h as usize * 4) {
        return None;
    }
    // Skip completely empty/black captures (e.g. protected or cloaked windows)
    let mut has_signal = false;
    for px in bgra.chunks_exact(4).step_by(17) {
        if px[0] > 6 || px[1] > 6 || px[2] > 6 {
            has_signal = true;
            break;
        }
    }
    if !has_signal {
        return None;
    }
    let row_stride = ((w as usize * 3) + 3) & !3;
    let pixel_bytes = row_stride * h as usize;
    let file_size = 54 + pixel_bytes;
    let mut bmp = Vec::with_capacity(file_size);
    // BITMAPFILEHEADER (14 bytes)
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&(file_size as u32).to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&54u32.to_le_bytes());
    // BITMAPINFOHEADER (40 bytes, top-down negative height)
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&(w as i32).to_le_bytes());
    bmp.extend_from_slice(&(-(h as i32)).to_le_bytes());
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&24u16.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    bmp.extend_from_slice(&2835u32.to_le_bytes());
    bmp.extend_from_slice(&2835u32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    let pad = row_stride - w as usize * 3;
    for y in 0..h as usize {
        let row = y * w as usize * 4;
        for x in 0..w as usize {
            let i = row + x * 4;
            bmp.push(bgra[i]);
            bmp.push(bgra[i + 1]);
            bmp.push(bgra[i + 2]);
        }
        bmp.resize(bmp.len() + pad, 0);
    }
    Some(format!(
        "data:image/bmp;base64,{}",
        encode_base64_standard(&bmp)
    ))
}

unsafe fn capture_rect_thumbnail(x: i32, y: i32, sw: i32, sh: i32) -> Option<String> {
    if sw < 2 || sh < 2 || sw > 16384 || sh > 16384 {
        return None;
    }
    let scale = (200.0_f64 / sw as f64).min(112.0_f64 / sh as f64).min(1.0);
    let tw = ((sw as f64 * scale).round() as i32).clamp(32, 200) & !1;
    let th = ((sh as f64 * scale).round() as i32).clamp(24, 112) & !1;
    let screen_dc = GetDC(null_mut());
    if screen_dc.is_null() {
        return None;
    }
    let mem_dc = CreateCompatibleDC(screen_dc);
    if mem_dc.is_null() {
        ReleaseDC(null_mut(), screen_dc);
        return None;
    }
    let mut info: BITMAPINFO = mem::zeroed();
    info.bmiHeader.biSize = mem::size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = tw;
    info.bmiHeader.biHeight = -th;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;
    let mut bits: *mut c_void = null_mut();
    let bmp = CreateDIBSection(screen_dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    let mut result = None;
    if !bmp.is_null() && !bits.is_null() {
        let old = SelectObject(mem_dc, bmp);
        SetStretchBltMode(mem_dc, HALFTONE);
        let ok = StretchBlt(mem_dc, 0, 0, tw, th, screen_dc, x, y, sw, sh, SRCCOPY) != 0;
        GdiFlush();
        if ok {
            let slice = std::slice::from_raw_parts(bits as *const u8, (tw * th * 4) as usize);
            result = bgra_to_bmp_data_url(slice, tw as u32, th as u32);
        }
        SelectObject(mem_dc, old);
        DeleteObject(bmp);
    }
    DeleteDC(mem_dc);
    ReleaseDC(null_mut(), screen_dc);
    result
}

unsafe fn capture_window_thumbnail(hwnd: HWND, sw: i32, sh: i32) -> Option<String> {
    if sw < 2 || sh < 2 || sw > 16384 || sh > 16384 {
        return None;
    }
    let scale = (200.0_f64 / sw as f64).min(112.0_f64 / sh as f64).min(1.0);
    let tw = ((sw as f64 * scale).round() as i32).clamp(32, 200) & !1;
    let th = ((sh as f64 * scale).round() as i32).clamp(24, 112) & !1;
    let screen_dc = GetDC(null_mut());
    if screen_dc.is_null() {
        return None;
    }
    let src_dc = CreateCompatibleDC(screen_dc);
    let dst_dc = CreateCompatibleDC(screen_dc);
    let src_bmp = CreateCompatibleBitmap(screen_dc, sw, sh);
    let mut result = None;
    if !src_dc.is_null() && !dst_dc.is_null() && !src_bmp.is_null() {
        let old_src = SelectObject(src_dc, src_bmp);
        let printed = PrintWindow(hwnd, src_dc, 2) != 0 || PrintWindow(hwnd, src_dc, 0) != 0;
        if printed {
            let mut info: BITMAPINFO = mem::zeroed();
            info.bmiHeader.biSize = mem::size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = tw;
            info.bmiHeader.biHeight = -th;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut c_void = null_mut();
            let dst_bmp =
                CreateDIBSection(screen_dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if !dst_bmp.is_null() && !bits.is_null() {
                let old_dst = SelectObject(dst_dc, dst_bmp);
                SetStretchBltMode(dst_dc, HALFTONE);
                let ok = StretchBlt(dst_dc, 0, 0, tw, th, src_dc, 0, 0, sw, sh, SRCCOPY) != 0;
                GdiFlush();
                if ok {
                    let slice =
                        std::slice::from_raw_parts(bits as *const u8, (tw * th * 4) as usize);
                    result = bgra_to_bmp_data_url(slice, tw as u32, th as u32);
                }
                SelectObject(dst_dc, old_dst);
                DeleteObject(dst_bmp);
            }
        }
        SelectObject(src_dc, old_src);
    }
    if !src_bmp.is_null() {
        DeleteObject(src_bmp);
    }
    if !dst_dc.is_null() {
        DeleteDC(dst_dc);
    }
    if !src_dc.is_null() {
        DeleteDC(src_dc);
    }
    ReleaseDC(null_mut(), screen_dc);
    result
}

fn enumerate_screen_sources(self_hwnd: isize) -> Value {
    struct MonEntry {
        rect: RECT,
        primary: bool,
    }
    unsafe extern "system" fn enum_mon_cb(
        hmon: HMONITOR,
        _hdc: HDC,
        _rc: *mut RECT,
        data: LPARAM,
    ) -> i32 {
        let list = &mut *(data as *mut Vec<MonEntry>);
        let mut info: MONITORINFO = mem::zeroed();
        info.cbSize = mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut info) != 0 {
            list.push(MonEntry {
                rect: info.rcMonitor,
                primary: (info.dwFlags & MONITORINFOF_PRIMARY) != 0,
            });
        }
        1
    }
    struct WinCtx {
        self_hwnd: isize,
        out: Vec<Value>,
    }
    unsafe extern "system" fn enum_win_cb(hwnd: HWND, data: LPARAM) -> i32 {
        let ctx = &mut *(data as *mut WinCtx);
        if ctx.out.len() >= 40 {
            return 0;
        }
        if hwnd as isize == ctx.self_hwnd {
            return 1;
        }
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return 1;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_TOOLWINDOW) != 0 {
            return 1;
        }
        let mut title_buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
        if len <= 0 {
            return 1;
        }
        let title = String::from_utf16_lossy(&title_buf[..len as usize])
            .trim()
            .to_owned();
        if title.is_empty()
            || title == "Program Manager"
            || title == "Windows Input Experience"
            || title == "Default IME"
        {
            return 1;
        }
        let mut rc: RECT = mem::zeroed();
        if GetWindowRect(hwnd, &mut rc) == 0 {
            return 1;
        }
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if w < 160 || h < 100 {
            return 1;
        }
        let thumb = if ctx.out.len() < 16 {
            capture_window_thumbnail(hwnd, w, h)
        } else {
            None
        };
        let mut entry = json!({
            "id": format!("window:0x{:x}", hwnd as usize),
            "kind": "window",
            "title": title,
            "width": w,
            "height": h,
        });
        if let Some(t) = thumb {
            entry["thumbnail"] = Value::String(t);
        }
        ctx.out.push(entry);
        1
    }

    let mut monitors: Vec<MonEntry> = Vec::new();
    let mut win_ctx = WinCtx {
        self_hwnd,
        out: Vec::new(),
    };
    unsafe {
        EnumDisplayMonitors(
            null_mut(),
            null(),
            Some(enum_mon_cb),
            (&mut monitors as *mut Vec<MonEntry>) as LPARAM,
        );
        EnumWindows(
            Some(enum_win_cb),
            (&mut win_ctx as *mut WinCtx) as LPARAM,
        );
    }
    monitors.sort_by_key(|m| (!m.primary, m.rect.left, m.rect.top));

    let mut mon_json: Vec<Value> = Vec::new();
    for (idx, m) in monitors.iter().enumerate() {
        let w = (m.rect.right - m.rect.left).max(0);
        let h = (m.rect.bottom - m.rect.top).max(0);
        let label = if m.primary {
            format!("Màn hình {} (Chính)", idx + 1)
        } else {
            format!("Màn hình {}", idx + 1)
        };
        let thumb = unsafe { capture_rect_thumbnail(m.rect.left, m.rect.top, w, h) };
        let mut entry = json!({
            "id": format!("monitor:{idx}"),
            "kind": "monitor",
            "title": label,
            "width": w,
            "height": h,
            "primary": m.primary,
        });
        if let Some(t) = thumb {
            entry["thumbnail"] = Value::String(t);
        }
        mon_json.push(entry);
    }
    if mon_json.is_empty() {
        let w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(0);
        let h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(0);
        let thumb = unsafe { capture_rect_thumbnail(0, 0, w, h) };
        let mut entry = json!({
            "id": "desktop",
            "kind": "monitor",
            "title": "Toàn màn hình chính",
            "width": w,
            "height": h,
            "primary": true,
        });
        if let Some(t) = thumb {
            entry["thumbnail"] = Value::String(t);
        }
        mon_json.push(entry);
    } else if mon_json.len() > 1 {
        let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
        let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
        let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(0);
        let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(0);
        let thumb = unsafe { capture_rect_thumbnail(vx, vy, vw, vh) };
        let mut entry = json!({
            "id": "virtual",
            "kind": "monitor",
            "title": "Tất cả màn hình",
            "width": vw,
            "height": vh,
            "primary": false,
        });
        if let Some(t) = thumb {
            entry["thumbnail"] = Value::String(t);
        }
        mon_json.push(entry);
    }

    json!({
        "ok": true,
        "monitors": mon_json,
        "windows": win_ctx.out,
    })
}

fn read_cached_snapshot(shared_state: &SharedState) -> (u64, Arc<String>) {
    shared_state
        .lock()
        .map(|s| (s.rev, Arc::clone(&s.json)))
        .unwrap_or_else(|_| (0, Arc::new("{}".to_owned())))
}

#[allow(clippy::too_many_arguments)]
fn handle_http_client(
    mut stream: TcpStream,
    port: u16,
    root: &Path,
    data_dir: &Path,
    token: &str,
    shared_state: &SharedState,
    action_tx: &Sender<UiActionRequest>,
    mcall_video: &Arc<McallVideoHub>,
    hwnd_val: isize,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let Ok(read_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_stream);
    let Ok(Some(req_line)) = read_bounded_line(&mut reader, MAX_HTTP_HEADER_LINE) else {
        return;
    };
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let (method, target) = (parts[0], parts[1]);

    let mut content_len: Option<usize> = None;
    let mut content_type_header = String::new();
    let mut header_token = String::new();
    let mut host_header = String::new();
    let mut if_none_match = String::new();
    let mut header_count = 0usize;
    loop {
        let line = match read_bounded_line(&mut reader, MAX_HTTP_HEADER_LINE) {
            Ok(Some(l)) => l,
            Ok(None) => break,
            Err(_) => {
                write_http_response(&mut stream, "431 Request Header Fields Too Large", None, "", b"");
                return;
            }
        };
        if line == "\r\n" || line == "\n" {
            break;
        }
        header_count += 1;
        if header_count > MAX_HTTP_HEADERS {
            write_http_response(&mut stream, "431 Request Header Fields Too Large", None, "", b"");
            return;
        }
        if let Some((name, val)) = line.split_once(':') {
            let name_lower = name.trim().to_ascii_lowercase();
            let val_trim = val.trim();
            match name_lower.as_str() {
                "content-length" => {
                    content_len = val_trim.parse::<usize>().ok();
                }
                "content-type" => {
                    content_type_header = val_trim.to_owned();
                }
                "x-chathub-token" => {
                    header_token = val_trim.to_owned();
                }
                "host" => {
                    host_header = val_trim.to_owned();
                }
                "if-none-match" => {
                    if_none_match = val_trim.to_owned();
                }
                _ => {}
            }
        }
    }

    if !is_allowed_host(&host_header, port) {
        write_http_response(&mut stream, "403 Forbidden", None, "", b"");
        return;
    }

    let query_token_ok = parse_query_param(target, "token") == Some(token);
    if !query_token_ok && header_token != token {
        write_http_response(&mut stream, "403 Forbidden", None, "", b"");
        return;
    }

    let path = target.split('?').next().unwrap_or("/");
    if method == "GET" && path.starts_with("/brand/") {
        let (mime, bytes): (&str, &[u8]) = match path {
            "/brand/banner.webp" => ("image/webp", include_bytes!("../assets/banner.webp")),
            "/brand/bubble.webp" => ("image/webp", include_bytes!("../assets/bubble.webp")),
            "/brand/logo.webp" => ("image/webp", include_bytes!("../assets/logo.webp")),
            "/brand/halong/day.webp" => ("image/webp", include_bytes!("../assets/halong/day.webp")),
            "/brand/halong/night.webp" => ("image/webp", include_bytes!("../assets/halong/night.webp")),
            "/brand/halong/boat-day.webp" => ("image/webp", include_bytes!("../assets/halong/boat-day.webp")),
            "/brand/halong/boat-night.webp" => ("image/webp", include_bytes!("../assets/halong/boat-night.webp")),
            "/brand/halong/ref-day.webp" => ("image/webp", include_bytes!("../assets/halong/ref-day.webp")),
            "/brand/halong/ref-night.webp" => ("image/webp", include_bytes!("../assets/halong/ref-night.webp")),
            "/brand/halong/inbox-day.webp" => ("image/webp", include_bytes!("../assets/halong/inbox-day.webp")),
            "/brand/halong/inbox-night.webp" => ("image/webp", include_bytes!("../assets/halong/inbox-night.webp")),
            "/brand/halong/cover-night.webp" => ("image/webp", include_bytes!("../assets/halong/cover-night.webp")),
            "/brand/halong/cover-day.webp" => ("image/webp", include_bytes!("../assets/halong/cover-day.webp")),
            "/brand/halong/village.webp" => ("image/webp", include_bytes!("../assets/halong/village.webp")),
            "/brand/halong/reflection.webp" => ("image/webp", include_bytes!("../assets/halong/reflection.webp")),
            "/brand/halong/call-shade.webp" => ("image/webp", include_bytes!("../assets/halong/call-shade.webp")),
            "/brand/halong/video-shade.webp" => ("image/webp", include_bytes!("../assets/halong/video-shade.webp")),
            "/brand/halong/messenger-tint.webp" => ("image/webp", include_bytes!("../assets/halong/messenger-tint.webp")),
            "/brand/halong/be-vietnam-pro-400-vietnamese.woff2" => ("font/woff2", include_bytes!("../assets/halong/be-vietnam-pro-400-vietnamese.woff2")),
            "/brand/halong/be-vietnam-pro-400-latin.woff2" => ("font/woff2", include_bytes!("../assets/halong/be-vietnam-pro-400-latin.woff2")),
            "/brand/halong/be-vietnam-pro-500-vietnamese.woff2" => ("font/woff2", include_bytes!("../assets/halong/be-vietnam-pro-500-vietnamese.woff2")),
            "/brand/halong/be-vietnam-pro-500-latin.woff2" => ("font/woff2", include_bytes!("../assets/halong/be-vietnam-pro-500-latin.woff2")),
            "/brand/halong/be-vietnam-pro-600-vietnamese.woff2" => ("font/woff2", include_bytes!("../assets/halong/be-vietnam-pro-600-vietnamese.woff2")),
            "/brand/halong/be-vietnam-pro-600-latin.woff2" => ("font/woff2", include_bytes!("../assets/halong/be-vietnam-pro-600-latin.woff2")),
            "/brand/halong/be-vietnam-pro-700-vietnamese.woff2" => ("font/woff2", include_bytes!("../assets/halong/be-vietnam-pro-700-vietnamese.woff2")),
            "/brand/halong/be-vietnam-pro-700-latin.woff2" => ("font/woff2", include_bytes!("../assets/halong/be-vietnam-pro-700-latin.woff2")),
            "/brand/halong/playfair-display-500-vietnamese.woff2" => ("font/woff2", include_bytes!("../assets/halong/playfair-display-500-vietnamese.woff2")),
            "/brand/halong/playfair-display-500-latin.woff2" => ("font/woff2", include_bytes!("../assets/halong/playfair-display-500-latin.woff2")),
            "/brand/halong/sails.mp3" => ("audio/mpeg", include_bytes!("../assets/halong/sails.mp3")),
            "/brand/halong/lights.mp3" => ("audio/mpeg", include_bytes!("../assets/halong/lights.mp3")),
            "/brand/halong/breeze.mp3" => ("audio/mpeg", include_bytes!("../assets/halong/breeze.mp3")),
            "/brand/halong/halong-bed.mp3" => ("audio/mpeg", include_bytes!("../assets/halong/halong-bed.mp3")),
            "/brand/halong/OFL.txt" => ("text/plain; charset=utf-8", include_bytes!("../assets/halong/OFL.txt")),
            _ => {
                write_http_response(&mut stream, "404 Not Found", None, "", b"");
                return;
            }
        };
        write_http_response(&mut stream, "200 OK", Some(mime), "", bytes);
    } else if method == "GET" && path == "/" {
        let dev_ui = std::env::var("CHATHUB_DEV_UI").as_deref() == Ok("1");
        let html_owned;
        let bytes = if dev_ui {
            html_owned = std::fs::read_to_string(root.join("src/ui.html"))
                .unwrap_or_else(|_| EMBEDDED_UI_HTML.to_owned());
            html_owned.as_bytes()
        } else {
            EMBEDDED_UI_HTML.as_bytes()
        };
        write_http_response(
            &mut stream,
            "200 OK",
            Some("text/html; charset=utf-8"),
            "",
            bytes,
        );
    } else if method == "GET" && path == "/api/state" {
        let req_rev = parse_query_param(target, "rev")
            .and_then(|v| v.parse::<u64>().ok())
            .or_else(|| {
                if_none_match
                    .trim()
                    .trim_matches('"')
                    .parse::<u64>()
                    .ok()
            });
        let (cur_rev, json_body) = if parse_query_param(target, "call") == Some("1") {
            shared_state.lock().map(|s| (s.rev, Arc::clone(&s.call_json)))
                .unwrap_or_else(|_| (0, Arc::new("{}".into())))
        } else {
            read_cached_snapshot(shared_state)
        };
        let etag = format!("ETag: \"{cur_rev}\"\r\n");
        if req_rev == Some(cur_rev) && cur_rev > 0 {
            write_http_response(&mut stream, "304 Not Modified", None, &etag, b"");
        } else {
            write_http_response(
                &mut stream,
                "200 OK",
                Some("application/json; charset=utf-8"),
                &etag,
                json_body.as_bytes(),
            );
        }
    } else if method == "GET" && path == "/api/gallery-cache" {
        let param = |name| parse_query_param(target, name).map(percent_decode_query).unwrap_or_default();
        let items = gallery_cache::cache_path(data_dir, &param("platform"), &param("account"), &param("thread"))
            .map(|path| gallery_cache::read(&path)).unwrap_or_default();
        let payload = json!({"items":items}).to_string();
        write_http_response(&mut stream, "200 OK", Some("application/json; charset=utf-8"), "", payload.as_bytes());
    } else if method == "GET" && path == "/api/screen_sources" {
        let previous = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let payload = enumerate_screen_sources(hwnd_val).to_string();
        if !previous.is_null() { unsafe { SetThreadDpiAwarenessContext(previous); } }
        write_http_response(
            &mut stream,
            "200 OK",
            Some("application/json; charset=utf-8"),
            "",
            payload.as_bytes(),
        );
    } else if method == "GET" && path == "/api/qr" {
        let qr_path = data_dir.join("zalo-qr.png");
        if let Ok(bytes) = std::fs::read(qr_path) {
            write_http_response(&mut stream, "200 OK", Some("image/png"), "", &bytes);
        } else {
            write_http_response(&mut stream, "404 Not Found", None, "", b"");
        }
    } else if method == "GET" && matches!(path, "/api/mcall/video/remote" | "/api/mcall/video/local") {
        if let Some(generation) = parse_query_param(target, "g").and_then(|v| v.parse().ok()) {
            mcall_video.serve_mjpeg(&mut stream, path.ends_with("/local"), generation);
        } else {
            write_http_response(&mut stream, "400 Bad Request", None, "", b"");
        }
    } else if method == "GET" && path == "/api/media" {
        let raw_url = parse_query_param(target, "url")
            .map(percent_decode_query)
            .unwrap_or_default();
        let parsed = match validate_media_proxy_url(&raw_url) {
            Ok(p) => p,
            Err(msg) => {
                let body = json!({"ok": false, "error": msg}).to_string();
                write_http_response(
                    &mut stream,
                    "403 Forbidden",
                    Some("application/json; charset=utf-8"),
                    "",
                    body.as_bytes(),
                );
                return;
            }
        };
        let download = parse_query_param(target, "download") == Some("1");
        match fetch_allowlisted_media(&parsed, download) {
            Ok((content_type, bytes)) => {
                if download {
                    let mime = if content_type.bytes().all(|b| b.is_ascii_alphanumeric() || b"/.+-_".contains(&b)) {
                        &content_type
                    } else { "application/octet-stream" };
                    let head = format!("HTTP/1.1 200 OK\r\nCache-Control: no-store\r\nContent-Disposition: attachment\r\nX-Content-Type-Options: nosniff\r\nContent-Type: application/octet-stream\r\nX-File-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",bytes.len());
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&bytes);
                    return;
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\nCache-Control: private, max-age=300\r\nX-Content-Type-Options: nosniff\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len()
                );
                let _ = stream.write_all(head.as_bytes());
                if !bytes.is_empty() {
                    let _ = stream.write_all(&bytes);
                }
            }
            Err(_) => {
                write_http_response(&mut stream, "502 Bad Gateway", None, "", b"");
            }
        }
    } else if method == "POST" && path == "/api/action" {
        let (cur_rev, _) = read_cached_snapshot(shared_state);
        let Some(len) = content_len else {
            let body = json!({"ok": false, "rev": cur_rev, "error": "Thiếu Content-Length hợp lệ."}).to_string();
            write_http_response(&mut stream, "400 Bad Request", Some("application/json; charset=utf-8"), "", body.as_bytes());
            return;
        };
        if len == 0 || len > MAX_HTTP_ACTION_BODY {
            let body = json!({"ok": false, "rev": cur_rev, "error": "Dữ liệu yêu cầu trống hoặc vượt giới hạn 512 KiB."}).to_string();
            write_http_response(&mut stream, "400 Bad Request", Some("application/json; charset=utf-8"), "", body.as_bytes());
            return;
        }
        let mut body_bytes = vec![0u8; len];
        if reader.read_exact(&mut body_bytes).is_err() {
            let body = json!({"ok": false, "rev": cur_rev, "error": "Không đọc đủ dữ liệu yêu cầu."}).to_string();
            write_http_response(&mut stream, "400 Bad Request", Some("application/json; charset=utf-8"), "", body.as_bytes());
            return;
        }
        let Ok(val) = serde_json::from_slice::<Value>(&body_bytes) else {
            let body = json!({"ok": false, "rev": cur_rev, "error": "JSON yêu cầu không hợp lệ."}).to_string();
            write_http_response(&mut stream, "400 Bad Request", Some("application/json; charset=utf-8"), "", body.as_bytes());
            return;
        };
        if !val.is_object() {
            let body = json!({"ok": false, "rev": cur_rev, "error": "JSON yêu cầu phải là đối tượng."}).to_string();
            write_http_response(&mut stream, "400 Bad Request", Some("application/json; charset=utf-8"), "", body.as_bytes());
            return;
        }

        let (reply_tx, reply_rx) = mpsc::sync_channel::<ActionReply>(1);
        if action_tx
            .send(UiActionRequest {
                kind: UiRequestKind::Action(val),
                reply: reply_tx,
            })
            .is_err()
        {
            let body = json!({"ok": false, "rev": cur_rev, "error": "Ứng dụng đang đóng."}).to_string();
            write_http_response(&mut stream, "503 Service Unavailable", Some("application/json; charset=utf-8"), "", body.as_bytes());
            return;
        }
        if hwnd_val != 0 {
            unsafe {
                PostMessageW(hwnd_val as HWND, WM_TIMER, TIMER, 0);
            }
        }
        match reply_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(reply) => {
                let resp = reply.to_json().to_string();
                write_http_response(
                    &mut stream,
                    "200 OK",
                    Some("application/json; charset=utf-8"),
                    "",
                    resp.as_bytes(),
                );
            }
            Err(_) => {
                let (latest_rev, _) = read_cached_snapshot(shared_state);
                let resp = json!({"ok": false, "rev": latest_rev, "error": "Giao diện tạm thời bận, vui lòng thử lại."}).to_string();
                write_http_response(
                    &mut stream,
                    "503 Service Unavailable",
                    Some("application/json; charset=utf-8"),
                    "",
                    resp.as_bytes(),
                );
            }
        }
    } else if method == "POST" && path == "/api/upload" {
        let (cur_rev, _) = read_cached_snapshot(shared_state);
        let Some(len) = content_len else {
            let body = json!({"ok": false, "rev": cur_rev, "error": "Thiếu Content-Length hợp lệ."}).to_string();
            write_http_response(&mut stream, "400 Bad Request", Some("application/json; charset=utf-8"), "", body.as_bytes());
            return;
        };
        if len == 0 {
            let body = json!({"ok": false, "rev": cur_rev, "error": "Tệp đính kèm trống."}).to_string();
            write_http_response(&mut stream, "400 Bad Request", Some("application/json; charset=utf-8"), "", body.as_bytes());
            return;
        }
        if len > MAX_HTTP_UPLOAD_BODY {
            let body = json!({"ok": false, "rev": cur_rev, "error": "Tệp đính kèm vượt giới hạn 16 MiB."}).to_string();
            write_http_response(&mut stream, "400 Bad Request", Some("application/json; charset=utf-8"), "", body.as_bytes());
            return;
        }
        let platform = parse_query_param(target, "platform")
            .map(percent_decode_query)
            .unwrap_or_default();
        let account_id = parse_query_param(target, "account_id")
            .map(percent_decode_query)
            .unwrap_or_default();
        let thread_id = parse_query_param(target, "thread_id")
            .map(percent_decode_query)
            .unwrap_or_default();
        let index = parse_query_param(target, "index").and_then(|v| v.parse::<usize>().ok());
        if index.is_none()
            && (!matches!(platform.as_str(), "zalo" | "messenger") || thread_id.is_empty())
        {
            let body = json!({"ok": false, "rev": cur_rev, "error": "Thiếu thông tin hội thoại đích."}).to_string();
            write_http_response(&mut stream, "400 Bad Request", Some("application/json; charset=utf-8"), "", body.as_bytes());
            return;
        }
        let mime = parse_query_param(target, "mime")
            .map(percent_decode_query)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                let ct = content_type_header.split(';').next().unwrap_or("").trim();
                (!ct.is_empty()).then(|| ct.to_owned())
            })
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        let raw_filename = parse_query_param(target, "filename")
            .map(percent_decode_query)
            .unwrap_or_default();
        let safe_name = sanitize_upload_filename(&raw_filename, &mime);
        let caption = parse_query_param(target, "caption")
            .map(percent_decode_query)
            .unwrap_or_default();
        let reply_to = parse_query_param(target, "reply_to").map(percent_decode_query).unwrap_or_default();

        let _ = reader.get_ref().set_read_timeout(Some(Duration::from_secs(15)));
        let uploads_dir = data_dir.join("uploads");
        if std::fs::create_dir_all(&uploads_dir).is_err() {
            let body = json!({"ok": false, "rev": cur_rev, "error": "Không tạo được thư mục lưu tệp tạm."}).to_string();
            write_http_response(&mut stream, "500 Internal Server Error", Some("application/json; charset=utf-8"), "", body.as_bytes());
            return;
        }
        let rand_hex = secure::random_token_hex(12).unwrap_or_else(|_| {
            format!(
                "{:x}{:x}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            )
        });
        let file_path = uploads_dir.join(format!("{rand_hex}_{safe_name}"));
        let write_ok = (|| -> io::Result<()> {
            let mut file = std::fs::File::create(&file_path)?;
            let mut remaining = len;
            let mut buf = [0u8; 64 * 1024];
            while remaining > 0 {
                let to_read = remaining.min(buf.len());
                let n = reader.read(&mut buf[..to_read])?;
                if n == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "truncated upload body",
                    ));
                }
                file.write_all(&buf[..n])?;
                remaining -= n;
            }
            file.flush()?;
            Ok(())
        })();
        if write_ok.is_err() {
            let _ = std::fs::remove_file(&file_path);
            let body = json!({"ok": false, "rev": cur_rev, "error": "Không đọc hoặc lưu đủ dữ liệu tệp đính kèm."}).to_string();
            write_http_response(&mut stream, "400 Bad Request", Some("application/json; charset=utf-8"), "", body.as_bytes());
            return;
        }

        let (reply_tx, reply_rx) = mpsc::sync_channel::<ActionReply>(1);
        if action_tx
            .send(UiActionRequest {
                kind: UiRequestKind::Upload(UploadAttachmentRequest {
                    forward: parse_query_param(target, "forward") == Some("1"),
                    index,
                    platform,
                    account_id,
                    thread_id,
                    file_path: file_path.clone(),
                    filename: safe_name,
                    mime,
                    caption,
                    reply_to,
                }),
                reply: reply_tx,
            })
            .is_err()
        {
            let _ = std::fs::remove_file(&file_path);
            let body = json!({"ok": false, "rev": cur_rev, "error": "Ứng dụng đang đóng."}).to_string();
            write_http_response(&mut stream, "503 Service Unavailable", Some("application/json; charset=utf-8"), "", body.as_bytes());
            return;
        }
        if hwnd_val != 0 {
            unsafe {
                PostMessageW(hwnd_val as HWND, WM_TIMER, TIMER, 0);
            }
        }
        match reply_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(reply) => {
                let resp = reply.to_json().to_string();
                write_http_response(
                    &mut stream,
                    "200 OK",
                    Some("application/json; charset=utf-8"),
                    "",
                    resp.as_bytes(),
                );
            }
            Err(_) => {
                let (latest_rev, _) = read_cached_snapshot(shared_state);
                let resp = json!({"ok": false, "rev": latest_rev, "error": "Giao diện tạm thời bận, vui lòng thử lại."}).to_string();
                write_http_response(
                    &mut stream,
                    "503 Service Unavailable",
                    Some("application/json; charset=utf-8"),
                    "",
                    resp.as_bytes(),
                );
            }
        }
    } else {
        write_http_response(&mut stream, "404 Not Found", None, "", b"");
    }
}

struct ActiveConnGuard(Arc<AtomicUsize>);
impl Drop for ActiveConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn start_ui_server(
    root: PathBuf,
    data_dir: PathBuf,
    token: String,
    shared_state: SharedState,
    action_tx: Sender<UiActionRequest>,
    mcall_video: Arc<McallVideoHub>,
    hwnd_val: isize,
) -> Option<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").ok()?;
    let port = listener.local_addr().ok()?.port();
    let root = Arc::new(root);
    let data_dir = Arc::new(data_dir);
    let token = Arc::new(token);
    let active_conns = Arc::new(AtomicUsize::new(0));
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let prev = active_conns.fetch_add(1, Ordering::AcqRel);
            if prev >= MAX_HTTP_CONCURRENT_CONNS {
                active_conns.fetch_sub(1, Ordering::AcqRel);
                write_http_response(&mut stream, "503 Service Unavailable", None, "", b"");
                continue;
            }
            let guard = ActiveConnGuard(Arc::clone(&active_conns));
            let root = Arc::clone(&root);
            let data_dir = Arc::clone(&data_dir);
            let token = Arc::clone(&token);
            let shared_state = Arc::clone(&shared_state);
            let action_tx = action_tx.clone();
            let mcall_video = Arc::clone(&mcall_video);
            thread::spawn(move || {
                let _guard = guard;
                handle_http_client(
                    stream,
                    port,
                    &root,
                    &data_dir,
                    &token,
                    &shared_state,
                    &action_tx,
                    &mcall_video,
                    hwnd_val,
                );
            });
        }
    });
    Some(port)
}

// ================= GDI+ FALLBACK HELPERS =================
#[derive(Clone, Copy)]
struct CornerRadii {
    tl: f32,
    tr: f32,
    br: f32,
    bl: f32,
}

impl CornerRadii {
    fn uniform(r: f32) -> Self {
        Self { tl: r, tr: r, br: r, bl: r }
    }
}

unsafe fn create_rounded_path(x: f32, y: f32, w: f32, h: f32, radii: CornerRadii) -> *mut c_void {
    let mut path = null_mut();
    if GdipCreatePath(0, &mut path) != 0 || path.is_null() { return null_mut(); }
    let max_r = (w.min(h) * 0.5).max(0.0);
    let (tl, tr, br, bl) = (radii.tl.min(max_r), radii.tr.min(max_r), radii.br.min(max_r), radii.bl.min(max_r));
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

unsafe fn aa_box_corners(dc: HDC, r: RECT, fill: Option<u32>, border: Option<(u32, f32)>, radii: CornerRadii) {
    let w = (r.right - r.left) as f32;
    let h = (r.bottom - r.top) as f32;
    if w <= 0.0 || h <= 0.0 { return; }
    let mut g = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 || g.is_null() { return; }
    GdipSetSmoothingMode(g, 4);
    let path = create_rounded_path(r.left as f32 + 0.5, r.top as f32 + 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0), radii);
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
    aa_box_corners(dc, r, fill, border, CornerRadii::uniform(radius as f32));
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

unsafe fn configure_dpi() {
    // System DPI awareness can make WebView2 reject the controller on mixed-DPI displays.
    if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0 {
        SetProcessDPIAware();
    }
}

pub(crate) unsafe fn window_size(hwnd: HWND, width: i32, height: i32) -> POINT {
    let dpi = GetDpiForWindow(hwnd).max(96) as i32;
    POINT { x: width * dpi / 96, y: height * dpi / 96 }
}

pub(crate) unsafe fn apply_dpi_rect(hwnd: HWND, lp: LPARAM) -> LRESULT {
    let Some(r) = (lp as *const RECT).as_ref() else { return 0 };
    SetWindowPos(hwnd, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top,
        SWP_NOACTIVATE | SWP_NOZORDER);
    0
}
unsafe fn scale(value: i32) -> i32 {
    static SYSTEM_DPI: OnceLock<i32> = OnceLock::new();
    value * SYSTEM_DPI.get_or_init(|| GetDpiForSystem().max(96) as i32) / 96
}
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
    account_id: String,
    thread_id: String,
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
    let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const App;
    if !app.is_null() && !(*app).webview_host.is_null() {
        fill_rect_color(screen_dc, ps.rcPaint, rgb(14, 36, 48));
        EndPaint(hwnd, &ps);
        return;
    }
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
        DrawIconEx(dc, logo_r.left, logo_r.top, app_icon(), scale(38), scale(38), 0, null_mut(), DI_NORMAL);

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
                aa_box_corners(dc, in_bub, Some(WHITE), Some((BORDER_STRONG, 1.0)), CornerRadii { tl: scale(4) as f32, tr: scale(14) as f32, br: scale(14) as f32, bl: scale(14) as f32 });
                SelectObject(dc, fonts.tiny as HGDIOBJ);
                draw_label(dc, "Nguyễn An  ·  Zalo", RECT { left: in_bub.left + scale(12), top: in_bub.top + scale(8), right: in_bub.right - scale(12), bottom: in_bub.top + scale(24) }, ZALO_BLUE, DT_SINGLELINE);
                SelectObject(dc, fonts.small as HGDIOBJ);
                draw_label(dc, "Giao diện bong bóng chat mới nhìn trực quan và dễ đọc hơn hẳn! 👋", RECT { left: in_bub.left + scale(12), top: in_bub.top + scale(26), right: in_bub.right - scale(48), bottom: in_bub.bottom - scale(6) }, INK, DT_WORDBREAK);
                SelectObject(dc, fonts.tiny as HGDIOBJ);
                draw_label(dc, "12:30", RECT { left: in_bub.right - scale(46), top: in_bub.bottom - scale(20), right: in_bub.right - scale(10), bottom: in_bub.bottom - scale(5) }, MUTED_LIGHT, DT_RIGHT | DT_SINGLELINE);

                let out_bub = RECT { left: prev_r.left + scale(96), top: in_bub.bottom + scale(10), right: prev_r.right - scale(16), bottom: in_bub.bottom + scale(64) };
                if out_bub.bottom <= prev_r.bottom - scale(8) {
                    aa_box_corners(dc, out_bub, Some(BUBBLE_OUT_META), None, CornerRadii { tl: scale(14) as f32, tr: scale(14) as f32, br: scale(4) as f32, bl: scale(14) as f32 });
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
                    let s_label = match m.status.as_str() {
                        "Đang gửi" => "Đang gửi…",
                        "Chưa xác nhận gửi" => "⚠ Chưa xác nhận gửi",
                        status => status,
                    };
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
                    aa_box_corners(dc, br, Some(fill_col), border, CornerRadii { tl: r_big, tr: r_big, br: r_small, bl: r_big });
                } else {
                    let border = if is_selected { (BRAND, scale(2) as f32) } else { (BORDER_STRONG, 1.0) };
                    aa_box_corners(dc, br, Some(WHITE), Some(border), CornerRadii { tl: r_small, tr: r_big, br: r_big, bl: r_big });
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
                if msg == WM_LBUTTONDBLCLK
                    && let Some(idx) = hit
                    && let Some(m) = st.messages.get(idx)
                {
                    to_copy = Some(m.text.clone());
                    st.copied_msg = Some(idx);
                }
            }
            if let Some(txt) = to_copy { let _ = copy_to_clipboard(hwnd, &txt); }
            InvalidateRect(hwnd, null(), 0);
            return 0;
        }
        WM_KEYDOWN => {
            let vk = wp as u16;
            let ctrl = (GetKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
            if ctrl && vk == b'C' as u16 {
                let mut to_copy: Option<String> = None;
                if let Some(st) = get_chat_state(hwnd)
                    && let Some(idx) = st.selected_msg
                    && let Some(m) = st.messages.get(idx)
                {
                    to_copy = Some(m.text.clone());
                    st.copied_msg = Some(idx);
                }
                if let Some(txt) = to_copy {
                    let _ = copy_to_clipboard(hwnd, &txt);
                    InvalidateRect(hwnd, null(), 0);
                }
                return 0;
            }
            let mut r: RECT = mem::zeroed();
            GetClientRect(hwnd, &mut r);
            let page = (r.bottom - scale(40)).max(scale(80));
            let delta = match vk {
                VK_UP => Some(-scale(48)),
                VK_DOWN => Some(scale(48)),
                VK_PRIOR => Some(-page),
                VK_NEXT => Some(page),
                VK_HOME => Some(i32::MIN / 2),
                VK_END => Some(i32::MAX / 2),
                _ => None,
            };
            if let Some(step) = delta {
                if let Some(st) = get_chat_state(hwnd) {
                    let max_s = (st.content_height - r.bottom).max(0);
                    st.scroll_y = st.scroll_y.saturating_add(step).clamp(0, max_s);
                }
                InvalidateRect(hwnd, null(), 0);
                return 0;
            }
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
        if (0..200_000).contains(&len) {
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

struct Worker {
    child: Child,
    commands: Option<SyncSender<Value>>,
    generation: u64,
    job: usize,
    profile: Option<PathBuf>,
}

unsafe fn worker_job(process: HANDLE) -> std::io::Result<HANDLE> {
    let job = CreateJobObjectW(null(), null());
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = mem::zeroed();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if job.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    if SetInformationJobObject(
        job,
        JobObjectExtendedLimitInformation,
        (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
        mem::size_of_val(&limits) as u32,
    ) == 0
        || AssignProcessToJobObject(job, process) == 0
    {
        let error = std::io::Error::last_os_error();
        CloseHandle(job);
        return Err(error);
    }
    Ok(job)
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(cmds) = self.commands.take() {
            let _ = cmds.try_send(json!({"cmd": "shutdown"}));
            // Drop `cmds` right away so writer thread flushes shutdown and closes stdin (EOF).
        }
        for _ in 0..80 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        unsafe {
            if self.job != 0 {
                CloseHandle(self.job as HANDLE);
                self.job = 0;
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(path) = &self.profile
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("messenger-login-"))
            && let Some(parent) = path.parent().and_then(|p| p.canonicalize().ok())
        {
            for _ in 0..20 {
                let Ok(resolved) = path.canonicalize() else {
                    break;
                };
                if resolved.parent() != Some(parent.as_path()) {
                    break;
                }
                if std::fs::remove_dir_all(path).is_ok() {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

#[derive(Clone, Debug)]
struct ZaloSyncState {
    stage: String,
    message: String,
    reason: String,
    can_retry: bool,
    imported_threads: u64,
    imported_messages: u64,
}

impl Default for ZaloSyncState {
    fn default() -> Self {
        Self {
            stage: "idle".into(),
            message: String::new(),
            reason: String::new(),
            can_retry: false,
            imported_threads: 0,
            imported_messages: 0,
        }
    }
}

struct Auth {
    hwnd: HWND,
    open: bool,
    pending: Option<Value>,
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

// One outstanding gallery page. It never replaces the transcript's sliding history window.
struct MediaPage {
    request_id: String,
    platform: String,
    account: String,
    thread: String,
    started: Instant,
    oldest: Option<(i64, String)>,
    items: Vec<Value>,
    result: Option<Value>,
}

impl MediaPage {
    fn receive(&mut self, event: &Value) {
        if self.result.is_some() || event["thread_id"] != self.thread {
            return;
        }
        let error = event["error"].as_str().unwrap_or("");
        if event["account_id"] != self.account && error.is_empty() {
            return;
        }
        if event["event"] == "history_page" {
            let (ts, reference) = self.oldest.take().unwrap_or_default();
            let reference = event["reference_id"].as_str().unwrap_or(&reference);
            let before = event["before"].as_i64().filter(|v| *v > 0).unwrap_or(ts);
            self.result = Some(json!({
                "request_id": self.request_id, "platform": self.platform,
                "account_id": self.account, "thread_id": self.thread,
                "before": before, "reference_id": reference, "cursor": event["cursor"],
                "has_more": event["has_more"], "error": error,
                "items": std::mem::take(&mut self.items)
            }));
            return;
        }
        if event["event"] != "message" || event["history_page"] != true {
            return;
        }
        let Some(id) = event["id"].as_str().filter(|id| !id.is_empty()) else { return };
        let ts = chat_hub::model::normalize_ts_ms(event["timestamp"].as_i64().unwrap_or(0));
        if ts > 0 && self.oldest.as_ref().is_none_or(|(time, prev)| {
            let numeric = id.bytes().chain(prev.bytes()).all(|b| b.is_ascii_digit());
            ts < *time || (ts == *time && if numeric {
                (id.len(), id) < (prev.len(), prev.as_str())
            } else {
                id < prev.as_str()
            })
        }) {
            self.oldest = Some((ts, id.to_owned()));
        }
        let recalled = event["recalled"] == true || event["text"] == "[Tin nhắn đã được thu hồi]";
        let attachments: Vec<_> = event["attachments"].as_array().into_iter().flatten()
            .enumerate().filter(|(_, a)| matches!(a["kind"].as_str(),
                Some("image" | "video" | "file" | "link" | "url" | "share")))
            .map(|(index, a)| json!({"index": index, "kind": a["kind"], "url": a["url"],
                                     "preview_url": a["preview_url"], "name": a["name"]}))
            .collect();
        let text = event["text"].as_str().unwrap_or("");
        let has_link = text.as_bytes().windows(4).any(|w| w.eq_ignore_ascii_case(b"http"));
        if recalled || has_link || !attachments.is_empty() {
            self.items.push(json!({"id": id, "timestamp": ts, "sender": event["sender"],
                                   "text": if has_link { text } else { "" },
                                   "attachments": attachments, "recalled": recalled}));
        }
    }
}

struct HomeProfile {
    platform: String,
    account: String,
    name: String,
}

impl HomeProfile {
    fn new(platform: &str, account: &str, name: &str) -> Option<Self> {
        let name = name.trim();
        if account.is_empty() || name.is_empty() || name == account || name == "Bạn"
            || name.chars().all(|c| c.is_ascii_digit()) || name.chars().any(char::is_control) {
            return None;
        }
        Some(Self { platform: platform.into(), account: account.into(), name: name.into() })
    }

    fn restore(dir: &Path, platform: &str, session: &Value) -> Option<Self> {
        let account = match platform {
            "messenger" => session["cookies"]["c_user"].as_str()?,
            "zalo" => session["chathub_account_id"].as_str()?,
            _ => return None,
        };
        let saved: Value = serde_json::from_slice(&secure::load(&dir.join(HOME_NAME_PREF)).ok()?).ok()?;
        if saved["platform"] != platform || saved["account"] != account { return None; }
        Self::new(platform, account, saved["name"].as_str()?)
    }
}

struct App {
    hwnd: HWND,
    list: HWND,
    chat: HWND,
    compose: HWND,
    search: HWND,
    zalo_button: HWND,
    meta_button: HWND,
    send_button: HWND,
    filter_all_btn: HWND,
    filter_meta_btn: HWND,
    filter_zalo_btn: HWND,
    filter_mode: u8,
    visible_threads: Vec<usize>,
    webview_host: *mut WebViewHost,
    ui_port: u16,
    ui_token: String,
    mcall_video: Arc<McallVideoHub>,
    wv2_tx: Sender<MessengerWv2Event>,
    wv2_rx: Receiver<MessengerWv2Event>,
    messenger_login_host: Option<MessengerLoginHost>,
    messenger_call_host: Option<MessengerCallHost>,
    messenger_listener: Option<MessengerCallHost>,
    listen_requested: Option<Instant>,
    closing_calls: Vec<(MessengerCallHost, Instant)>,
    live_streams: (bool, bool),
    call_window: Option<CallWindow>,
    messenger_share: MessengerShare,
    exit_after_hangup: bool,
    shared_state: SharedState,
    state_rev: u64,
    meta_sync_rev: u64,
    meta_channels: Option<(bool, bool)>,
    zalo_sync_rev: u64,
    zalo_sync: ZaloSyncState,
    update: crate::update::Update,
    calls: CallManager,
    active_accounts: HashMap<String, String>,
    home_profiles: Vec<HomeProfile>,
    last_chat: Option<String>,
    banner: String,
    banner_seq: u64,
    model: Model,
    media_page: Option<MediaPage>,
    selected: Option<usize>,
    workers: HashMap<String, Worker>,
    reaping: Vec<thread::JoinHandle<()>>,
    statuses: HashMap<String, String>,
    online: HashMap<String, bool>,
    tx: Sender<Value>,
    rx: Receiver<Value>,
    priority_tx: Sender<Value>,
    priority_rx: Receiver<Value>,
    action_rx: Receiver<UiActionRequest>,
    root: PathBuf,
    data: PathBuf,
    job: HANDLE,
    instance_mutex: HANDLE,
    font: HFONT,
    extra_fonts: Vec<HFONT>,
    auth: Auth,
    generation: u64,
    request: u64,
    gdiplus: usize,
    notifications_enabled: bool,
    hide_read_receipts: bool,
    messenger_viewing: Option<(u64, String, bool, String)>,
    tray_added: bool,
    last_msg_notify: Option<Instant>,
    last_unread_title: u32,
    dirty: bool,
}

impl App {
    unsafe fn awaiting_main_page(&self) -> bool {
        !self.webview_host.is_null() && !(*self.webview_host).page_ready
    }

    unsafe fn recover_main_window(&mut self) {
        if !self.awaiting_main_page() {
            return;
        }
        let host = &*self.webview_host;
        if host.stage != 3 && host.created.elapsed() < Duration::from_secs(12) {
            return;
        }
        for &control in &host.fallback_controls {
            ShowWindow(control, SW_SHOW);
        }
        let host = mem::replace(&mut self.webview_host, null_mut());
        close_webview2(host);
        self.layout();
        self.render();
        ShowWindow(self.hwnd, SW_SHOW);
    }

    unsafe fn add_tray_icon(&mut self) {
        if self.tray_added || self.hwnd.is_null() || IsWindow(self.hwnd) == 0 {
            return;
        }
        let mut nid: NotifyIconDataW = mem::zeroed();
        nid.cb_size = mem::size_of::<NotifyIconDataW>() as u32;
        nid.hwnd = self.hwnd;
        nid.u_id = TRAY_ICON_ID;
        nid.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.u_callback_message = WM_TRAYICON;
        nid.h_icon = app_icon();
        write_utf16_fixed(&mut nid.sz_tip, "ChatHub — Messenger & Zalo");
        if Shell_NotifyIconW(NIM_ADD, &nid) != 0 {
            self.tray_added = true;
        }
    }

    unsafe fn remove_tray_icon(&mut self) {
        if !self.tray_added || self.hwnd.is_null() {
            return;
        }
        let mut nid: NotifyIconDataW = mem::zeroed();
        nid.cb_size = mem::size_of::<NotifyIconDataW>() as u32;
        nid.hwnd = self.hwnd;
        nid.u_id = TRAY_ICON_ID;
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        self.tray_added = false;
    }

    unsafe fn show_tray_balloon(&mut self, title: &str, body: &str) {
        if !self.notifications_enabled || self.hwnd.is_null() || IsWindow(self.hwnd) == 0 {
            return;
        }
        if !self.tray_added {
            self.add_tray_icon();
        }
        if !self.tray_added {
            return;
        }
        let mut nid: NotifyIconDataW = mem::zeroed();
        nid.cb_size = mem::size_of::<NotifyIconDataW>() as u32;
        nid.hwnd = self.hwnd;
        nid.u_id = TRAY_ICON_ID;
        nid.u_flags = NIF_INFO;
        nid.dw_info_flags = NIIF_INFO;
        write_utf16_fixed(&mut nid.sz_info_title, title);
        write_utf16_fixed(&mut nid.sz_info, body);
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }

    unsafe fn sync_window_title(&mut self) {
        let total_unread = self
            .model
            .threads
            .iter()
            .map(|t| t.unread_count)
            .fold(0u32, u32::saturating_add);
        if total_unread != self.last_unread_title {
            self.last_unread_title = total_unread;
            if !self.hwnd.is_null() && IsWindow(self.hwnd) != 0 {
                text(self.hwnd, &format_window_title(total_unread));
            }
        }
    }

    unsafe fn notify_live_message(
        &mut self,
        platform: &str,
        thread_idx: usize,
        sender: &str,
        body: &str,
    ) {
        if !self.notifications_enabled {
            return;
        }
        let window_focused = !self.hwnd.is_null()
            && IsWindow(self.hwnd) != 0
            && GetForegroundWindow() == self.hwnd
            && IsIconic(self.hwnd) == 0;
        let viewing_this_thread = window_focused && self.selected == Some(thread_idx);
        if viewing_this_thread {
            return;
        }
        let now = Instant::now();
        if let Some(last) = self.last_msg_notify
            && now.duration_since(last) < MSG_NOTIFY_COOLDOWN
        {
            return;
        }
        self.last_msg_notify = Some(now);
        let plat_label = if platform == "zalo" { "Zalo" } else { "Messenger" };
        let title = format!("{sender} ({plat_label})");
        let snippet = if body.trim().is_empty() {
            "Bạn có tin nhắn mới"
        } else {
            body.trim()
        };
        self.show_tray_balloon(&title, snippet);
        self.flash_if_unfocused();
    }

    unsafe fn notify_incoming_call(&mut self, caller: &str, mode: CallMode) {
        if !self.notifications_enabled {
            return;
        }
        let mode_label = if mode == CallMode::Video { "video" } else { "thoại" };
        let body = format!("📞 Cuộc gọi {mode_label} đến từ {caller}");
        self.show_tray_balloon("Cuộc gọi đến — ChatHub", &body);
        self.flash_if_unfocused();
    }

    unsafe fn listen_for_messenger_calls(&mut self) {
        if self.hwnd.is_null() || self.messenger_listener.is_some() || self.messenger_call_host.is_some()
            || !self.closing_calls.is_empty()
            || self.calls.active_call.as_ref().is_some_and(|c| c.platform == "messenger")
            || !self.online.get("messenger").copied().unwrap_or(false)
            || self.listen_requested.is_some_and(|t| t.elapsed() < Duration::from_secs(45))
        { return; }
        let Some(account) = self.active_accounts.get("messenger") else { return };
        self.listen_requested = Some(Instant::now());
        if crate::messenger_wv2::find_webview2_dll().is_some() {
            let _ = self.write("messenger", &json!({"cmd":"listen_calls","account_id":account}));
        }
    }

    unsafe fn leave_messenger_call(&mut self) {
        if let Some(host) = self.messenger_call_host.take() {
            host.begin_hangup();
            self.closing_calls.push((host, Instant::now() + Duration::from_secs(3)));
        }
        self.messenger_share = MessengerShare::default();
        self.live_streams = (false, false);
    }

    unsafe fn open_call_window(&mut self) {
        if self.ui_port != 0 && self.webview_active() && self.calls.active_call.is_some()
            && self.call_window.is_none()
        {
            self.call_window = CallWindow::create(&self.data, self.ui_port, &self.ui_token);
        }
    }

    unsafe fn cleanup_ui_handles(&mut self) {
        self.call_window = None;
        self.closing_calls.clear();
        self.messenger_listener = None;
        self.remove_tray_icon();
        if let Some(mut login) = self.messenger_login_host.take() {
            login.close();
        }
        if let Some(mut call) = self.messenger_call_host.take() {
            call.close();
        }
        if !self.webview_host.is_null() {
            close_webview2(self.webview_host);
            self.webview_host = null_mut();
        }
        if !self.chat.is_null() && IsWindow(self.chat) != 0 {
            let state_ptr = GetWindowLongPtrW(self.chat, GWLP_USERDATA) as *mut ChatViewState;
            if !state_ptr.is_null() {
                SetWindowLongPtrW(self.chat, GWLP_USERDATA, 0);
                drop(Box::from_raw(state_ptr));
            }
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // Shut down all running workers in parallel instead of sequentially waiting 4-6s per worker.
        let active_workers: Vec<Worker> = self.workers.drain().map(|(_, w)| w).collect();
        for worker in active_workers {
            self.reaping.push(thread::spawn(move || drop(worker)));
        }
        unsafe {
            self.cleanup_ui_handles();
            for cleanup in self.reaping.drain(..) {
                let _ = cleanup.join();
            }
            if !self.job.is_null() {
                CloseHandle(self.job);
                self.job = null_mut();
            }
            if !self.auth.bitmap.is_null() {
                DeleteObject(self.auth.bitmap);
                self.auth.bitmap = null_mut();
            }
            if !self.font.is_null() {
                DeleteObject(self.font);
                self.font = null_mut();
            }
            for font in self.extra_fonts.drain(..) {
                DeleteObject(font);
            }
            if self.gdiplus != 0 {
                GdiplusShutdown(self.gdiplus);
                self.gdiplus = 0;
            }
            if !self.instance_mutex.is_null() {
                CloseHandle(self.instance_mutex);
                self.instance_mutex = null_mut();
            }
        }
        let _ = std::fs::remove_file(self.data.join("zalo-qr.png"));
    }
}

fn sweep_stale_temp_dirs(data: &Path) {
    let _ = std::fs::remove_file(data.join("zalo-qr.png"));
    let _ = std::fs::remove_file(data.join("zalo-qr.png.tmp"));
    if let Ok(entries) = std::fs::read_dir(data) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            let is_stale_staging =
                name_str.starts_with("messenger-login-") || name_str.starts_with("zalo-phone-");
            if is_stale_staging && entry.file_type().is_ok_and(|t| t.is_dir()) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    sweep_stale_uploads(&data.join("uploads"), Duration::from_secs(3600));
}

fn sweep_stale_uploads(uploads_dir: &Path, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(uploads_dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let is_stale = meta
            .modified()
            .ok()
            .and_then(|mtime| now.duration_since(mtime).ok())
            .is_some_and(|age| age >= max_age);
        if is_stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

unsafe fn private_data_dir() -> std::io::Result<PathBuf> {
    let data = PathBuf::from(
        std::env::var_os("LOCALAPPDATA")
            .ok_or_else(|| std::io::Error::other("LOCALAPPDATA missing"))?,
    )
    .join("ChatHub");
    std::fs::create_dir_all(&data)?;
    let mut token = null_mut();
    if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut needed = 0;
    GetTokenInformation(token, TokenUser, null_mut(), 0, &mut needed);
    let mut buffer = vec![0usize; (needed as usize).div_ceil(mem::size_of::<usize>())];
    let result = GetTokenInformation(
        token,
        TokenUser,
        buffer.as_mut_ptr().cast(),
        needed,
        &mut needed,
    );
    CloseHandle(token);
    if result == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let user = &*(buffer.as_ptr() as *const TOKEN_USER);
    let mut sid = null_mut();
    if ConvertSidToStringSidW(user.User.Sid, &mut sid) == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut n = 0;
    while *sid.add(n) != 0 {
        n += 1;
    }
    let sid_text = String::from_utf16_lossy(std::slice::from_raw_parts(sid, n));
    LocalFree(sid.cast());
    let sddl = wide(&format!("D:P(A;OICI;FA;;;{sid_text})(A;OICI;FA;;;SY)"));
    let mut descriptor = null_mut();
    if ConvertStringSecurityDescriptorToSecurityDescriptorW(
        sddl.as_ptr(),
        1,
        &mut descriptor,
        null_mut(),
    ) == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    let mut dacl_present = 0;
    let mut dacl_defaulted = 0;
    let mut dacl: *mut ACL = null_mut();
    let mut data_wide = wide(&data.to_string_lossy());
    let acl_res = if GetSecurityDescriptorDacl(
        descriptor,
        &mut dacl_present,
        &mut dacl,
        &mut dacl_defaulted,
    ) != 0
        && dacl_present != 0
    {
        let status = SetNamedSecurityInfoW(
            data_wide.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            dacl,
            null(),
        );
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(status as i32))
        }
    } else if SetFileSecurityW(
        data_wide.as_ptr(),
        DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
        descriptor,
    ) != 0
    {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    };
    LocalFree(descriptor);
    acl_res?;
    Ok(data)
}

const INBOX_LIMIT: usize = 2 << 20;
const INBOX_FILE: &str = "messenger-inbox.cache";

fn save_inbox(path: &Path, model: &Model, account: &str) -> io::Result<()> {
    let mut threads: Vec<_> = model.threads.iter()
        .filter(|t| t.platform == "messenger" && t.account_id == account)
        .collect();
    if threads.is_empty() { return Ok(()); }
    threads.sort_by_cached_key(|t| std::cmp::Reverse(t.activity_ts()));
    let mut bytes = Vec::new();
    let mut append = |event: Value| -> io::Result<bool> {
        let prev = bytes.len();
        serde_json::to_writer(&mut bytes, &event)?;
        bytes.push(b'\n');
        if bytes.len() > INBOX_LIMIT - 4096 {
            bytes.truncate(prev);
            return Ok(false);
        }
        Ok(true)
    };
    // Loopback URLs expire with the worker. Keep links and small image previews.
    let remote = |s: &str| s.starts_with("https://") && s.len() <= 8192;
    for (rank, t) in threads.iter().take(64).enumerate() {
        if !append(json!({"event":"thread","account_id":account,"thread_id":t.id,
            "thread_type":t.kind,"title":t.title,"avatar_url":t.avatar_url,"timestamp":t.timestamp,
            "snippet":t.snippet.chars().take(512).collect::<String>(),"mute_until":t.mute_until,
            "unread_count":t.unread_count,"last_read_ts":t.last_read_ts}))? { break; }
        let count = match rank { 0 => 80, 1..=7 => 32, _ => 1 };
        for m in t.messages.iter().rev().take(count) {
            if !matches!(m.status.as_str(), "" | "Đã gửi") || is_call_signal(&m.text)
                || m.timestamp <= 0 || m.text.len() > 40_000 { continue; }
            let attachments: Vec<_> = m.attachments.iter().take(10).filter_map(|a| {
                let url = if remote(&a.url) { &a.url[..] } else { "" };
                let preview = [&a.preview_url, &a.url].into_iter().find(|s| remote(s)
                    || (s.starts_with("data:image/") && s.len() <= 24 * 1024));
                if url.is_empty() && preview.is_none() { return None; }
                Some(json!({"kind":a.kind,"url":url,"preview_url":preview,"name":a.name,
                    "subtitle":a.subtitle,"header":a.header,"header_avatar":a.header_avatar}))
            }).collect();
            if !append(json!({"event":"message","account_id":account,"thread_id":t.id,
                "thread_type":t.kind,"id":m.id,"sender_id":m.sender_id,"sender":m.sender,
                "sender_avatar":m.sender_avatar,"own":m.own,"timestamp":m.timestamp,
                "text":m.text,"attachments":attachments,"recalled_text":m.recalled_text,"quote":m.quote,
                "call":m.call.as_ref().map(|c| json!({"mode":c.mode,"state":c.state,
                    "duration_sec":c.duration_sec,"paired":c.paired}))}))? { break; }
        }
    }
    secure::save_limited(path, &bytes, INBOX_LIMIT)
}

fn restore_inbox(path: &Path, model: &mut Model, account: &str) {
    if account.is_empty() || model.threads.iter().any(|t| t.platform == "messenger")
        || !path.metadata().is_ok_and(|m| m.len() <= INBOX_LIMIT as u64) { return; }
    let Ok(data) = secure::load(path) else { return };
    for mut event in serde_json::Deserializer::from_slice(&data).into_iter::<Value>().map_while(Result::ok) {
        if event["account_id"] != account || !matches!(event["event"].as_str(), Some("thread" | "message")) { break; }
        event["platform"] = json!("messenger");
        event["historical"] = json!(true);
        let _ = model.apply(&event);
    }
}

fn has_multiple_accounts(threads: &[chat_hub::model::Thread], platform: &str) -> bool {
    let mut first: Option<&str> = None;
    for t in threads.iter().filter(|t| t.platform == platform) {
        match first {
            None => first = Some(t.account_id.as_str()),
            Some(acc) if acc != t.account_id => return true,
            _ => {}
        }
    }
    false
}

impl App {
    fn save_home_name(&self) -> io::Result<()> {
        let path = self.data.join(HOME_NAME_PREF);
        if let Some(p) = self.home_profiles.first() {
            let value = json!({"platform":p.platform, "account":p.account, "name":p.name});
            secure::save(&path, value.to_string().as_bytes())
        } else {
            match std::fs::remove_file(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            }
        }
    }

    fn forget_home_profile(&mut self, platform: &str) -> io::Result<()> {
        let selected = if let Some(p) = self.home_profiles.first() {
            p.platform == platform
        } else {
            // A saved account can be signed out even when startup skipped session restore.
            secure::load(&self.data.join(HOME_NAME_PREF)).ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .is_some_and(|saved| saved["platform"] == platform)
        };
        self.home_profiles.retain(|p| p.platform != platform);
        if selected { self.save_home_name()?; }
        Ok(())
    }

    fn record_home_profile(&mut self, platform: &str, event: &Value) {
        // The signed-in profile can arrive before the chat socket connects.
        let Some(account) = event["account_id"].as_str() else { return; };
        if event["id"] != account || self.active_accounts.get(platform).is_some_and(|id| id != account) { return; }
        let Some(profile) = HomeProfile::new(platform, account, event["name"].as_str().unwrap_or("")) else { return; };
        // Contact updates, group nicknames and the other service must never rotate the greeting.
        if let Some(existing) = self.home_profiles.iter_mut().find(|p| p.platform == platform) {
            if existing.name == profile.name && existing.account == profile.account { return; }
            *existing = profile;
        } else {
            self.home_profiles.push(profile);
        }
        if self.home_profiles[0].platform == platform {
            let _ = self.save_home_name();
        }
    }

    unsafe fn webview_active(&self) -> bool {
        !self.webview_host.is_null()
            && !(*self.webview_host).closed.load(Ordering::Acquire)
            && (*self.webview_host).stage == 2
    }

    fn sync_call_messages(&mut self) {
        for entry in self.calls.take_new_events() {
            if entry.platform != "messenger" || entry.thread_id.is_empty() || entry.thread_id.starts_with("web-")
                || self.active_accounts.get("messenger") != Some(&entry.account_id) { continue; }
            let suffix = match entry.state {
                CallState::Missed => " nhỡ",
                CallState::Rejected => " bị từ chối",
                CallState::Ended => " đã kết thúc",
                _ => continue,
            };
            let label = if entry.mode == CallMode::Video { "video" } else { "thoại" };
            let id = if entry.call_id.is_empty() { entry.timestamp.to_string() } else { entry.call_id.clone() };
            let kind = self.model.find_thread_index("messenger", &entry.account_id, &entry.thread_id)
                .map(|i| self.model.threads[i].kind).unwrap_or_default();
            let _ = self.model.apply(&json!({
                "event":"message","platform":"messenger","account_id":entry.account_id,
                "thread_id":entry.thread_id,"thread_type":kind,"id":format!("local-call:{id}"),
                "text":format!("Cuộc gọi {label}{suffix}"),"timestamp":entry.timestamp,
                "historical":true,"own":entry.outgoing,
                "call":{"mode":entry.mode.as_str(),"state":entry.state.as_str(),"duration_sec":entry.duration_sec}
            }));
        }
    }

    unsafe fn sync_web_snapshot(&mut self) {
        self.sync_call_messages();
        self.sync_window_title();
        if self.calls.active_call.is_none() {
            self.call_window = None;
            self.messenger_share = MessengerShare::default();
        }
        self.state_rev += 1;
        let rev = self.state_rev;
        let m_state: u8 = if self.online.get("messenger").copied().unwrap_or(false) {
            2
        } else if self.workers.contains_key("messenger") {
            1
        } else {
            0
        };
        let z_state: u8 = if self.online.get("zalo").copied().unwrap_or(false) {
            2
        } else if self.workers.contains_key("zalo") {
            1
        } else {
            0
        };
        let m_txt = self
            .statuses
            .get("messenger")
            .map(String::as_str)
            .unwrap_or("Messenger: chưa kết nối");
        let z_txt = self
            .statuses
            .get("zalo")
            .map(String::as_str)
            .unwrap_or("Zalo: chưa kết nối");
        let banner_status = format!("{m_txt}   ·   {z_txt}");
        let selected_key = self
            .selected
            .and_then(|i| self.model.threads.get(i))
            .map(|t| format!("{}:{}:{}", t.platform, t.account_id, t.id));

        // Preload the last conversation without selecting or marking it read on Home.
        let recent = self.last_chat.as_deref().and_then(|key| {
            let mut parts = key.splitn(3, ':');
            self.model.find_thread_index(parts.next()?, parts.next()?, parts.next()?)
        });
        let profile_name = self.home_profiles.first()
            .filter(|p| self.active_accounts.get(&p.platform).is_none_or(|id| id == &p.account))
            .map(|p| p.name.as_str());
        let full_thread = self.selected.or(recent).or_else(|| {
            self.model.threads.iter().enumerate()
                .max_by_key(|(i, t)| (t.activity_ts(), std::cmp::Reverse(*i)))
                .map(|(i, _)| i)
        });
        let threads_json: Vec<Value> = self
            .model
            .threads
            .iter()
            .enumerate()
            .map(|(i, t)| t.web_snapshot(full_thread == Some(i)))
            .collect();

        let mut calls = self.calls.snapshot();
        if self.messenger_call_host.is_some() && calls["active"]["platform"] == "messenger" {
            // A URL only identifies the stream. Wait for decoded frames before opening it.
            if !self.live_streams.0 { calls["active"]["local_video_url"] = json!(""); }
            if !self.live_streams.1 { calls["active"]["remote_video_url"] = json!(""); }
        }
        calls["window"] = json!(self.call_window.as_ref().is_some_and(|w| w.ready));
        calls["can_detach"] = json!(self.ui_port != 0);
        static ZALO_PC: OnceLock<bool> = OnceLock::new();
        calls["zalo_pc"] = json!(ZALO_PC.get_or_init(|| std::env::var_os("LOCALAPPDATA")
            .is_some_and(|dir| PathBuf::from(dir).join("Programs/Zalo/Zalo.exe").is_file())));
        calls["can_share_messenger"] = json!(self.messenger_call_host.is_some());
        if !self.messenger_share.id.is_empty() {
            calls["share_id"] = json!(self.messenger_share.id);
        }
        let call_json = Arc::new(json!({
            "rev":rev, "calls":calls,
            "share": { "id":self.messenger_share.id, "answer":self.messenger_share.answer,
                       "via_camera":self.messenger_share.via_camera,
                       "error":self.messenger_share.error, "ended_id":self.messenger_share.ended_id }
        }).to_string());
        let snap = json!({
            "rev": rev,
            "selected_key": selected_key,
            "profile_name": profile_name,
            "recent_key": recent.and(self.last_chat.as_deref()),
            "recent_pending": self.last_chat.is_some() && recent.is_none(),
            "update": self.update.snapshot(&self.root),
            "threads": threads_json,
            "media_page": self.media_page.as_ref().and_then(|p| p.result.as_ref()),
            "meta_state": m_state,
            "meta_status": m_txt,
            "zalo_state": z_state,
            "zalo_status": z_txt,
            "meta_has_session": self.data.join("messenger.session").exists(),
            "zalo_has_session": self.data.join("zalo.session").exists(),
            "meta_generation": self.workers.get("messenger").map(|w| w.generation).unwrap_or(0),
            "zalo_generation": self.workers.get("zalo").map(|w| w.generation).unwrap_or(0),
            "meta_sync_rev": self.meta_sync_rev,
            "meta_web_ready": self.meta_channels.map(|c| c.0),
            "meta_encrypted_ready": self.meta_channels.map(|c| c.1),
            "zalo_sync_rev": self.zalo_sync_rev,
            "zalo_sync": {
                "stage": self.zalo_sync.stage,
                "message": self.zalo_sync.message,
                "reason": self.zalo_sync.reason,
                "can_retry": self.zalo_sync.can_retry,
                "imported_threads": self.zalo_sync.imported_threads,
                "imported_messages": self.zalo_sync.imported_messages,
            },
            "calls": calls,
            "incoming_call": self.calls.incoming_snapshot(),
            "banner_status": banner_status,
            "banner": self.banner,
            "banner_seq": self.banner_seq,
            "notifications_enabled": self.notifications_enabled,
            "hide_read_receipts": self.hide_read_receipts,
            "live_notifications": self.model.live_notifications_snapshot(),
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
        let serialized = Arc::new(snap.to_string());
        if let Ok(mut guard) = self.shared_state.lock() {
            guard.rev = rev;
            guard.json = serialized;
            guard.call_json = call_json;
        }
    }

    unsafe fn sync_connection_badges(&mut self) {
        let m_state: u8 = if self.online.get("messenger").copied().unwrap_or(false) {
            2
        } else if self.workers.contains_key("messenger") {
            1
        } else {
            0
        };
        let z_state: u8 = if self.online.get("zalo").copied().unwrap_or(false) {
            2
        } else if self.workers.contains_key("zalo") {
            1
        } else {
            0
        };
        SetWindowLongPtrW(self.meta_button, GWLP_USERDATA, m_state as isize);
        SetWindowLongPtrW(self.zalo_button, GWLP_USERDATA, z_state as isize);
        let m_txt = self
            .statuses
            .get("messenger")
            .map(String::as_str)
            .unwrap_or("Messenger: chưa kết nối");
        let z_txt = self
            .statuses
            .get("zalo")
            .map(String::as_str)
            .unwrap_or("Zalo: chưa kết nối");
        let banner = format!("{m_txt}   ·   {z_txt}");
        if let Some(st) = get_chat_state(self.chat) {
            st.meta_state = m_state;
            st.zalo_state = z_state;
            st.banner_status = banner;
        }
        self.dirty = true;
        if !self.webview_active() && !self.hwnd.is_null() {
            InvalidateRect(self.meta_button, null(), 0);
            InvalidateRect(self.zalo_button, null(), 0);
            InvalidateRect(self.hwnd, null(), 0);
            InvalidateRect(self.chat, null(), 0);
        }
    }

    unsafe fn flash_if_unfocused(&self) {
        if self.hwnd.is_null() || IsWindow(self.hwnd) == 0 {
            return;
        }
        if GetForegroundWindow() != self.hwnd {
            let info = FLASHWINFO {
                cbSize: mem::size_of::<FLASHWINFO>() as u32,
                hwnd: self.hwnd,
                dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
                uCount: 5,
                dwTimeout: 0,
            };
            FlashWindowEx(&info);
        }
    }

    unsafe fn set_banner(&mut self, msg: &str) {
        self.banner = msg.chars().take(240).collect();
        self.banner_seq += 1;
        if let Some(st) = get_chat_state(self.chat) {
            st.banner_status = self.banner.clone();
        }
        self.dirty = true;
        if !self.webview_active() && !self.hwnd.is_null() {
            InvalidateRect(self.hwnd, null(), 0);
        }
    }

    unsafe fn update_status(&mut self, platform: &str, value: &str) {
        let label = if platform == "zalo" { "Zalo" } else { "Messenger" };
        let clean: String = value.chars().take(240).collect();
        self.statuses.insert(platform.into(), format!("{label}: {clean}"));
        self.sync_connection_badges();
    }

    unsafe fn layout(&self) {
        resize_webview2(self.webview_host, self.hwnd);
        if self.webview_active() {
            return;
        }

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
        if self.webview_active() {
            return;
        }

        let query = input(self.search).trim().to_lowercase();
        let all_count = self.model.threads.len();
        let meta_count = self.model.threads.iter().filter(|t| t.platform == "messenger").count();
        let zalo_count = self.model.threads.iter().filter(|t| t.platform == "zalo").count();
        let meta_multi = has_multiple_accounts(&self.model.threads, "messenger");
        let zalo_multi = has_multiple_accounts(&self.model.threads, "zalo");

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

            let multiple_accounts = if thread.platform == "zalo" { zalo_multi } else { meta_multi };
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

        if let Some(sel_real) = self.selected
            && let Some(lb_idx) = self.visible_threads.iter().position(|&idx| idx == sel_real)
        {
            SendMessageW(self.list, LB_SETCURSEL, lb_idx, 0);
        }
        self.render_chat_native(false);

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

    unsafe fn render_chat_native(&mut self, restore_draft: bool) {
        if self.webview_active() || self.hwnd.is_null() {
            return;
        }

        if let Some(thread) = self.selected.and_then(|i| self.model.threads.get(i)) {
            EnableWindow(self.compose, 1);
            let multiple_accounts = has_multiple_accounts(&self.model.threads, &thread.platform);
            let account = if multiple_accounts { thread.account_id.clone() } else { String::new() };
            let online = self.online.get(&thread.platform).copied().unwrap_or(false);

            if let Some(st) = get_chat_state(self.chat) {
                let thread_changed = !st.has_thread
                    || st.platform != thread.platform
                    || st.account_id != thread.account_id
                    || st.thread_id != thread.id;
                let msg_added = thread.messages.len() != st.messages.len()
                    || thread.messages.last().map(|m| m.id.as_str())
                        != st.messages.last().map(|m| m.id.as_str());
                st.has_thread = true;
                st.platform = thread.platform.clone();
                st.account_id = thread.account_id.clone();
                st.thread_id = thread.id.clone();
                st.title = thread.title.clone();
                st.account = account;
                st.online = online;
                st.messages = thread.messages.clone();
                for message in &mut st.messages {
                    message.status = thread.message_status(message).to_owned();
                }
                if thread_changed {
                    st.selected_msg = None;
                    st.copied_msg = None;
                }
                if thread_changed || msg_added {
                    st.scroll_y = 1_000_000;
                }
            }
            if restore_draft {
                text(self.compose, &thread.draft);
            }
            EnableWindow(
                self.send_button,
                (!thread.messages.iter().any(|m| m.status == "Đang gửi")) as i32,
            );
        } else {
            EnableWindow(self.compose, 0);
            EnableWindow(self.send_button, 0);
            if let Some(st) = get_chat_state(self.chat) {
                st.has_thread = false;
                st.thread_id.clear();
                st.account_id.clear();
                st.messages.clear();
                st.scroll_y = 0;
            }
        }
        InvalidateRect(self.chat, null(), 0);
        InvalidateRect(self.send_button, null(), 0);
        InvalidateRect(self.hwnd, null(), 0);
    }

    unsafe fn render_chat(&mut self, restore_draft: bool) {
        self.dirty = true;
        self.render_chat_native(restore_draft);
    }

    unsafe fn save_draft(&mut self) {
        if self.webview_active() {
            return;
        }
        if let Some(thread) = self.selected.and_then(|i| self.model.threads.get_mut(i)) {
            thread.draft = input(self.compose);
        }
    }

    fn write(&mut self, platform: &str, value: &Value) -> std::io::Result<()> {
        let worker = self
            .workers
            .get_mut(platform)
            .ok_or_else(|| std::io::Error::other("Connector not started"))?;
        let commands = worker
            .commands
            .as_ref()
            .ok_or_else(|| std::io::Error::other("Connector shutting down"))?;
        commands
            .try_send(value.clone())
            .map_err(|_| std::io::Error::other("Connector queue unavailable"))
    }

    unsafe fn update_messenger_viewing(&mut self) {
        let Some(worker) = self.workers.get("messenger") else {
            self.messenger_viewing = None;
            return;
        };
        let Some(account) = self.active_accounts.get("messenger").cloned() else {
            return;
        };
        let selected = self.selected.and_then(|idx| self.model.threads.get(idx)).filter(|t| {
            t.platform == "messenger" && t.account_id == account && matches!(t.kind, 15 | 16)
        });
        let viewing = !self.auth.open && GetForegroundWindow() == self.hwnd && IsIconic(self.hwnd) == 0
            && selected.is_some();
        let peer = selected.filter(|t| viewing && t.kind == 15).map(|t| t.id.clone()).unwrap_or_default();
        let state = (worker.generation, account, viewing, peer);
        if self.messenger_viewing.as_ref() == Some(&state) {
            return;
        }
        if self.write("messenger", &json!({"cmd":"set_viewing_encrypted","account_id":state.1,
            "enabled":viewing,"thread_id":state.3})).is_ok() {
            self.messenger_viewing = Some(state);
        }
    }

    unsafe fn start(&mut self, platform: &str, resume: bool) {
        if self.media_page.as_ref().is_some_and(|p| p.platform == platform) {
            self.media_page = None;
        }
        self.save_draft();
        self.model.fail_pending(platform);
        self.online.insert(platform.into(), false);
        if platform == "messenger" { self.meta_channels = None; }
        self.active_accounts.remove(platform);
        if !resume {
            let _ = self.forget_home_profile(platform);
        }
        if platform == "messenger" {
            self.messenger_listener = None;
            self.listen_requested = None;
            self.leave_messenger_call();
        }
        if self.auth.platform == platform {
            self.close_auth();
        }
        if self.calls.on_platform_reset(platform) {
            self.dirty = true;
        }
        if platform == "zalo" {
            self.zalo_sync = ZaloSyncState::default();
        }
        self.render_chat(false);
        if let Some(old) = self.workers.remove(platform) {
            self.reaping.retain(|cleanup| !cleanup.is_finished());
            self.reaping.push(thread::spawn(move || drop(old)));
        }

        let use_embedded_wv2 =
            platform == "messenger" && crate::messenger_wv2::find_webview2_dll().is_some();

        if platform == "messenger" {
            if let Some(mut old_login) = self.messenger_login_host.take() {
                old_login.close();
            }
            self.leave_messenger_call();
        }

        // Load & validate saved session BEFORE spawning any worker process or creating temp dirs.
        let initial_cmd = if resume {
            let session_path = self.data.join(format!("{platform}.session"));
            match secure::load(&session_path)
                .and_then(|data| serde_json::from_slice::<Value>(&data).map_err(std::io::Error::other))
            {
                Ok(session) => {
                    if self.home_profiles.is_empty()
                        && let Some(profile) = HomeProfile::restore(&self.data, platform, &session)
                    {
                        self.home_profiles.push(profile);
                    }
                    if platform == "messenger" && let Some(account) = session["cookies"]["c_user"].as_str() {
                        restore_inbox(&self.data.join(INBOX_FILE), &mut self.model, account);
                    }
                    json!({"cmd": "resume", "session": session})
                }
                Err(_) => {
                    self.update_status(
                        platform,
                        "Không đọc được phiên đã lưu. Bấm nút kết nối để đăng nhập lại.",
                    );
                    return;
                }
            }
        } else if use_embedded_wv2 {
            json!({"cmd": "login_webview"})
        } else {
            json!({"cmd": "login"})
        };

        self.generation += 1;
        let generation = self.generation;
        let mut command = if platform == "zalo" {
            let node = self.root.join("bin/node.exe");
            let mut c = Command::new(if node.is_file() { node.as_path() } else { Path::new("node.exe") });
            c.arg(self.root.join("workers/zalo/worker.mjs"));
            c.env("CHATHUB_ZCALL_BIN", self.root.join("bin/chathub-zcall.exe"));
            let ffmpeg = self.root.join("bin/ffmpeg.exe");
            if ffmpeg.is_file() {
                c.env("CHATHUB_FFMPEG", ffmpeg);
            }
            c
        } else {
            let mut c = Command::new(self.root.join("bin/messenger-browser.exe"));
            if use_embedded_wv2 {
                c.env("CHATHUB_EMBEDDED_CALL", "1");
            }
            c
        };
        command
            .current_dir(&self.root)
            .env("CHATHUB_DATA", &self.data)
            .creation_flags(CREATE_NO_WINDOW_FLAG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        // Only create temporary browser profile directory for legacy fallback Messenger login.
        let profile = if platform == "messenger" && !resume && !use_embedded_wv2 {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path = self
                .data
                .join(format!("messenger-login-{}-{stamp}", std::process::id()));
            if std::fs::create_dir(&path).is_err() {
                self.update_status(platform, "Không tạo được thư mục đăng nhập riêng.");
                return;
            }
            command.env("CHATHUB_BROWSER_PROFILE", &path);
            Some(path)
        } else {
            None
        };

        let Ok(mut child) = command.spawn() else {
            if let Some(p) = profile {
                let _ = std::fs::remove_dir(p);
            }
            self.update_status(
                platform,
                "Không chạy được bộ kết nối; xem README và chạy build.ps1.",
            );
            return;
        };
        if AssignProcessToJobObject(self.job, child.as_raw_handle()) == 0 {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(p) = profile {
                let _ = std::fs::remove_dir(p);
            }
            self.update_status(
                platform,
                "Không bảo vệ được vòng đời bộ kết nối; đã dừng.",
            );
            return;
        }
        let Ok(job) = worker_job(child.as_raw_handle()) else {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(p) = profile {
                let _ = std::fs::remove_dir(p);
            }
            self.update_status(platform, "Không tạo được nhóm tiến trình đăng nhập riêng.");
            return;
        };
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            CloseHandle(job);
            let _ = child.kill();
            let _ = child.wait();
            if let Some(p) = profile {
                let _ = std::fs::remove_dir(p);
            }
            return;
        };
        let (commands, command_rx) = mpsc::sync_channel::<Value>(256);
        self.workers.insert(
            platform.into(),
            Worker {
                child,
                commands: Some(commands),
                generation,
                job: job as usize,
                profile,
            },
        );

        let writer_events = self.tx.clone();
        let writer_name = platform.to_owned();
        thread::spawn(move || {
            let mut buf = Vec::with_capacity(4096);
            for command in command_rx {
                buf.clear();
                let result = serde_json::to_writer(&mut buf, &command)
                    .map_err(std::io::Error::other)
                    .and_then(|_| {
                        buf.push(b'\n');
                        stdin.write_all(&buf)
                    })
                    .and_then(|_| stdin.flush());
                if result.is_err() {
                    let _ = writer_events.send(json!({
                        "event": "worker_exit",
                        "platform": writer_name,
                        "_generation": generation
                    }));
                    break;
                }
            }
        });

        let sender = self.tx.clone();
        let priority_sender = self.priority_tx.clone();
        let hwnd_val = self.hwnd as isize;
        let name = platform.to_owned();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut frame = Vec::new();
                let read = (&mut reader).take(2_000_001).read_until(b'\n', &mut frame);
                let hit_eof_without_nl = match read {
                    Ok(0) | Err(_) => break,
                    Ok(n) if n > 2_000_000 => {
                        let _ = sender.send(json!({
                            "event": "error",
                            "platform": name,
                            "text": "Bộ kết nối trả dữ liệu quá lớn hoặc lỗi giao thức.",
                            "_generation": generation
                        }));
                        break;
                    }
                    Ok(_) => frame.last() != Some(&b'\n'),
                };
                if let Ok(mut value) = serde_json::from_slice::<Value>(&frame) {
                    if !value.is_object() {
                        if hit_eof_without_nl {
                            break;
                        }
                        continue;
                    }
                    let is_priority = value["account_profile"] == true || matches!(
                        value["event"].as_str(),
                        Some(
                            "session"
                                | "qr"
                                | "login"
                                | "connected"
                                | "history_done"
                                | "zalo_sync"
                                | "call_incoming"
                                | "incoming_call"
                                | "call_status"
                                | "call_ended"
                                | "mcall_host_open"
                                | "mcall_host_close"
                                | "thread_cover"
                                | "typing"
                                | "receipt"
                                | "thread_mute"
                                | "error"
                        )
                    );
                    value["platform"] = json!(name);
                    value["_generation"] = json!(generation);
                    if is_priority {
                        if priority_sender.send(value).is_err() {
                            break;
                        }
                        if hwnd_val != 0 {
                            unsafe {
                                PostMessageW(hwnd_val as HWND, WM_TIMER, TIMER, 0);
                            }
                        }
                    } else if sender.send(value).is_err() {
                        break;
                    }
                }
                if hit_eof_without_nl {
                    break;
                }
            }
            let _ = sender.send(json!({
                "event": "worker_exit",
                "platform": name,
                "_generation": generation
            }));
        });

        if self.write(platform, &initial_cmd).is_err() {
            self.update_status(platform, "Không gửi được lệnh đăng nhập.");
        } else if platform == "messenger" && !resume && use_embedded_wv2 {
            match MessengerLoginHost::open(self.hwnd, TIMER, &self.data, self.wv2_tx.clone()) {
                Ok(host) => {
                    self.messenger_login_host = Some(host);
                    self.update_status(
                        platform,
                        "Đang mở cửa sổ đăng nhập Messenger trong ChatHub…",
                    );
                }
                Err(msg) => {
                    let _ = self.write(platform, &json!({"cmd": "cancel_login"}));
                    self.update_status(platform, &msg);
                    self.set_banner(&msg);
                }
            }
        } else {
            self.update_status(platform, "Đang mở kết nối trực tiếp…");
        }
    }

    unsafe fn close_auth(&mut self) {
        self.hide_auth();
        if let Some(event) = self.auth.pending.take() {
            // Recheck the worker generation before showing a deferred dialog.
            self.event(event);
        }
    }

    unsafe fn hide_auth(&mut self) {
        self.auth.open = false;
        if !self.auth.hwnd.is_null() {
            ShowWindow(self.auth.hwnd, SW_HIDE);
        }
        for hwnd in self.auth.children.drain(..) {
            DestroyWindow(hwnd);
        }
        self.auth.edits.clear();
        if !self.auth.bitmap.is_null() {
            DeleteObject(self.auth.bitmap);
            self.auth.bitmap = null_mut();
        }
        self.dirty = true;
    }

    unsafe fn cancel_auth(&mut self) {
        if !self.auth.open { return; }
        if self.auth.history {
            let _ = self.write("messenger", &json!({"cmd":"cancel_history"}));
            self.close_auth();
            return;
        }
        if let Some(mut login) = self.messenger_login_host.take() {
            login.close();
        }
        if self.auth.browser {
            let _ = self.write("messenger", &json!({"cmd": "cancel_login"}));
        } else if self.auth.is_qr && self.auth.platform == "zalo" {
            let _ = self.write("zalo", &json!({"cmd": "cancel_login"}));
        }
        self.close_auth();
    }

    unsafe fn auth_view(&mut self, platform: &str, event: &Value) {
        self.hide_auth();
        self.auth.open = true;
        self.auth.seq += 1;
        self.auth.platform = platform.into();
        self.auth.browser = event["step"]["type"] == "browser";
        self.auth.history = event["history"].as_bool().unwrap_or(false);
        self.auth.account_id = event["account_id"].as_str().unwrap_or("").to_string();
        self.auth.is_qr = event["event"] == "qr";
        self.auth.is_error = event["event"] == "error" || event["step"]["type"] == "notice";
        self.auth.instructions = event["text"]
            .as_str()
            .or(event["step"]["instructions"].as_str())
            .unwrap_or("Đăng nhập trực tiếp; không gửi mật khẩu qua chat.")
            .to_string();
        self.auth.submit_label = event["step"]["submit_label"]
            .as_str()
            .unwrap_or("Tôi đã đăng nhập")
            .to_string();
        self.auth.fields_json = event["step"]["user_input"]["fields"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        self.dirty = true;

        if self.webview_active() || self.auth.hwnd.is_null() {
            if self.webview_active() && !self.auth.fields_json.is_empty() {
                focus_webview2(self.webview_host, self.hwnd);
            }
            return;
        }

        let p_label = if platform == "zalo" { "Zalo" } else { "Messenger" };
        text(
            self.auth.hwnd,
            &if self.auth.history {
                "Khôi phục lịch sử Messenger — ChatHub".into()
            } else {
                format!("Đăng nhập {p_label} — ChatHub")
            },
        );
        if self.auth.is_qr {
            let path = self.data.join("zalo-qr.png");
            let mut image = null_mut();
            if GdipCreateBitmapFromFile(wide(&path.to_string_lossy()).as_ptr(), &mut image) == 0 {
                let mut bitmap = null_mut();
                if GdipCreateHBITMAPFromBitmap(image, &mut bitmap, 0xffffffff) == 0 {
                    let qr = control(self.auth.hwnd, "STATIC", "", 14 | 0x200, 0);
                    MoveWindow(qr, scale(145), scale(210), scale(280), scale(280), 1);
                    SendMessageW(qr, STM_SETIMAGE, IMAGE_BITMAP as usize, bitmap as isize);
                    self.auth.bitmap = bitmap;
                    self.auth.children.push(qr);
                }
                GdipDisposeImage(image);
            }
        } else if !self.auth.is_error {
            let mut y = 204;
            if let Some(fields) = event["step"]["user_input"]["fields"].as_array() {
                if fields.len() > 6 {
                    self.update_status(platform, "Bước đăng nhập có quá nhiều trường; bản thử chưa hỗ trợ.");
                    return;
                }
                for field in fields {
                    let id = field["id"].as_str().unwrap_or("");
                    if id.is_empty() {
                        continue;
                    }
                    let name = field["name"].as_str().unwrap_or(id);
                    let label = control(self.auth.hwnd, "STATIC", name, 0, 0);
                    MoveWindow(label, scale(32), scale(y), scale(506), scale(22), 1);
                    self.auth.children.push(label);
                    let mut style = WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32;
                    if field["type"].as_str().unwrap_or("").contains("password") {
                        style |= ES_PASSWORD as u32;
                    }
                    let edit = control(
                        self.auth.hwnd,
                        "EDIT",
                        field["default_value"].as_str().unwrap_or(""),
                        style,
                        210 + self.auth.edits.len(),
                    );
                    MoveWindow(edit, scale(32), scale(y + 24), scale(506), scale(30), 1);
                    SendMessageW(edit, EM_SETLIMITTEXT, 4096, 0);
                    self.auth.children.push(edit);
                    self.auth.edits.push((id.into(), edit));
                    y += 62;
                }
            }
            let submit = control(
                self.auth.hwnd,
                "BUTTON",
                &self.auth.submit_label,
                WS_TABSTOP | BS_OWNERDRAW as u32,
                AUTH_SUBMIT,
            );
            MoveWindow(submit, scale(32), scale(522), scale(210), scale(42), 1);
            self.auth.children.push(submit);
        }
        let cancel = control(
            self.auth.hwnd,
            "BUTTON",
            "Đóng",
            WS_TABSTOP | BS_OWNERDRAW as u32,
            AUTH_CANCEL,
        );
        MoveWindow(cancel, scale(418), scale(522), scale(120), scale(42), 1);
        self.auth.children.push(cancel);
        for child in &self.auth.children {
            SendMessageW(*child, WM_SETFONT, self.font as usize, 1);
        }
        InvalidateRect(self.auth.hwnd, null(), 1);
        if self.auth.browser {
            ShowWindow(self.auth.hwnd, SW_SHOWNOACTIVATE);
        } else {
            ShowWindow(self.auth.hwnd, SW_SHOW);
            SetForegroundWindow(self.auth.hwnd);
        }
        if let Some((_, edit)) = self.auth.edits.first() {
            SetFocus(*edit);
        }
    }

    fn action_thread_index(&mut self, payload: &Value) -> Option<usize> {
        // Logging out of another account can shift every cached UI index.
        if let Some(key) = payload.get("key") {
            let mut parts = key.as_str()?.splitn(3, ':');
            return self.model.find_thread_index(parts.next()?, parts.next()?, parts.next()?);
        }
        let index = usize::try_from(payload["index"].as_u64()?).ok()?;
        (index < self.model.threads.len()).then_some(index)
    }

    unsafe fn handle_ui_action(&mut self, payload: &Value) -> Result<ActionOutcome, String> {
        match payload["action"].as_str().unwrap_or("") {
            "main_page_ready" => {
                if !self.webview_active() {
                    return Err("WebView2 chưa sẵn sàng.".into());
                }
                if self.awaiting_main_page() {
                    (*self.webview_host).page_ready = true;
                    ShowWindow(self.hwnd, SW_SHOW);
                }
                Ok(ActionOutcome::default())
            }
            "app_update" => {
                let op = payload["op"].as_str().unwrap_or("");
                if op == "releases" {
                    launch_os_uri(self.hwnd, crate::update::RELEASES)?;
                    return Ok(ActionOutcome::default());
                }
                if op == "restart" && (self.calls.active_call.is_some() || self.calls.incoming_call.is_some()
                    || self.auth.open || matches!(self.zalo_sync.stage.as_str(),
                        "preparing" | "restoring" | "awaiting_phone" | "downloading" | "decoding" | "publishing")
                    || self.model.threads.iter().any(|t| t.messages.iter().any(|m| m.status == "Đang gửi"))) {
                    return Err("Hãy chờ cuộc gọi, đăng nhập, gửi tin hoặc đồng bộ hoàn tất.".into());
                }
                self.update.start(&self.root, op)?;
                self.dirty = true;
                if op == "restart" { PostMessageW(self.hwnd, WM_EXIT_CHAT_HUB, 0, 0); }
                Ok(ActionOutcome::default())
            }
            "logout" => {
                let platform = payload["platform"].as_str().unwrap_or("");
                let targets: &[&str] = match platform {
                    "messenger" => &["messenger"],
                    "zalo" => &["zalo"],
                    "all" => &["messenger", "zalo"],
                    _ => return Err("Nền tảng đăng xuất không hợp lệ.".into()),
                };
                let mut errors = Vec::new();
                for &target in targets {
                    self.calls.on_platform_reset(target);
                    if target == "messenger" {
                        self.messenger_listener = None;
                        self.listen_requested = None;
                        if let Some(mut login) = self.messenger_login_host.take() {
                            login.close();
                        }
                        self.leave_messenger_call();
                    }
                    if self.auth.open && self.auth.platform == target {
                        self.close_auth();
                    }
                    if let Some(mut worker) = self.workers.remove(target) {
                        if let Some(commands) = worker.commands.take() {
                            let _ = commands.try_send(json!({"cmd": "shutdown"}));
                        }
                        self.reaping.retain(|cleanup| !cleanup.is_finished());
                        self.reaping.push(thread::spawn(move || drop(worker)));
                    }
                    // Future workers get a fresh generation; removed workers' events are rejected.
                    self.generation += 1;
                    let files: &[&str] = if target == "zalo" {
                        &["zalo.session", "zalo-qr.png"]
                    } else {
                        &["messenger.session", INBOX_FILE]
                    };
                    for file in files {
                        if let Err(error) = std::fs::remove_file(self.data.join(file))
                            && error.kind() != io::ErrorKind::NotFound
                        {
                            errors.push(format!("Không thể xóa {file}: {error}"));
                        }
                    }
                    if let Err(error) = gallery_cache::clear_platform(&self.data, target) {
                        errors.push(format!("Không thể xóa thư viện đã lưu: {error}"));
                    }
                    let selected = self.selected.and_then(|i| self.model.threads.get(i))
                        .filter(|t| t.platform != target)
                        .map(|t| (t.platform.clone(), t.account_id.clone(), t.id.clone()));
                    self.model.clear_platform(target);
                    if let Err(error) = self.forget_home_profile(target) {
                        errors.push(format!("Không thể xóa tên chào: {error}"));
                    }
                    if self.last_chat.as_deref().and_then(|k| k.split_once(':')).is_some_and(|(p, _)| p == target) {
                        self.last_chat = None;
                        if let Err(error) = std::fs::remove_file(self.data.join(LAST_CHAT_PREF))
                            && error.kind() != io::ErrorKind::NotFound
                        {
                            errors.push(format!("Không thể xóa hội thoại gần nhất: {error}"));
                        }
                    }
                    if self.media_page.as_ref().is_some_and(|p| p.platform == target) {
                        self.media_page = None;
                    }
                    self.selected = selected.and_then(|(p, a, id)| self.model.find_thread_index(&p, &a, &id));
                    self.visible_threads.clear();
                    self.active_accounts.remove(target);
                    self.online.insert(target.into(), false);
                    self.update_status(target, "Đã đăng xuất.");
                    if target == "zalo" {
                        self.zalo_sync = ZaloSyncState::default();
                    }
                }
                self.dirty = true;
                if !errors.is_empty() {
                    let error = errors.join("; ");
                    self.set_banner(&error);
                    return Err(error);
                }
                self.set_banner(match platform {
                    "messenger" => "Đã đăng xuất tài khoản Messenger.",
                    "zalo" => "Đã đăng xuất tài khoản Zalo.",
                    _ => "Đã đăng xuất tất cả tài khoản.",
                });
                Ok(ActionOutcome::default())
            }
            "restore_history" => self
                .write("messenger", &json!({"cmd": "history"}))
                .map(|()| ActionOutcome::default())
                .map_err(|_| {
                    let msg = "Messenger chưa kết nối để khôi phục lịch sử.";
                    self.set_banner(msg);
                    msg.to_owned()
                }),
            "reconnect_zalo" | "reconnect_messenger" => {
                let platform = if payload["action"] == "reconnect_zalo" { "zalo" } else { "messenger" };
                let resume = self.data.join(format!("{platform}.session")).is_file();
                if platform == "messenger" && (!resume || self.auth.open
                    || self.calls.active_call.as_ref().is_some_and(|c| c.platform == platform)
                    || self.calls.incoming_call.as_ref().is_some_and(|c| c.platform == platform)
                    || self.model.threads.iter().any(|t| t.platform == platform && t.messages.iter().any(|m| m.status == "Đang gửi"))) {
                    return Err("Kiểm tra phiên đăng nhập hoặc chờ cuộc gọi, gửi tin hoàn tất.".into());
                }
                self.start(platform, resume);
                if self.workers.contains_key(platform) {
                    self.dirty = true;
                    Ok(ActionOutcome::default())
                } else {
                    let msg = self
                        .statuses
                        .get(platform)
                        .cloned()
                        .unwrap_or_else(|| format!("Không kết nối lại được {platform}."));
                    self.set_banner(&msg);
                    Err(msg)
                }
            }
            "retry_zalo_sync" => {
                let account_id = self
                    .active_accounts
                    .get("zalo")
                    .cloned()
                    .or_else(|| {
                        payload["account_id"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    })
                    .or_else(|| {
                        self.model
                            .threads
                            .iter()
                            .rev()
                            .find(|t| t.platform == "zalo")
                            .map(|t| t.account_id.clone())
                    });
                let zalo_online = self.online.get("zalo").copied().unwrap_or(false);
                let Some(acc) =
                    account_id.filter(|_| zalo_online || self.workers.contains_key("zalo"))
                else {
                    let msg = "Zalo chưa kết nối tài khoản để đồng bộ lại bản sao điện thoại.";
                    self.set_banner(msg);
                    return Err(msg.to_owned());
                };
                let cmd = json!({
                    "cmd": "retry_phone_sync",
                    "account_id": acc,
                    "repair": true
                });
                self.write("zalo", &cmd).map_err(|_| {
                    let msg = "Không gửi được yêu cầu đồng bộ lại Zalo.";
                    self.set_banner(msg);
                    msg.to_owned()
                })?;
                // Reflect preparing state synchronously on the very first click so rev updates immediately.
                self.zalo_sync.stage = "preparing".into();
                self.zalo_sync.message = "Đang đồng bộ lại dữ liệu Zalo…".into();
                self.zalo_sync.reason.clear();
                self.zalo_sync.can_retry = false;
                self.dirty = true;
                Ok(ActionOutcome::default())
            }
            "refresh_avatars" => self
                .write("messenger", &json!({"cmd": "refresh_metadata"}))
                .map(|()| ActionOutcome::default())
                .map_err(|_| "Messenger chưa kết nối.".to_owned()),
            "release_media" => {
                if self.media_page.as_ref().is_some_and(|p| payload["request_id"] == p.request_id) {
                    self.media_page = None;
                    self.dirty = true;
                }
                Ok(ActionOutcome::default())
            }
            "fetch_media" | "fetch_older" | "history_latest" => {
                let platform = payload["platform"].as_str().unwrap_or("messenger");
                let account = payload["account_id"].as_str().unwrap_or("");
                let id = payload["thread_id"].as_str().unwrap_or("");
                let Some(thread_idx) = self.model.find_thread_index(platform, account, id) else {
                    return Err("Không tìm thấy hội thoại để tải lịch sử.".to_owned());
                };
                let thread_kind = self.model.threads[thread_idx].kind;
                let mut command = payload.clone();
                command["platform"] = json!(platform);
                command["thread_type"] = json!(thread_kind);
                if payload["action"] == "history_latest" {
                    command["event"] = json!("history_latest");
                    let _ = self.model.apply(&command);
                    self.dirty = true;
                    return Ok(ActionOutcome::default());
                }
                let before = payload["before"]
                    .as_i64()
                    .or_else(|| {
                        payload["before"]
                            .as_f64()
                            .filter(|f| f.is_finite())
                            .map(|f| f as i64)
                    })
                    .unwrap_or(0);
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as i64;
                if before <= 0 || before > now + 86_400_000 {
                    return Err("Mốc thời gian lịch sử không hợp lệ.".to_owned());
                }
                // Per-platform loading guard so Messenger backfill never blocks Zalo scroll-up.
                if self.media_page.as_ref().is_some_and(|p| p.platform == platform
                    && p.result.is_none() && p.started.elapsed() < Duration::from_secs(150)) {
                    return Err("Đang tải một trang ảnh và video. Vui lòng thử lại sau.".into());
                }
                if self
                    .model
                    .threads
                    .iter()
                    .any(|t| t.platform == platform && t.history.loading)
                {
                    return Err("Đang tải lịch sử của kênh này…".to_owned());
                }
                if payload["action"] == "fetch_media" {
                    let req = payload["request_id"].as_str().filter(|s| s.starts_with("media-")
                        && s.len() <= 80 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
                        .ok_or("Yêu cầu thư viện không hợp lệ.")?;
                    command["cmd"] = json!("fetch_older");
                    command["newer"] = json!(false);
                    command.as_object_mut().unwrap().remove("action");
                    self.write(platform, &command).map_err(|_| "Kênh chưa kết nối để tải ảnh và video.")?;
                    self.media_page = Some(MediaPage {
                        request_id: req.into(), platform: platform.into(), account: account.into(),
                        thread: id.into(), started: Instant::now(), oldest: None,
                        items: Vec::new(), result: None,
                    });
                    self.dirty = true;
                    return Ok(ActionOutcome::default());
                }
                self.request += 1;
                command["request_id"] =
                    json!(format!("older-{}-{}", std::process::id(), self.request));
                let mut start_event = command.clone();
                start_event["event"] = json!("history_page_start");
                let _ = self.model.apply(&start_event);

                let mut worker_cmd = command;
                if let Some(obj) = worker_cmd.as_object_mut() {
                    obj.remove("event");
                    obj.remove("action");
                }
                worker_cmd["cmd"] = json!("fetch_older");
                if self.write(platform, &worker_cmd).is_err() {
                    let mut fail_event = start_event;
                    fail_event["event"] = json!("history_page");
                    fail_event["error"] =
                        json!("Kênh nhắn tin chưa kết nối. Đang giữ nguyên lịch sử.");
                    let _ = self.model.apply(&fail_event);
                    self.dirty = true;
                    return Err("Kênh nhắn tin chưa kết nối. Đang giữ nguyên lịch sử.".to_owned());
                }
                self.dirty = true;
                Ok(ActionOutcome::default())
            }
            "show_home" => {
                self.selected = None;
                self.dirty = true;
                Ok(ActionOutcome::default())
            }
            "select" => {
                if let Some(idx) = self.action_thread_index(payload) {
                    let t = &self.model.threads[idx];
                    let key = format!("{}:{}:{}", t.platform, t.account_id, t.id);
                    if self.last_chat.as_ref() != Some(&key) {
                        if secure::save(&self.data.join(LAST_CHAT_PREF), key.as_bytes()).is_err() {
                            self.set_banner("Không thể lưu cuộc trò chuyện gần nhất trên máy.");
                        }
                        self.last_chat = Some(key);
                    }
                    self.selected = Some(idx);
                    self.model.mark_thread_read(idx);
                    self.dirty = true;
                    Ok(ActionOutcome::default())
                } else {
                    Err("Hội thoại không tồn tại.".to_owned())
                }
            }
            "fetch_cover" => {
                let idx = self.action_thread_index(payload).ok_or("Hội thoại không tồn tại.")?;
                let t = &self.model.threads[idx];
                if t.platform != "messenger" || !matches!(t.kind, 0 | 1 | 7 | 10 | 13 | 15) ||
                    self.active_accounts.get("messenger") != Some(&t.account_id)
                {
                    return Err("Hội thoại Messenger chưa sẵn sàng.".into());
                }
                if t.cover_state == CoverState::Loading {
                    return Ok(ActionOutcome::default());
                }
                let command = json!({"cmd":"fetch_cover","account_id":t.account_id,"thread_id":t.id,"thread_type":t.kind});
                self.write("messenger", &command).map_err(|_| "Messenger chưa kết nối để tải ảnh bìa.")?;
                let t = &mut self.model.threads[idx];
                if !t.cover_url.is_empty() && payload["failed_url"].as_str() == Some(t.cover_url.as_str()) {
                    t.cover_url.clear();
                }
                t.cover_state = CoverState::Loading;
                self.dirty = true;
                Ok(ActionOutcome::default())
            }
            "fetch_history" => {
                if let Some(idx) = self.action_thread_index(payload)
                    && let Some(t) = self.model.threads.get(idx)
                {
                    let platform = t.platform.clone();
                    let cmd = json!({
                        "cmd": "fetch_history",
                        "account_id": t.account_id,
                        "thread_id": t.id,
                        "thread_type": t.kind
                    });
                    return self
                        .write(&platform, &cmd)
                        .map(|()| ActionOutcome::default())
                        .map_err(|_| "Kênh nhắn tin chưa kết nối để tải lịch sử.".to_owned());
                }
                Err("Hội thoại không tồn tại.".to_owned())
            }
            "set_hide_read_receipts" => {
                let hide = payload["enabled"].as_bool().ok_or("Cài đặt đã xem không hợp lệ.")?;
                secure::save(&self.data.join("hide-read-receipts.pref"), if hide { b"1" } else { b"0" })
                    .map_err(|_| "Không lưu được cài đặt ẩn đã xem.")?;
                self.hide_read_receipts = hide;
                self.dirty = true;
                Ok(ActionOutcome::default())
            }
            "refresh_zalo_presence" => {
                let Some(t) = self.action_thread_index(payload).filter(|idx| self.selected == Some(*idx))
                    .and_then(|idx| self.model.threads.get(idx))
                    .filter(|t| t.platform == "zalo" && t.kind == 0
                        && self.active_accounts.get("zalo") == Some(&t.account_id))
                else { return Ok(ActionOutcome::default()) };
                let _ = self.write("zalo", &json!({"cmd":"refresh_presence","account_id":t.account_id,
                    "thread_id":t.id,"thread_type":t.kind}));
                Ok(ActionOutcome::default())
            }
            "viewed_messages" => {
                if self.hide_read_receipts || self.auth.open
                    || (!self.hwnd.is_null() && (IsIconic(self.hwnd) != 0 || GetForegroundWindow() != self.hwnd))
                {
                    return Ok(ActionOutcome::default());
                }
                let idx = self.action_thread_index(payload).filter(|idx| self.selected == Some(*idx))
                    .ok_or("Hội thoại đang xem đã thay đổi.")?;
                let t = &self.model.threads[idx];
                if t.history.active || !self.online.get(&t.platform).copied().unwrap_or(false) ||
                    self.active_accounts.get(&t.platform) != Some(&t.account_id)
                {
                    return Ok(ActionOutcome::default());
                }
                let requested = payload["message_ids"].as_array().filter(|ids| ids.len() <= 50)
                    .ok_or("Danh sách tin đã xem không hợp lệ.")?;
                let ids: Vec<_> = t.messages.iter().filter(|m| {
                    !m.own && m.timestamp > 0 && !is_call_signal(&m.text)
                        && !m.id.starts_with("local-call:")
                        && m.text != "[Tin nhắn đã được thu hồi]"
                        && !t.reported_read.contains(&m.id)
                        && requested.iter().any(|id| id.as_str() == Some(&m.id))
                }).map(|m| m.id.clone()).collect();
                if !ids.is_empty() {
                    let platform = t.platform.clone();
                    let command = json!({"cmd":"viewed_messages","account_id":t.account_id,
                        "thread_id":t.id,"thread_type":t.kind,"message_ids":ids});
                    self.write(&platform, &command).map_err(|_| "Chưa gửi được trạng thái đã xem.")?;
                    let t = &mut self.model.threads[idx];
                    t.reported_read.retain(|id| t.messages.iter().any(|m| m.id == *id));
                    t.reported_read.extend(ids);
                }
                Ok(ActionOutcome::default())
            }
            "connect" => {
                let platform = payload["platform"].as_str().unwrap_or("");
                if matches!(platform, "zalo" | "messenger") {
                    self.start(platform, false);
                    if self.workers.contains_key(platform) {
                        self.dirty = true;
                        Ok(ActionOutcome::default())
                    } else {
                        let msg = self
                            .statuses
                            .get(platform)
                            .cloned()
                            .unwrap_or_else(|| "Không mở được kết nối tới nền tảng.".to_owned());
                        self.set_banner(&msg);
                        Err(msg)
                    }
                } else {
                    Err("Nền tảng không hợp lệ.".to_owned())
                }
            }
            "draft" => {
                if let Some(idx) = self.action_thread_index(payload)
                    && let Some(t) = self.model.threads.get_mut(idx)
                {
                    t.draft = payload["text"].as_str().unwrap_or("").to_string();
                    self.dirty = true;
                    return Ok(ActionOutcome::default());
                }
                Err("Hội thoại không tồn tại.".to_owned())
            }
            "send" => {
                let Some(idx) = self.action_thread_index(payload) else {
                    let msg = "Chọn một hội thoại bên trái trước khi gửi tin nhắn.";
                    self.set_banner(msg);
                    return Err(msg.to_owned());
                };
                self.selected = Some(idx);
                let txt = payload["text"].as_str().unwrap_or("");
                let reply_to = payload["reply_to"].as_str().unwrap_or_default();
                self.send_text(idx, txt, reply_to).map(|()| ActionOutcome::default())
            }
            "auth_submit" => {
                if !self.auth.open || payload["seq"].as_u64() != Some(self.auth.seq) {
                    return Err("Hộp xác thực đã đóng hoặc hết hạn.".to_owned());
                }
                if self.auth.platform == "messenger" && !self.auth.history
                    && let Some(login) = &self.messenger_login_host
                {
                    login.focus();
                    login.trigger_cookie_check();
                    self.update_status("messenger", "Đang kiểm tra phiên đăng nhập Messenger…");
                    return Ok(ActionOutcome::default());
                }
                let fields = payload["fields"].clone();
                let platform = self.auth.platform.clone();
                let cmd = if self.auth.history {
                    "restore_history"
                } else {
                    "auth"
                };
                if self
                    .write(
                        &platform,
                        &json!({"cmd": cmd, "account_id": self.auth.account_id, "fields": fields}),
                    )
                    .is_err()
                {
                    let msg = "Không gửi được bước đăng nhập. Hãy thử lại.";
                    self.update_status(&platform, msg);
                    self.set_banner(msg);
                    return Err(msg.to_owned());
                }
                self.close_auth();
                self.update_status(&platform, "Đang xác minh đăng nhập…");
                Ok(ActionOutcome::default())
            }
            "focus_messenger_login" => {
                if let Some(login) = &self.messenger_login_host {
                    login.focus();
                }
                Ok(ActionOutcome::default())
            }
            "auth_cancel" => {
                if payload["seq"].as_u64().is_none_or(|seq| seq == self.auth.seq) {
                    self.cancel_auth();
                }
                Ok(ActionOutcome::default())
            }
            "copy" => {
                if !payload["text"].as_str().is_some_and(|txt| copy_to_clipboard(self.hwnd, txt)) {
                    return Err("Không thể sao chép tin nhắn.".to_owned());
                }
                Ok(ActionOutcome::default())
            }
            "call" => {
                let mode = CallMode::parse(payload["mode"].as_str()).map_err(|e| {
                    self.set_banner(e);
                    e.to_owned()
                })?;
                let resolved = payload["index"]
                    .as_u64()
                    .map(|i| i as usize)
                    .filter(|&i| i < self.model.threads.len())
                    .or_else(|| {
                        let platform = payload["platform"].as_str()?;
                        let thread_id = payload["thread_id"].as_str()?;
                        let account_id = payload["account_id"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .or_else(|| self.active_accounts.get(platform).map(String::as_str))?;
                        self.model.find_thread_index(platform, account_id, thread_id)
                    });
                let Some(idx) = resolved else {
                    let msg = "Không tìm thấy hội thoại để gọi điện.";
                    self.set_banner(msg);
                    return Err(msg.to_owned());
                };
                let target = {
                    let t = &self.model.threads[idx];
                    CallTarget {
                        platform: t.platform.clone(),
                        account_id: t.account_id.clone(),
                        thread_id: t.id.clone(),
                        thread_kind: t.kind,
                        title: t.title.clone(),
                        avatar_url: t.avatar_url.clone(),
                    }
                };
                let mut host = AppCallHost {
                    online: &self.online,
                    workers: &mut self.workers,
                };
                match self.calls.start_call(&mut host, &target, mode) {
                    Ok(banner) => {
                        self.open_call_window();
                        self.set_banner(&banner);
                        Ok(ActionOutcome::default())
                    }
                    Err(err) => {
                        self.set_banner(&err);
                        Err(err)
                    }
                }
            }
            "answer_call" => {
                let req_call_id = payload["call_id"].as_str().unwrap_or("");
                let thread_kind = self
                    .calls
                    .incoming_call
                    .as_ref()
                    .and_then(|c| {
                        self.model
                            .find_thread_index(&c.platform, &c.account_id, &c.thread_id)
                    })
                    .map(|i| self.model.threads[i].kind)
                    .unwrap_or(0);
                let mut host = AppCallHost {
                    online: &self.online,
                    workers: &mut self.workers,
                };
                match self.calls.answer_call(&mut host, req_call_id, thread_kind) {
                    Ok(banner) => {
                        self.open_call_window();
                        self.set_banner(&banner);
                        Ok(ActionOutcome::default())
                    }
                    Err(err) => {
                        self.set_banner(&err);
                        Err(err)
                    }
                }
            }
            "call_window" => {
                let id = payload["call_id"].as_str().unwrap_or("");
                let Some(active) = &self.calls.active_call else {
                    return Err("Cuộc gọi đã kết thúc.".into());
                };
                if id != active.call_id && !id.is_empty() {
                    return Err("Cuộc gọi đã thay đổi.".into());
                }
                let command = payload["command"].as_str().unwrap_or("");
                if command == "show" { self.open_call_window(); }
                let Some(window) = self.call_window.as_mut() else {
                    return Err("Không thể mở cửa sổ cuộc gọi.".into());
                };
                match command {
                    "ready" if !window.ready => {
                        window.ready = true;
                        self.dirty = true;
                        window.show();
                    }
                    "ready" => {}
                    "show" => { if window.ready { window.show(); } }
                    "hide" => { ShowWindow(window.hwnd, SW_HIDE); }
                    "minimize" => { ShowWindow(window.hwnd, SW_MINIMIZE); }
                    "maximize" => {
                        ShowWindow(window.hwnd, if IsZoomed(window.hwnd) != 0 { SW_RESTORE } else { SW_MAXIMIZE });
                    }
                    "dock" if self.messenger_share.id.is_empty() => {
                        self.call_window = None;
                        self.dirty = true;
                        if IsIconic(self.hwnd) != 0 { ShowWindow(self.hwnd, SW_RESTORE); }
                        focus_webview2(self.webview_host, self.hwnd);
                    }
                    "dock" => return Err("Dừng chia sẻ màn hình trước khi ghép cửa sổ.".into()),
                    _ => return Err("Thao tác cửa sổ không hợp lệ.".into()),
                }
                Ok(ActionOutcome::default())
            }
            "end_call" => {
                let req_call_id = payload["call_id"].as_str().unwrap_or("");
                if let Some(call) = &self.calls.active_call
                    && !req_call_id.is_empty() && !call.call_id.is_empty()
                    && call.call_id != req_call_id
                {
                    return Err("Cuộc gọi đã thay đổi.".to_owned());
                }
                let messenger = self.calls.active_call.as_ref().is_some_and(|c| c.platform == "messenger");
                let mut host = AppCallHost {
                    online: &self.online,
                    workers: &mut self.workers,
                };
                match self.calls.end_call(&mut host, req_call_id) {
                    Ok(banner) => {
                        if messenger { self.leave_messenger_call(); }
                        self.set_banner(&banner);
                        Ok(ActionOutcome::default())
                    }
                    Err(err) => {
                        self.set_banner(&err);
                        Err(err)
                    }
                }
            }
            "toggle_call_mute" => {
                let req_call_id = payload["call_id"].as_str().unwrap_or("");
                let req_muted = payload["muted"].as_bool();
                let mut host = AppCallHost {
                    online: &self.online,
                    workers: &mut self.workers,
                };
                match self.calls.set_call_mute(&mut host, req_call_id, req_muted) {
                    Ok(_) => {
                        if let Some(active) = self.calls.active_call.as_ref()
                            && active.platform == "messenger"
                            && let Some(mcall) = self.messenger_call_host.as_ref()
                        {
                            mcall.set_mute(active.muted);
                        }
                        self.dirty = true;
                        Ok(ActionOutcome::default())
                    }
                    Err(err) => {
                        self.set_banner(&err);
                        Err(err)
                    }
                }
            }
            "toggle_call_camera" => {
                let req_call_id = payload["call_id"].as_str().unwrap_or("");
                if self.messenger_share.via_camera && self.calls.active_call.as_ref().is_some_and(
                    |c| c.platform == "messenger" && c.call_id == req_call_id
                ) {
                    return Err("Dừng chia sẻ để dùng lại camera.".into());
                }
                let req_enabled = payload["enabled"].as_bool();
                let mut host = AppCallHost {
                    online: &self.online,
                    workers: &mut self.workers,
                };
                match self.calls.set_call_camera(&mut host, req_call_id, req_enabled) {
                    Ok(_) => {
                        if let Some(active) = self.calls.active_call.as_ref()
                            && active.platform == "messenger"
                            && let Some(mcall) = self.messenger_call_host.as_ref()
                        {
                            mcall.set_camera(active.camera_enabled);
                        }
                        self.dirty = true;
                        Ok(ActionOutcome::default())
                    }
                    Err(err) => {
                        self.set_banner(&err);
                        Err(err)
                    }
                }
            }
            "toggle_call_screen_share" => {
                let req_call_id = payload["call_id"].as_str().unwrap_or("");
                let req_enabled = payload["enabled"].as_bool();
                if let Some(active) = self.calls.active_call.as_mut().filter(|c| c.platform == "messenger") {
                    if active.call_id != req_call_id || active.state != CallState::Open {
                        return Err("Cuộc gọi Messenger chưa kết nối hoặc đã thay đổi.".into());
                    }
                    let mcall = self.messenger_call_host.as_ref().filter(|h| h.call_id == req_call_id)
                        .ok_or("Chia sẻ màn hình cần WebView2.")?;
                    let id = payload["share_id"].as_str().filter(|s| !s.is_empty() && s.len() <= 64 &&
                        s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
                        .ok_or("Thiếu mã chia sẻ.")?;
                    if req_enabled == Some(true) {
                        if !self.call_window.as_ref().is_some_and(|w| w.ready) || !self.messenger_share.id.is_empty() {
                            return Err("Mở cửa sổ cuộc gọi và dừng lượt chia sẻ cũ trước.".into());
                        }
                        let offer = payload["offer"].as_str()
                            .filter(|s| s.len() <= 65536 && s.starts_with("v=0") && s.contains("m=video"))
                            .ok_or("Thiếu luồng video màn hình.")?;
                        let via_camera = payload["via_camera"] == true;
                        if via_camera && !active.camera_enabled {
                            return Err("Bật camera trước khi chia sẻ qua camera.".into());
                        }
                        mcall.screen_share(id, Some(offer), via_camera)?;
                        self.messenger_share = MessengerShare { id: id.into(), via_camera, ..Default::default() };
                    } else if self.messenger_share.id == id {
                        mcall.screen_share(id, None, false)?;
                        active.screen_sharing = false;
                        self.messenger_share = MessengerShare::default();
                    }
                    self.dirty = true;
                    return Ok(ActionOutcome::default());
                }
                let req_source = payload["source"].as_str();
                let mut host = AppCallHost {
                    online: &self.online,
                    workers: &mut self.workers,
                };
                match self.calls.set_call_screen_share(
                    &mut host,
                    req_call_id,
                    req_enabled,
                    req_source,
                ) {
                    Ok(_) => {
                        self.dirty = true;
                        Ok(ActionOutcome::default())
                    }
                    Err(err) => {
                        self.set_banner(&err);
                        Err(err)
                    }
                }
            }
            "dismiss_call" => {
                let req_call_id = payload["call_id"].as_str().unwrap_or("");
                let mut host = AppCallHost {
                    online: &self.online,
                    workers: &mut self.workers,
                };
                if self.calls.dismiss_call(&mut host, req_call_id) {
                    if req_call_id.starts_with("web-") && let Some(listener) = self.messenger_listener.as_mut() {
                        let _ = listener.respond(req_call_id, false, false);
                    }
                    self.dirty = true;
                }
                Ok(ActionOutcome::default())
            }
            "open_external_url" => {
                let raw = payload["url"].as_str().unwrap_or("");
                let url = validate_external_web_url(raw).map_err(|e| {
                    self.set_banner(e);
                    e.to_owned()
                })?;
                launch_os_uri(self.hwnd, &url).inspect_err(|e| {
                    self.set_banner(e);
                })?;
                Ok(ActionOutcome::default())
            }
            "call_open_zalo_pc" => {
                let thread_id = payload["thread_id"].as_str().unwrap_or("");
                let kind = payload["kind"]
                    .as_u64()
                    .or_else(|| payload["thread_type"].as_u64())
                    .unwrap_or(0) as u32;
                let uri = build_zalo_call_uri(thread_id, kind).inspect_err(|e| {
                    self.set_banner(e);
                })?;
                launch_os_uri(self.hwnd, &uri).map_err(|_| {
                    let msg = "Không mở được Zalo PC. Hãy kiểm tra Zalo PC đã được cài trên máy.";
                    self.set_banner(msg);
                    msg.to_owned()
                })?;
                self.set_banner("Đang mở hội thoại trong Zalo PC…");
                Ok(ActionOutcome::default())
            }
            "recall_message" | "forward" => {
                if !payload["key"].is_string() { return Err("Thiếu hội thoại.".into()); }
                let idx = self.action_thread_index(payload).ok_or("Hội thoại không tồn tại.")?;
                let thread = &self.model.threads[idx];
                let platform = thread.platform.clone();
                if self.active_accounts.get(&platform) != Some(&thread.account_id)
                    || self.online.get(&platform) != Some(&true) {
                    return Err("Kênh chưa kết nối đúng tài khoản.".into());
                }
                let id = payload["message_id"].as_str().ok_or("Thiếu mã tin nhắn.")?;
                let original = thread.reply_quote(id)?.ok_or("Tin nhắn không khả dụng.")?;
                if payload["action"] == "recall_message" {
                    if original["own"] != true { return Err("Chỉ được thu hồi tin do bạn gửi.".into()); }
                    let cmd = json!({"cmd":"recall_message", "account_id":thread.account_id,
                        "thread_id":thread.id, "thread_type":thread.kind, "message_id":id});
                    self.write(&platform, &cmd).map_err(|_| "Không gửi được yêu cầu thu hồi.")?;
                } else {
                    let account = thread.account_id.clone();
                    let to = payload["to"].as_str().ok_or("Chọn người nhận.")?;
                    let dest = self.action_thread_index(&json!({"key":to})).ok_or("Người nhận không còn khả dụng.")?;
                    let target = &self.model.threads[dest];
                    if dest == idx || target.platform != platform || target.account_id != account {
                        return Err("Chọn hội thoại khác trên cùng tài khoản.".into());
                    }
                    self.request += 1;
                    let req = format!("forward-{}-{}", std::process::id(), self.request);
                    let text = payload["text"].as_str().unwrap_or_default();
                    let cmd = self.model.queue_reply(dest, &req, text, "")?;
                    if self.write(&platform, &cmd).is_err() {
                        self.model.ack(&req, None);
                        return Err("Không chuyển tiếp được tin nhắn.".into());
                    }
                    self.dirty = true;
                    self.render_chat(false);
                }
                Ok(ActionOutcome::default())
            }
            "set_thread_mute" => {
                let idx = self.action_thread_index(payload).ok_or("Hội thoại không tồn tại.")?;
                let enabled = payload["enabled"].as_bool().ok_or("Cài đặt không hợp lệ.")?;
                let thread = &self.model.threads[idx];
                let platform = thread.platform.clone();
                if self.active_accounts.get(&platform) != Some(&thread.account_id)
                    || self.online.get(&platform) != Some(&true) {
                    return Err("Kênh chưa kết nối đúng tài khoản.".into());
                }
                let cmd = json!({"cmd":"set_thread_mute","account_id":thread.account_id,
                    "thread_id":thread.id,"thread_type":thread.kind,"enabled":enabled});
                self.write(&platform, &cmd).map_err(|_| "Không gửi được yêu cầu thay đổi thông báo.")?;
                Ok(ActionOutcome::default())
            }
            "set_appearance" => {
                let prefs = &payload["prefs"];
                if appearance_query(prefs).is_none() {
                    return Err("Tùy chọn giao diện không hợp lệ.".into());
                }
                secure::save(&self.data.join(APPEARANCE_PREF), prefs.to_string().as_bytes())
                    .map_err(|_| "Không thể lưu tùy chọn giao diện.")?;
                Ok(ActionOutcome::default())
            }
            "set_notifications" => {
                let Some(enabled) = payload["enabled"].as_bool() else {
                    return Err("Giá trị cài đặt thông báo không hợp lệ.".to_owned());
                };
                self.notifications_enabled = enabled;
                self.dirty = true;
                Ok(ActionOutcome::default())
            }
            "send_call_signal" => {
                let sig = payload["payload"].as_str().unwrap_or("");
                if !sig.starts_with(CALL_SIGNAL_PREFIX)
                    || !sig.ends_with(']')
                    || sig.len() > 8192
                    || sig.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
                {
                    return Err("Tín hiệu cuộc gọi P2P không hợp lệ.".to_owned());
                }
                let resolved = payload["index"]
                    .as_u64()
                    .map(|i| i as usize)
                    .filter(|&i| i < self.model.threads.len())
                    .or_else(|| {
                        let platform = payload["platform"].as_str()?;
                        let thread_id = payload["thread_id"].as_str()?;
                        let account_id = payload["account_id"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .or_else(|| self.active_accounts.get(platform).map(String::as_str))?;
                        self.model.find_thread_index(platform, account_id, thread_id)
                    });
                let Some(idx) = resolved else {
                    return Err("Không tìm thấy hội thoại để gửi tín hiệu cuộc gọi.".to_owned());
                };
                let (platform, account_id, thread_id, thread_kind) = {
                    let t = &self.model.threads[idx];
                    (t.platform.clone(), t.account_id.clone(), t.id.clone(), t.kind)
                };
                if !self.online.get(&platform).copied().unwrap_or(false) {
                    return Err("Kênh này chưa kết nối để gửi tín hiệu cuộc gọi P2P.".to_owned());
                }
                self.request += 1;
                let req_id = format!("callsig-{}-{}", std::process::id(), self.request);
                let cmd = json!({
                    "cmd": "send",
                    "platform": platform,
                    "account_id": account_id,
                    "thread_id": thread_id,
                    "thread_type": thread_kind,
                    "text": sig,
                    "request_id": req_id,
                });
                self.write(&platform, &cmd)
                    .map(|()| ActionOutcome::default())
                    .map_err(|_| "Không gửi được tín hiệu cuộc gọi P2P tới bộ kết nối.".to_owned())
            }
            _ => Err("Hành động không hỗ trợ.".to_owned()),
        }
    }

    unsafe fn handle_upload_attachment(
        &mut self,
        req: UploadAttachmentRequest,
    ) -> Result<ActionOutcome, String> {
        let cleanup_file = |path: &Path| {
            let _ = std::fs::remove_file(path);
        };
        if !is_owned_upload_path(&self.data, &req.file_path) {
            let msg = "Đường dẫn tệp tải lên không hợp lệ.";
            self.set_banner(msg);
            return Err(msg.to_owned());
        }
        let resolved = req
            .index
            .filter(|&i| i < self.model.threads.len())
            .or_else(|| {
                let acc = if !req.account_id.is_empty() {
                    req.account_id.as_str()
                } else {
                    self.active_accounts.get(&req.platform).map(String::as_str)?
                };
                self.model
                    .find_thread_index(&req.platform, acc, &req.thread_id)
            });
        let Some(idx) = resolved else {
            cleanup_file(&req.file_path);
            let msg = "Không tìm thấy hội thoại để gửi tệp đính kèm.";
            self.set_banner(msg);
            return Err(msg.to_owned());
        };
        let (platform, account_id, thread_id, thread_kind) = {
            let t = &self.model.threads[idx];
            (t.platform.clone(), t.account_id.clone(), t.id.clone(), t.kind)
        };
        if !self.online.get(&platform).copied().unwrap_or(false) {
            cleanup_file(&req.file_path);
            let msg = "Kênh này chưa kết nối. Hãy đăng nhập và chờ kết nối trước khi gửi tệp.";
            self.set_banner(msg);
            return Err(msg.to_owned());
        }
        self.request += 1;
        let quote = self.model.threads[idx].reply_quote(&req.reply_to).inspect_err(|_| cleanup_file(&req.file_path))?;
        if platform == "zalo" && quote.is_some() && req.caption.trim().is_empty() {
            cleanup_file(&req.file_path);
            return Err("Thêm lời trả lời khi gửi kèm tệp trên Zalo.".to_owned());
        }
        if req.forward && (self.active_accounts.get(&platform) != Some(&account_id)
            || req.account_id != account_id || req.thread_id != thread_id || req.platform != platform) {
            cleanup_file(&req.file_path);
            return Err("Tài khoản chuyển tiếp đã thay đổi.".into());
        }
        let prefix = if req.forward { "forward-upload" } else { "upload" };
        let client_id = format!("{prefix}-{}-{}", std::process::id(), self.request);
        let kind = classify_attachment_kind(&req.mime, &req.filename);
        let attachment = Attachment {
            kind: kind.to_owned(),
            url: String::new(),
            preview_url: String::new(),
            name: req.filename.clone(),
            ..Default::default()
        };
        if let Err(err) = self
            .model
            .queue_attachment(idx, &client_id, &req.caption, attachment, quote.clone())
        {
            cleanup_file(&req.file_path);
            self.set_banner(err);
            return Err(err.to_owned());
        }
        let cmd = json!({
            "cmd": "send_attachment",
            "platform": platform,
            "account_id": account_id,
            "thread_id": thread_id,
            "thread_type": thread_kind,
            "file_path": req.file_path.to_string_lossy(),
            "filename": req.filename,
            "mime": req.mime,
            "text": req.caption,
            "quote": quote,
            "client_id": client_id,
            "request_id": client_id,
        });
        if self.write(&platform, &cmd).is_err() {
            self.model.ack(&client_id, None);
            cleanup_file(&req.file_path);
            let msg = "Chưa kết nối; không gửi được tệp đính kèm.";
            self.update_status(&platform, msg);
            self.set_banner(msg);
            self.dirty = true;
            self.render_chat(false);
            return Err(msg.to_owned());
        }
        if !req.forward { self.selected = Some(idx); }
        self.dirty = true;
        self.render_chat(false);
        Ok(ActionOutcome {
            client_id: Some(client_id),
        })
    }

    unsafe fn event(&mut self, event: Value) {
        let platform = event["platform"].as_str().unwrap_or("").to_owned();
        if !self.workers.get(&platform).is_some_and(|worker| {
            event["_generation"].as_u64() == Some(worker.generation)
        }) {
            return;
        }
        let event_name = event["event"].as_str().unwrap_or("");
        if self.auth.pending.as_ref().is_some_and(|pending| {
            pending["platform"] == platform && (matches!(event_name, "history_done" | "worker_exit" | "error")
                || (event_name == "connected" && pending["history"] != true))
        }) {
            self.auth.pending = None;
        }
        if let Some(req) = event["request_id"].as_str().filter(|id| id.starts_with("media-"))
            && matches!(event_name, "message" | "history_page")
        {
            if let Some(page) = self.media_page.as_mut()
                && page.platform == platform && page.request_id == req
            {
                page.receive(&event);
                if let Some(result) = &page.result
                    && let Some(items) = result["items"].as_array()
                    && let Some(path) = gallery_cache::cache_path(&self.data, &platform, &page.account, &page.thread)
                {
                    let _ = gallery_cache::merge(&path, items);
                }
                self.dirty |= page.result.is_some();
            }
            return;
        }
        if matches!(event_name, "worker_exit" | "offline" | "error")
            && self.media_page.as_ref().is_some_and(|p| p.platform == platform)
        {
            self.media_page = None;
        }
        if let Some(acc) = event["account_id"].as_str().filter(|s| !s.is_empty())
            && event["history_page"] != true
            && event["historical"] != true
            && matches!(
                event_name,
                "connected"
                    | "session"
                    | "thread"
                    | "message"
                    | "zalo_sync"
                    | "history_available"
                    | "history_done"
                    | "call_incoming"
                    | "incoming_call"
            )
        {
            if self.active_accounts.get(&platform).is_none_or(|id| id != acc) {
                if self.home_profiles.iter().any(|p| p.platform == platform && p.account != acc) {
                    let _ = self.forget_home_profile(&platform);
                }
                self.active_accounts.insert(platform.clone(), acc.to_owned());
            }
        }
        let online = chat_hub::model::connection_state(
            self.online.get(&platform).copied().unwrap_or(false),
            event_name,
        );
        self.online.insert(platform.clone(), online);
        if platform == "messenger" {
            if !online {
                self.meta_channels = None;
            } else if let (Some(web), Some(encrypted)) = (event["web_ready"].as_bool(), event["encrypted_ready"].as_bool()) {
                self.meta_channels = Some((web, encrypted));
            }
        }
        if platform == "messenger" && matches!(event_name, "worker_exit" | "offline" | "error") {
            for t in &mut self.model.threads {
                if t.platform == "messenger" && t.cover_state != CoverState::Ready {
                    t.cover_state = CoverState::Idle;
                }
            }
        }
        match event_name {
            "message"
            | "thread"
            | "contact"
            | "reaction"
            | "presence"
            | "typing"
            | "thread_cover"
            | "thread_mute"
            | "read"
            | "receipt"
            | "history_page"
            | "history_available" => {
                let previous_seq = self.model.live_notifications.last().map(|n| n.seq).unwrap_or(0);
                let notify_candidate = if event_name == "message"
                    && is_call_signal(event["text"].as_str().unwrap_or(""))
                    && event["history_page"].as_bool() != Some(true)
                    && event["historical"].as_bool() != Some(true)
                    && event["own"].as_bool() != Some(true)
                    && event["recalled"].as_bool() != Some(true)
                {
                    let acc = event["account_id"].as_str().unwrap_or("");
                    let tid = event["thread_id"].as_str().unwrap_or("");
                    let mid = event["id"].as_str().unwrap_or("");
                    if !acc.is_empty() && !tid.is_empty() && !mid.is_empty() {
                        let already_seen = self
                            .model
                            .find_thread_index(&platform, acc, tid)
                            .is_some_and(|idx| {
                                self.model.threads[idx].messages.iter().any(|m| m.id == mid)
                            });
                        if already_seen {
                            None
                        } else {
                            Some((acc.to_owned(), tid.to_owned(), mid.to_owned()))
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                if self.model.apply_with_selected(&event, self.selected).is_ok() {
                    if event_name == "contact" && event["account_profile"] == true {
                        self.record_home_profile(&platform, &event);
                    }
                    if event_name == "message" && (event["recalled"] == true || event["text"] == "[Tin nhắn đã được thu hồi]")
                        && let (Some(account), Some(thread), Some(id)) =
                            (event["account_id"].as_str(), event["thread_id"].as_str(), event["id"].as_str())
                        && let Some(path) = gallery_cache::cache_path(&self.data, &platform, account, thread)
                        && path.is_file()
                    {
                        let _ = gallery_cache::merge(&path, &[json!({"id":id,"timestamp":event["timestamp"],"recalled":true})]);
                    }
                    if let Some(n) = self.model.live_notifications.last().filter(|n| n.seq > previous_seq).cloned()
                        && let Some(idx) = self.model.find_thread_index(&platform, &n.account_id, &n.thread_id)
                    {
                        let t = &self.model.threads[idx];
                        let sender = if n.sender.is_empty() { &t.title } else { &n.sender }.clone();
                        let snippet = if n.text.is_empty() { &t.snippet } else { &n.text }.clone();
                        self.notify_live_message(&platform, idx, &sender, &snippet);
                    }
                    if self.notifications_enabled
                        && let Some((acc, tid, mid)) = notify_candidate
                        && let Some(idx) = self.model.find_thread_index(&platform, &acc, &tid)
                        && let Some(m) = self.model.threads[idx].messages.iter().find(|m| m.id == mid)
                        && is_call_signal(&m.text)
                    {
                        let sender = if m.sender.is_empty() { &self.model.threads[idx].title } else { &m.sender };
                        let body = format!("📞 Cuộc gọi P2P ChatHub đến từ {sender}");
                        self.show_tray_balloon("Cuộc gọi đến — ChatHub", &body);
                        self.flash_if_unfocused();
                    }
                    // Phone import emits one event per thread. Only the final ready
                    // event invalidates the Zalo archive for all conversations.
                    if event_name == "history_available" && platform == "messenger" {
                        self.meta_sync_rev += 1;
                    }
                    self.dirty = true;
                }
            }
            "zalo_sync" => {
                let stage = event["stage"].as_str().unwrap_or("idle").to_owned();
                self.zalo_sync = ZaloSyncState {
                    stage: stage.clone(),
                    message: event["message"]
                        .as_str()
                        .unwrap_or("")
                        .chars()
                        .take(240)
                        .collect(),
                    reason: event["reason"]
                        .as_str()
                        .unwrap_or("")
                        .chars()
                        .take(80)
                        .collect(),
                    can_retry: event["can_retry"].as_bool().unwrap_or(false),
                    imported_threads: event["imported_threads"].as_u64().unwrap_or(0),
                    imported_messages: event["imported_messages"].as_u64().unwrap_or(0),
                };
                if stage == "ready" {
                    self.zalo_sync_rev += 1;
                }
                self.dirty = true;
            }
            "session" => {
                let mut saved = false;
                if let Ok(data) = serde_json::to_vec(&event["session"]) {
                    saved = secure::save(&self.data.join(format!("{platform}.session")), &data)
                        .is_ok();
                    if !saved {
                        self.update_status(
                            &platform,
                            "Đã nhận phiên nhưng không lưu được an toàn; lần sau cần đăng nhập lại.",
                        );
                    }
                }
                if let Some(request) = event["request_id"].as_str() {
                    let _ = self.write(
                        &platform,
                        &json!({
                            "cmd": "session_saved",
                            "request_id": request,
                            "account_id": event["account_id"],
                            "success": saved
                        }),
                    );
                }
            }
            "history_done" => {
                if self.auth.history && self.auth.platform == platform {
                    self.close_auth();
                }
                if platform == "messenger" {
                    for t in &mut self.model.threads {
                        if t.platform == platform && t.history.pin_required && event["account_id"] == t.account_id {
                            t.history.pin_required = false;
                            t.history.error.clear();
                        }
                    }
                    self.meta_sync_rev += 1;
                }
                self.update_status(
                    &platform,
                    event["text"].as_str().unwrap_or("Đã mở bộ nhớ an toàn."),
                );
            }
            "qr" | "login" => {
                // Zalo QR and Messenger recovery can arrive in the same startup tick.
                if self.auth.open && self.auth.platform != platform && (self.auth.history || event["history"] == true) {
                    self.auth.pending = Some(event);
                    return;
                }
                self.auth_view(&platform, &event);
            }
            "connected" => {
                // A chat socket reconnect is not confirmation of secure-storage recovery.
                if self.auth.open && self.auth.platform == platform && (!self.auth.history
                    || (!self.auth.account_id.is_empty() && event["account_id"].as_str()
                        .is_some_and(|id| !id.is_empty() && id != self.auth.account_id))) {
                    self.close_auth();
                }
                if platform == "zalo" {
                    let _ = std::fs::remove_file(self.data.join("zalo-qr.png"));
                    self.zalo_sync_rev += 1;
                } else if platform == "messenger" {
                    self.meta_sync_rev += 1;
                }
                self.update_status(&platform, event["text"].as_str().unwrap_or("Đã kết nối."));
                // WebView requests history once per connection revision.
                if !self.webview_active() && let Some(idx) = self.selected
                    && let Some(t) = self.model.threads.get(idx)
                    && t.platform == platform
                {
                    let cmd = json!({
                        "cmd": "fetch_history",
                        "account_id": t.account_id,
                        "thread_id": t.id,
                        "thread_type": t.kind
                    });
                    let _ = self.write(&platform, &cmd);
                }
                self.render_chat(false);
            }
            "status" => {
                self.update_status(&platform, event["text"].as_str().unwrap_or("Đang cập nhật…"));
                self.render_chat(false);
            }
            "error" | "offline" => {
                self.model.fail_pending(&platform);
                self.update_status(&platform, event["text"].as_str().unwrap_or("Lỗi kết nối."));
                if platform == "messenger" && event_name == "error" {
                    self.auth_view(&platform, &event);
                }
                self.dirty = true;
                self.render_chat(false);
            }
            "recall_error" => {
                self.set_banner(event["text"].as_str().unwrap_or("Chưa xác nhận thu hồi."));
            }
            "sent" | "send_error" => {
                self.save_draft();
                let request = event["request_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| event["client_id"].as_str().filter(|s| !s.is_empty()))
                    .unwrap_or("");
                self.model.ack(
                    request,
                    if event_name == "sent" {
                        event["id"].as_str()
                    } else {
                        None
                    },
                );
                self.dirty = true;
                self.render_chat(true);
                if event_name == "send_error" {
                    let msg = event["text"].as_str().unwrap_or("Chưa xác nhận gửi.");
                    self.update_status(&platform, msg);
                    self.set_banner(msg);
                }
            }
            "call_incoming" | "incoming_call" => {
                let account_id = event["account_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| self.active_accounts.get(&platform).cloned())
                    .unwrap_or_default();
                let thread_id = event["thread_id"].as_str().unwrap_or("").to_owned();
                let call_id = event["call_id"].as_str().unwrap_or("").to_owned();
                if platform == "messenger" && !thread_id.is_empty() {
                    let name = event["caller"].as_str().unwrap_or("").trim();
                    if let Some(c) = self.calls.incoming_call.as_mut()
                        && c.platform == platform && c.account_id == account_id && c.call_id.starts_with("web-")
                        && c.caller.trim() == name {
                        c.log_thread_id = thread_id.clone();
                    }
                    if let Some(c) = self.calls.active_call.as_mut()
                        && c.platform == platform && c.account_id == account_id && c.call_id.starts_with("web-")
                        && c.title.trim() == name {
                        c.log_thread_id = thread_id.clone();
                    }
                }
                if platform == "messenger" && (
                    self.calls.incoming_call.as_ref().is_some_and(|c| c.platform == platform && c.call_id.starts_with("web-"))
                    || self.calls.active_call.as_ref().is_some_and(|c| c.platform == platform &&
                        (c.call_id.starts_with("web-") || c.call_id == call_id || (c.thread_id == thread_id && call_id.starts_with("ls-call-"))))
                ) { return; }
                let thread_meta = self
                    .model
                    .find_thread_index(&platform, &account_id, &thread_id)
                    .map(|i| {
                        (
                            self.model.threads[i].title.clone(),
                            self.model.threads[i].avatar_url.clone(),
                        )
                    });
                let mut caller = event["caller"]
                    .as_str()
                    .unwrap_or("")
                    .chars()
                    .take(120)
                    .collect::<String>();
                if caller.is_empty() {
                    caller = thread_meta
                        .as_ref()
                        .map(|(t, _)| t.clone())
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| thread_id.clone());
                }
                let mut caller_avatar = event["caller_avatar"].as_str().unwrap_or("").to_owned();
                if caller_avatar.is_empty()
                    && let Some((_, av)) = thread_meta
                {
                    caller_avatar = av;
                }
                let mode = CallMode::from_event(event["mode"].as_str(), event["video"].as_bool());
                let raw_call_url = event["call_url"].as_str().unwrap_or("").to_owned();
                let timestamp = event["timestamp"].as_i64().unwrap_or(0);
                let caller_for_notify = caller.clone();
                if self.calls.on_incoming(
                    IncomingCallInput {
                        platform,
                        account_id,
                        thread_id,
                        call_id,
                        caller,
                        caller_avatar,
                        mode,
                        raw_call_url,
                        timestamp,
                    },
                    Instant::now(),
                ) {
                    self.dirty = true;
                    self.notify_incoming_call(&caller_for_notify, mode);
                }
            }
            "mcall_host_open" => {
                let call_id = event["call_id"].as_str().unwrap_or("").to_owned();
                let listening = event["listening"] == true;
                if listening && (self.messenger_listener.is_some() || self.messenger_call_host.is_some()
                    || self.calls.active_call.as_ref().is_some_and(|c| c.platform == "messenger")
                    || self.active_accounts.get("messenger").is_none_or(|a| event["account_id"] != *a))
                { return; }
                if !listening && !self.calls.active_call.as_ref().is_some_and(|c| c.platform == "messenger"
                    && c.thread_id == event["thread_id"] && c.call_id == call_id) {
                    let _ = self.write("messenger", &json!({"cmd":"end_call","call_id":call_id,"thread_id":event["thread_id"]}));
                    return;
                }
                self.leave_messenger_call();
                let thread_id = event["thread_id"].as_str().unwrap_or("").to_owned();
                let account_id = event["account_id"].as_str().unwrap_or("").to_owned();
                let mode = if event["mode"].as_str() == Some("video") {
                    "video".to_owned()
                } else {
                    "audio".to_owned()
                };
                let incoming = event["incoming"].as_bool().unwrap_or(false);
                let target_url = event["url"].as_str().unwrap_or("").to_owned();
                let cookies: Vec<Wv2Cookie> = event["cookies"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|c| {
                                let name = c["name"].as_str()?.to_owned();
                                let value = c["value"].as_str()?.to_owned();
                                let domain = c["domain"].as_str().unwrap_or(".facebook.com").to_owned();
                                let expires = c["expires"].as_f64().unwrap_or(-1.0);
                                Some(Wv2Cookie {
                                    name,
                                    value,
                                    domain,
                                    expires,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();

                let camera_enabled = mode == "video";
                let listener = self.messenger_listener.take();
                let result = if incoming && call_id.starts_with("web-") && thread_id == call_id {
                    listener.ok_or_else(|| "Cuộc gọi đến đã kết thúc.".to_owned())
                        .and_then(|mut host| {
                            host.respond(&call_id, camera_enabled, true)?;
                            Ok(host)
                        })
                } else {
                    drop(listener);
                    MessengerCallHost::start(
                        self.hwnd, TIMER, &self.data, Arc::clone(&self.mcall_video), self.wv2_tx.clone(),
                        MessengerCallStartParams {
                            call_id: call_id.clone(), thread_id: thread_id.clone(),
                            account_id, mode, incoming, listening, target_url, cookies,
                        },
                    )
                };
                if listening {
                    if let Ok(host) = result {
                        self.messenger_listener = Some(host);
                        self.listen_requested = None;
                    }
                    return;
                }
                match result {
                    Ok(host) => {
                        let vgen = host.video_gen;
                        self.messenger_call_host = Some(host);
                        let remote_url = if self.ui_port > 0 {
                            format!(
                                "http://127.0.0.1:{}/api/mcall/video/remote?token={}&g={vgen}",
                                self.ui_port, self.ui_token
                            )
                        } else {
                            String::new()
                        };
                        let local_url = if self.ui_port > 0 {
                            format!(
                                "http://127.0.0.1:{}/api/mcall/video/local?token={}&g={vgen}",
                                self.ui_port, self.ui_token
                            )
                        } else {
                            String::new()
                        };
                        let _ = self.calls.on_status_update(CallStatusUpdate {
                            platform: "messenger",
                            call_id: &call_id,
                            thread_id: &thread_id,
                            ok: true,
                            state: Some(CallState::Connecting),
                            muted: Some(false),
                            camera_enabled: Some(camera_enabled),
                            screen_sharing: Some(false),
                            remote_video_url: (!remote_url.is_empty()).then_some(remote_url.as_str()),
                            local_video_url: (!local_url.is_empty()).then_some(local_url.as_str()),
                            screen_video_url: None,
                            detail: "",
                            message: "Đang kết nối cuộc gọi Messenger trong ChatHub…",
                        });
                        self.dirty = true;
                    }
                    Err(msg) => {
                        let _ = self.write("messenger", &json!({"cmd":"end_call","call_id":call_id,"thread_id":thread_id}));
                        let _ = self.calls.on_status_update(CallStatusUpdate {
                            platform: "messenger",
                            call_id: &call_id,
                            thread_id: &thread_id,
                            ok: false,
                            state: Some(CallState::Failed),
                            muted: Some(false),
                            camera_enabled: Some(false),
                            screen_sharing: Some(false),
                            remote_video_url: Some(""),
                            local_video_url: Some(""),
                            screen_video_url: None,
                            detail: &msg,
                            message: &msg,
                        });
                        self.set_banner(&msg);
                    }
                }
            }
            "mcall_host_close" => {
                if self.messenger_call_host.as_ref().is_some_and(|h| h.call_id == event["call_id"]) {
                    self.leave_messenger_call();
                }
            }
            "call_ended" => {
                let call_id = event["call_id"].as_str().unwrap_or("");
                let thread_id = event["thread_id"].as_str().unwrap_or("");
                if platform == "messenger"
                    && self.messenger_call_host.as_ref().is_some_and(|h| {
                        (call_id.is_empty() || h.call_id == call_id)
                            && (thread_id.is_empty() || h.thread_id == thread_id)
                    })
                    && let Some(mut host) = self.messenger_call_host.take()
                {
                    host.close();
                }
                let detail = event["message"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| event["detail"].as_str().filter(|s| !s.is_empty()))
                    .unwrap_or("");
                if platform == "messenger" && event["reason"] == "answered_elsewhere" {
                    if self.calls.incoming_call.as_ref().is_some_and(|c| c.platform == platform && c.call_id == call_id) {
                        self.calls.incoming_call = None;
                        self.dirty = true;
                    }
                    return;
                }
                let state = match event["reason"].as_str() {
                    Some("rejected") => CallState::Rejected,
                    Some("missed") => CallState::Missed,
                    _ => CallState::Ended,
                };
                let ended = self.calls.finish_call(&platform, call_id, thread_id, state);
                if !detail.is_empty() {
                    self.set_banner(detail);
                } else if ended {
                    self.dirty = true;
                }
            }
            "call_status" => {
                let state = event["state"].as_str().and_then(CallState::parse);
                let ok = event["ok"]
                    .as_bool()
                    .unwrap_or(!matches!(state, Some(CallState::Failed)));
                let muted = event["muted"].as_bool();
                let camera_enabled = event["camera_enabled"].as_bool();
                let screen_sharing = event["screen_sharing"].as_bool();
                let remote_video_url = event["remote_video_url"].as_str();
                let local_video_url = event["local_video_url"].as_str();
                let call_id = event["call_id"].as_str().unwrap_or("");
                let thread_id = event["thread_id"].as_str().unwrap_or("");
                let detail = event["detail"].as_str().unwrap_or("");
                let msg = event["message"].as_str().unwrap_or("");
                if let Some(banner) = self.calls.on_status_update(CallStatusUpdate {
                    platform: &platform,
                    call_id,
                    thread_id,
                    ok,
                    state,
                    muted,
                    camera_enabled,
                    screen_sharing,
                    remote_video_url,
                    local_video_url,
                    screen_video_url: event["screen_video_url"].as_str(),
                    detail,
                    message: msg,
                }) {
                    self.set_banner(&banner);
                } else {
                    self.dirty = true;
                }
            }
            "worker_exit" => {
                self.save_draft();
                self.active_accounts.remove(&platform);
                if platform == "zalo" {
                    self.zalo_sync = ZaloSyncState::default();
                } else if platform == "messenger" {
                    self.messenger_listener = None;
                    self.listen_requested = None;
                    if let Some(mut login) = self.messenger_login_host.take() {
                        login.close();
                    }
                    self.leave_messenger_call();
                }
                self.calls.on_platform_reset(&platform);
                if self.auth.platform == platform && (platform != "messenger" || self.auth.browser || self.auth.history) {
                    self.close_auth();
                }
                if let Some(worker) = self.workers.remove(&platform) {
                    self.reaping.retain(|cleanup| !cleanup.is_finished());
                    self.reaping.push(thread::spawn(move || drop(worker)));
                }
                self.update_status(
                    &platform,
                    "Bộ kết nối đã dừng. Bấm kết nối để đăng nhập lại.",
                );
                self.model.fail_pending(&platform);
                self.dirty = true;
                self.render_chat(true);
            }
            _ => {}
        }
    }

    unsafe fn handle_messenger_wv2_event(&mut self, ev: MessengerWv2Event) {
        match ev {
            MessengerWv2Event::Ring { generation, id, caller, video, ended } => {
                if !self.messenger_listener.as_ref().is_some_and(|host| host.video_gen == generation)
                    || self.calls.active_call.is_some() { return; }
                if ended {
                    self.dirty |= self.calls.on_ended("messenger", &id, &id);
                    return;
                }
                if self.calls.incoming_call.as_ref().is_some_and(|c| c.platform != "messenger") { return; }
                let Some(account_id) = self.active_accounts.get("messenger").cloned() else { return };
                let mode = if video { CallMode::Video } else { CallMode::Audio };
                let notify = self.calls.incoming_call.is_none();
                let log_thread = self.calls.incoming_call.as_ref()
                    .filter(|c| c.account_id == account_id && c.caller.trim() == caller.trim())
                    .map(|c| c.log_thread_id.clone())
                    .or_else(|| {
                        let mut matches = self.model.threads.iter().filter(|t| t.platform == "messenger"
                            && t.account_id == account_id && !caller.trim().is_empty() && caller != "Messenger"
                            && t.title.trim() == caller.trim());
                        let t = matches.next()?;
                        matches.next().is_none().then(|| t.id.clone())
                    });
                self.dirty |= self.calls.on_incoming(IncomingCallInput {
                    platform: "messenger".into(), account_id, thread_id: id.clone(), call_id: id,
                    caller: caller.clone(), caller_avatar: String::new(), mode, raw_call_url: String::new(), timestamp: 0,
                }, Instant::now());
                if let (Some(c), Some(thread)) = (&mut self.calls.incoming_call, log_thread) {
                    c.log_thread_id = thread;
                }
                if notify { self.notify_incoming_call(&caller, mode); }
            }
            MessengerWv2Event::LoginCookiesReady(cookies) => {
                if let Some(mut login) = self.messenger_login_host.take() {
                    login.close();
                }
                self.close_auth();
                focus_webview2(self.webview_host, self.hwnd);
                let list: Vec<Value> = cookies.iter().map(Wv2Cookie::to_json).collect();
                if self
                    .write("messenger", &json!({"cmd": "auth_cookies", "cookies": list}))
                    .is_err()
                {
                    let msg = "Không gửi được phiên Messenger tới bộ kết nối. Hãy thử kết nối lại.";
                    self.update_status("messenger", msg);
                    self.set_banner(msg);
                } else {
                    self.update_status("messenger", "Messenger: đang xác thực phiên đã đăng nhập…");
                }
            }
            MessengerWv2Event::LoginNotReady => {
                if let Some(login) = &self.messenger_login_host {
                    login.focus();
                }
                self.auth_view(
                    "messenger",
                    &json!({
                        "event": "login",
                        "step": {
                            "type": "browser",
                            "instructions": "Chưa xác nhận đăng nhập xong. Hãy hoàn tất mật khẩu và mã xác minh trong cửa sổ đăng nhập của ChatHub. Khi vào được Facebook/Messenger, ChatHub sẽ tự động kết nối (hoặc bấm “Tôi đã đăng nhập” lại).",
                            "submit_label": "Tôi đã đăng nhập",
                            "user_input": {"fields": []}
                        }
                    }),
                );
            }
            MessengerWv2Event::LoginWindowClosed => {
                if let Some(mut login) = self.messenger_login_host.take() {
                    login.close();
                }
                let _ = self.write("messenger", &json!({"cmd": "cancel_login"}));
                if self.auth.open && self.auth.platform == "messenger" && !self.auth.history {
                    self.close_auth();
                }
                self.update_status("messenger", "Đã đóng cửa sổ đăng nhập Messenger.");
            }
            MessengerWv2Event::LoginFailed(msg) => {
                if let Some(mut login) = self.messenger_login_host.take() {
                    login.close();
                }
                let _ = self.write("messenger", &json!({"cmd": "cancel_login"}));
                self.update_status("messenger", &msg);
                self.set_banner(&msg);
            }
            MessengerWv2Event::ScreenShare { call_id, id, answer, sharing, via_camera, detail } => {
                let Some(active) = self.calls.active_call.as_mut() else { return; };
                if active.platform != "messenger" || active.call_id != call_id ||
                    self.messenger_share.id != id || id.is_empty() { return; }
                if let Some(sdp) = answer { self.messenger_share.answer = Some(sdp); }
                if let Some(on) = sharing {
                    active.screen_sharing = on;
                    if on {
                        self.messenger_share.via_camera = via_camera;
                    } else {
                        self.messenger_share = MessengerShare { ended_id: id, error: detail, ..Default::default() };
                    }
                }
                self.dirty = true;
            }
            MessengerWv2Event::CallState {
                call_id,
                thread_id,
                state,
                detail,
            } => {
                if state == "failed" && self.messenger_listener.as_ref().is_some_and(|h| h.call_id == call_id) {
                    self.messenger_listener = None;
                    self.listen_requested = Some(Instant::now());
                    return;
                }
                if !self.messenger_call_host.as_ref().is_some_and(|h| h.call_id == call_id && h.thread_id == thread_id) { return; }
                let parsed = CallState::parse(&state);
                let ok = !matches!(parsed, Some(CallState::Failed));
                let default_msg = match parsed {
                    Some(CallState::Ringing) => "Đang đổ chuông…",
                    Some(CallState::Open) => "Đã kết nối cuộc gọi Messenger.",
                    Some(CallState::Failed) => "Không kết nối được cuộc gọi Messenger trong ChatHub.",
                    _ => "Đang kết nối cuộc gọi Messenger trong ChatHub…",
                };
                let msg = if detail.is_empty() { default_msg } else { detail.as_str() };
                if let Some(banner) = self.calls.on_status_update(CallStatusUpdate {
                    platform: "messenger",
                    call_id: &call_id,
                    thread_id: &thread_id,
                    ok,
                    state: parsed,
                    muted: None,
                    camera_enabled: None,
                    screen_sharing: None,
                    remote_video_url: None,
                    local_video_url: None,
                    screen_video_url: None,
                    detail: &detail,
                    message: msg,
                }) {
                    self.set_banner(&banner);
                } else {
                    self.dirty = true;
                }
                if !ok {
                    self.leave_messenger_call();
                    let _ = self.write(
                        "messenger",
                        &json!({"cmd": "end_call", "call_id": call_id, "thread_id": thread_id}),
                    );
                }
            }
            MessengerWv2Event::CallEnded {
                call_id,
                thread_id,
            } => {
                if !self.messenger_call_host.as_ref().is_some_and(|h| h.call_id == call_id && h.thread_id == thread_id) { return; }
                if let Some(mut host) = self.messenger_call_host.take() {
                    host.close();
                }
                if self.calls.on_ended("messenger", &call_id, &thread_id) {
                    self.dirty = true;
                }
                let _ = self.write(
                    "messenger",
                    &json!({"cmd": "end_call", "call_id": call_id, "thread_id": thread_id}),
                );
            }
        }
    }

    unsafe fn send_text(&mut self, index: usize, value: &str, reply_to: &str) -> Result<(), String> {
        let Some(t) = self.model.threads.get(index) else {
            let msg = "Chọn một hội thoại bên trái trước khi gửi tin nhắn.";
            self.set_banner(msg);
            return Err(msg.to_owned());
        };
        let platform = t.platform.clone();
        if !self.online.get(&platform).copied().unwrap_or(false) {
            let msg = "Kênh này chưa kết nối. Hãy đăng nhập và chờ kết nối trước khi gửi.";
            self.set_banner(msg);
            return Err(msg.to_owned());
        }
        self.request += 1;
        let request_id = format!("send-{}-{}", std::process::id(), self.request);
        match self.model.queue_reply(index, &request_id, value, reply_to) {
            Ok(command) => {
                let platform = command["platform"].as_str().unwrap_or("");
                if self.write(platform, &command).is_err() {
                    self.model.ack(&request_id, None);
                    let msg = "Chưa kết nối; giữ bản nháp. Bấm nút nền tảng để đăng nhập.";
                    self.update_status(platform, msg);
                    self.set_banner(msg);
                    self.dirty = true;
                    self.render_chat(false);
                    return Err(msg.to_owned());
                } else if !self.webview_active() {
                    text(self.compose, "");
                }
                self.dirty = true;
                self.render_chat(false);
                Ok(())
            }
            Err(error) => {
                self.set_banner(error);
                Err(error.to_owned())
            }
        }
    }

    unsafe fn send(&mut self) {
        let Some(index) = self.selected else {
            self.set_banner("Chọn một hội thoại bên trái trước khi gửi tin nhắn.");
            return;
        };
        let value = input(self.compose);
        let _ = self.send_text(index, &value, "");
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
                        if app.auth.platform == "messenger" && !app.auth.history
                            && let Some(login) = &app.messenger_login_host
                        {
                            login.focus();
                            login.trigger_cookie_check();
                            app.update_status("messenger", "Đang kiểm tra phiên đăng nhập Messenger…");
                            return 0;
                        }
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
    if msg == WM_DPICHANGED { return apply_dpi_rect(hwnd, lp); }
    if matches!(msg, WM_SHOWWINDOW | WM_SIZE) {
        let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const App;
        if !app.is_null() && !(*app).awaiting_main_page() {
            let visible = if msg == WM_SHOWWINDOW {
                wp != 0 && IsIconic(hwnd) == 0
            } else {
                wp != SIZE_MINIMIZED as usize && IsWindowVisible(hwnd) != 0
            };
            set_webview_visibility((*app).webview_host, visible);
        }
    }
    if msg == WM_CLOSE {
        let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const App;
        if !app.is_null() && (*app).tray_added {
            ShowWindow(hwnd, SW_HIDE);
        } else {
            PostMessageW(hwnd, WM_EXIT_CHAT_HUB, 0, 0);
        }
        return 0;
    }
    if msg == WM_SHOW_CHAT_HUB {
        let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const App;
        if !app.is_null() && !(*app).awaiting_main_page() && !(*app).exit_after_hangup {
            ShowWindow(hwnd, if IsIconic(hwnd) != 0 { SW_RESTORE } else { SW_SHOW });
            SetForegroundWindow(hwnd);
        }
        return 0;
    }
    if msg == WM_ENDSESSION && wp != 0 {
        DestroyWindow(hwnd);
        return 0;
    }
    if msg == WM_EXIT_CHAT_HUB {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
        if let Some(app) = ptr.as_mut()
            && (app.messenger_call_host.is_some() || !app.closing_calls.is_empty())
        {
            app.exit_after_hangup = true;
            app.leave_messenger_call();
            app.call_window = None;
            ShowWindow(hwnd, SW_HIDE);
            return 0;
        }
        DestroyWindow(hwnd);
        return 0;
    }
    if msg == WM_TRAYICON {
        let tray_event = (lp as usize) & 0xffff;
        if tray_event == WM_LBUTTONUP as usize
            || tray_event == WM_LBUTTONDBLCLK as usize
            || tray_event == NIN_BALLOONUSERCLICK
        {
            PostMessageW(hwnd, WM_SHOW_CHAT_HUB, 0, 0);
        } else if tray_event == WM_RBUTTONUP as usize {
            let menu = CreatePopupMenu();
            if menu.is_null() { return 0; }
            AppendMenuW(menu, MF_STRING, 1, wide("Mở ChatHub").as_ptr());
            AppendMenuW(menu, MF_STRING, 2, wide("Thoát ChatHub").as_ptr());
            let mut point: POINT = mem::zeroed();
            GetCursorPos(&mut point);
            SetForegroundWindow(hwnd);
            let item = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, point.x, point.y, 0, hwnd, null());
            DestroyMenu(menu);
            match item {
                1 => { PostMessageW(hwnd, WM_SHOW_CHAT_HUB, 0, 0); }
                2 => { PostMessageW(hwnd, WM_EXIT_CHAT_HUB, 0, 0); }
                _ => {}
            }
            PostMessageW(hwnd, WM_NULL, 0, 0);
        }
        return 0;
    }
    if msg == WM_DESTROY {
        KillTimer(hwnd, TIMER);
        let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
        if !app_ptr.is_null() {
            (*app_ptr).cleanup_ui_handles();
        }
        PostQuitMessage(0);
        return 0;
    }
    if msg == WM_PAINT { paint_main_window(hwnd); return 0 }
    if msg == WM_ERASEBKGND { return 1 }
    if msg == WM_GETMINMAXINFO {
        let limits = &mut *(lp as *mut MINMAXINFO);
        limits.ptMinTrackSize = window_size(hwnd, 920, 640); return 0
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
            WM_SIZE => {
                if wp != SIZE_MINIMIZED as usize { app.layout(); }
                return 0
            }
            WM_COMMAND => {
                match command {
                    CONNECT_ZALO => { app.start("zalo", false); if app.dirty { app.dirty = false; app.render(); } }
                    CONNECT_META => { app.start("messenger", false); if app.dirty { app.dirty = false; app.render(); } }
                    SEND => { app.send(); if app.dirty { app.dirty = false; app.render(); } }
                    FILTER_ALL => { app.save_draft(); app.filter_mode = 0; app.render(); }
                    FILTER_META => { app.save_draft(); app.filter_mode = 1; app.render(); }
                    FILTER_ZALO => { app.save_draft(); app.filter_mode = 2; app.render(); }
                    SEARCH_EDIT if notify == EN_CHANGE => { app.save_draft(); app.render(); }
                    THREADS if notify == LBN_SELCHANGE => {
                        app.save_draft();
                        let lb_index = SendMessageW(app.list, LB_GETCURSEL, 0, 0);
                        app.selected = if lb_index < 0 { None } else { app.visible_threads.get(lb_index as usize).copied() };
                        if let Some(index) = app.selected {
                            app.model.mark_thread_read(index);
                            let _ = app.handle_ui_action(&json!({"action": "fetch_history", "index": index}));
                        }
                        app.render_chat(true);
                        if app.dirty { app.dirty = false; app.sync_web_snapshot(); }
                    }
                    _ => {}
                }
                return 0
            }
            WM_TIMER if wp == TIMER => {
                app.recover_main_window();
                app.save_draft();
                app.dirty |= app.update.poll();
                let now = Instant::now();
                app.closing_calls.retain(|(host, deadline)| now < *deadline && !host.hangup_complete());
                if app.exit_after_hangup {
                    if app.closing_calls.is_empty() { PostMessageW(hwnd, WM_EXIT_CHAT_HUB, 0, 0); }
                    return 0;
                }
                if app.call_window.as_ref().is_some_and(|w| !w.ready && w.created.elapsed() > Duration::from_secs(8)) {
                    app.call_window = None;
                    app.set_banner("Đã chuyển cuộc gọi về cửa sổ chính.");
                }
                if app.messenger_call_host.is_some() {
                    let live = app.mcall_video.live_streams(now);
                    if live != app.live_streams {
                        app.live_streams = live;
                        app.dirty = true;
                    }
                }
                if app.calls.expire(now) {
                    app.dirty = true;
                }
                if app.model.expire_activity(now) {
                    app.dirty = true;
                }
                if let Some(login) = app.messenger_login_host.as_mut() {
                    login.poll_if_due();
                }
                while let Ok(wv_ev) = app.wv2_rx.try_recv() {
                    app.handle_messenger_wv2_event(wv_ev);
                }
                // 1. Drain high-priority worker events first so login/session/sync/calls are never delayed.
                while let Ok(priority_ev) = app.priority_rx.try_recv() {
                    app.event(priority_ev);
                }
                // 2. Drain synchronous WebView2 UI actions & uploads immediately and flush snapshot before replying.
                while let Ok(req) = app.action_rx.try_recv() {
                    let res = match req.kind {
                        UiRequestKind::Action(payload) => app.handle_ui_action(&payload),
                        UiRequestKind::Upload(upload) => app.handle_upload_attachment(upload),
                    };
                    if app.dirty {
                        app.dirty = false;
                        app.render();
                    }
                    let reply = match res {
                        Ok(outcome) => ActionReply {
                            ok: true,
                            rev: app.state_rev,
                            error: String::new(),
                            client_id: outcome.client_id,
                        },
                        Err(message) => ActionReply {
                            ok: false,
                            rev: app.state_rev,
                            error: message,
                            client_id: None,
                        },
                    };
                    let _ = req.reply.try_send(reply);
                }
                // 3. Drain regular worker events within a bounded frame budget.
                let start = Instant::now();
                for _ in 0..1200 {
                    match app.rx.try_recv() {
                        Ok(event) => app.event(event),
                        Err(_) => break,
                    }
                    if start.elapsed() >= Duration::from_millis(15) {
                        break;
                    }
                }
                // 4. Flush any remaining dirty state ONCE per timer tick.
                app.listen_for_messenger_calls();
                app.update_messenger_viewing();
                if app.dirty {
                    app.dirty = false;
                    app.render();
                }
                return 0
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

pub fn run() {
    // Configure this process before starting the UI server and worker threads.
    let key = "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS";
    let mut args = std::env::var_os(key).unwrap_or_default();
    args.push(" --autoplay-policy=no-user-gesture-required");
    unsafe {
        std::env::set_var(key, args);
        run_native();
    }
}

unsafe fn run_native() {
    configure_dpi();
    let instance_mutex = CreateMutexW(null(), 1, wide("Local\\ChatHubSingleInstance").as_ptr());
    if !instance_mutex.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
        let existing = FindWindowW(wide("ChatHubNative").as_ptr(), null());
        if !existing.is_null() {
            PostMessageW(existing, WM_SHOW_CHAT_HUB, 0, 0);
        }
        CloseHandle(instance_mutex);
        return;
    }

    let instance = GetModuleHandleW(null());

    let main_class = wide("ChatHubNative");
    let auth_class = wide("ChatHubAuth");
    let chat_class = wide("ChatHubChatView");

    let mut wc: WNDCLASSW = mem::zeroed();
    wc.hInstance = instance;
    wc.hIcon = app_icon();
    wc.lpszClassName = main_class.as_ptr();
    wc.lpfnWndProc = Some(window_proc);
    wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
    wc.hbrBackground = (COLOR_WINDOW + 1) as HBRUSH;
    if RegisterClassW(&wc) == 0 {
        if !instance_mutex.is_null() { CloseHandle(instance_mutex); }
        return;
    }

    wc.lpszClassName = auth_class.as_ptr();
    wc.lpfnWndProc = Some(auth_proc);
    if RegisterClassW(&wc) == 0 {
        if !instance_mutex.is_null() { CloseHandle(instance_mutex); }
        return;
    }

    wc.style = CS_DBLCLKS;
    wc.lpszClassName = chat_class.as_ptr();
    wc.lpfnWndProc = Some(chat_proc);
    if RegisterClassW(&wc) == 0 {
        if !instance_mutex.is_null() { CloseHandle(instance_mutex); }
        return;
    }

    let hwnd = CreateWindowExW(WS_EX_CONTROLPARENT, main_class.as_ptr(), wide("ChatHub").as_ptr(), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        CW_USEDEFAULT, CW_USEDEFAULT, scale(1180), scale(800), null_mut(), null_mut(), instance, null());
    if hwnd.is_null() {
        if !instance_mutex.is_null() { CloseHandle(instance_mutex); }
        return;
    }
    DwmSetWindowAttribute(hwnd, 35, (&WHITE as *const u32).cast(), 4);
    DwmSetWindowAttribute(hwnd, 36, (&INK as *const u32).cast(), 4);

    let mut gdiplus = 0;
    GdiplusStartup(&mut gdiplus, &GdiStartup { version: 1, callback: null(), suppress_thread: 0, suppress_codecs: 0 }, null_mut());

    let data = match private_data_dir() {
        Ok(data) => data,
        Err(_) => {
            message(hwnd, "Không tạo được thư mục dữ liệu riêng an toàn. Ứng dụng sẽ dừng.");
            DestroyWindow(hwnd);
            if gdiplus != 0 { GdiplusShutdown(gdiplus); }
            if !instance_mutex.is_null() { CloseHandle(instance_mutex); }
            return;
        }
    };
    sweep_stale_temp_dirs(&data);

    let job = CreateJobObjectW(null(), null());
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = mem::zeroed();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if job.is_null() || SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), mem::size_of_val(&limits) as u32) == 0 {
        message(hwnd, "Không tạo được nhóm tiến trình an toàn.");
        if !job.is_null() { CloseHandle(job); }
        DestroyWindow(hwnd);
        if gdiplus != 0 { GdiplusShutdown(gdiplus); }
        if !instance_mutex.is_null() { CloseHandle(instance_mutex); }
        return;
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
        account_id: String::new(),
        thread_id: String::new(),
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
    let (priority_tx, priority_rx) = mpsc::channel();
    let (action_tx, action_rx) = mpsc::channel();
    let (wv2_tx, wv2_rx) = mpsc::channel();
    let mcall_video = McallVideoHub::new();
    let root = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)).unwrap_or_default();
    let shared_state: SharedState = Arc::new(Mutex::new(SnapshotCache {
        call_json: Arc::new("{}".into()),
        rev: 0,
        json: Arc::new("{}".to_owned()),
    }));

    let token = secure::random_token_hex(24).unwrap_or_else(|_| {
        format!(
            "ch-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        )
    });
    let demo_flag = if std::env::args().any(|a| a == "--demo") { "&demo=1" } else { "" };
    let fallback_controls = vec![meta_button, zalo_button, search, filter_all_btn, filter_meta_btn, filter_zalo_btn, list, chat, compose, send_button];
    let mut ui_port: u16 = 0;
    let webview_host = if !std::env::args().any(|a| a == "--native-only") {
        if let Some(port) = start_ui_server(
            root.clone(),
            data.clone(),
            token.clone(),
            Arc::clone(&shared_state),
            action_tx,
            Arc::clone(&mcall_video),
            hwnd as isize,
        ) {
            ui_port = port;
            let prefs = load_appearance_query(&data);
            let url = format!("http://127.0.0.1:{port}/?token={token}&home=1{demo_flag}{prefs}");
            let wv_data = data.join("webview2-ui");
            let _ = std::fs::create_dir_all(&wv_data);
            let gpu_saver = !prefs.split('&').any(|item| item == "eco=0");
            init_webview2(hwnd, &wv_data, &url, fallback_controls, gpu_saver)
        } else {
            null_mut()
        }
    } else {
        null_mut()
    };

    let hide_read_receipts = !matches!(secure::load(&data.join("hide-read-receipts.pref")).as_deref(), Ok(b"0"));
    let mut app = Box::new(App {
        hwnd, list, chat, compose, search, zalo_button, meta_button, send_button,
        filter_all_btn, filter_meta_btn, filter_zalo_btn, filter_mode: 0, visible_threads: Vec::new(),
        webview_host, ui_port, ui_token: token, mcall_video, wv2_tx, wv2_rx,
        messenger_login_host: None, messenger_call_host: None, messenger_listener: None, listen_requested: None,
        closing_calls: Vec::new(), live_streams: (false, false), call_window: None, messenger_share: MessengerShare::default(),
        exit_after_hangup: false,
        shared_state,
        state_rev: 0, meta_sync_rev: 0, meta_channels: None, zalo_sync_rev: 0,
        zalo_sync: ZaloSyncState::default(),
        update: Default::default(),
        calls: CallManager::new(),
        active_accounts: HashMap::new(),
        home_profiles: Vec::new(),
        last_chat: secure::load(&data.join(LAST_CHAT_PREF)).ok()
            .and_then(|value| String::from_utf8(value).ok())
            .filter(|key| key.starts_with("zalo:") || key.starts_with("messenger:")),
        banner: String::new(), banner_seq: 0,
        model: Model::default(), media_page: None, selected: None, workers: HashMap::new(), reaping: vec![], statuses: HashMap::new(), online: HashMap::new(),
        tx, rx, priority_tx, priority_rx, action_rx, root, data, job, instance_mutex, font,
        extra_fonts: vec![hero_font, title_font, section_font, bold_font, small_font, small_bold_font, tiny_font],
        auth: Auth { hwnd: auth_hwnd, open: false, pending: None, seq: 0, platform: String::new(), browser: false, history: false, account_id: String::new(), is_qr: false, is_error: false, instructions: String::new(), submit_label: String::new(), fields_json: vec![], edits: vec![], children: vec![], bitmap: null_mut() },
        generation: 0, request: 0, gdiplus,
        notifications_enabled: true, hide_read_receipts, messenger_viewing: None,
        tray_added: false, last_msg_notify: None, last_unread_title: 0,
        dirty: false,
    });
    let app_ptr: *mut App = &mut *app;
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
    SetWindowLongPtrW(auth_hwnd, GWLP_USERDATA, app_ptr as isize);

    for child in [zalo_button, meta_button, search, filter_all_btn, filter_meta_btn, filter_zalo_btn, list, chat, compose, send_button] {
        SendMessageW(child, WM_SETFONT, font as usize, 1);
    }
    SendMessageW(search, WM_SETFONT, small_font as usize, 1);

    app.add_tray_icon();
    app.layout();
    app.render();
    if webview_host.is_null() {
        ShowWindow(hwnd, SW_SHOW);
    }
    SetTimer(hwnd, TIMER, 80, None);
    if !std::env::args().any(|a| a == "--no-resume") {
        for platform in ["messenger", "zalo"] {
            if app.data.join(format!("{platform}.session")).exists() {
                app.start(platform, true);
            }
        }
        if app.dirty {
            app.dirty = false;
            app.render();
        }
    }
    let mut msg: MSG = mem::zeroed();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        let auth_visible = IsWindowVisible(auth_hwnd) != 0;
        let use_dialog = auth_visible || !app.webview_active();
        let handled = if use_dialog {
            let target = if auth_visible { auth_hwnd } else { hwnd };
            IsDialogMessageW(target, &msg) != 0
        } else {
            false
        };
        if !handled {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    SetWindowLongPtrW(auth_hwnd, GWLP_USERDATA, 0);
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    app.sync_call_messages();
    if let Some(account) = app.active_accounts.get("messenger")
        && app.data.join("messenger.session").is_file()
    {
        let _ = save_inbox(&app.data.join(INBOX_FILE), &app.model, account);
    }
    drop(app);
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    #[ignore]
    fn worker_fixture() {
        let role = std::env::var("CHATHUB_FIXTURE_ROLE").unwrap_or_default();
        let marker = PathBuf::from(std::env::var_os("CHATHUB_FIXTURE_MARKER").unwrap());
        if role == "graceful" {
            for line in std::io::stdin().lock().lines() {
                if line.unwrap_or_default().contains("shutdown") {
                    std::fs::write(marker, b"closed").unwrap();
                    return;
                }
            }
        } else {
            let mut leaf_child = None;
            if role == "stuck" {
                let mut gate = String::new();
                std::io::stdin().read_line(&mut gate).unwrap();
                let leaf = Command::new(std::env::current_exe().unwrap())
                    .args(["--ignored", "--exact", "ui::lifecycle_tests::worker_fixture", "--nocapture"])
                    .env("CHATHUB_FIXTURE_ROLE", "leaf")
                    .env("CHATHUB_FIXTURE_MARKER", marker.with_extension("leaf"))
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                std::fs::write(marker.with_extension("pid"), leaf.id().to_string()).unwrap();
                leaf_child = Some(leaf);
            }
            std::fs::write(marker, b"ready").unwrap();
            thread::sleep(Duration::from_secs(30));
            if let Some(mut leaf) = leaf_child {
                let _ = leaf.kill();
                let _ = leaf.wait();
            }
        }
    }

    #[test]
    fn stopping_worker_requests_shutdown_then_cleans_owned_profile() {
        unsafe { check_stop(false); }
    }

    #[test]
    fn stuck_worker_is_terminated_and_owned_profile_is_cleaned() {
        unsafe { check_stop(true); }
    }

    unsafe fn check_stop(stuck: bool) {
        let root = std::env::temp_dir().join(format!(
            "chathub-lifecycle-{}-{}",
            std::process::id(),
            if stuck { "stuck" } else { "graceful" }
        ));
        std::fs::create_dir_all(&root).unwrap();
        let profile = root.join("messenger-login-test");
        std::fs::create_dir(&profile).unwrap();
        let marker = root.join("marker");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "ui::lifecycle_tests::worker_fixture", "--nocapture"])
            .env("CHATHUB_FIXTURE_ROLE", if stuck { "stuck" } else { "graceful" })
            .env("CHATHUB_FIXTURE_MARKER", &marker)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let job = worker_job(child.as_raw_handle()).unwrap();
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, child.id());
        let mut stdin = child.stdin.take().unwrap();
        if stuck {
            writeln!(stdin, "start").unwrap();
        }
        let (commands, rx) = mpsc::sync_channel::<Value>(16);
        thread::spawn(move || {
            for value in rx {
                let _ = writeln!(stdin, "{value}");
            }
        });
        if stuck {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !marker.exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            assert!(marker.exists());
        }
        let descendant = if stuck {
            let id = std::fs::read_to_string(marker.with_extension("pid"))
                .unwrap()
                .parse()
                .unwrap();
            OpenProcess(PROCESS_SYNCHRONIZE, 0, id)
        } else {
            null_mut()
        };
        let worker = Worker {
            child,
            commands: Some(commands),
            generation: 0,
            job: job as usize,
            profile: Some(profile.clone()),
        };
        drop(worker);
        assert_eq!(WaitForSingleObject(process, 1000), WAIT_OBJECT_0, "worker survived shutdown");
        CloseHandle(process);
        if stuck {
            assert!(!descendant.is_null());
            assert_eq!(
                WaitForSingleObject(descendant, 1000),
                WAIT_OBJECT_0,
                "browser descendant survived worker shutdown"
            );
            CloseHandle(descendant);
        }
        assert!(!profile.exists(), "owned temporary browser profile remains");
        if !stuck {
            assert_eq!(
                std::fs::read(&marker).unwrap(),
                b"closed",
                "graceful shutdown was skipped"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    fn http_roundtrip(port: u16, raw_request: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        stream.write_all(raw_request.as_bytes()).unwrap();
        let mut out = String::new();
        let _ = stream.read_to_string(&mut out);
        out
    }

    #[test]
    fn http_bridge_supports_304_sync_actions_auth_and_concurrent_connections() {
        let dir = std::env::temp_dir().join(format!("chathub-http-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let shared: SharedState = Arc::new(Mutex::new(SnapshotCache {
            call_json: Arc::new("{}".into()),
            rev: 7,
            json: Arc::new(json!({"rev": 7, "selected_key": null, "threads": []}).to_string()),
        }));
        let (action_tx, action_rx) = mpsc::channel::<UiActionRequest>();
        let token = "tok_exact_secret_123".to_owned();
        let port = start_ui_server(
            dir.clone(),
            dir.clone(),
            token.clone(),
            Arc::clone(&shared),
            action_tx,
            McallVideoHub::new(),
            0,
        )
        .unwrap();

        // Spawn simulated UI action processor thread (handles select + binary upload)
        let shared_for_ui = Arc::clone(&shared);
        let dir_for_ui = dir.clone();
        let ui_thread = thread::spawn(move || {
            for _ in 0..2 {
                if let Ok(req) = action_rx.recv_timeout(Duration::from_secs(3)) {
                    match req.kind {
                        UiRequestKind::Action(payload) if payload["action"] == "select" => {
                            let mut g = shared_for_ui.lock().unwrap();
                            g.rev = 8;
                            g.json = Arc::new(
                                json!({"rev": 8, "selected_key": "zalo:a:1", "threads": []})
                                    .to_string(),
                            );
                            let _ = req.reply.send(ActionReply {
                                ok: true,
                                rev: 8,
                                error: String::new(),
                                client_id: None,
                            });
                        }
                        UiRequestKind::Upload(upload) => {
                            assert_eq!(upload.platform, "zalo");
                            assert_eq!(upload.account_id, "acc-1");
                            assert_eq!(upload.thread_id, "tid-9");
                            assert_eq!(upload.filename, "ảnh của tôi.png");
                            assert_eq!(upload.mime, "image/png");
                            assert_eq!(upload.caption, "Xin chào 👋");
                            assert!(is_owned_upload_path(&dir_for_ui, &upload.file_path));
                            assert_eq!(std::fs::read(&upload.file_path).unwrap(), b"\x89PNG\r\n\x1a\nBODY");
                            let _ = std::fs::remove_file(&upload.file_path);
                            let mut g = shared_for_ui.lock().unwrap();
                            g.rev = 9;
                            let _ = req.reply.send(ActionReply {
                                ok: true,
                                rev: 9,
                                error: String::new(),
                                client_id: Some("upload-test-1".into()),
                            });
                        }
                        _ => {
                            let _ = req.reply.send(ActionReply {
                                ok: false,
                                rev: 8,
                                error: "unexpected".into(),
                                client_id: None,
                            });
                        }
                    }
                }
            }
        });

        // 1. Open an idle speculative preconnect socket — must NOT stall subsequent requests!
        let _idle_socket = TcpStream::connect(("127.0.0.1", port)).unwrap();

        // 2. Substring token & wrong Host must be rejected with 403
        let bad_tok = http_roundtrip(
            port,
            &format!("GET /api/state?token={token}extra HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        );
        assert!(bad_tok.starts_with("HTTP/1.1 403"), "expected 403 for substring token: {bad_tok}");

        let bad_host = http_roundtrip(
            port,
            &format!("GET /api/state?token={token} HTTP/1.1\r\nHost: evil.example:80\r\n\r\n"),
        );
        assert!(bad_host.starts_with("HTTP/1.1 403"), "expected 403 for foreign Host: {bad_host}");

        // 3. GET /api/state returns 200 + nosniff + ETag
        let ok_state = http_roundtrip(
            port,
            &format!("GET /api/state?token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        );
        assert!(ok_state.starts_with("HTTP/1.1 200 OK"), "{ok_state}");
        assert!(ok_state.contains("X-Content-Type-Options: nosniff"));
        assert!(ok_state.contains("ETag: \"7\""));

        // 4. GET /api/state?rev=7 returns 304 Not Modified with empty body
        let not_mod = http_roundtrip(
            port,
            &format!("GET /api/state?token={token}&rev=7 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        );
        assert!(not_mod.starts_with("HTTP/1.1 304 Not Modified"), "{not_mod}");
        assert!(not_mod.ends_with("\r\n\r\n"));

        // 5. Invalid JSON and oversized (>512 KiB) POST /api/action return 400 JSON error
        let bad_json = http_roundtrip(
            port,
            &format!(
                "POST /api/action HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-ChatHub-Token: {token}\r\nContent-Length: 5\r\n\r\n{{bad!"
            ),
        );
        assert!(bad_json.starts_with("HTTP/1.1 400 Bad Request"), "{bad_json}");
        assert!(bad_json.contains("\"ok\":false"));

        let oversized = http_roundtrip(
            port,
            &format!(
                "POST /api/action HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-ChatHub-Token: {token}\r\nContent-Length: 600000\r\n\r\n"
            ),
        );
        assert!(oversized.starts_with("HTTP/1.1 400 Bad Request"), "{oversized}");

        // 6. Valid synchronous POST /api/action returns updated rev=8 immediately
        let body = r#"{"action":"select","index":0}"#;
        let act = http_roundtrip(
            port,
            &format!(
                "POST /api/action HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-ChatHub-Token: {token}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        assert!(act.starts_with("HTTP/1.1 200 OK"), "{act}");
        assert!(act.contains("\"ok\":true") && act.contains("\"rev\":8"), "{act}");

        // 7. Oversized (>16 MiB) and empty POST /api/upload return 400 JSON error
        let huge_upload = http_roundtrip(
            port,
            &format!(
                "POST /api/upload?token={token}&platform=zalo&thread_id=tid-9 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 17000000\r\n\r\n"
            ),
        );
        assert!(huge_upload.starts_with("HTTP/1.1 400 Bad Request"), "{huge_upload}");
        assert!(huge_upload.contains("16 MiB"), "{huge_upload}");

        let empty_upload = http_roundtrip(
            port,
            &format!(
                "POST /api/upload?token={token}&platform=zalo&thread_id=tid-9 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\n\r\n"
            ),
        );
        assert!(empty_upload.starts_with("HTTP/1.1 400 Bad Request"), "{empty_upload}");

        // 8. Valid binary POST /api/upload percent-decodes Vietnamese filename/caption, strips traversal, returns client_id
        let bin_payload: &[u8] = b"\x89PNG\r\n\x1a\nBODY";
        let upload_head = format!(
            "POST /api/upload?token={token}&platform=zalo&account_id=acc-1&thread_id=tid-9&filename=..%2F..%2F%E1%BA%A3nh%20c%E1%BB%A7a%20t%C3%B4i.png&mime=image%2Fpng&caption=Xin%20ch%C3%A0o%20%F0%9F%91%8B HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\n\r\n",
            bin_payload.len()
        );
        let mut up_stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        up_stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        up_stream.write_all(upload_head.as_bytes()).unwrap();
        up_stream.write_all(bin_payload).unwrap();
        let mut up_resp = String::new();
        let _ = up_stream.read_to_string(&mut up_resp);
        assert!(up_resp.starts_with("HTTP/1.1 200 OK"), "{up_resp}");
        assert!(
            up_resp.contains("\"ok\":true")
                && up_resp.contains("\"rev\":9")
                && up_resp.contains("\"client_id\":\"upload-test-1\""),
            "{up_resp}"
        );

        ui_thread.join().unwrap();
        assert_eq!(
            percent_decode_query("c%E1%BB%A7a+t+n%C3%B3+1%2B1%3D2"),
            "của t nó 1+1=2"
        );
        assert_eq!(percent_decode("a+b%20c"), "a+b c");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn webview2_version_sort_prefers_numeric_latest() {
        let mut versions = ["99.0.1150.55", "131.0.2903.9", "131.0.2903.112", "130.0.2849.80"];
        versions.sort_by_key(|v| parse_version_key(v));
        assert_eq!(versions.last().copied(), Some("131.0.2903.112"));
    }

    fn make_headless_app(data_dir: PathBuf) -> (App, SharedState) {
        let shared: SharedState = Arc::new(Mutex::new(SnapshotCache {
            call_json: Arc::new("{}".into()),
            rev: 0,
            json: Arc::new("{}".to_owned()),
        }));
        let (tx, rx) = mpsc::channel();
        let (priority_tx, priority_rx) = mpsc::channel();
        let (_action_tx, action_rx) = mpsc::channel();
        let (wv2_tx, wv2_rx) = mpsc::channel();
        let app = App {
            hwnd: null_mut(),
            list: null_mut(),
            chat: null_mut(),
            compose: null_mut(),
            search: null_mut(),
            zalo_button: null_mut(),
            meta_button: null_mut(),
            send_button: null_mut(),
            filter_all_btn: null_mut(),
            filter_meta_btn: null_mut(),
            filter_zalo_btn: null_mut(),
            filter_mode: 0,
            visible_threads: vec![],
            webview_host: null_mut(),
            ui_port: 0,
            ui_token: String::new(),
            mcall_video: McallVideoHub::new(),
            wv2_tx,
            wv2_rx,
            messenger_login_host: None,
            messenger_call_host: None, messenger_listener: None, listen_requested: None,
            closing_calls: Vec::new(), live_streams: (false, false),
            call_window: None,
            messenger_share: MessengerShare::default(),
            exit_after_hangup: false,
            shared_state: Arc::clone(&shared),
            state_rev: 0,
            meta_sync_rev: 0, meta_channels: None,
            zalo_sync_rev: 0,
            zalo_sync: ZaloSyncState::default(),
            update: Default::default(),
            calls: CallManager::new(),
            active_accounts: HashMap::new(),
            home_profiles: Vec::new(),
            last_chat: None,
            banner: String::new(),
            banner_seq: 0,
            model: Model::default(),
            media_page: None,
            selected: None,
            workers: HashMap::new(),
            reaping: vec![],
            statuses: HashMap::new(),
            online: HashMap::new(),
            tx,
            rx,
            priority_tx,
            priority_rx,
            action_rx,
            root: data_dir.clone(),
            data: data_dir,
            job: null_mut(),
            instance_mutex: null_mut(),
            font: null_mut(),
            extra_fonts: vec![],
            auth: Auth {
                hwnd: null_mut(),
                open: false,
                pending: None,
                seq: 0,
                platform: String::new(),
                browser: false,
                history: false,
                account_id: String::new(),
                is_qr: false,
                is_error: false,
                instructions: String::new(),
                submit_label: String::new(),
                fields_json: vec![],
                edits: vec![],
                children: vec![],
                bitmap: null_mut(),
            },
            generation: 0,
            request: 0,
            gdiplus: 0,
            notifications_enabled: true,
            hide_read_receipts: true,
            messenger_viewing: None,
            tray_added: false,
            last_msg_notify: None,
            last_unread_title: 0,
            dirty: false,
        };
        (app, shared)
    }

    #[test]
    fn delayed_actions_never_target_the_account_at_a_reused_index() {
        let (mut app, _) = make_headless_app(std::env::temp_dir());
        for account in ["old", "new"] {
            app.model.apply(&json!({"event":"thread","platform":"zalo","account_id":account,"thread_id":"42"})).unwrap();
        }
        unsafe {
            app.handle_ui_action(&json!({"action":"draft","index":0,"key":"zalo:new:42","text":"draft"})).unwrap();
            assert!(app.model.threads[0].draft.is_empty());
            assert_eq!(app.model.threads[1].draft, "draft");
            for action in ["draft","select","fetch_history","send"] {
                assert!(app.handle_ui_action(&json!({"action":action,"index":0,"key":"zalo:missing:42","text":"stale"})).is_err());
            }
            assert!(app.selected.is_none());
            assert!(app.model.threads[0].draft.is_empty());
        }
    }

    #[test]
    fn inbox_restart_scopes_previews_and_merges_live_updates() {
        let path = std::env::temp_dir().join(format!("chathub-inbox-{}", std::process::id()));
        let mut model = Model::default();
        let mut msg = json!({"event":"message","platform":"messenger","account_id":"51",
            "thread_id":"2","id":"m","text":"sample private content","timestamp":1700000000000_i64,
            "attachments":[{"kind":"image","url":"http://127.0.0.1:9999/old","preview_url":"data:image/jpeg;base64,YWJj"},
                {"kind":"link","url":"https://example.org/"}]});
        model.apply(&msg).unwrap();
        save_inbox(&path, &model, "51").unwrap();
        let encrypted = std::fs::read(&path).unwrap();
        assert!(!String::from_utf8_lossy(&encrypted).contains("sample private content"));
        let mut next = Model::default();
        restore_inbox(&path, &mut next, "52");
        assert!(next.threads.is_empty());
        restore_inbox(&path, &mut next, "51");
        assert!(next.live_notifications.is_empty());
        let m = &next.threads[0].messages[0];
        assert!(m.historical);
        assert_eq!(m.attachments[0].url, "data:image/jpeg;base64,YWJj");
        assert_eq!(m.attachments[1].url, "https://example.org/");
        msg["attachments"][0]["url"] = json!("http://127.0.0.1:1234/new");
        next.apply(&msg).unwrap();
        assert_eq!(next.threads[0].messages.len(), 1);
        assert_eq!(next.threads[0].messages[0].attachments[0].url, "http://127.0.0.1:1234/new");
        let mut undo = msg.clone();
        undo["recalled"] = json!(true);
        undo["text"] = json!("");
        next.apply(&undo).unwrap();
        next.apply(&json!({"event":"message","platform":"messenger","account_id":"51",
            "thread_id":"2","id":"local-call:c","timestamp":1700000002000_i64,
            "text":"Cuộc gọi video nhỡ","call":{"mode":"video","state":"missed"}})).unwrap();
        save_inbox(&path, &next, "51").unwrap();
        let mut restored = Model::default();
        restore_inbox(&path, &mut restored, "51");
        assert_eq!(restored.threads[0].messages[0].recalled_text.as_deref(), Some("sample private content"));
        assert_eq!(restored.threads[0].messages[1].call.as_ref().unwrap().state, "missed");
        for i in 0..80 {
            msg["id"] = json!(i.to_string());
            msg["text"] = json!("a".repeat(35000));
            next.apply(&msg).unwrap();
        }
        save_inbox(&path, &next, "51").unwrap();
        assert!(path.metadata().unwrap().len() <= INBOX_LIMIT as u64);
        let mut restored = Model::default();
        restore_inbox(&path, &mut restored, "51");
        assert!((1..80).contains(&restored.threads[0].messages.len()));
        std::fs::remove_file(path).unwrap();
    }

    unsafe fn check_logout(platform: &str, active_platform: &str) {
        let dir = std::env::temp_dir().join(format!(
            "chathub-logout-{platform}-{active_platform}-{}", std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (mut app, shared) = make_headless_app(dir.clone());
        let mut commands = HashMap::new();
        for (generation, p) in [(1, "messenger"), (2, "zalo")] {
            std::fs::write(dir.join(format!("{p}.session")), p.as_bytes()).unwrap();
            let (worker, rx) = spawn_mock_worker(generation);
            app.workers.insert(p.into(), worker);
            commands.insert(p, rx);
            app.event(json!({"event": "connected", "platform": p,
                "account_id": p, "_generation": generation}));
            app.model.apply(&json!({"event": "message", "platform": p,
                "account_id": p, "thread_id": "123456789", "id": "pending",
                "text": "retained message", "sender": "Friend", "timestamp": 1000})).unwrap();
            app.model.contacts.insert((p.into(), p.into(), "friend".into()), Default::default());
            let thread = app.model.threads.last_mut().unwrap();
            thread.draft = format!("{p} draft");
            thread.online = true;
            thread.typing.push(("Friend".into(), Instant::now() + Duration::from_secs(8)));
            thread.history.loading = true;
            thread.history.request_id = format!("{p}-history");
        }
        app.generation = 2;
        std::fs::write(dir.join("zalo-qr.png"), b"qr").unwrap();
        std::fs::write(dir.join(INBOX_FILE), b"preview").unwrap();
        app.zalo_sync.stage = "downloading".into();
        app.zalo_sync.imported_messages = 42;
        app.zalo_sync.can_retry = true;
        // Exercise active and incoming calls in both directions, plus index remapping.
        app.selected = app.model.find_thread_index(active_platform, active_platform, "123456789");
        app.handle_ui_action(&json!({"action": "call", "platform": active_platform,
            "account_id": active_platform, "thread_id": "123456789", "mode": "audio"})).unwrap();
        commands[active_platform].try_recv().unwrap();
        let incoming_platform = if active_platform == "zalo" { "messenger" } else { "zalo" };
        app.event(json!({"event": "call_incoming", "platform": incoming_platform,
            "account_id": incoming_platform, "thread_id": "123456789", "call_id": "incoming",
            "mode": "audio", "_generation": if incoming_platform == "messenger" { 1 } else { 2 }}));
        app.auth.open = true;
        app.auth.platform = active_platform.into();
        app.sync_web_snapshot();
        let before: Value = serde_json::from_str(&shared.lock().unwrap().json).unwrap();
        assert_eq!(before["meta_has_session"], true);
        assert_eq!(before["zalo_has_session"], true);
        assert_eq!(before["meta_state"], 2);
        assert_eq!(before["zalo_state"], 2);

        let result = app.handle_ui_action(&json!({"action": "logout", "platform": platform}));
        let invalid = platform == "invalid";
        let reply = ActionReply {
            ok: result.is_ok(), rev: app.state_rev,
            error: result.err().unwrap_or_default(), client_id: None,
        }.to_json();
        assert_eq!(reply["ok"], !invalid);
        if invalid { assert!(!reply["error"].as_str().unwrap().is_empty()); }
        let targeted = |p: &str| platform == "all" || platform == p;
        for (generation, p) in [(1, "messenger"), (2, "zalo")] {
            if targeted(p) {
                let shutdown = commands[p].recv_timeout(Duration::from_secs(2)).unwrap();
                assert_eq!(shutdown["cmd"], "shutdown");
                assert!(!app.workers.contains_key(p));
                assert!(!app.active_accounts.contains_key(p));
                assert!(!app.online[p]);
                assert!(!dir.join(format!("{p}.session")).exists());
                if p == "messenger" { assert!(!dir.join(INBOX_FILE).exists()); }
                assert!(app.model.threads.iter().all(|t| t.platform != p));
                assert!(app.model.contacts.keys().all(|(platform, _, _)| platform != p));
                // A deleted session must never be restored by queued stdout or exit events.
                for event in [
                    json!({"event": "session", "session": {"late": true}}),
                    json!({"event": "connected"}),
                    json!({"event": "worker_exit"}),
                    json!({"event": "message", "thread_id": "late", "id": "late"}),
                ] {
                    let mut event = event;
                    event["platform"] = json!(p);
                    event["account_id"] = json!(p);
                    event["_generation"] = json!(generation);
                    app.event(event);
                }
                // Missing generations must also be rejected once worker is removed.
                app.event(json!({"event": "session", "platform": p, "session": {"late": true}}));
                assert!(!dir.join(format!("{p}.session")).exists());
                assert!(!app.online[p]);
                assert!(app.model.find_thread_index(p, p, "late").is_none());
            } else {
                assert_eq!(std::fs::read(dir.join(format!("{p}.session"))).unwrap(), p.as_bytes());
                assert_eq!(app.workers[p].generation, generation);
                assert_eq!(app.active_accounts[p], p);
                assert!(app.online[p]);
                assert!(commands[p].try_recv().is_err());
                let i = app.model.find_thread_index(p, p, "123456789").unwrap();
                let thread = &app.model.threads[i];
                assert_eq!(thread.messages[0].text, "retained message");
                assert_eq!(thread.draft, format!("{p} draft"));
                assert!(thread.online);
                assert_eq!(thread.typing.len(), 1);
                assert!(thread.history.loading);
                assert_eq!(thread.history.request_id, format!("{p}-history"));
                assert!(app.model.contacts.contains_key(&(p.into(), p.into(), "friend".into())));
            }
        }
        assert_eq!(app.auth.open, !targeted(active_platform));
        assert_eq!(app.calls.active_call.is_some(), !targeted(active_platform));
        assert_eq!(app.calls.incoming_call.is_some(), !targeted(incoming_platform));
        if let Some(call) = &app.calls.active_call { assert_eq!(call.platform, active_platform); }
        if let Some(call) = &app.calls.incoming_call { assert_eq!(call.platform, incoming_platform); }
        assert_eq!(app.selected.is_some(), !targeted(active_platform));
        if let Some(i) = app.selected { assert_eq!(app.model.threads[i].platform, active_platform); }
        assert_eq!(dir.join("zalo-qr.png").exists(), !targeted("zalo"));
        assert_eq!(app.zalo_sync.stage, if targeted("zalo") { "idle" } else { "downloading" });
        assert_eq!(app.zalo_sync.imported_messages, if targeted("zalo") { 0 } else { 42 });
        assert_eq!(app.zalo_sync.can_retry, !targeted("zalo"));
        app.sync_web_snapshot();
        let after: Value = serde_json::from_str(&shared.lock().unwrap().json).unwrap();
        for (p, prefix) in [("messenger", "meta"), ("zalo", "zalo")] {
            assert_eq!(after[format!("{prefix}_state")], if targeted(p) { 0 } else { 2 });
            assert_eq!(after[format!("{prefix}_has_session")], !targeted(p));
        }
        if !invalid {
            assert!(app.dirty);
            assert_eq!(app.banner, match platform {
                "messenger" => "Đã đăng xuất tài khoản Messenger.",
                "zalo" => "Đã đăng xuất tài khoản Zalo.",
                _ => "Đã đăng xuất tất cả tài khoản.",
            });
            // Repeated logout also succeeds when session and QR files are absent.
            app.handle_ui_action(&json!({"action": "logout", "platform": platform})).unwrap();
        }
        for cleanup in app.reaping.drain(..) { cleanup.join().unwrap(); }
        drop(app);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn logout_messenger_preserves_zalo() {
        unsafe { for active in ["messenger", "zalo"] { check_logout("messenger", active); } }
    }

    #[test]
    fn logout_zalo_preserves_messenger() {
        unsafe { for active in ["messenger", "zalo"] { check_logout("zalo", active); } }
    }

    #[test]
    fn logout_all_clears_both_platforms() {
        unsafe { check_logout("all", "messenger"); }
    }

    #[test]
    fn logout_invalid_platform_preserves_sessions_and_state() {
        unsafe { check_logout("invalid", "zalo"); }
    }

    #[test]
    fn logout_offline_saved_session_and_deletion_error_are_reported() {
        unsafe {
            let dir = std::env::temp_dir().join(format!("chathub-logout-offline-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let (mut app, shared) = make_headless_app(dir.clone());
            std::fs::write(dir.join("messenger.session"), b"saved").unwrap();
            // A directory at the session path gives a deterministic deletion failure.
            std::fs::create_dir_all(dir.join("zalo.session")).unwrap();
            app.sync_web_snapshot();
            let snap: Value = serde_json::from_str(&shared.lock().unwrap().json).unwrap();
            assert_eq!(snap["meta_state"], 0);
            assert_eq!(snap["meta_has_session"], true);
            for platform in [json!(null), json!(42), json!(""), json!("Messenger")] {
                assert!(app.handle_ui_action(&json!({"action": "logout", "platform": platform})).is_err());
                assert!(dir.join("messenger.session").exists());
            }
            app.handle_ui_action(&json!({"action": "logout", "platform": "messenger"})).unwrap();
            assert!(!dir.join("messenger.session").exists());
            assert!(dir.join("zalo.session").exists());
            let error = app.handle_ui_action(&json!({"action": "logout", "platform": "zalo"})).unwrap_err();
            assert!(error.contains("zalo.session"));
            assert_eq!(app.banner, error);
            assert!(app.dirty);
            drop(app);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    fn spawn_mock_worker(generation: u64) -> (Worker, Receiver<Value>) {
        // Spawn a lightweight fast-exiting placeholder process so Worker::drop completes immediately.
        let child = Command::new("cmd.exe")
            .args(["/C", "exit", "0"])
            .creation_flags(CREATE_NO_WINDOW_FLAG)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let (commands, rx) = mpsc::sync_channel(64);
        (
            Worker {
                child,
                commands: Some(commands),
                generation,
                job: 0,
                profile: None,
            },
            rx,
        )
    }

    #[test]
    fn messenger_pin_survives_reconnect_and_other_channel_auth() {
        unsafe {
            let (mut app, shared) = make_headless_app(std::env::temp_dir());
            let (messenger, commands) = spawn_mock_worker(1);
            let (zalo, _zalo_commands) = spawn_mock_worker(2);
            app.workers.insert("messenger".into(), messenger);
            app.workers.insert("zalo".into(), zalo);
            let pin = json!({"event":"login","history":true,"platform":"messenger","account_id":"self",
                "_generation":1,"step":{"type":"user_input","instructions":"Nhập PIN",
                    "user_input":{"fields":[{"id":"pin","type":"password","max_length":6,"input_mode":"numeric"}]}}});
            let connected = json!({"event":"connected","platform":"messenger","account_id":"self","_generation":1});
            let qr = json!({"event":"qr","platform":"zalo","text":"Quét QR","_generation":2});
            app.handle_ui_action(&json!({"action":"restore_history"})).unwrap();
            assert_eq!(commands.try_recv().unwrap()["cmd"], "history");
            app.event(qr.clone());
            app.event(pin.clone());
            app.event(connected.clone());
            assert!(app.auth.open && app.auth.is_qr);
            app.event(json!({"event":"connected","platform":"zalo","_generation":2}));
            assert!(app.auth.open && app.auth.history);
            let seq = app.auth.seq;
            app.event(connected.clone());
            app.sync_web_snapshot();
            let snap: Value = serde_json::from_str(&shared.lock().unwrap().json).unwrap();
            assert_eq!(snap["meta_state"], 2);
            assert_eq!(snap["auth"]["open"], true);
            assert_eq!(snap["auth"]["seq"], seq);
            assert_eq!(snap["auth"]["fields"][0]["id"], "pin");
            app.handle_ui_action(&json!({"action":"auth_cancel","seq":seq-1})).unwrap();
            assert!(app.auth.open);
            app.handle_ui_action(&json!({"action":"auth_cancel","seq":seq})).unwrap();
            assert_eq!(commands.try_recv().unwrap()["cmd"], "cancel_history");
            assert!(!app.auth.open);

            app.event(pin);
            app.event(qr);
            assert!(app.auth.history && app.auth.open);
            app.handle_ui_action(&json!({"action":"auth_submit","seq":app.auth.seq,
                "fields":{"pin":"012345"}})).unwrap();
            let restore = commands.try_recv().unwrap();
            assert_eq!(restore["cmd"], "restore_history");
            assert_eq!(restore["account_id"], "self");
            assert_eq!(restore["fields"]["pin"], "012345");
            assert!(app.auth.open && app.auth.is_qr);
            app.event(json!({"event":"history_done","platform":"messenger","account_id":"self","_generation":1}));
            assert!(app.auth.open && app.auth.is_qr);
        }
    }

    #[test]
    fn gallery_pages_are_scoped_and_preserve_the_open_chat() {
        for platform in ["zalo", "messenger"] {
            let (mut app, shared) = make_headless_app(std::env::temp_dir());
            let (worker, commands) = spawn_mock_worker(7);
            app.workers.insert(platform.into(), worker);
            let mut msg = json!({"event":"message","platform":platform,"account_id":"self",
                "thread_id":"42","thread_type":0,"id":"live","text":"Recent","timestamp":2000,"_generation":7});
            app.model.apply(&msg).unwrap();
            app.selected = Some(0);
            app.model.threads[0].draft = "keep".into();
            let before = app.model.threads[0].web_snapshot(true);
            let action = json!({"action":"fetch_media","platform":platform,"account_id":"self",
                "thread_id":"42","request_id":"media-1","before":2000,"reference_id":"live"});
            unsafe {
                app.handle_ui_action(&action).unwrap();
                let cmd = commands.try_recv().unwrap();
                assert_eq!(cmd["cmd"], "fetch_older");
                assert_eq!(cmd["request_id"], "media-1");
                assert!(app.handle_ui_action(&action).is_err());
                msg["history_page"]=json!(true);
                msg["request_id"]=json!("media-1");
                msg["id"]=json!("10");
                msg["timestamp"]=json!(1000);
                msg["attachments"]=json!([
                    {"kind":"file","url":"https://test.invalid/a.pdf"},
                    {"kind":"image","url":"https://test.invalid/photo.jpg"},
                    {"kind":"video","url":"https://test.invalid/movie.mp4"}
                ]);
                for (field,value) in [("request_id","media-old"),("thread_id","43"),("account_id","other")] {
                    let mut wrong=msg.clone();
                    wrong[field]=json!(value);
                    app.event(wrong);
                }
                app.event(msg.clone());
                msg["id"]=json!("9");
                msg["attachments"]=json!([]);
                app.event(msg);
                app.event(json!({"event":"history_page","platform":platform,"account_id":"self",
                    "thread_id":"42","request_id":"media-1","before":1000,"cursor":"8","has_more":true,"_generation":7}));
                app.sync_web_snapshot();
                let snap: Value = serde_json::from_str(&shared.lock().unwrap().json).unwrap();
                let result=&snap["media_page"];
                assert_eq!(result["reference_id"],"9");
                assert_eq!(result["cursor"],"8");
                assert_eq!(result["items"].as_array().unwrap().len(),1);
                let media=&result["items"][0]["attachments"];
                assert_eq!(media.as_array().unwrap().len(),3);
                assert_eq!(media[0]["kind"],"file");
                assert_eq!(media[1]["index"],1);
                assert_eq!(media[2]["kind"],"video");
                assert_eq!(app.model.threads[0].web_snapshot(true),before);
                assert_eq!(app.model.threads.len(),1);
                app.handle_ui_action(&json!({"action":"release_media","request_id":"media-1"})).unwrap();
                assert!(app.media_page.is_none());
            }
        }
    }

    #[test]
    fn app_sync_contract_zalo_retry_cancel_per_platform_history_and_corrupt_resume() {
        unsafe {
            let dir = std::env::temp_dir().join(format!("chathub-app-contract-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let (mut app, shared) = make_headless_app(dir.clone());

            // 1. Corrupt .session on resume must NOT leak a worker into self.workers or create temp profile dirs
            std::fs::write(dir.join("messenger.session"), b"corrupt-bytes").unwrap();
            app.start("messenger", true);
            assert!(!app.workers.contains_key("messenger"), "corrupt resume leaked a worker!");
            let login_dirs: Vec<_> = std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("messenger-login-"))
                .collect();
            assert!(login_dirs.is_empty(), "resume must not create messenger-login-* dir");

            // 2. Attach mock Zalo and Messenger workers
            let (z_worker, z_cmds) = spawn_mock_worker(1);
            let (m_worker, m_cmds) = spawn_mock_worker(2);
            app.workers.insert("zalo".into(), z_worker);
            app.workers.insert("messenger".into(), m_worker);

            // Old Zalo thread from self-1 exists, then self-2 connects and emits zalo_sync
            app.model.apply(&json!({
                "event": "message", "platform": "zalo", "account_id": "self-1",
                "thread_id": "z1", "id": "m1", "text": "old acc", "timestamp": 1000
            })).unwrap();
            app.event(json!({
                "event": "connected", "platform": "zalo", "account_id": "self-2",
                "text": "Zalo đã kết nối.", "_generation": 1
            }));
            app.event(json!({
                "event": "zalo_sync", "platform": "zalo", "account_id": "self-2",
                "stage": "failed", "message": "Tải bản sao thất bại",
                "reason": "BACKUP_DOWNLOAD", "can_retry": true,
                "imported_threads": 0, "imported_messages": 0, "_generation": 1
            }));
            let prev_z_rev = app.zalo_sync_rev;
            assert!(prev_z_rev >= 1);

            // retry_zalo_sync must use active account self-2 (NOT first thread self-1) with repair=true
            // AND synchronously flip zalo_sync.stage to "preparing" on click 1!
            app.handle_ui_action(&json!({"action": "retry_zalo_sync"})).unwrap();
            assert_eq!(app.zalo_sync.stage, "preparing");
            assert!(!app.zalo_sync.can_retry);
            let sent_retry = z_cmds.try_recv().unwrap();
            assert_eq!(sent_retry["cmd"], "retry_phone_sync");
            assert_eq!(sent_retry["account_id"], "self-2");
            assert_eq!(sent_retry["repair"], true);

            // zalo_sync stage == "ready" increments zalo_sync_rev
            app.event(json!({
                "event": "zalo_sync", "platform": "zalo", "account_id": "self-2",
                "stage": "ready", "message": "Đã nhập xong", "reason": "",
                "can_retry": false, "imported_threads": 12, "imported_messages": 400,
                "_generation": 1
            }));
            assert_eq!(app.zalo_sync_rev, prev_z_rev + 1);

            // 3. Zalo QR auth_cancel forwards {"cmd":"cancel_login"} to Zalo worker
            app.event(json!({"event": "qr", "platform": "zalo", "text": "Quét QR", "_generation": 1}));
            app.handle_ui_action(&json!({"action": "auth_cancel"})).unwrap();
            let sent_cancel = z_cmds.try_recv().unwrap();
            assert_eq!(sent_cancel["cmd"], "cancel_login");

            // 4. Per-platform fetch_older: Messenger loading must NOT block Zalo, and offline clears Messenger loading
            app.event(json!({
                "event": "connected", "platform": "messenger", "account_id": "m-self",
                "_generation": 2
            }));
            app.event(json!({
                "event": "history_done", "platform": "messenger", "account_id": "m-self",
                "_generation": 2
            }));
            assert!(app.meta_sync_rev >= 2);
            app.model.apply(&json!({
                "event": "message", "platform": "messenger", "account_id": "m-self",
                "thread_id": "m1", "id": "mm1", "text": "hi", "timestamp": 5000
            })).unwrap();
            app.model.apply(&json!({
                "event": "message", "platform": "zalo", "account_id": "self-2",
                "thread_id": "z2", "id": "zm1", "text": "hi", "timestamp": 5000
            })).unwrap();
            app.handle_ui_action(&json!({
                "action": "fetch_older", "platform": "messenger", "account_id": "m-self",
                "thread_id": "m1", "before": 5000
            })).unwrap();
            assert!(m_cmds.try_recv().unwrap()["cmd"] == "fetch_older");
            // Zalo fetch_older must succeed while Messenger is still loading!
            app.handle_ui_action(&json!({
                "action": "fetch_older", "platform": "zalo", "account_id": "self-2",
                "thread_id": "z2", "before": 5000
            })).unwrap();
            assert!(z_cmds.try_recv().unwrap()["cmd"] == "fetch_older");

            // Messenger offline must call fail_pending and clear Messenger history.loading without touching Zalo
            app.event(json!({
                "event": "offline", "platform": "messenger", "text": "Mất mạng", "_generation": 2
            }));
            assert!(!app.model.threads.iter().any(|t| t.platform == "messenger" && t.history.loading));
            assert!(app.model.threads.iter().any(|t| t.platform == "zalo" && t.history.loading));

            // 5. Out-of-bounds send must NOT corrupt selected and must increment banner_seq
            app.handle_ui_action(&json!({"action": "select", "index": 0})).unwrap();
            assert_eq!(app.selected, Some(0));
            let res = app.handle_ui_action(&json!({"action": "send", "index": 999, "text": "hi"}));
            assert!(res.is_err());
            assert_eq!(app.selected, Some(0), "out-of-bounds send corrupted self.selected");
            assert!(app.banner_seq >= 1);

            // 6. Snapshot contains all required cross-layer contract fields
            app.sync_web_snapshot();
            let snap_str = shared.lock().unwrap().json.clone();
            let snap: Value = serde_json::from_str(&snap_str).unwrap();
            assert!(snap["rev"].as_u64().unwrap() >= 1);
            assert_eq!(snap["selected_key"], "zalo:self-1:z1");
            assert_eq!(snap["zalo_sync"]["stage"], "ready");
            assert_eq!(snap["zalo_sync"]["imported_threads"], 12);
            assert_eq!(snap["zalo_sync"]["imported_messages"], 400);
            assert!(snap["meta_sync_rev"].as_u64().unwrap() >= 2);
            assert!(snap["zalo_sync_rev"].as_u64().unwrap() >= 2);
            assert!(snap["banner_seq"].as_u64().unwrap() >= 1);
            assert!(!snap["banner"].as_str().unwrap().is_empty());

            // 7. Zalo worker_exit resets active zalo_sync stage and fetch_history fails when disconnected
            app.event(json!({
                "event": "zalo_sync", "platform": "zalo", "account_id": "self-2",
                "stage": "downloading", "message": "Đang tải…", "reason": "",
                "can_retry": false, "imported_threads": 0, "imported_messages": 0,
                "_generation": 1
            }));
            assert_eq!(app.zalo_sync.stage, "downloading");
            app.event(json!({
                "event": "worker_exit", "platform": "zalo", "_generation": 1
            }));
            assert_eq!(app.zalo_sync.stage, "idle", "worker_exit must reset stuck zalo_sync stage");
            assert!(
                app.handle_ui_action(&json!({"action": "fetch_history", "index": 0})).is_err(),
                "fetch_history must return Err when worker is not connected"
            );

            drop(app);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn sweep_stale_temp_dirs_removes_staging_but_preserves_published_zalo_history() {
        let dir = std::env::temp_dir().join(format!("chathub-sweep-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("messenger-login-123-456")).unwrap();
        std::fs::create_dir_all(dir.join("messenger-call-profile")).unwrap();
        std::fs::create_dir_all(dir.join("zalo-phone-staging-1")).unwrap();
        std::fs::create_dir_all(dir.join("zalo-history-999")).unwrap();
        std::fs::write(dir.join("zalo-qr.png"), b"png").unwrap();
        std::fs::write(dir.join("zalo-qr.png.tmp"), b"tmp").unwrap();
        std::fs::write(dir.join("zalo.session"), b"enc").unwrap();
        std::fs::write(dir.join("messenger-keys.db"), b"db").unwrap();

        sweep_stale_temp_dirs(&dir);

        assert!(!dir.join("messenger-login-123-456").exists());
        assert!(!dir.join("zalo-phone-staging-1").exists());
        assert!(!dir.join("zalo-qr.png").exists());
        assert!(!dir.join("zalo-qr.png.tmp").exists());
        assert!(dir.join("messenger-call-profile").exists(), "messenger-call-profile must be preserved!");
        assert!(dir.join("zalo-history-999").exists(), "published zalo-history cache must be preserved!");
        assert!(dir.join("zalo.session").exists());
        assert!(dir.join("messenger-keys.db").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn messenger_url_allowlist_and_upload_filename_sanitization_reject_injection() {
        use chat_hub::call::is_allowed_messenger_call_url;

        assert!(is_allowed_messenger_call_url("https://www.facebook.com/messages/e2ee/t/12345/"));
        assert!(is_allowed_messenger_call_url("https://www.messenger.com/t/12345/"));
        for bad_url in [
            "",
            "http://www.facebook.com/messages/t/123",
            "https://evil.example/facebook.com",
            "javascript:alert(1)",
            "file:///C:/Windows/calc.exe",
            "https://www.facebook.com/messages/t/123 \"--flag",
            "https://www.facebook.com/messages/t/123\n",
        ] {
            assert!(!is_allowed_messenger_call_url(bad_url), "should reject {bad_url:?}");
        }

        assert_eq!(
            percent_decode("Xin%20ch%C3%A0o+1%25.png"),
            "Xin chào+1%.png"
        );
        assert_eq!(
            sanitize_upload_filename("../../evil\\sub/photo:1?.png", "image/png"),
            "photo1.png"
        );
        assert_eq!(
            sanitize_upload_filename("...///...", "image/jpeg"),
            "image.jpg"
        );
        let base = PathBuf::from(r"C:\Temp\ChatHub");
        assert!(is_owned_upload_path(&base, &base.join("uploads").join("abc_test.png")));
        assert!(!is_owned_upload_path(&base, &base.join("zalo.session")));
        assert!(!is_owned_upload_path(&base, &base.join("uploads").join("sub").join("x.png")));
    }

    #[test]
    #[ignore = "requires the Windows desktop and installed WebView2"]
    fn standalone_call_webview_renders_and_handles_window_commands() {
        unsafe {
            configure_dpi();
            let dir = std::env::temp_dir().join(format!("chathub-window-{}", secure::random_token_hex(8).unwrap()));
            std::fs::create_dir_all(&dir).unwrap();
            let (mut app, shared) = make_headless_app(dir.clone());
            let (worker, commands) = spawn_mock_worker(1);
            app.workers.insert("messenger".into(), worker);
            app.online.insert("messenger".into(), true);
            app.model.apply(&json!({"event":"thread","platform":"messenger","account_id":"fixture",
                "thread_id":"55","thread_type":15,"title":"Fixture"})).unwrap();
            app.handle_ui_action(&json!({"action":"call","index":0,"mode":"video"})).unwrap();
            assert_eq!(commands.recv().unwrap()["cmd"], "open_call");
            let (tx, rx) = mpsc::channel();
            let port = start_ui_server(dir.clone(), dir.clone(), "test".into(), shared.clone(),
                tx, Arc::clone(&app.mcall_video), 0).unwrap();
            app.sync_web_snapshot();
            app.call_window = CallWindow::create(&dir, port, "test");
            let hwnd = app.call_window.as_ref().unwrap().hwnd;
            let mut msg: MSG = mem::zeroed();
            let deadline = Instant::now() + Duration::from_secs(12);
            loop {
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if let Ok(req) = rx.try_recv() {
                    let UiRequestKind::Action(action) = req.kind else { panic!("unexpected upload"); };
                    assert_eq!(action["action"], "call_window");
                    assert_eq!(action["command"], "ready");
                    app.handle_ui_action(&action).unwrap();
                    app.sync_web_snapshot();
                    let _ = req.reply.send(ActionReply { ok:true, rev:app.state_rev, error:String::new(), client_id:None });
                    break;
                }
                assert!(Instant::now() < deadline, "WebView2 call page never signalled ready");
                thread::sleep(Duration::from_millis(10));
            }
            assert_ne!(IsWindowVisible(hwnd), 0);
            app.handle_ui_action(&json!({"action":"call_window","command":"maximize"})).unwrap();
            assert_ne!(IsZoomed(hwnd), 0);
            for command in ["maximize", "minimize", "show", "hide", "show"] {
                app.handle_ui_action(&json!({"action":"call_window","command":command})).unwrap();
                match command {
                    "maximize" => assert_eq!(IsZoomed(hwnd), 0),
                    "minimize" => assert_ne!(IsIconic(hwnd), 0),
                    "hide" => assert_eq!(IsWindowVisible(hwnd), 0),
                    "show" => { assert_eq!(IsIconic(hwnd), 0); assert_ne!(IsWindowVisible(hwnd), 0); }
                    _ => {}
                }
            }
            SendMessageW(hwnd, WM_CLOSE, 0, 0);
            assert_eq!(IsWindowVisible(hwnd), 0);
            assert!(app.calls.active_call.is_some() && commands.try_recv().is_err());
            app.handle_ui_action(&json!({"action":"end_call"})).unwrap();
            app.sync_web_snapshot();
            assert_eq!(IsWindow(hwnd), 0);
            assert_eq!(commands.recv().unwrap()["cmd"], "end_call");
            drop(app);
            for _ in 0..20 {
                if std::fs::remove_dir_all(&dir).is_ok() { break; }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }

    #[test]
    fn calling_standalone_in_app_session_end_call_answer_dismiss_and_expiry() {
        unsafe {
            let dir = std::env::temp_dir().join(format!("chathub-call-test-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let (mut app, shared) = make_headless_app(dir.clone());

            let (m_worker, m_cmds) = spawn_mock_worker(1);
            app.workers.insert("messenger".into(), m_worker);
            app.event(json!({
                "event": "connected", "platform": "messenger", "account_id": "m-self",
                "_generation": 1
            }));
            app.model.apply(&json!({
                "event": "message", "platform": "messenger", "account_id": "m-self",
                "thread_id": "555", "id": "m1", "sender": "Minh",
                "sender_avatar": "https://example.test/m.jpg", "text": "Hi", "timestamp": 1000
            })).unwrap();

            // 1. Outbound Messenger video call forwards open_call AND sets calls.active
            app.handle_ui_action(&json!({
                "action": "call", "platform": "messenger", "account_id": "m-self",
                "thread_id": "555", "mode": "video"
            })).unwrap();
            let open_cmd = m_cmds.try_recv().unwrap();
            assert_eq!(open_cmd["cmd"], "open_call");
            assert_eq!(open_cmd["account_id"], "m-self");
            assert_eq!(open_cmd["thread_id"], "555");
            assert_eq!(open_cmd["mode"], "video");
            let active = app.calls.active_call.as_ref().unwrap();
            assert_eq!(active.title, "Minh");
            assert_eq!(active.avatar_url, "https://example.test/m.jpg");
            assert_eq!(active.mode, CallMode::Video);
            assert!(!active.status_note.is_empty());
            let cid = active.call_id.clone();
            assert_eq!(cid, open_cmd["call_id"]);
            app.event(json!({"event":"call_ended","reason":"local_ended","platform":"messenger",
                "thread_id":"555","call_id":"previous","_generation":1}));
            app.handle_messenger_wv2_event(MessengerWv2Event::CallEnded {
                call_id: "previous".into(), thread_id: "555".into()
            });
            assert_eq!(app.calls.active_call.as_ref().unwrap().call_id, cid);
            assert!(app.handle_ui_action(&json!({"action":"toggle_call_screen_share",
                "call_id":"previous","enabled":true})).is_err());
            assert!(!app.calls.active_call.as_ref().unwrap().screen_sharing);

            // A previous share ending cannot clear the current sender mode.
            app.messenger_share.id = "display".into();
            let share = |id: &str, on| MessengerWv2Event::ScreenShare {
                call_id: cid.clone(), id: id.into(), answer: None,
                sharing: Some(on), via_camera: on, detail: String::new(),
            };
            app.handle_messenger_wv2_event(share("display", true));
            app.handle_messenger_wv2_event(share("old", false));
            app.sync_web_snapshot();
            let call: Value = serde_json::from_str(&shared.lock().unwrap().call_json).unwrap();
            assert_eq!(call["share"]["via_camera"], true);
            assert_eq!(call["calls"]["active"]["screen_sharing"], true);
            assert!(app.handle_ui_action(&json!({"action":"toggle_call_camera",
                "call_id":cid,"enabled":false})).is_err());
            app.handle_messenger_wv2_event(share("display", false));
            assert!(!app.messenger_share.via_camera);
            assert!(!app.calls.active_call.as_ref().unwrap().screen_sharing);

            // Invalid mode rejected
            assert!(app.handle_ui_action(&json!({
                "action": "call", "platform": "messenger", "account_id": "m-self",
                "thread_id": "555", "mode": "bad"
            })).is_err());

            // 2. end_call terminates active in-app session cleanly and forwards end_call to Messenger worker
            app.handle_ui_action(&json!({"action": "end_call", "call_id": cid})).unwrap();
            assert!(app.calls.active_call.is_none());
            let end_cmd = m_cmds.try_recv().unwrap();
            assert_eq!(end_cmd["cmd"], "end_call");

            // 3. call_incoming populates BOTH snapshot incoming_call and unified calls.{incoming, capabilities}
            app.event(json!({
                "event": "call_incoming", "platform": "messenger", "account_id": "m-self",
                "thread_id": "555", "call_id": "c-1", "caller": "Minh",
                "caller_avatar": "https://example.test/a.jpg", "mode": "video",
                "call_url": "https://www.facebook.com/messages/e2ee/t/555/",
                "timestamp": 2000, "_generation": 1
            }));
            app.sync_web_snapshot();
            let snap: Value = serde_json::from_str(&shared.lock().unwrap().json).unwrap();
            assert_eq!(snap["incoming_call"]["call_id"], "c-1");
            assert_eq!(snap["incoming_call"]["mode"], "video");
            assert_eq!(snap["calls"]["incoming"]["call_id"], "c-1");
            assert_eq!(snap["calls"]["capabilities"]["messenger"]["can_answer_in_app"], true);
            assert_eq!(snap["calls"]["capabilities"]["messenger"]["can_reject"], true);
            assert_eq!(snap["calls"]["capabilities"]["zalo"]["can_answer_in_app"], true);

            // 4. answer_call transitions into active_call AND forwards open_call with call_url for Messenger
            app.handle_ui_action(&json!({"action": "answer_call", "call_id": "c-1"})).unwrap();
            let ans_cmd = m_cmds.try_recv().unwrap();
            assert_eq!(ans_cmd["cmd"], "open_call");
            assert_eq!(ans_cmd["call_id"], "c-1");
            assert_eq!(ans_cmd["call_url"], "https://www.facebook.com/messages/e2ee/t/555/");
            assert!(app.calls.incoming_call.is_none());
            assert_eq!(app.calls.active_call.as_ref().unwrap().call_id, "c-1");
            assert_eq!(app.calls.active_call.as_ref().unwrap().title, "Minh");

            // 5. dismiss_call still forwards reject_call to Messenger worker and strips disallowed call_url
            app.event(json!({
                "event": "call_incoming", "platform": "messenger", "account_id": "m-self",
                "thread_id": "555", "call_id": "c-2", "mode": "audio",
                "call_url": "https://evil.example/hijack", "_generation": 1
            }));
            assert_eq!(
                app.calls.incoming_call.as_ref().unwrap().call_url,
                "",
                "disallowed call_url must be stripped"
            );
            app.handle_ui_action(&json!({"action": "dismiss_call", "call_id": "c-2"})).unwrap();
            let rej_cmd = m_cmds.try_recv().unwrap();
            assert_eq!(rej_cmd["cmd"], "reject_call");
            assert_eq!(rej_cmd["call_id"], "c-2");
            assert_eq!(rej_cmd["thread_id"], "555");
            assert!(app.calls.incoming_call.is_none());

            // 6. call_ended clears matching incoming & active call, and 60s expiry clears stale call
            app.event(json!({
                "event": "call_incoming", "platform": "messenger", "account_id": "m-self",
                "thread_id": "555", "call_id": "c-3", "mode": "audio", "_generation": 1
            }));
            app.event(json!({
                "event": "call_ended", "platform": "messenger", "call_id": "c-3",
                "thread_id": "555", "_generation": 1
            }));
            assert!(app.calls.incoming_call.is_none());

            app.event(json!({
                "event": "call_incoming", "platform": "messenger", "account_id": "m-self",
                "thread_id": "555", "call_id": "c-4", "mode": "audio", "_generation": 1
            }));
            assert!(!app.calls.expire(Instant::now() + Duration::from_secs(30)));
            assert!(app.calls.incoming_call.is_some());
            assert!(app.calls.expire(Instant::now() + Duration::from_secs(61)));
            assert!(app.calls.incoming_call.is_none());
            app.sync_web_snapshot();
            app.sync_web_snapshot();
            let messages = &app.model.threads[0].messages;
            assert_eq!(messages.iter().filter(|m| m.call.is_some()).count(), 4);
            for (id,state) in [("c-2","rejected"),("c-3","missed"),("c-4","missed"),(&cid,"ended")] {
                let m = messages.iter().find(|m| m.id == format!("local-call:{id}")).unwrap();
                assert_eq!(m.call.as_ref().unwrap().state, state);
                assert_eq!(m.own, id == cid);
            }
            assert_eq!(app.model.threads.len(), 1);

            // 7. call_status error clears active_call and surfaces in banner/banner_seq
            let prev_seq = app.banner_seq;
            app.event(json!({
                "event": "call_status", "platform": "messenger", "ok": false,
                "message": "Cuộc gọi bị gián đoạn", "_generation": 1
            }));
            assert_eq!(app.banner, "Cuộc gọi bị gián đoạn");
            assert_eq!(app.banner_seq, prev_seq + 1);
            assert!(app.calls.active_call.is_none());

            drop(app);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn zalo_standalone_voice_call_lifecycle_and_mute_forwarding() {
        unsafe {
            let dir = std::env::temp_dir().join(format!("chathub-zalo-call-test-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let (mut app, shared) = make_headless_app(dir.clone());

            let (z_worker, z_cmds) = spawn_mock_worker(1);
            app.workers.insert("zalo".into(), z_worker);
            app.event(json!({
                "event": "connected", "platform": "zalo", "account_id": "z-self",
                "_generation": 1
            }));
            app.model.apply(&json!({
                "event": "message", "platform": "zalo", "account_id": "z-self",
                "thread_id": "123456789", "id": "zm1", "sender": "Nguyễn An",
                "sender_avatar": "https://example.test/z.jpg", "text": "Alo", "timestamp": 1000
            })).unwrap();

            // 1. Video mode now succeeds in Phase 2 and forwards start_call + camera/screen-share controls
            app.handle_ui_action(&json!({
                "action": "call", "platform": "zalo", "account_id": "z-self",
                "thread_id": "123456789", "mode": "video"
            })).unwrap();
            let vid_cmd = z_cmds.try_recv().unwrap();
            assert_eq!(vid_cmd["cmd"], "start_call");
            assert_eq!(vid_cmd["mode"], "video");
            app.handle_ui_action(&json!({"action": "toggle_call_camera", "enabled": false})).unwrap();
            assert_eq!(z_cmds.try_recv().unwrap()["cmd"], "set_call_camera");
            app.handle_ui_action(&json!({"action": "toggle_call_screen_share", "enabled": true})).unwrap();
            assert_eq!(z_cmds.try_recv().unwrap()["cmd"], "set_call_screen_share");
            app.handle_ui_action(&json!({"action": "end_call"})).unwrap();
            assert_eq!(z_cmds.try_recv().unwrap()["cmd"], "end_call");

            // 2. Outbound 1:1 audio forwards start_call to zalo worker
            app.handle_ui_action(&json!({
                "action": "call", "platform": "zalo", "account_id": "z-self",
                "thread_id": "123456789", "mode": "audio"
            })).unwrap();
            let start_cmd = z_cmds.try_recv().unwrap();
            assert_eq!(start_cmd["cmd"], "start_call");
            assert_eq!(start_cmd["account_id"], "z-self");
            assert_eq!(start_cmd["thread_id"], "123456789");
            assert_eq!(start_cmd["mode"], "audio");
            assert_eq!(app.calls.active_call.as_ref().unwrap().state, CallState::Connecting);
            assert!(!app.calls.active_call.as_ref().unwrap().muted);

            // 3. call_status updates server call_id, ringing -> open, detail, muted
            app.event(json!({
                "event": "call_status", "platform": "zalo", "call_id": "z-777",
                "thread_id": "123456789", "ok": true, "state": "ringing",
                "detail": "Đang đổ chuông…", "_generation": 1
            }));
            assert_eq!(app.calls.active_call.as_ref().unwrap().call_id, "z-777");
            assert_eq!(app.calls.active_call.as_ref().unwrap().state, CallState::Ringing);

            app.event(json!({
                "event": "call_status", "platform": "zalo", "call_id": "z-777",
                "thread_id": "123456789", "ok": true, "state": "open", "muted": false,
                "detail": "Đã kết nối thoại Zalo.", "_generation": 1
            }));
            assert_eq!(app.calls.active_call.as_ref().unwrap().state, CallState::Open);

            // 4. toggle_call_mute forwards set_call_mute and updates snapshot
            app.handle_ui_action(&json!({"action": "toggle_call_mute", "call_id": "z-777"})).unwrap();
            let mute_cmd = z_cmds.try_recv().unwrap();
            assert_eq!(mute_cmd["cmd"], "set_call_mute");
            assert_eq!(mute_cmd["call_id"], "z-777");
            assert_eq!(mute_cmd["muted"], true);
            app.sync_web_snapshot();
            let snap: Value = serde_json::from_str(&shared.lock().unwrap().json).unwrap();
            assert_eq!(snap["calls"]["active"]["muted"], true);
            assert_eq!(snap["calls"]["capabilities"]["zalo"]["can_reject"], true);
            assert_eq!(snap["calls"]["capabilities"]["zalo"]["has_incoming_ring"], true);

            // 5. end_call notifies zalo worker and clears active_call
            app.handle_ui_action(&json!({"action": "end_call", "call_id": "z-777"})).unwrap();
            let end_cmd = z_cmds.try_recv().unwrap();
            assert_eq!(end_cmd["cmd"], "end_call");
            assert_eq!(end_cmd["call_id"], "z-777");
            assert_eq!(end_cmd["thread_id"], "123456789");
            assert!(app.calls.active_call.is_none());

            // 6. incoming_call -> answer_call -> call_ended
            app.event(json!({
                "event": "incoming_call", "platform": "zalo", "account_id": "z-self",
                "thread_id": "123456789", "call_id": "z-in-1", "caller": "Nguyễn An",
                "mode": "audio", "timestamp": 3000, "_generation": 1
            }));
            assert_eq!(app.calls.incoming_call.as_ref().unwrap().call_id, "z-in-1");

            app.handle_ui_action(&json!({"action": "answer_call", "call_id": "z-in-1"})).unwrap();
            let ans_cmd = z_cmds.try_recv().unwrap();
            assert_eq!(ans_cmd["cmd"], "answer_call");
            assert_eq!(ans_cmd["call_id"], "z-in-1");
            assert_eq!(ans_cmd["thread_id"], "123456789");
            assert!(app.calls.incoming_call.is_none());
            assert_eq!(app.calls.active_call.as_ref().unwrap().call_id, "z-in-1");

            app.event(json!({
                "event": "call_ended", "platform": "zalo", "call_id": "z-in-1",
                "thread_id": "123456789", "message": "Đầu kia đã kết thúc cuộc gọi.",
                "_generation": 1
            }));
            assert!(app.calls.active_call.is_none());
            assert_eq!(app.banner, "Đầu kia đã kết thúc cuộc gọi.");

            // 7. incoming_call -> dismiss_call forwards reject_call to zalo worker
            app.event(json!({
                "event": "incoming_call", "platform": "zalo", "account_id": "z-self",
                "thread_id": "123456789", "call_id": "z-in-2", "caller": "Nguyễn An",
                "mode": "audio", "timestamp": 4000, "_generation": 1
            }));
            app.handle_ui_action(&json!({"action": "dismiss_call", "call_id": "z-in-2"})).unwrap();
            let rej_cmd = z_cmds.try_recv().unwrap();
            assert_eq!(rej_cmd["cmd"], "reject_call");
            assert_eq!(rej_cmd["call_id"], "z-in-2");
            assert_eq!(rej_cmd["thread_id"], "123456789");
            assert!(app.calls.incoming_call.is_none());

            drop(app);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn attachment_upload_end_to_end_presence_typing_and_unread_selection() {
        unsafe {
            let dir = std::env::temp_dir().join(format!("chathub-p4-e2e-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let uploads_dir = dir.join("uploads");
            std::fs::create_dir_all(&uploads_dir).unwrap();
            let (mut app, shared) = make_headless_app(dir.clone());

            let (z_worker, z_cmds) = spawn_mock_worker(1);
            app.workers.insert("zalo".into(), z_worker);

            // Create thread via historical sync -> unread_count MUST stay 0
            app.event(json!({
                "event": "thread", "platform": "zalo", "account_id": "z-self",
                "thread_id": "peer-9", "thread_type": 0, "title": "Hoa",
                "timestamp": 1_710_000_000, "unread_count": 0, "_generation": 1
            }));
            app.event(json!({
                "event": "message", "platform": "zalo", "account_id": "z-self",
                "thread_id": "peer-9", "id": "h1", "sender": "Hoa",
                "historical": true, "text": "Tin cũ", "timestamp": 1_710_000_000_000i64,
                "_generation": 1
            }));
            assert_eq!(app.model.threads[0].unread_count, 0);

            // Live presence, typing, and live unselected message
            app.event(json!({
                "event": "presence", "platform": "zalo", "account_id": "z-self",
                "thread_id": "peer-9", "online": true, "last_active_ts": 1_710_000_005,
                "_generation": 1
            }));
            app.event(json!({
                "event": "typing", "platform": "zalo", "account_id": "z-self",
                "thread_id": "peer-9", "sender_id": "peer-9", "sender": "Hoa",
                "active": true, "_generation": 1
            }));
            app.sync_web_snapshot();
            let snap: Value = serde_json::from_str(&shared.lock().unwrap().json).unwrap();
            assert_eq!(snap["threads"][0]["online"], true);
            assert_eq!(snap["threads"][0]["last_active_ts"], 1_710_000_005_000i64);
            assert_eq!(snap["threads"][0]["typing"], json!(["Hoa"]));

            app.event(json!({
                "event": "message", "platform": "zalo", "account_id": "z-self",
                "thread_id": "peer-9", "id": "live-1", "sender_id": "peer-9", "sender": "Hoa",
                "text": "Chào bạn", "timestamp": 1_710_000_010_000i64, "_generation": 1
            }));
            assert_eq!(app.model.threads[0].unread_count, 1);
            assert!(app.model.threads[0].typing.is_empty());

            // Selecting thread clears unread_count immediately
            app.handle_ui_action(&json!({"action": "select", "index": 0})).unwrap();
            assert_eq!(app.model.threads[0].unread_count, 0);

            // Upload while OFFLINE must fail AND remove staged temp file
            let offline_file = uploads_dir.join("aaa_offline.png");
            std::fs::write(&offline_file, b"pngdata").unwrap();
            let err = app.handle_upload_attachment(UploadAttachmentRequest {
                forward: false,
                index: None,
                platform: "zalo".into(),
                account_id: "z-self".into(),
                thread_id: "peer-9".into(),
                file_path: offline_file.clone(),
                filename: "offline.png".into(),
                mime: "image/png".into(),
                caption: String::new(),
                reply_to: String::new(),
            });
            assert!(err.is_err());
            assert!(!offline_file.exists(), "failed upload must clean up staged file");

            // Connect Zalo, then upload succeeds, sends send_attachment, and client_id acks cleanly
            app.event(json!({
                "event": "connected", "platform": "zalo", "account_id": "z-self", "_generation": 1
            }));
            let _ = z_cmds.try_recv(); // drain connected re-hydrate fetch_history
            let staged_file = uploads_dir.join("bbb_photo.png");
            std::fs::write(&staged_file, b"pngdata").unwrap();
            let outcome = app
                .handle_upload_attachment(UploadAttachmentRequest {
                    forward: false,
                    index: None,
                    platform: "zalo".into(),
                    account_id: "z-self".into(),
                    thread_id: "peer-9".into(),
                    file_path: staged_file.clone(),
                    filename: "photo.png".into(),
                    mime: "image/png".into(),
                    caption: "Gửi ảnh".into(),
                    reply_to: "h1".into(),
                })
                .unwrap();
            let cid = outcome.client_id.unwrap();
            let send_cmd = z_cmds.try_recv().unwrap();
            assert_eq!(send_cmd["cmd"], "send_attachment");
            assert_eq!(send_cmd["account_id"], "z-self");
            assert_eq!(send_cmd["thread_id"], "peer-9");
            assert_eq!(send_cmd["filename"], "photo.png");
            assert_eq!(send_cmd["mime"], "image/png");
            assert_eq!(send_cmd["text"], "Gửi ảnh");
            assert_eq!(send_cmd["quote"]["id"], "h1");
            assert_eq!(send_cmd["quote"]["text"], "Tin cũ");
            assert_eq!(send_cmd["client_id"], cid);
            assert_eq!(send_cmd["request_id"], cid);

            // Worker ack using only client_id confirms the optimistic attachment message
            app.event(json!({
                "event": "sent", "platform": "zalo", "client_id": cid, "id": "z-att-1",
                "_generation": 1
            }));
            let last_msg = app.model.threads[0].messages.last().unwrap();
            assert_eq!(last_msg.id, "z-att-1");
            assert_eq!(last_msg.status, "Đã gửi");
            assert_eq!(last_msg.quote.as_ref().unwrap()["id"], "h1");
            app.handle_ui_action(&json!({
                "action":"send", "key":"zalo:z-self:peer-9", "text":"Trả lời", "reply_to":"h1"
            })).unwrap();
            let reply_cmd = z_cmds.try_recv().unwrap();
            assert_eq!(reply_cmd["text"], "Trả lời");
            assert_eq!(reply_cmd["quote"]["id"], "h1");

            // sweep_stale_uploads removes stale files and preserves fresh ones
            sweep_stale_uploads(&uploads_dir, Duration::from_secs(3600));
            assert!(staged_file.exists(), "fresh upload must not be swept");
            sweep_stale_uploads(&uploads_dir, Duration::ZERO);
            assert!(!staged_file.exists(), "aged upload must be swept");

            drop(app);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn com_handler_checks_full_guid_and_refcounts_safely() {
        unsafe {
            let host = Box::into_raw(Box::new(WebViewHost {
                vtbl: &WV_VTBL,
                ref_count: AtomicU32::new(1),
                closed: AtomicBool::new(false),
                stage: 0,
                created: Instant::now(),
                page_ready: false,
                visible: true,
                hwnd: null_mut(),
                controller: null_mut(),
                webview: null_mut(),
                url: vec![0],
                fallback_controls: vec![],
            }));
            let mut out: *mut c_void = null_mut();
            // Same first u32 as IUnknown (0), wrong trailing bytes -> must reject!
            let bogus = ComGuid(0x0000_0000, 0x1234, 0x5678, [0; 8]);
            assert_ne!(wv_query_interface(host.cast(), &bogus, &mut out), 0);
            assert!(out.is_null());

            // Valid IID_IUNKNOWN increments refcount to 2
            assert_eq!(wv_query_interface(host.cast(), &IID_IUNKNOWN, &mut out), 0);
            assert_eq!(out, host.cast());
            assert_eq!((*host).ref_count.load(Ordering::Acquire), 2);

            // Closing while COM still holds a ref drops App's ref (2 -> 1), does not UAF
            close_webview2(host);
            assert_eq!((*host).ref_count.load(Ordering::Acquire), 1);
            assert!((*host).closed.load(Ordering::Acquire));

            // Final COM Release frees host cleanly (1 -> 0)
            assert_eq!(wv_release(host.cast()), 0);
        }
    }

    #[test]
    fn profile_cover_loads_independently_of_message_history() {
        unsafe {
            let (mut app, _) = make_headless_app(std::env::temp_dir());
            let (worker, commands) = spawn_mock_worker(8);
            app.workers.insert("messenger".into(), worker);
            app.active_accounts.insert("messenger".into(), "1".into());
            app.model.apply(&json!({"event":"thread","platform":"messenger","account_id":"1",
                "thread_id":"42","thread_type":15})).unwrap();
            app.model.threads[0].history.loading = true;
            let request = json!({"action":"fetch_cover","key":"messenger:1:42"});
            app.handle_ui_action(&request).unwrap();
            app.handle_ui_action(&request).unwrap();
            assert_eq!(commands.try_recv().unwrap(), json!({"cmd":"fetch_cover","account_id":"1",
                "thread_id":"42","thread_type":15}));
            assert!(commands.try_recv().is_err());
            assert_eq!(app.model.threads[0].cover_state, CoverState::Loading);

            let mut result = json!({"event":"thread_cover","platform":"messenger","account_id":"1",
                "thread_id":"42","cover_url":"","_generation":8});
            app.event(result.clone());
            assert_eq!(app.model.threads[0].cover_state, CoverState::Unavailable);
            app.handle_ui_action(&request).unwrap();
            assert_eq!(commands.try_recv().unwrap()["cmd"], "fetch_cover");
            result["cover_url"] = json!("https://scontent.fbcdn.net/cover.jpg");
            app.event(result);
            let t = &app.model.threads[0];
            assert_eq!(t.cover_url, "https://scontent.fbcdn.net/cover.jpg");
            assert_eq!(t.cover_state, CoverState::Ready);
            assert!(t.history.loading);
        }
    }

    #[test]
    fn home_uses_only_the_signed_in_name_and_leaves_new_messages_unread() {
        let data = std::env::temp_dir().join(format!("chathub-home-{}", secure::random_token_hex(8).unwrap()));
        std::fs::create_dir(&data).unwrap();
        let (mut app, shared) = make_headless_app(data.clone());
        app.active_accounts.insert("zalo".into(), "501".into());
        app.model.apply(&json!({"event":"thread","platform":"zalo","account_id":"501",
            "thread_id":"42","title":"Peer","unread_count":3})).unwrap();
        app.model.apply(&json!({"event":"contact","platform":"zalo","account_id":"501",
            "id":"42","name":"Peer"})).unwrap();
        let snapshot = |app: &mut App| -> Value {
            unsafe { app.sync_web_snapshot(); }
            serde_json::from_str(&shared.lock().unwrap().json).unwrap()
        };
        assert!(snapshot(&mut app)["profile_name"].is_null());
        let (worker, _commands) = spawn_mock_worker(1);
        app.workers.insert("zalo".into(), worker);
        unsafe {
            app.event(json!({"event":"contact","platform":"zalo","account_id":"501","_generation":1,
                "id":"501","name":"Tài khoản thử","account_profile":true}));
            app.handle_ui_action(&json!({"action":"select","key":"zalo:501:42"})).unwrap();
            app.handle_ui_action(&json!({"action":"show_home"})).unwrap();
        }
        assert_eq!(secure::load(&data.join(LAST_CHAT_PREF)).unwrap(),b"zalo:501:42");
        app.model.apply_with_selected(&json!({"event":"message","platform":"zalo","account_id":"501",
            "thread_id":"42","id":"unread","sender":"Peer","text":"hello","own":false,"timestamp":1730000000000i64}),
            app.selected).unwrap();
        let home = snapshot(&mut app);
        assert_eq!(home["profile_name"],"Tài khoản thử");
        assert!(home["selected_key"].is_null());
        assert_eq!(home["recent_key"],"zalo:501:42");
        assert_eq!(home["threads"][0]["unread_count"],1);
        app.active_accounts.insert("zalo".into(), "502".into());
        assert!(snapshot(&mut app)["profile_name"].is_null());
        unsafe { app.handle_ui_action(&json!({"action":"logout","platform":"zalo"})).unwrap(); }
        assert!(!data.join(LAST_CHAT_PREF).exists());
        assert!(!data.join(HOME_NAME_PREF).exists());
        assert!(snapshot(&mut app)["recent_key"].is_null());
        drop(app);
        std::fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn greeting_ignores_aliases_and_binds_cached_name_to_the_resumed_session() {
        let data = std::env::temp_dir().join(format!("chathub-greeting-{}", secure::random_token_hex(8).unwrap()));
        std::fs::create_dir(&data).unwrap();
        let (mut app, shared) = make_headless_app(data.clone());
        let (zalo, _z) = spawn_mock_worker(1);
        let (messenger, _m) = spawn_mock_worker(2);
        app.workers.insert("zalo".into(), zalo);
        app.workers.insert("messenger".into(), messenger);
        let greeting = |app: &mut App| -> Value {
            unsafe { app.sync_web_snapshot(); }
            let snap: Value = serde_json::from_str(&shared.lock().unwrap().json).unwrap();
            snap["profile_name"].clone()
        };
        let contact = |platform: &str, account: &str, name: &str, own: bool| json!({
            "event":"contact","platform":platform,"account_id":account,"id":account,"name":name,
            "account_profile":own,"_generation":if platform=="zalo"{1}else{2}
        });
        unsafe {
            app.event(contact("zalo","501","Cached nickname",false));
            app.event(contact("zalo","501","Bạn",true));
            assert!(greeting(&mut app).is_null());
            app.event(contact("zalo","501","Tên Zalo",true));
            assert_eq!(greeting(&mut app), "Tên Zalo");
            app.event(json!({"event":"connected","platform":"zalo","account_id":"501","_generation":1}));
            app.event(json!({"event":"connected","platform":"messenger","account_id":"502","_generation":2}));
            app.event(contact("messenger","502","Tên Messenger",true));
            app.event(contact("zalo","501","Biệt danh nhóm",false));
            app.event(contact("zalo","503","Tài khoản khác",true));
            assert_eq!(greeting(&mut app), "Tên Zalo");
            assert!(HomeProfile::restore(&data,"messenger",&json!({"cookies":{"c_user":"501"}})).is_none());
            assert!(HomeProfile::restore(&data,"zalo",&json!({"chathub_account_id":"503"})).is_none());
            let cached = HomeProfile::restore(&data,"zalo",&json!({"chathub_account_id":"501"})).unwrap();
            assert_eq!(cached.name, "Tên Zalo");
            app.handle_ui_action(&json!({"action":"logout","platform":"zalo"})).unwrap();
            assert_eq!(greeting(&mut app), "Tên Messenger");
            let cached = HomeProfile::restore(&data,"messenger",&json!({"cookies":{"c_user":"502"}})).unwrap();
            assert_eq!(cached.name, "Tên Messenger");
            app.home_profiles.clear(); // Simulate a launch with --no-resume.
            app.handle_ui_action(&json!({"action":"logout","platform":"all"})).unwrap();
            assert!(greeting(&mut app).is_null());
            assert!(!data.join(HOME_NAME_PREF).exists());
        }
        drop(app);
        std::fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn halong_preferences_validate_track_and_preserve_mute_and_transparency() {
        let valid = json!({
            "theme":"system","effects":false,"level":0,"reduce":false,"alerts":true,
            "clarity":100,"ambienceVolume":0,"ambienceOn":false,"musicChoice":"lights"
        });
        assert_eq!(appearance_query(&valid).unwrap(),
            "&theme=system&level=0&effects=0&reduce=0&alerts=1&clarity=100&volume=0&ambience=0&track=lights");
        for value in [false, true] {
            let mut prefs = valid.clone();
            prefs["gpuSaver"] = json!(value);
            assert_eq!(appearance_query(&prefs).unwrap(),
                format!("{}&eco={}", appearance_query(&valid).unwrap(), u8::from(value)));
            prefs["resumeChat"] = json!(value);
            assert!(appearance_query(&prefs).unwrap().ends_with(&format!("&resumeChat={}",u8::from(value))));
            prefs["resumeChat"] = json!("true");
            assert!(appearance_query(&prefs).is_none());
        }
        for (key, bad) in [("musicChoice", json!("sea&demo=1")), ("musicChoice", json!("")),
                          ("clarity", json!(-1)), ("ambienceVolume", json!(101)), ("ambienceOn", json!(1)),
                          ("gpuSaver", json!(1)), ("unexpected", json!(false))] {
            let mut prefs = valid.clone();
            prefs[key] = bad;
            assert!(appearance_query(&prefs).is_none());
        }
    }

    #[test]
    fn appearance_roundtrips_and_invalid_preferences_never_replace_saved_values() {
        let data = std::env::temp_dir().join(format!("chathub-look-{}", secure::random_token_hex(12).unwrap()));
        std::fs::create_dir(&data).unwrap();
        let (mut app, _) = make_headless_app(data.clone());
        assert!(load_appearance_query(&data).is_empty());
        let valid = json!({"theme":"dark","effects":true,"level":35,"reduce":true,"alerts":false});
        let mut change = |prefs: Value| unsafe {
            app.handle_ui_action(&json!({"action":"set_appearance", "prefs":prefs}))
        };
        change(valid.clone()).unwrap();
        for (key, bad) in [("theme",json!("light&demo=1")), ("level",json!(-5)), ("level",json!(105)),
                           ("level",json!(17)), ("effects",json!(2)), ("reduce",Value::Null),
                           ("alerts",json!("true")), ("unexpected",json!(0))] {
            let mut prefs = valid.clone();
            prefs[key] = bad;
            assert!(change(prefs).is_err());
        }
        drop(app);
        assert_eq!(load_appearance_query(&data), "&theme=dark&level=35&effects=1&reduce=1&alerts=0");
        std::fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn hide_read_preference_gates_worker_commands_and_keeps_local_read() {
        unsafe {
            let data = std::env::temp_dir().join(format!("chathub-prefs-{}", secure::random_token_hex(12).unwrap()));
            std::fs::create_dir(&data).unwrap();
            let (mut app, _) = make_headless_app(data.clone());
            let (worker, commands) = spawn_mock_worker(1);
            app.workers.insert("zalo".into(), worker);
            app.online.insert("zalo".into(), true);
            app.active_accounts.insert("zalo".into(), "1".into());
            app.model.apply(&json!({"event":"message","platform":"zalo","account_id":"1",
                "thread_id":"42","thread_type":0,"id":"10","text":"hi","timestamp":4000})).unwrap();
            app.handle_ui_action(&json!({"action":"select","key":"zalo:1:42"})).unwrap();
            assert_eq!(app.model.threads[0].unread_count, 0);
            let view = json!({"action":"viewed_messages","key":"zalo:1:42","message_ids":["10","other"]});
            app.handle_ui_action(&view).unwrap();
            assert!(commands.try_recv().is_err());

            app.handle_ui_action(&json!({"action":"set_hide_read_receipts","enabled":false})).unwrap();
            assert_eq!(secure::load(&data.join("hide-read-receipts.pref")).unwrap(), b"0");
            app.handle_ui_action(&view).unwrap();
            assert_eq!(commands.try_recv().unwrap(), json!({"cmd":"viewed_messages","account_id":"1",
                "thread_id":"42","thread_type":0,"message_ids":["10"]}));
            app.handle_ui_action(&view).unwrap();
            assert!(commands.try_recv().is_err());
            app.handle_ui_action(&json!({"action":"set_hide_read_receipts","enabled":true})).unwrap();
            app.handle_ui_action(&view).unwrap();
            assert!(commands.try_recv().is_err());
            assert_eq!(secure::load(&data.join("hide-read-receipts.pref")).unwrap(), b"1");
            drop(app);
            std::fs::remove_dir_all(data).unwrap();
        }
    }

    #[test]
    fn notifications_toggle_window_title_unread_and_zalo_pc_validation() {
        unsafe {
            assert_eq!(format_window_title(0), "ChatHub");
            assert_eq!(format_window_title(3), "(3) ChatHub");

            let dir = std::env::temp_dir().join(format!("chathub-p5-notify-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let (mut app, shared) = make_headless_app(dir.clone());

            assert!(app.notifications_enabled);
            app.sync_web_snapshot();
            let snap: Value = serde_json::from_str(&shared.lock().unwrap().json).unwrap();
            assert_eq!(snap["notifications_enabled"], true);

            // Toggle notifications off and verify snapshot reflects it
            app.handle_ui_action(&json!({"action": "set_notifications", "enabled": false}))
                .unwrap();
            assert!(!app.notifications_enabled);
            app.sync_web_snapshot();
            let snap2: Value = serde_json::from_str(&shared.lock().unwrap().json).unwrap();
            assert_eq!(snap2["notifications_enabled"], false);
            assert!(
                app.handle_ui_action(&json!({"action": "set_notifications", "enabled": "yes"}))
                    .is_err()
            );

            // Unread count updates last_unread_title for dynamic window title
            let (z_worker, _z_cmds) = spawn_mock_worker(1);
            app.workers.insert("zalo".into(), z_worker);
            app.event(json!({
                "event": "message", "platform": "zalo", "account_id": "z-self",
                "thread_id": "123", "id": "m-live-1", "sender": "Lan", "text": "Hi",
                "timestamp": 1_710_000_000_000i64, "_generation": 1
            }));
            app.sync_web_snapshot();
            assert_eq!(app.last_unread_title, 1);

            app.handle_ui_action(&json!({"action": "select", "index": 0}))
                .unwrap();
            app.sync_web_snapshot();
            assert_eq!(app.last_unread_title, 0);

            // open_external_url allows valid http(s) URLs and strictly rejects dangerous schemes/injection
            assert_eq!(
                validate_external_web_url("https://www.facebook.com/123456?ref=share").unwrap(),
                "https://www.facebook.com/123456?ref=share"
            );
            assert_eq!(
                validate_external_web_url("http://example.com/a/b").unwrap(),
                "http://example.com/a/b"
            );
            for bad in [
                "",
                "javascript:alert(1)",
                "file:///C:/Windows/win.ini",
                "data:text/html,hi",
                "https://example.com/a b",
                "https://example.com/\"evil",
                "https://",
            ] {
                assert!(
                    validate_external_web_url(bad).is_err(),
                    "should reject external URL {bad:?}"
                );
            }

            // call_open_zalo_pc strictly rejects non-digit / injection thread IDs
            for bad in ["", "abc", "123&exec=calc", "g12345", "123\" --evil"] {
                assert!(
                    app.handle_ui_action(&json!({
                        "action": "call_open_zalo_pc",
                        "thread_id": bad,
                        "kind": 0
                    }))
                    .is_err(),
                    "should reject {bad:?}"
                );
            }

            drop(app);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn media_proxy_url_allowlist_and_http_rejection() {
        // Allowed CDN hosts
        let z1 = validate_media_proxy_url("https://f10-zpg-r.zdn.vn/12345/pic.jpg?v=1").unwrap();
        assert!(z1.is_zalo_cdn);
        assert_eq!(z1.host, "f10-zpg-r.zdn.vn");
        assert_eq!(z1.path_and_query, "/12345/pic.jpg?v=1");

        let z2 = validate_media_proxy_url("https://s120-ava-talk.zadn.vn/a.png").unwrap();
        assert!(z2.is_zalo_cdn);

        let z3 = validate_media_proxy_url("https://chat.zalo.me/img.webp").unwrap();
        assert!(z3.is_zalo_cdn);

        let m1 = validate_media_proxy_url("https://scontent.xx.fbcdn.net/v/t1.jpg").unwrap();
        assert!(!m1.is_zalo_cdn);

        let m2 = validate_media_proxy_url("https://cdn.fbsbx.com/v/t59.gif").unwrap();
        assert!(!m2.is_zalo_cdn);

        // Rejected URLs (non-HTTPS, localhost, private IPs, credentials, ports, foreign domains, suffix spoofing)
        for bad in [
            "",
            "http://f10-zpg-r.zdn.vn/pic.jpg",
            "https://localhost/secret",
            "https://127.0.0.1/secret",
            "https://[::1]/secret",
            "https://169.254.169.254/latest/meta-data",
            "https://evil.example/pic.jpg",
            "https://f10.zdn.vn.evil.com/pic.jpg",
            "https://notzdn.vn/pic.jpg",
            "https://user:pass@f10.zdn.vn/pic.jpg",
            "https://f10.zdn.vn:8443/pic.jpg",
            "https://f10.zdn.vn/pic.jpg#frag",
            "https://f10.zdn.vn/pic.jpg\r\nX-Inject: 1",
        ] {
            assert!(
                validate_media_proxy_url(bad).is_err(),
                "media proxy must reject {bad:?}"
            );
        }

        // Verify live HTTP bridge rejects disallowed /api/media URL with 403 Forbidden
        let dir = std::env::temp_dir().join(format!("chathub-media-http-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let shared: SharedState = Arc::new(Mutex::new(SnapshotCache {
            call_json: Arc::new("{}".into()),
            rev: 1,
            json: Arc::new("{}".to_owned()),
        }));
        let (action_tx, _action_rx) = mpsc::channel::<UiActionRequest>();
        let token = "tok_media_test_456".to_owned();
        let port = start_ui_server(
            dir.clone(),
            dir.clone(),
            token.clone(),
            shared,
            action_tx,
            McallVideoHub::new(),
            0,
        )
        .unwrap();
        let resp = http_roundtrip(
            port,
            &format!(
                "GET /api/media?token={token}&url=http%3A%2F%2F127.0.0.1%2Fsecret HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
            ),
        );
        assert!(resp.starts_with("HTTP/1.1 403"), "expected 403: {resp}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn message_actions_validate_owner_account_and_preserve_drafts() {
        unsafe {
            for platform in ["messenger","zalo"] {
                let dir = std::env::temp_dir().join(format!("chathub-ops-{platform}-{}",std::process::id()));
                std::fs::create_dir_all(&dir).unwrap();
                let (mut app, _) = make_headless_app(dir.clone());
                let (worker, cmds) = spawn_mock_worker(1);
                app.workers.insert(platform.into(), worker);
                for (thread,id,own) in [("42","mine",true),("42","peer",false),("43","other",false)] {
                    app.model.apply(&json!({"event":"message","platform":platform,"account_id":"123",
                        "thread_id":thread,"id":id,"own":own,"sender_id":if own {"123"} else {thread},
                        "text":"abc","timestamp":1710000000000i64})).unwrap();
                }
                let key = format!("{platform}:123:42");
                let mut recall = json!({"action":"recall_message","key":key,"message_id":"mine"});
                assert!(app.handle_ui_action(&recall).is_err());
                app.online.insert(platform.into(),true);
                app.active_accounts.insert(platform.into(),"wrong".into());
                assert!(app.handle_ui_action(&recall).is_err());
                app.active_accounts.insert(platform.into(),"123".into());
                app.handle_ui_action(&recall).unwrap();
                let sent=cmds.try_recv().unwrap();
                assert_eq!(sent["cmd"],"recall_message");
                assert_eq!(sent["message_id"],"mine");
                recall["message_id"]=json!("peer");
                assert!(app.handle_ui_action(&recall).is_err());
                let dst=app.model.find_thread_index(platform,"123","43").unwrap();
                app.model.threads[dst].draft="abc".into();
                app.model.threads[dst].unread_count=3;
                app.handle_ui_action(&json!({"action":"forward","key":key,"message_id":"peer",
                    "text":"abc","to":format!("{platform}:123:43")})).unwrap();
                let sent=cmds.try_recv().unwrap();
                assert_eq!(sent["thread_id"],"43");
                app.model.ack(sent["request_id"].as_str().unwrap(),Some("real"));
                assert_eq!(app.model.threads[dst].draft,"abc");
                assert_eq!(app.model.threads[dst].unread_count,3);
                assert!(app.selected.is_none());
                drop(app);
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    #[test]
    fn send_call_signal_validates_and_forwards_without_polluting_draft_or_messages() {
        unsafe {
            let dir = std::env::temp_dir().join(format!("chathub-p6-sig-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let (mut app, _shared) = make_headless_app(dir.clone());

            let (z_worker, z_cmds) = spawn_mock_worker(1);
            app.workers.insert("zalo".into(), z_worker);
            app.model
                .apply(&json!({
                    "event": "thread", "platform": "zalo", "account_id": "z-self",
                    "thread_id": "777", "thread_type": 0, "title": "Tuấn Minh",
                    "timestamp": 1_710_000_000_000i64
                }))
                .unwrap();
            app.model.threads[0].draft = "Đang gõ dở".into();

            let valid_sig = "[CHATHUB_CALL:v1:j:eyJ0Ijoib2ZmZXIiLCJjaWQiOiJjMSJ9]";

            // Offline rejected
            assert!(
                app.handle_ui_action(&json!({
                    "action": "send_call_signal",
                    "platform": "zalo",
                    "account_id": "z-self",
                    "thread_id": "777",
                    "payload": valid_sig
                }))
                .is_err()
            );

            // Connect Zalo
            app.event(json!({
                "event": "connected", "platform": "zalo", "account_id": "z-self", "_generation": 1
            }));

            // Invalid prefix, oversized (>8192), or newline rejected
            let oversized = format!("[CHATHUB_CALL:v1:{}]", "A".repeat(8200));
            for bad in ["hello", "[CHATHUB_CALL:v1:unclosed", "[CHATHUB_CALL:v1:a\nb]", &oversized] {
                assert!(
                    app.handle_ui_action(&json!({
                        "action": "send_call_signal",
                        "platform": "zalo",
                        "account_id": "z-self",
                        "thread_id": "777",
                        "payload": bad
                    }))
                    .is_err(),
                    "should reject invalid signal"
                );
            }

            // Valid signal forwards as normal worker `send` WITHOUT touching draft or messages
            app.handle_ui_action(&json!({
                "action": "send_call_signal",
                "platform": "zalo",
                "account_id": "z-self",
                "thread_id": "777",
                "payload": valid_sig
            }))
            .unwrap();
            let sent = z_cmds.try_recv().unwrap();
            assert_eq!(sent["cmd"], "send");
            assert_eq!(sent["account_id"], "z-self");
            assert_eq!(sent["thread_id"], "777");
            assert_eq!(sent["thread_type"], 0);
            assert_eq!(sent["text"], valid_sig);
            assert!(sent["request_id"].as_str().unwrap().starts_with("callsig-"));
            assert_eq!(app.model.threads[0].draft, "Đang gõ dở");
            assert!(
                app.model.threads[0].messages.is_empty(),
                "send_call_signal must not inject raw base64 into optimistic thread.messages"
            );

            // Incoming live call signal masks snippet cleanly while preserving raw message text
            app.event(json!({
                "event": "message", "platform": "zalo", "account_id": "z-self",
                "thread_id": "777", "id": "in-sig-1", "sender": "Tuấn Minh",
                "text": valid_sig, "timestamp": 1_710_000_005_000i64, "_generation": 1
            }));
            assert_eq!(app.model.threads[0].snippet, "📞 Cuộc gọi P2P ChatHub");
            assert_eq!(app.model.threads[0].messages[0].text, valid_sig);

            drop(app);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
