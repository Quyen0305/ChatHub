//! Windows desktop and asynchronous Media Foundation camera capture.
use crate::h264::{
    bgra_to_yuv420_and_rgb24_bilinear, nv12_to_yuv420_bilinear, yuv420_to_rgb24,
    yuy2_to_yuv420_bilinear,
};
use std::{
    ffi::c_void,
    ptr,
    sync::mpsc::{self, Receiver, SyncSender},
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, RECT},
        Graphics::Gdi::*,
        Media::MediaFoundation::*,
        System::Com::*,
        UI::WindowsAndMessaging::*,
    },
    core::{BOOL, HRESULT, Ref, implement},
};

#[link(name = "user32")]
unsafe extern "system" {
    fn PrintWindow(hwnd: *mut c_void, hdc: *mut c_void, flags: u32) -> i32;
}
const PW_RENDERFULLCONTENT: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenSource {
    Desktop,
    VirtualDesktop,
    Monitor(usize),
    Window(isize),
}

impl ScreenSource {
    pub fn parse(raw: &str) -> Self {
        let s = raw.trim();
        if s.eq_ignore_ascii_case("virtual") {
            return Self::VirtualDesktop;
        }
        if let Some(rest) = s.strip_prefix("monitor:") {
            if let Ok(idx) = rest.parse::<usize>() {
                return Self::Monitor(idx);
            }
        }
        if let Some(rest) = s.strip_prefix("window:") {
            let parsed = if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X"))
            {
                usize::from_str_radix(hex, 16).ok()
            } else {
                rest.parse::<usize>().ok()
            };
            if let Some(v) = parsed.filter(|&v| v != 0) {
                return Self::Window(v as isize);
            }
        }
        Self::Desktop
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenCaptureSpec {
    pub source: ScreenSource,
    pub max_width: u32,
    pub max_height: u32,
    pub fps: u32,
}

impl ScreenCaptureSpec {
    /// Parses `"<source>[@<preset>]"` where `<preset>` is e.g. `1080p60`, `1080p30`, `720p60`, `720p30`.
    /// Defaults to `1920x1080 @ 30fps`.
    pub fn parse(raw: &str) -> Self {
        let s = raw.trim();
        let (src_part, preset) = match s.rsplit_once('@') {
            Some((left, right)) => (left, right.trim().to_ascii_lowercase()),
            None => (s, String::new()),
        };
        let (max_width, max_height, fps) = match preset.as_str() {
            "1080p60" => (1920, 1080, 60),
            "1080p30" => (1920, 1080, 30),
            "720p60" => (1280, 720, 60),
            "720p30" => (1280, 720, 30),
            _ => (1920, 1080, 30),
        };
        Self {
            source: ScreenSource::parse(src_part),
            max_width,
            max_height,
            fps,
        }
    }
}

unsafe extern "system" fn collect_monitor_rect(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let list = unsafe { &mut *(data.0 as *mut Vec<(RECT, bool)>) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(hmon, &mut info).as_bool() } {
        list.push((info.rcMonitor, (info.dwFlags & MONITORINFOF_PRIMARY) != 0));
    }
    BOOL(1)
}

fn enumerate_monitor_rects() -> Vec<(RECT, bool)> {
    let mut list: Vec<(RECT, bool)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor_rect),
            LPARAM((&mut list as *mut Vec<(RECT, bool)>) as isize),
        );
    }
    list.sort_by_key(|(r, primary)| (!*primary, r.left, r.top));
    list
}

pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub yuv420: Vec<u8>,
    pub rgb24: Vec<u8>,
}
// Zalo negotiates one H.264 stream. Reserve a strip beside the desktop
// for the camera so it never covers a control or the pointer.
impl VideoFrame {
    pub fn append_camera(&mut self, camera: &Self, strip: u32) {
        let (w, h) = (self.width, self.height);
        let (tw, th) = target_size(camera.width, camera.height, strip, h);
        let mut combined = Vec::with_capacity(((w + strip) * h * 3 / 2) as usize);
        let (mut screen_base, mut cam_base) = (0, 0);
        for div in [1, 2, 2] {
            let (sw, sh) = (camera.width / div, camera.height / div);
            let (dw, dh) = (w / div, h / div);
            let (width, height) = (tw / div, th / div);
            let x = ((strip - tw) / 2 & !1) / div;
            let y = ((h - th) / 2 & !1) / div;
            for row in 0..dh {
                let start = (screen_base + row * dw) as usize;
                combined.extend_from_slice(&self.yuv420[start..start + dw as usize]);
                let offset = combined.len() + x as usize;
                combined.resize(combined.len() + (strip / div) as usize, if div == 1 { 16 } else { 128 });
                if row < y || row >= y + height { continue; }
                let src = cam_base + (row - y) * sh / height * sw;
                for col in 0..width {
                    combined[offset + col as usize] = camera.yuv420[(src + col * sw / width) as usize];
                }
            }
            screen_base += dw * dh;
            cam_base += sw * sh;
        }
        self.width += strip;
        self.yuv420 = combined;
    }
}

fn target_size(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let scale = (max_w as f64 / w as f64)
        .min(max_h as f64 / h as f64)
        .min(1.0);
    (
        ((w as f64 * scale) as u32 & !1).max(2),
        ((h as f64 * scale) as u32 & !1).max(2),
    )
}
pub struct ScreenCapturer {
    kind: ScreenSource,
    max_width: u32,
    max_height: u32,
    source: HDC,
    memory: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    origin_x: i32,
    origin_y: i32,
    width: u32,
    height: u32,
}
impl ScreenCapturer {
    pub fn new(spec: ScreenCaptureSpec) -> Result<Self, String> {
        unsafe {
            let source = GetDC(None);
            if source.0.is_null() {
                return Err("desktop DC unavailable".into());
            }
            let memory = CreateCompatibleDC(Some(source));
            if memory.0.is_null() {
                let _ = ReleaseDC(None, source);
                return Err("desktop memory DC unavailable".into());
            }
            let mut cap = Self {
                kind: spec.source,
                max_width: spec.max_width.clamp(320, 1920) & !1,
                max_height: spec.max_height.clamp(240, 1080) & !1,
                source,
                memory,
                bitmap: HBITMAP::default(),
                old: HGDIOBJ::default(),
                bits: ptr::null_mut(),
                origin_x: 0,
                origin_y: 0,
                width: 0,
                height: 0,
            };
            let (ox, oy, w, h) = cap.resolve_bounds()?;
            cap.origin_x = ox;
            cap.origin_y = oy;
            cap.ensure_surface(w, h)?;
            Ok(cap)
        }
    }

    fn resolve_bounds(&self) -> Result<(i32, i32, u32, u32), String> {
        unsafe {
            match self.kind {
                ScreenSource::VirtualDesktop => {
                    let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
                    let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
                    let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
                    let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
                    if w < 2 || h < 2 || w > 16384 || h > 16384 {
                        return Err("invalid virtual desktop size".into());
                    }
                    Ok((x, y, w as u32, h as u32))
                }
                ScreenSource::Monitor(idx) => {
                    let monitors = enumerate_monitor_rects();
                    if let Some((rc, _)) = monitors.get(idx) {
                        let w = rc.right - rc.left;
                        let h = rc.bottom - rc.top;
                        if w >= 2 && h >= 2 && w <= 16384 && h <= 16384 {
                            return Ok((rc.left, rc.top, w as u32, h as u32));
                        }
                    }
                    Err("selected monitor is unavailable".into())
                }
                ScreenSource::Window(raw_hwnd) => {
                    let hwnd = HWND(raw_hwnd as *mut c_void);
                    if !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() {
                        return Err("selected window is no longer visible".into());
                    }
                    if IsIconic(hwnd).as_bool() {
                        return Err("selected window is minimized".into());
                    }
                    let mut rc = RECT::default();
                    GetWindowRect(hwnd, &mut rc).map_err(|_| "window rect unavailable")?;
                    let w = rc.right - rc.left;
                    let h = rc.bottom - rc.top;
                    if w < 2 || h < 2 || w > 16384 || h > 16384 {
                        return Err("invalid window size".into());
                    }
                    Ok((rc.left, rc.top, w as u32, h as u32))
                }
                ScreenSource::Desktop => {
                    let w = GetSystemMetrics(SM_CXSCREEN);
                    let h = GetSystemMetrics(SM_CYSCREEN);
                    if w < 2 || h < 2 || w > 16384 || h > 16384 {
                        return Err("invalid desktop size".into());
                    }
                    Ok((0, 0, w as u32, h as u32))
                }
            }
        }
    }

    fn ensure_surface(&mut self, w: u32, h: u32) -> Result<(), String> {
        if self.width == w && self.height == h && !self.bitmap.0.is_null() && !self.bits.is_null() {
            return Ok(());
        }
        unsafe {
            if !self.old.0.is_null() && self.old.0 as isize != -1 {
                let _ = SelectObject(self.memory, self.old);
                self.old = HGDIOBJ::default();
            }
            if !self.bitmap.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
                self.bitmap = HBITMAP::default();
            }
            self.bits = ptr::null_mut();
            let mut info = BITMAPINFO::default();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let mut bits = ptr::null_mut();
            self.bitmap = CreateDIBSection(Some(self.source), &info, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|_| "desktop bitmap creation failed")?;
            self.bits = bits.cast();
            self.old = SelectObject(self.memory, HGDIOBJ(self.bitmap.0));
            if self.old.0.is_null() || self.old.0 as isize == -1 || self.bits.is_null() {
                return Err("desktop bitmap selection failed".into());
            }
            self.width = w;
            self.height = h;
            Ok(())
        }
    }

    fn draw_pointer(&self) {
        unsafe {
            let mut cursor = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
            if GetCursorInfo(&mut cursor).is_err() || cursor.flags != CURSOR_SHOWING { return; }
            let pos = cursor.ptScreenPos;
            let (x, y) = (pos.x - self.origin_x, pos.y - self.origin_y);
            if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 { return; }
            if let ScreenSource::Window(hwnd) = self.kind
                && GetAncestor(WindowFromPoint(pos), GA_ROOT).0 as isize != hwnd { return; }
            let icon = HICON(cursor.hCursor.0);
            let mut info = ICONINFO::default();
            if GetIconInfo(icon, &mut info).is_err() { return; }
            let _ = DrawIconEx(self.memory, x - info.xHotspot as i32, y - info.yHotspot as i32,
                icon, 0, 0, 0, None, DI_NORMAL);
            for bmp in [info.hbmMask, info.hbmColor] {
                if !bmp.0.is_null() { let _ = DeleteObject(HGDIOBJ(bmp.0)); }
            }
        }
    }

    pub fn capture(&mut self, with_camera: bool) -> Result<VideoFrame, String> {
        unsafe {
            if let ScreenSource::Window(raw_hwnd) = self.kind {
                let (ox, oy, w, h) = self.resolve_bounds()?;
                self.origin_x = ox;
                self.origin_y = oy;
                self.ensure_surface(w, h)?;
                let ok = PrintWindow(raw_hwnd as *mut c_void, self.memory.0, PW_RENDERFULLCONTENT)
                    != 0
                    || PrintWindow(raw_hwnd as *mut c_void, self.memory.0, 0) != 0;
                if !ok {
                    return Err("window capture failed".into());
                }
            } else {
                BitBlt(
                    self.memory,
                    0,
                    0,
                    self.width as i32,
                    self.height as i32,
                    Some(self.source),
                    self.origin_x,
                    self.origin_y,
                    SRCCOPY,
                )
                .map_err(|_| "desktop capture failed")?;
            }
            self.draw_pointer();
            let _ = GdiFlush();
            let src = std::slice::from_raw_parts(
                self.bits,
                self.width as usize * self.height as usize * 4,
            );
            let max_width = if with_camera { self.max_width * 5 / 6 } else { self.max_width };
            let (width, height) = target_size(self.width, self.height, max_width, self.max_height);
            let (yuv420, rgb24) =
                bgra_to_yuv420_and_rgb24_bilinear(src, self.width, self.height, width, height)?;
            Ok(VideoFrame {
                width,
                height,
                yuv420,
                rgb24,
            })
        }
    }
}
impl Drop for ScreenCapturer {
    fn drop(&mut self) {
        unsafe {
            if !self.old.0.is_null() && self.old.0 as isize != -1 {
                let _ = SelectObject(self.memory, self.old);
            }
            if !self.bitmap.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            }
            if !self.memory.0.is_null() {
                let _ = DeleteDC(self.memory);
            }
            if !self.source.0.is_null() {
                let _ = ReleaseDC(None, self.source);
            }
        }
    }
}
struct MfRuntime;
impl MfRuntime {
    fn new() -> Result<Self, String> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(|_| "camera COM initialization failed")?;
            if MFStartup(MF_VERSION, 0).is_err() {
                CoUninitialize();
                return Err("Media Foundation startup failed".into());
            }
            Ok(Self)
        }
    }
}
impl Drop for MfRuntime {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}
struct Devices {
    ptr: *mut Option<IMFActivate>,
    len: u32,
}
impl Drop for Devices {
    fn drop(&mut self) {
        unsafe {
            if !self.ptr.is_null() {
                for i in 0..self.len as usize {
                    ptr::drop_in_place(self.ptr.add(i));
                }
                CoTaskMemFree(Some(self.ptr.cast()));
            }
        }
    }
}
#[implement(IMFSourceReaderCallback)]
struct CameraCallback {
    tx: SyncSender<Result<(u32, Option<IMFSample>), String>>,
}
impl IMFSourceReaderCallback_Impl for CameraCallback_Impl {
    fn OnReadSample(
        &self,
        status: HRESULT,
        _stream: u32,
        flags: u32,
        _timestamp: i64,
        sample: Ref<'_, IMFSample>,
    ) -> windows::core::Result<()> {
        let result = if status.is_err() {
            Err("camera read failed (camera unavailable or busy)".into())
        } else {
            Ok((flags, sample.as_ref().cloned()))
        };
        let _ = self.tx.try_send(result);
        Ok(())
    }
    fn OnFlush(&self, _stream: u32) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnEvent(&self, _stream: u32, _event: Ref<'_, IMFMediaEvent>) -> windows::core::Result<()> {
        Ok(())
    }
}
pub struct CameraCapturer {
    reader: Option<IMFSourceReader>,
    source: Option<IMFMediaSource>,
    rx: Receiver<Result<(u32, Option<IMFSample>), String>>,
    pending: bool,
    _runtime: MfRuntime,
}
impl CameraCapturer {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let runtime = MfRuntime::new()?;
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1).map_err(|_| "camera attributes failed")?;
            let attrs = attrs.ok_or("camera attributes unavailable")?;
            attrs
                .SetGUID(
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
                )
                .map_err(|_| "camera source type failed")?;
            let mut devices = Devices {
                ptr: ptr::null_mut(),
                len: 0,
            };
            MFEnumDeviceSources(&attrs, &mut devices.ptr, &mut devices.len)
                .map_err(|_| "camera enumeration failed")?;
            if devices.len == 0 || devices.ptr.is_null() {
                return Err("no webcam found".into());
            }
            let activate = (*devices.ptr).as_ref().ok_or("camera unavailable")?;
            let source: IMFMediaSource = activate
                .ActivateObject()
                .map_err(|_| "camera unavailable or busy")?;
            let (tx, rx) = mpsc::sync_channel(2);
            let mut cap = Self {
                reader: None,
                source: Some(source),
                rx,
                pending: false,
                _runtime: runtime,
            };
            let callback: IMFSourceReaderCallback = CameraCallback { tx }.into();
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 2).map_err(|_| "camera reader attributes failed")?;
            let attrs = attrs.ok_or("camera reader attributes unavailable")?;
            attrs
                .SetUnknown(&MF_SOURCE_READER_ASYNC_CALLBACK, &callback)
                .map_err(|_| "camera callback setup failed")?;
            let reader = MFCreateSourceReaderFromMediaSource(cap.source.as_ref().unwrap(), &attrs)
                .map_err(|_| "camera reader unavailable or busy")?;
            reader
                .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
                .map_err(|_| "camera stream selection failed")?;
            let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            reader
                .SetStreamSelection(stream, true)
                .map_err(|_| "camera video selection failed")?;
            let mut selected = false;
            // Select the sharpest native format at >=20fps closest to 1280x720 (HD).
            // Penalize low-fps modes (<20fps) heavily so USB 2.0 webcams stay fluid.
            let mut best = None;
            for index in 0..256 {
                let Ok(ty) = reader.GetNativeMediaType(stream, index) else {
                    break;
                };
                let Ok(sub) = ty.GetGUID(&MF_MT_SUBTYPE) else {
                    continue;
                };
                if sub != MFVideoFormat_NV12
                    && sub != MFVideoFormat_YUY2
                    && sub != MFVideoFormat_RGB32
                {
                    continue;
                }
                let Ok(size) = ty.GetUINT64(&MF_MT_FRAME_SIZE) else {
                    continue;
                };
                let w = (size >> 32) as u32;
                let h = size as u32;
                if w < 2 || h < 2 || w % 2 != 0 || h % 2 != 0 || w > 4096 || h > 4096 {
                    continue;
                }
                let fps = ty
                    .GetUINT64(&MF_MT_FRAME_RATE)
                    .ok()
                    .and_then(|r| {
                        let num = (r >> 32) as u32;
                        let den = (r & 0xFFFF_FFFF) as u32;
                        (den > 0).then_some(num as f64 / den as f64)
                    })
                    .unwrap_or(30.0);
                let fps_penalty: u64 = if fps >= 24.0 {
                    0
                } else if fps >= 18.0 {
                    400
                } else {
                    50_000
                };
                let fmt_bonus: u64 = if sub == MFVideoFormat_NV12 {
                    0
                } else if sub == MFVideoFormat_YUY2 {
                    10
                } else {
                    20
                };
                let score = fps_penalty
                    + fmt_bonus
                    + (w as i64 - 1280).unsigned_abs()
                    + (h as i64 - 720).unsigned_abs();
                if best.as_ref().is_none_or(|(s, _)| score < *s) {
                    best = Some((score, ty));
                }
            }
            if let Some((_, ty)) = best {
                selected = reader.SetCurrentMediaType(stream, None, &ty).is_ok();
            }
            cap.reader = Some(reader);
            if !selected {
                return Err("webcam has no supported RGB32/NV12/YUY2 mode".into());
            }
            Ok(cap)
        }
    }
    pub fn capture(&mut self, wait: Duration) -> Result<Option<VideoFrame>, String> {
        unsafe {
            let reader = self.reader.as_ref().ok_or("camera closed")?;
            let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            if !self.pending {
                reader
                    .ReadSample(stream, 0, None, None, None, None)
                    .map_err(|_| "camera request failed")?;
                self.pending = true;
            }
            let result = match self.rx.recv_timeout(wait) {
                Ok(v) => v,
                Err(mpsc::RecvTimeoutError::Timeout) => return Ok(None),
                Err(_) => return Err("camera callback stopped".into()),
            };
            self.pending = false;
            let (flags, sample) = result?;
            if flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32 != 0 {
                return Err("camera stream stopped".into());
            }
            let Some(sample) = sample else {
                return Ok(None);
            };
            let ty = reader
                .GetCurrentMediaType(stream)
                .map_err(|_| "camera media type unavailable")?;
            let sub = ty
                .GetGUID(&MF_MT_SUBTYPE)
                .map_err(|_| "camera subtype unavailable")?;
            let size = ty
                .GetUINT64(&MF_MT_FRAME_SIZE)
                .map_err(|_| "camera dimensions unavailable")?;
            let sw = (size >> 32) as u32;
            let sh = size as u32;
            if sw < 2 || sh < 2 || sw % 2 != 0 || sh % 2 != 0 || sw > 4096 || sh > 4096 {
                return Err("invalid camera dimensions".into());
            }
            let bytes_per_row = if sub == MFVideoFormat_RGB32 {
                sw * 4
            } else if sub == MFVideoFormat_YUY2 {
                sw * 2
            } else if sub == MFVideoFormat_NV12 {
                sw
            } else {
                return Err("unsupported camera format".into());
            };
            let stride = ty
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map(|v| v as i32)
                .unwrap_or(bytes_per_row as i32);
            if sub == MFVideoFormat_NV12 && stride < 0 {
                return Err("invalid NV12 stride".into());
            }
            if stride.unsigned_abs() < bytes_per_row || stride.unsigned_abs() > 65536 {
                return Err("invalid camera stride".into());
            }
            let buffer = sample
                .ConvertToContiguousBuffer()
                .map_err(|_| "camera buffer unavailable")?;
            let mut data = ptr::null_mut();
            let mut len = 0;
            buffer
                .Lock(&mut data, None, Some(&mut len))
                .map_err(|_| "camera buffer lock failed")?;
            // Unlock on all conversion/error paths.
            let result = (|| {
                if data.is_null() {
                    return Err("empty camera buffer".into());
                }
                let rows = if sub == MFVideoFormat_NV12 {
                    sh as usize * 3 / 2
                } else {
                    sh as usize
                };
                if (len as usize) < stride.unsigned_abs() as usize * rows {
                    return Err("short camera buffer".into());
                }
                let raw = std::slice::from_raw_parts(data, len as usize);
                let mut packed = Vec::with_capacity(bytes_per_row as usize * rows);
                for row in 0..rows {
                    let r = if stride < 0 { rows - 1 - row } else { row };
                    let off = r * stride.unsigned_abs() as usize;
                    packed.extend_from_slice(&raw[off..off + bytes_per_row as usize]);
                }
                let (width, height) = target_size(sw, sh, 1280, 720);
                let (yuv420, rgb24) = if sub == MFVideoFormat_RGB32 {
                    bgra_to_yuv420_and_rgb24_bilinear(&packed, sw, sh, width, height)?
                } else {
                    let yuv = if sub == MFVideoFormat_NV12 {
                        nv12_to_yuv420_bilinear(&packed, sw, sh, width, height)?
                    } else {
                        yuy2_to_yuv420_bilinear(&packed, sw, sh, width, height)?
                    };
                    let rgb = yuv420_to_rgb24(&yuv, width, height)?;
                    (yuv, rgb)
                };
                Ok(Some(VideoFrame {
                    width,
                    height,
                    yuv420,
                    rgb24,
                }))
            })();
            let _ = buffer.Unlock();
            result
        }
    }
}
impl Drop for CameraCapturer {
    fn drop(&mut self) {
        unsafe {
            if let Some(reader) = self.reader.take() {
                let _ = reader.Flush(MF_SOURCE_READER_ALL_STREAMS.0 as u32);
                drop(reader);
            }
            if let Some(source) = self.source.take() {
                let _ = source.Shutdown();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a visible Windows cursor"]
    fn windows_pointer_draws_into_capture_surface() {
        let cap = ScreenCapturer::new(ScreenCaptureSpec::parse("virtual")).unwrap();
        unsafe {
            let len = cap.width as usize * cap.height as usize * 4;
            ptr::write_bytes(cap.bits, 127, len);
            cap.draw_pointer();
            let _ = GdiFlush();
            assert!(std::slice::from_raw_parts(cap.bits, len).iter().any(|&v| v != 127));
        }
    }
    #[test]
    fn camera_strip_preserves_every_screen_pixel() {
        let frame = |w, h, color| VideoFrame {
            width: w, height: h, yuv420: vec![color; (w*h*3/2) as usize],
            rgb24: vec![color; (w*h*3) as usize],
        };
        for (w,h) in [(640,360),(360,640),(34,34),(2,2)] {
            let mut screen = frame(w,h,20);
            let cam = frame(320, 240, 180);
            screen.append_camera(&cam, 64);
            assert_eq!(screen.yuv420[0], 20);
            assert_eq!(screen.width, w + 64);
            assert_eq!(screen.yuv420.len(), ((w+64)*h*3/2) as usize);
            assert!(screen.yuv420.contains(&180));
            for row in screen.yuv420[..((w+64)*h) as usize].chunks_exact((w+64) as usize) {
                assert!(row[..w as usize].iter().all(|&pixel| pixel == 20));
            }
            assert!(screen.rgb24.iter().all(|&v| v == 20));
            assert!(cam.yuv420.iter().all(|&v| v == 180));
        }
    }
    #[test]
    fn aspect_ratio_even_bounds() {
        for (w, h, mw, mh) in [
            (1920, 1080, 1280, 720),
            (2560, 1440, 1280, 720),
            (1920, 1200, 1280, 720),
            (1080, 1920, 640, 360),
            (640, 480, 640, 360),
            (320, 240, 640, 360),
        ] {
            let (ow, oh) = target_size(w, h, mw, mh);
            assert!(ow <= mw && oh <= mh);
            assert!(ow <= w && oh <= h);
            assert_eq!(ow % 2, 0);
            assert_eq!(oh % 2, 0);
            assert!((ow as f64 / oh as f64 - w as f64 / h as f64).abs() < 0.02);
        }
        assert_eq!(target_size(1920, 1080, 1280, 720), (1280, 720));
    }

    #[test]
    fn screen_source_parsing_variants() {
        assert_eq!(ScreenSource::parse(""), ScreenSource::Desktop);
        assert_eq!(ScreenSource::parse("desktop"), ScreenSource::Desktop);
        assert_eq!(ScreenSource::parse("virtual"), ScreenSource::VirtualDesktop);
        assert_eq!(ScreenSource::parse("monitor:0"), ScreenSource::Monitor(0));
        assert_eq!(ScreenSource::parse("monitor:2"), ScreenSource::Monitor(2));
        assert_eq!(
            ScreenSource::parse("window:0x1a2b"),
            ScreenSource::Window(0x1a2b)
        );
        assert_eq!(ScreenSource::parse("window:0"), ScreenSource::Desktop);
        assert_eq!(ScreenSource::parse("invalid"), ScreenSource::Desktop);

        let s1 = ScreenCaptureSpec::parse("monitor:0@1080p60");
        assert_eq!(s1.source, ScreenSource::Monitor(0));
        assert_eq!((s1.max_width, s1.max_height, s1.fps), (1920, 1080, 60));

        let s2 = ScreenCaptureSpec::parse("window:0x1a2b@1080p30");
        assert_eq!(s2.source, ScreenSource::Window(0x1a2b));
        assert_eq!((s2.max_width, s2.max_height, s2.fps), (1920, 1080, 30));

        let s3 = ScreenCaptureSpec::parse("virtual@720p60");
        assert_eq!(s3.source, ScreenSource::VirtualDesktop);
        assert_eq!((s3.max_width, s3.max_height, s3.fps), (1280, 720, 60));

        let s4 = ScreenCaptureSpec::parse("monitor:1");
        assert_eq!(s4.source, ScreenSource::Monitor(1));
        assert_eq!((s4.max_width, s4.max_height, s4.fps), (1920, 1080, 30));
    }
}
