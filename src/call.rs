use serde_json::{Map, Value, json};
use std::{
    collections::VecDeque,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const INCOMING_CALL_TTL: Duration = Duration::from_secs(60);
pub const MAX_CALL_LOG_ENTRIES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallMode {
    Audio,
    Video,
}

impl CallMode {
    pub fn parse(raw: Option<&str>) -> Result<Self, &'static str> {
        match raw {
            None | Some("") | Some("audio") => Ok(Self::Audio),
            Some("video") => Ok(Self::Video),
            Some(_) => Err("Chế độ cuộc gọi không hợp lệ."),
        }
    }

    pub fn from_event(mode: Option<&str>, video_flag: Option<bool>) -> Self {
        if mode == Some("video") || video_flag == Some(true) {
            Self::Video
        } else {
            Self::Audio
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Video => "video",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallState {
    Ringing,
    Connecting,
    Open,
    Ended,
    Missed,
    Rejected,
    Failed,
}

impl CallState {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ringing" => Some(Self::Ringing),
            "connecting" => Some(Self::Connecting),
            "open" | "connected" | "ongoing" => Some(Self::Open),
            "ended" => Some(Self::Ended),
            "missed" => Some(Self::Missed),
            "rejected" => Some(Self::Rejected),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Ended | Self::Missed | Self::Rejected | Self::Failed
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ringing => "ringing",
            Self::Connecting => "connecting",
            Self::Open => "open",
            Self::Ended => "ended",
            Self::Missed => "missed",
            Self::Rejected => "rejected",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallCapabilities {
    pub can_start: bool,
    pub can_answer_in_app: bool,
    pub can_reject: bool,
    pub has_incoming_ring: bool,
}

impl CallCapabilities {
    pub fn to_json(self) -> Value {
        json!({
            "can_start": self.can_start,
            "can_answer_in_app": self.can_answer_in_app,
            "can_reject": self.can_reject,
            "has_incoming_ring": self.has_incoming_ring,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallTarget {
    pub platform: String,
    pub account_id: String,
    pub thread_id: String,
    pub thread_kind: u32,
    pub title: String,
    pub avatar_url: String,
}

#[derive(Clone, Debug)]
pub struct IncomingCall {
    pub log_thread_id: String,
    pub platform: String,
    pub account_id: String,
    pub thread_id: String,
    pub call_id: String,
    pub caller: String,
    pub caller_avatar: String,
    pub mode: CallMode,
    pub call_url: String,
    pub timestamp: i64,
    pub state: CallState,
    pub expires_at: Instant,
}

impl IncomingCall {
    pub fn to_json(&self) -> Value {
        json!({
            "platform": self.platform,
            "account_id": self.account_id,
            "thread_id": self.thread_id,
            "call_id": self.call_id,
            "caller": self.caller,
            "caller_avatar": self.caller_avatar,
            "mode": self.mode.as_str(),
            "call_url": self.call_url,
            "timestamp": self.timestamp,
            "state": self.state.as_str(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct ActiveCall {
    pub log_thread_id: String,
    pub outgoing: bool,
    pub platform: String,
    pub account_id: String,
    pub thread_id: String,
    pub call_id: String,
    pub title: String,
    pub avatar_url: String,
    pub mode: CallMode,
    pub started_at: i64,
    pub state: CallState,
    pub muted: bool,
    pub camera_enabled: bool,
    pub screen_sharing: bool,
    pub screen_source: String,
    pub remote_video_url: String,
    pub local_video_url: String,
    pub screen_video_url: String,
    pub status_note: String,
}

impl ActiveCall {
    pub fn to_json(&self) -> Value {
        json!({
            "platform": self.platform,
            "account_id": self.account_id,
            "thread_id": self.thread_id,
            "call_id": self.call_id,
            "title": self.title,
            "avatar_url": self.avatar_url,
            "mode": self.mode.as_str(),
            "started_at": self.started_at,
            "state": self.state.as_str(),
            "muted": self.muted,
            "camera_enabled": self.camera_enabled,
            "screen_sharing": self.screen_sharing,
            "screen_source": self.screen_source,
            "remote_video_url": self.remote_video_url,
            "local_video_url": self.local_video_url,
            "screen_video_url": self.screen_video_url,
            "status_note": self.status_note,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallLogEntry {
    pub account_id: String,
    pub outgoing: bool,
    pub duration_sec: u64,
    pub platform: String,
    pub thread_id: String,
    pub call_id: String,
    pub mode: CallMode,
    pub state: CallState,
    pub timestamp: i64,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CallEffect {
    WorkerCommand { platform: String, command: Value },
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CallLaunch {
    pub effect: CallEffect,
    pub state: CallState,
    pub status_note: String,
    pub banner: String,
}

pub trait CallHost {
    fn is_online(&self, platform: &str) -> bool;
    fn send_worker(&mut self, platform: &str, command: &Value) -> Result<(), String>;
}

pub trait CallProvider: Send + Sync {
    fn platform(&self) -> &'static str;
    fn capabilities(&self) -> CallCapabilities;
    fn sanitize_call_url(&self, _url: &str) -> String {
        String::new()
    }
    fn start(
        &self,
        target: &CallTarget,
        mode: CallMode,
        online: bool,
    ) -> Result<CallLaunch, String>;
    fn answer(
        &self,
        call: &IncomingCall,
        target: &CallTarget,
        online: bool,
    ) -> Result<CallLaunch, String>;
    fn reject(&self, call: &IncomingCall) -> Result<CallEffect, String>;
    fn end(&self, _call: &ActiveCall) -> Result<CallEffect, String> {
        Ok(CallEffect::None)
    }
    fn set_mute(&self, _call: &ActiveCall, _muted: bool) -> Result<CallEffect, String> {
        Ok(CallEffect::None)
    }
    fn set_camera(&self, _call: &ActiveCall, _enabled: bool) -> Result<CallEffect, String> {
        Ok(CallEffect::None)
    }
    fn set_screen_share(
        &self,
        _call: &ActiveCall,
        _enabled: bool,
        _source: Option<&str>,
    ) -> Result<CallEffect, String> {
        Ok(CallEffect::None)
    }
}

pub fn sanitize_screen_source(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() || s.len() > 64 {
        return String::new();
    }
    let (base_raw, preset) = match s.rsplit_once('@') {
        Some((left, right)) => {
            let p = right.trim().to_ascii_lowercase();
            let valid_preset = match p.as_str() {
                "1080p60" | "1080p30" | "720p60" | "720p30" => Some(p),
                _ => None,
            };
            (left.trim(), valid_preset)
        }
        None => (s, None),
    };
    let clean_base = if base_raw.eq_ignore_ascii_case("desktop")
        || base_raw.eq_ignore_ascii_case("virtual")
    {
        base_raw.to_ascii_lowercase()
    } else if let Some(rest) = base_raw.strip_prefix("monitor:")
        && !rest.is_empty()
        && rest.len() <= 3
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        format!("monitor:{rest}")
    } else if let Some(rest) = base_raw.strip_prefix("window:0x")
        && !rest.is_empty()
        && rest.len() <= 16
        && rest.bytes().all(|b| b.is_ascii_hexdigit())
    {
        format!("window:0x{}", rest.to_ascii_lowercase())
    } else {
        return String::new();
    };
    match preset {
        Some(p) => format!("{clean_base}@{p}"),
        None => clean_base,
    }
}

pub fn is_allowed_local_video_url(url: &str) -> bool {
    if url.is_empty()
        || url.len() > 512
        || url
            .bytes()
            .any(|b| b < 0x20 || b == 0x7f || b == b'"' || b == b'\'' || b == b' ' || b == b'<')
    {
        return false;
    }
    let Some(rest) = url.strip_prefix("http://127.0.0.1:") else {
        return false;
    };
    let port_end = rest.find('/').unwrap_or(rest.len());
    let port_str = &rest[..port_end];
    !port_str.is_empty()
        && port_str.bytes().all(|b| b.is_ascii_digit())
        && port_str.parse::<u16>().is_ok_and(|p| p > 0)
}

pub fn is_allowed_messenger_call_url(url: &str) -> bool {
    if url.is_empty()
        || url.len() > 2048
        || url
            .bytes()
            .any(|b| b < 0x20 || b == 0x7f || b == b'"' || b == b'\'' || b == b' ')
    {
        return false;
    }
    url.starts_with("https://www.facebook.com/") || url.starts_with("https://www.messenger.com/")
}

pub fn build_zalo_call_uri(thread_id: &str, thread_kind: u32) -> Result<String, String> {
    if thread_id.is_empty()
        || thread_id.len() > 32
        || !thread_id.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("Mã hội thoại Zalo không hợp lệ để mở Zalo PC.".to_owned());
    }
    if thread_kind == 1 {
        Ok(format!("zalo://conversation?id=g{thread_id}"))
    } else {
        Ok(format!("zalo://conversation?id={thread_id}"))
    }
}

pub struct MessengerProvider;

impl CallProvider for MessengerProvider {
    fn platform(&self) -> &'static str {
        "messenger"
    }

    fn capabilities(&self) -> CallCapabilities {
        CallCapabilities {
            can_start: true,
            can_answer_in_app: true,
            can_reject: true,
            has_incoming_ring: true,
        }
    }

    fn sanitize_call_url(&self, url: &str) -> String {
        if is_allowed_messenger_call_url(url) {
            url.to_owned()
        } else {
            String::new()
        }
    }

    fn start(
        &self,
        target: &CallTarget,
        mode: CallMode,
        online: bool,
    ) -> Result<CallLaunch, String> {
        if target.thread_id.is_empty() {
            return Err("Thiếu thông tin hội thoại Messenger để gọi.".to_owned());
        }
        if !online {
            return Err("Messenger chưa kết nối. Hãy đăng nhập trước khi gọi điện.".to_owned());
        }
        Ok(CallLaunch {
            effect: CallEffect::WorkerCommand {
                platform: "messenger".to_owned(),
                command: json!({
                    "cmd": "open_call",
                    "account_id": target.account_id,
                    "thread_id": target.thread_id,
                    "thread_type": target.thread_kind,
                    "mode": mode.as_str(),
                }),
            },
            state: CallState::Connecting,
            status_note: if mode == CallMode::Video {
                "Đang kết nối cuộc gọi video Messenger trong ChatHub…".to_owned()
            } else {
                "Đang kết nối cuộc gọi thoại Messenger trong ChatHub…".to_owned()
            },
            banner: if mode == CallMode::Video {
                "Đang gọi video Messenger trong ChatHub…".to_owned()
            } else {
                "Đang gọi thoại Messenger trong ChatHub…".to_owned()
            },
        })
    }

    fn answer(
        &self,
        call: &IncomingCall,
        target: &CallTarget,
        online: bool,
    ) -> Result<CallLaunch, String> {
        if target.thread_id.is_empty() {
            return Err("Thiếu thông tin hội thoại Messenger.".to_owned());
        }
        if !online {
            return Err("Messenger chưa kết nối để nhận cuộc gọi.".to_owned());
        }
        let mut command = json!({
            "cmd": "open_call",
            "incoming": true,
            "account_id": call.account_id,
            "thread_id": call.thread_id,
            "thread_type": target.thread_kind,
            "mode": call.mode.as_str(),
            "call_id": call.call_id,
        });
        if !call.call_url.is_empty() {
            command["call_url"] = json!(call.call_url);
        }
        Ok(CallLaunch {
            effect: CallEffect::WorkerCommand {
                platform: "messenger".to_owned(),
                command,
            },
            state: CallState::Connecting,
            status_note: "Đang nhận cuộc gọi Messenger trong ChatHub…".to_owned(),
            banner: "Đang trả lời cuộc gọi Messenger…".to_owned(),
        })
    }

    fn reject(&self, call: &IncomingCall) -> Result<CallEffect, String> {
        Ok(CallEffect::WorkerCommand {
            platform: "messenger".to_owned(),
            command: json!({
                "cmd": "reject_call",
                "call_id": call.call_id,
                "thread_id": call.thread_id,
            }),
        })
    }

    fn end(&self, call: &ActiveCall) -> Result<CallEffect, String> {
        Ok(CallEffect::WorkerCommand {
            platform: "messenger".to_owned(),
            command: json!({
                "cmd": "end_call",
                "account_id": call.account_id,
                "call_id": call.call_id,
                "thread_id": call.thread_id,
            }),
        })
    }

    fn set_mute(&self, call: &ActiveCall, muted: bool) -> Result<CallEffect, String> {
        Ok(CallEffect::WorkerCommand {
            platform: "messenger".to_owned(),
            command: json!({
                "cmd": "set_call_mute",
                "account_id": call.account_id,
                "call_id": call.call_id,
                "thread_id": call.thread_id,
                "muted": muted,
            }),
        })
    }

    fn set_camera(&self, call: &ActiveCall, enabled: bool) -> Result<CallEffect, String> {
        Ok(CallEffect::WorkerCommand {
            platform: "messenger".to_owned(),
            command: json!({
                "cmd": "set_call_camera",
                "account_id": call.account_id,
                "call_id": call.call_id,
                "thread_id": call.thread_id,
                "enabled": enabled,
            }),
        })
    }

    fn set_screen_share(
        &self,
        call: &ActiveCall,
        enabled: bool,
        source: Option<&str>,
    ) -> Result<CallEffect, String> {
        let src = source.map(sanitize_screen_source).unwrap_or_default();
        Ok(CallEffect::WorkerCommand {
            platform: "messenger".to_owned(),
            command: json!({
                "cmd": "set_call_screen_share",
                "account_id": call.account_id,
                "call_id": call.call_id,
                "thread_id": call.thread_id,
                "enabled": enabled,
                "source": src,
            }),
        })
    }
}

pub struct ZaloProvider;

impl CallProvider for ZaloProvider {
    fn platform(&self) -> &'static str {
        "zalo"
    }

    fn capabilities(&self) -> CallCapabilities {
        CallCapabilities {
            can_start: true,
            can_answer_in_app: true,
            can_reject: true,
            has_incoming_ring: true,
        }
    }

    fn start(
        &self,
        target: &CallTarget,
        mode: CallMode,
        online: bool,
    ) -> Result<CallLaunch, String> {
        if target.thread_id.is_empty() {
            return Err("Thiếu thông tin hội thoại Zalo để gọi.".to_owned());
        }
        if !online {
            return Err("Zalo chưa kết nối. Hãy đăng nhập trước khi gọi điện.".to_owned());
        }
        if target.thread_kind == 1 {
            return Err(
                "Gọi nhóm Zalo sẽ hỗ trợ ở Giai đoạn 3. Hiện tại hỗ trợ gọi thoại và gọi video Zalo 1:1 trực tiếp trong ChatHub."
                    .to_owned(),
            );
        }
        Ok(CallLaunch {
            effect: CallEffect::WorkerCommand {
                platform: "zalo".to_owned(),
                command: json!({
                    "cmd": "start_call",
                    "account_id": target.account_id,
                    "thread_id": target.thread_id,
                    "thread_type": target.thread_kind,
                    "mode": mode.as_str(),
                    "title": target.title,
                }),
            },
            state: CallState::Connecting,
            status_note: if mode == CallMode::Video {
                "Đang khởi tạo cuộc gọi video Zalo trực tiếp trong ChatHub…".to_owned()
            } else {
                "Đang khởi tạo cuộc gọi thoại Zalo trực tiếp trong ChatHub…".to_owned()
            },
            banner: if mode == CallMode::Video {
                "Đang kết nối cuộc gọi video Zalo…".to_owned()
            } else {
                "Đang kết nối cuộc gọi thoại Zalo…".to_owned()
            },
        })
    }

    fn answer(
        &self,
        call: &IncomingCall,
        target: &CallTarget,
        online: bool,
    ) -> Result<CallLaunch, String> {
        if target.thread_id.is_empty() {
            return Err("Thiếu thông tin hội thoại Zalo.".to_owned());
        }
        if !online {
            return Err("Zalo chưa kết nối để nhận cuộc gọi.".to_owned());
        }
        Ok(CallLaunch {
            effect: CallEffect::WorkerCommand {
                platform: "zalo".to_owned(),
                command: json!({
                    "cmd": "answer_call",
                    "account_id": call.account_id,
                    "call_id": call.call_id,
                    "thread_id": call.thread_id,
                    "thread_type": target.thread_kind,
                    "mode": call.mode.as_str(),
                }),
            },
            state: CallState::Connecting,
            status_note: if call.mode == CallMode::Video {
                "Đang kết nối cuộc gọi video Zalo trực tiếp trong ChatHub…".to_owned()
            } else {
                "Đang kết nối cuộc gọi thoại Zalo trực tiếp trong ChatHub…".to_owned()
            },
            banner: if call.mode == CallMode::Video {
                "Đang trả lời cuộc gọi video Zalo…".to_owned()
            } else {
                "Đang trả lời cuộc gọi thoại Zalo…".to_owned()
            },
        })
    }

    fn reject(&self, call: &IncomingCall) -> Result<CallEffect, String> {
        Ok(CallEffect::WorkerCommand {
            platform: "zalo".to_owned(),
            command: json!({
                "cmd": "reject_call",
                "account_id": call.account_id,
                "call_id": call.call_id,
                "thread_id": call.thread_id,
            }),
        })
    }

    fn end(&self, call: &ActiveCall) -> Result<CallEffect, String> {
        Ok(CallEffect::WorkerCommand {
            platform: "zalo".to_owned(),
            command: json!({
                "cmd": "end_call",
                "account_id": call.account_id,
                "call_id": call.call_id,
                "thread_id": call.thread_id,
            }),
        })
    }

    fn set_mute(&self, call: &ActiveCall, muted: bool) -> Result<CallEffect, String> {
        Ok(CallEffect::WorkerCommand {
            platform: "zalo".to_owned(),
            command: json!({
                "cmd": "set_call_mute",
                "account_id": call.account_id,
                "call_id": call.call_id,
                "thread_id": call.thread_id,
                "muted": muted,
            }),
        })
    }

    fn set_camera(&self, call: &ActiveCall, enabled: bool) -> Result<CallEffect, String> {
        Ok(CallEffect::WorkerCommand {
            platform: "zalo".to_owned(),
            command: json!({
                "cmd": "set_call_camera",
                "account_id": call.account_id,
                "call_id": call.call_id,
                "thread_id": call.thread_id,
                "enabled": enabled,
            }),
        })
    }

    fn set_screen_share(
        &self,
        call: &ActiveCall,
        enabled: bool,
        source: Option<&str>,
    ) -> Result<CallEffect, String> {
        let src = source.map(sanitize_screen_source).unwrap_or_default();
        Ok(CallEffect::WorkerCommand {
            platform: "zalo".to_owned(),
            command: json!({
                "cmd": "set_call_screen_share",
                "account_id": call.account_id,
                "call_id": call.call_id,
                "thread_id": call.thread_id,
                "enabled": enabled,
                "source": src,
            }),
        })
    }
}

fn epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub struct IncomingCallInput {
    pub platform: String,
    pub account_id: String,
    pub thread_id: String,
    pub call_id: String,
    pub caller: String,
    pub caller_avatar: String,
    pub mode: CallMode,
    pub raw_call_url: String,
    pub timestamp: i64,
}

#[derive(Clone, Debug, Default)]
pub struct CallStatusUpdate<'a> {
    pub platform: &'a str,
    pub call_id: &'a str,
    pub thread_id: &'a str,
    pub ok: bool,
    pub state: Option<CallState>,
    pub muted: Option<bool>,
    pub camera_enabled: Option<bool>,
    pub screen_sharing: Option<bool>,
    pub remote_video_url: Option<&'a str>,
    pub local_video_url: Option<&'a str>,
    pub screen_video_url: Option<&'a str>,
    pub detail: &'a str,
    pub message: &'a str,
}

pub struct CallManager {
    providers: Vec<Box<dyn CallProvider>>,
    pub incoming_call: Option<IncomingCall>,
    pub active_call: Option<ActiveCall>,
    recent_log: VecDeque<CallLogEntry>,
    new_events: usize,
}

impl Default for CallManager {
    fn default() -> Self {
        Self::new()
    }
}

impl CallManager {
    pub fn new() -> Self {
        Self {
            providers: vec![Box::new(MessengerProvider), Box::new(ZaloProvider)],
            incoming_call: None,
            active_call: None,
            recent_log: VecDeque::new(),
            new_events: 0,
        }
    }

    pub fn with_providers(providers: Vec<Box<dyn CallProvider>>) -> Self {
        Self {
            providers,
            incoming_call: None,
            active_call: None,
            recent_log: VecDeque::new(),
            new_events: 0,
        }
    }

    fn provider(&self, platform: &str) -> Option<&dyn CallProvider> {
        self.providers
            .iter()
            .find(|p| p.platform() == platform)
            .map(|p| p.as_ref())
    }

    pub fn capabilities_for(&self, platform: &str) -> Option<CallCapabilities> {
        self.provider(platform).map(|p| p.capabilities())
    }

    pub fn recent_events(&self) -> &VecDeque<CallLogEntry> {
        &self.recent_log
    }

    fn record_log(&mut self, entry: CallLogEntry) {
        if self.recent_log.len() >= MAX_CALL_LOG_ENTRIES {
            self.recent_log.pop_front();
        }
        self.recent_log.push_back(entry);
        self.new_events = (self.new_events + 1).min(self.recent_log.len());
    }

    pub fn take_new_events(&mut self) -> impl Iterator<Item = &CallLogEntry> {
        let start = self.recent_log.len() - std::mem::take(&mut self.new_events);
        self.recent_log.iter().skip(start)
    }

    fn execute_effect(host: &mut dyn CallHost, effect: &CallEffect) -> Result<(), String> {
        match effect {
            CallEffect::WorkerCommand { platform, command } => host.send_worker(platform, command),
            CallEffect::None => Ok(()),
        }
    }

    pub fn start_call(
        &mut self,
        host: &mut dyn CallHost,
        target: &CallTarget,
        mode: CallMode,
    ) -> Result<String, String> {
        let Some(provider) = self.provider(&target.platform) else {
            return Err("Nền tảng không hỗ trợ gọi điện.".to_owned());
        };
        let online = host.is_online(&target.platform);
        let mut launch = match provider.start(target, mode, online) {
            Ok(launch) => launch,
            Err(err) => {
                self.record_log(CallLogEntry {
                    account_id: target.account_id.clone(),
                    outgoing: true,
                    duration_sec: 0,
                    platform: target.platform.clone(),
                    thread_id: target.thread_id.clone(),
                    call_id: String::new(),
                    mode,
                    state: CallState::Failed,
                    timestamp: epoch_ms(),
                    detail: err.clone(),
                });
                return Err(err);
            }
        };
        // Use one ID from the very first click, even if hangup races host creation.
        let now_ms = epoch_ms();
        let call_id = if target.platform == "messenger" {
            let id = format!("chathub-{now_ms}");
            if let CallEffect::WorkerCommand { command, .. } = &mut launch.effect {
                command["call_id"] = json!(id);
            }
            id
        } else {
            format!("inapp-{now_ms}")
        };
        if let Err(err) = Self::execute_effect(host, &launch.effect) {
            self.record_log(CallLogEntry {
                account_id: target.account_id.clone(),
                outgoing: true,
                duration_sec: 0,
                platform: target.platform.clone(),
                thread_id: target.thread_id.clone(),
                call_id: String::new(),
                mode,
                state: CallState::Failed,
                timestamp: epoch_ms(),
                detail: err.clone(),
            });
            return Err(err);
        }
        let title = if target.title.is_empty() {
            target.thread_id.clone()
        } else {
            target.title.clone()
        };
        self.active_call = Some(ActiveCall {
            log_thread_id: target.thread_id.clone(),
            outgoing: true,
            platform: target.platform.clone(),
            account_id: target.account_id.clone(),
            thread_id: target.thread_id.clone(),
            call_id,
            title,
            avatar_url: target.avatar_url.clone(),
            mode,
            started_at: now_ms,
            state: launch.state,
            muted: false,
            camera_enabled: mode == CallMode::Video,
            screen_sharing: false,
            screen_source: String::new(),
            remote_video_url: String::new(),
            local_video_url: String::new(),
            screen_video_url: String::new(),
            status_note: launch.status_note,
        });
        self.record_log(CallLogEntry {
            account_id: target.account_id.clone(),
            outgoing: true,
            duration_sec: 0,
            platform: target.platform.clone(),
            thread_id: target.thread_id.clone(),
            call_id: String::new(),
            mode,
            state: launch.state,
            timestamp: now_ms,
            detail: launch.banner.clone(),
        });
        Ok(launch.banner)
    }

    pub fn answer_call(
        &mut self,
        host: &mut dyn CallHost,
        call_id: &str,
        thread_kind: u32,
    ) -> Result<String, String> {
        let matches_active = self
            .incoming_call
            .as_ref()
            .is_some_and(|c| call_id.is_empty() || c.call_id == call_id);
        if !matches_active {
            return Err("Không có cuộc gọi đến tương ứng.".to_owned());
        }
        let call = self.incoming_call.take().unwrap();
        let Some(provider) = self.provider(&call.platform) else {
            return Err("Nền tảng không hỗ trợ cuộc gọi.".to_owned());
        };
        let target = CallTarget {
            platform: call.platform.clone(),
            account_id: call.account_id.clone(),
            thread_id: call.thread_id.clone(),
            thread_kind,
            title: call.caller.clone(),
            avatar_url: call.caller_avatar.clone(),
        };
        let online = host.is_online(&call.platform);
        let launch = match provider.answer(&call, &target, online) {
            Ok(launch) => launch,
            Err(err) => {
                self.record_log(CallLogEntry {
                    account_id: call.account_id.clone(),
                    outgoing: false,
                    duration_sec: 0,
                    platform: call.platform.clone(),
                    thread_id: call.thread_id.clone(),
                    call_id: call.call_id.clone(),
                    mode: call.mode,
                    state: CallState::Failed,
                    timestamp: epoch_ms(),
                    detail: err.clone(),
                });
                self.incoming_call = Some(call);
                return Err(err);
            }
        };
        if let Err(err) = Self::execute_effect(host, &launch.effect) {
            self.record_log(CallLogEntry {
                account_id: call.account_id.clone(),
                outgoing: false,
                duration_sec: 0,
                platform: call.platform.clone(),
                thread_id: call.thread_id.clone(),
                call_id: call.call_id.clone(),
                mode: call.mode,
                state: CallState::Failed,
                timestamp: epoch_ms(),
                detail: err.clone(),
            });
            self.incoming_call = Some(call);
            return Err(err);
        }
        let now_ms = epoch_ms();
        self.active_call = Some(ActiveCall {
            log_thread_id: call.log_thread_id,
            outgoing: false,
            platform: call.platform.clone(),
            account_id: call.account_id.clone(),
            thread_id: call.thread_id.clone(),
            call_id: call.call_id.clone(),
            title: call.caller,
            avatar_url: call.caller_avatar,
            mode: call.mode,
            started_at: now_ms,
            state: launch.state,
            muted: false,
            camera_enabled: call.mode == CallMode::Video,
            screen_sharing: false,
            screen_source: String::new(),
            remote_video_url: String::new(),
            local_video_url: String::new(),
            screen_video_url: String::new(),
            status_note: launch.status_note,
        });
        self.record_log(CallLogEntry {
            account_id: call.account_id.clone(),
            outgoing: false,
            duration_sec: 0,
            platform: call.platform,
            thread_id: call.thread_id,
            call_id: call.call_id,
            mode: call.mode,
            state: launch.state,
            timestamp: now_ms,
            detail: launch.banner.clone(),
        });
        Ok(launch.banner)
    }

    pub fn end_call(&mut self, host: &mut dyn CallHost, call_id: &str) -> Result<String, String> {
        let should_clear = self.active_call.as_ref().is_some_and(|c| {
            call_id.is_empty() || c.call_id.is_empty() || c.call_id == call_id
        });
        if should_clear && let Some(call) = &self.active_call {
            if let Some(provider) = self.provider(&call.platform) {
                Self::execute_effect(host, &provider.end(call)?)?;
            }
            let call = self.active_call.take().unwrap();
            self.record_log(CallLogEntry {
                account_id: call.account_id.clone(),
                outgoing: call.outgoing,
                duration_sec: if call.state == CallState::Open { epoch_ms().saturating_sub(call.started_at).max(0) as u64 / 1000 } else { 0 },
                platform: call.platform,
                thread_id: call.log_thread_id,
                call_id: call.call_id,
                mode: call.mode,
                state: CallState::Ended,
                timestamp: epoch_ms(),
                detail: "Đã kết thúc cuộc gọi trong ứng dụng.".to_owned(),
            });
            return Ok("Đã kết thúc cuộc gọi.".to_owned());
        }
        Ok("Cuộc gọi đã kết thúc.".to_owned())
    }

    pub fn set_call_mute(
        &mut self,
        host: &mut dyn CallHost,
        call_id: &str,
        muted: Option<bool>,
    ) -> Result<bool, String> {
        let Some(active) = self.active_call.as_ref() else {
            return Err("Không có cuộc gọi đang diễn ra.".to_owned());
        };
        if !call_id.is_empty() && !active.call_id.is_empty() && active.call_id != call_id {
            return Err("Không tìm thấy cuộc gọi tương ứng.".to_owned());
        }
        let next_muted = muted.unwrap_or(!active.muted);
        let snapshot = active.clone();
        if let Some(provider) = self.provider(&snapshot.platform) {
            let effect = provider.set_mute(&snapshot, next_muted)?;
            Self::execute_effect(host, &effect)?;
        }
        if let Some(active_mut) = self.active_call.as_mut() {
            active_mut.muted = next_muted;
        }
        Ok(next_muted)
    }

    pub fn set_call_camera(
        &mut self,
        host: &mut dyn CallHost,
        call_id: &str,
        enabled: Option<bool>,
    ) -> Result<bool, String> {
        let Some(active) = self.active_call.as_ref() else {
            return Err("Không có cuộc gọi đang diễn ra.".to_owned());
        };
        if !call_id.is_empty() && !active.call_id.is_empty() && active.call_id != call_id {
            return Err("Không tìm thấy cuộc gọi tương ứng.".to_owned());
        }
        let next_enabled = enabled.unwrap_or(!active.camera_enabled);
        let snapshot = active.clone();
        if let Some(provider) = self.provider(&snapshot.platform) {
            let effect = provider.set_camera(&snapshot, next_enabled)?;
            Self::execute_effect(host, &effect)?;
        }
        if let Some(active_mut) = self.active_call.as_mut() {
            active_mut.camera_enabled = next_enabled;
            if next_enabled {
                active_mut.mode = CallMode::Video;
            }
        }
        Ok(next_enabled)
    }

    pub fn set_call_screen_share(
        &mut self,
        host: &mut dyn CallHost,
        call_id: &str,
        enabled: Option<bool>,
        source: Option<&str>,
    ) -> Result<bool, String> {
        let Some(active) = self.active_call.as_ref() else {
            return Err("Không có cuộc gọi đang diễn ra.".to_owned());
        };
        if !call_id.is_empty() && !active.call_id.is_empty() && active.call_id != call_id {
            return Err("Không tìm thấy cuộc gọi tương ứng.".to_owned());
        }
        let next_enabled = enabled.unwrap_or(!active.screen_sharing);
        let clean_source = source.map(sanitize_screen_source).unwrap_or_default();
        let snapshot = active.clone();
        if let Some(provider) = self.provider(&snapshot.platform) {
            let effect = provider.set_screen_share(
                &snapshot,
                next_enabled,
                if clean_source.is_empty() {
                    None
                } else {
                    Some(clean_source.as_str())
                },
            )?;
            Self::execute_effect(host, &effect)?;
        }
        if let Some(active_mut) = self.active_call.as_mut() {
            active_mut.screen_sharing = next_enabled;
            if next_enabled {
                active_mut.mode = CallMode::Video;
                if !clean_source.is_empty() {
                    active_mut.screen_source = clean_source;
                }
            } else {
                active_mut.screen_source.clear();
            }
        }
        Ok(next_enabled)
    }

    pub fn dismiss_call(&mut self, host: &mut dyn CallHost, call_id: &str) -> bool {
        let matches_active = self
            .incoming_call
            .as_ref()
            .is_some_and(|c| call_id.is_empty() || c.call_id == call_id);
        if !matches_active {
            return false;
        }
        let Some(call) = self.incoming_call.take() else {
            return false;
        };
        if let Some(provider) = self.provider(&call.platform)
            && let Ok(effect) = provider.reject(&call)
        {
            let _ = Self::execute_effect(host, &effect);
        }
        self.record_log(CallLogEntry {
            account_id: call.account_id.clone(),
            outgoing: false,
            duration_sec: 0,
            platform: call.platform,
            thread_id: call.log_thread_id,
            call_id: call.call_id,
            mode: call.mode,
            state: CallState::Rejected,
            timestamp: epoch_ms(),
            detail: "Đã từ chối hoặc ẩn cuộc gọi đến.".to_owned(),
        });
        true
    }

    pub fn on_incoming(&mut self, input: IncomingCallInput, now: Instant) -> bool {
        if input.thread_id.is_empty() && input.call_id.is_empty() {
            return false;
        }
        let sanitized_url = self
            .provider(&input.platform)
            .map(|p| p.sanitize_call_url(&input.raw_call_url))
            .unwrap_or_default();
        let ts = if input.timestamp > 0 {
            input.timestamp
        } else {
            epoch_ms()
        };
        self.record_log(CallLogEntry {
            account_id: input.account_id.clone(),
            outgoing: false,
            duration_sec: 0,
            platform: input.platform.clone(),
            thread_id: input.thread_id.clone(),
            call_id: input.call_id.clone(),
            mode: input.mode,
            state: CallState::Ringing,
            timestamp: ts,
            detail: input.caller.clone(),
        });
        self.incoming_call = Some(IncomingCall {
            log_thread_id: input.thread_id.clone(),
            platform: input.platform,
            account_id: input.account_id,
            thread_id: input.thread_id,
            call_id: input.call_id,
            caller: input.caller,
            caller_avatar: input.caller_avatar,
            mode: input.mode,
            call_url: sanitized_url,
            timestamp: ts,
            state: CallState::Ringing,
            expires_at: now + INCOMING_CALL_TTL,
        });
        true
    }

    pub fn on_ended(&mut self, platform: &str, call_id: &str, thread_id: &str) -> bool {
        self.finish_call(platform, call_id, thread_id, CallState::Ended)
    }

    pub fn finish_call(&mut self, platform: &str, call_id: &str, thread_id: &str, state: CallState) -> bool {
        let before = (self.incoming_call.is_some(), self.active_call.is_some());
        self.on_status_update(CallStatusUpdate {
            platform, call_id, thread_id, ok: true, state: Some(state), ..Default::default()
        });
        before != (self.incoming_call.is_some(), self.active_call.is_some())
    }

    pub fn on_status(&mut self, platform: &str, ok: bool, message: &str) -> Option<String> {
        self.on_status_update(CallStatusUpdate {
            platform,
            ok,
            message,
            ..Default::default()
        })
    }

    pub fn on_status_update(&mut self, update: CallStatusUpdate<'_>) -> Option<String> {
        let effective_ok = update.ok && !matches!(update.state, Some(CallState::Failed));
        let is_terminal = update.state.is_some_and(CallState::is_terminal)
            || (!effective_ok && update.state.is_none());
        let note_text = if !update.detail.is_empty() {
            update.detail
        } else {
            update.message
        };

        let matches_active = self.active_call.as_ref().is_some_and(|c| {
            c.platform == update.platform
                && (update.thread_id.is_empty() || update.thread_id == c.thread_id || update.call_id == c.call_id)
                && (update.call_id.is_empty()
                    || c.call_id.is_empty()
                    || c.call_id == update.call_id
                    || c.call_id.starts_with("inapp-")
                    || (update.platform != "messenger" && !update.thread_id.is_empty() && c.thread_id == update.thread_id))
        });

        if matches_active {
            if is_terminal {
                if let Some(ended) = self.active_call.take() {
                    let final_state = update.state.unwrap_or(CallState::Failed);
                    self.record_log(CallLogEntry {
                        account_id: ended.account_id.clone(),
                        outgoing: ended.outgoing,
                        duration_sec: if ended.state == CallState::Open { epoch_ms().saturating_sub(ended.started_at).max(0) as u64 / 1000 } else { 0 },
                        platform: ended.platform,
                        thread_id: ended.log_thread_id,
                        call_id: if !update.call_id.is_empty() {
                            update.call_id.to_owned()
                        } else {
                            ended.call_id
                        },
                        mode: ended.mode,
                        state: final_state,
                        timestamp: epoch_ms(),
                        detail: note_text.to_owned(),
                    });
                }
            } else if let Some(active) = self.active_call.as_mut() {
                if !update.call_id.is_empty()
                    && (active.call_id.is_empty() || active.call_id.starts_with("inapp-"))
                {
                    active.call_id = update.call_id.to_owned();
                }
                if let Some(next_state) = update.state {
                    if next_state == CallState::Open && active.state != CallState::Open {
                        active.started_at = epoch_ms();
                    }
                    active.state = next_state;
                } else if active.state == CallState::Connecting {
                    active.state = CallState::Open;
                    active.started_at = epoch_ms();
                }
                if let Some(muted) = update.muted {
                    active.muted = muted;
                }
                if let Some(cam) = update.camera_enabled {
                    active.camera_enabled = cam;
                    if cam {
                        active.mode = CallMode::Video;
                    }
                }
                if let Some(share) = update.screen_sharing {
                    active.screen_sharing = share;
                    if share {
                        active.mode = CallMode::Video;
                    }
                }
                if let Some(remote_url) = update.remote_video_url {
                    if remote_url.is_empty() {
                        active.remote_video_url.clear();
                    } else if is_allowed_local_video_url(remote_url) {
                        active.remote_video_url = remote_url.to_owned();
                    }
                }
                if let Some(local_url) = update.local_video_url {
                    if local_url.is_empty() {
                        active.local_video_url.clear();
                    } else if is_allowed_local_video_url(local_url) {
                        active.local_video_url = local_url.to_owned();
                    }
                }
                if let Some(url) = update.screen_video_url
                    && (url.is_empty() || is_allowed_local_video_url(url))
                {
                    active.screen_video_url = url.to_owned();
                }
                if !note_text.is_empty() {
                    active.status_note = note_text.to_owned();
                }
            }
        }

        if is_terminal {
            let matches_incoming = self.incoming_call.as_ref().is_some_and(|c| {
                c.platform == update.platform
                    && ((!update.call_id.is_empty() && c.call_id == update.call_id)
                        || (update.call_id.is_empty() && !update.thread_id.is_empty() && c.thread_id == update.thread_id)
                        || (update.platform != "messenger" && !update.thread_id.is_empty() && c.thread_id == update.thread_id)
                        || (update.call_id.is_empty() && update.thread_id.is_empty()))
            });
            if matches_incoming && let Some(call) = self.incoming_call.take() {
                let final_state = match update.state {
                    Some(CallState::Ended) if call.platform == "messenger" => CallState::Missed,
                    state => state.unwrap_or(CallState::Ended),
                };
                self.record_log(CallLogEntry {
                    account_id: call.account_id.clone(),
                    outgoing: false,
                    duration_sec: 0,
                    platform: call.platform,
                    thread_id: call.log_thread_id,
                    call_id: call.call_id,
                    mode: call.mode,
                    state: final_state,
                    timestamp: epoch_ms(),
                    detail: note_text.to_owned(),
                });
            }
        }

        if !update.message.is_empty() {
            Some(update.message.to_owned())
        } else if is_terminal && !update.detail.is_empty() {
            Some(update.detail.to_owned())
        } else if !effective_ok {
            Some("Không thể mở cuộc gọi. Vui lòng thử lại.".to_owned())
        } else {
            None
        }
    }

    pub fn on_platform_reset(&mut self, platform: &str) -> bool {
        let mut changed = false;
        if self
            .incoming_call
            .as_ref()
            .is_some_and(|c| c.platform == platform)
        {
            self.incoming_call = None;
            changed = true;
        }
        if self
            .active_call
            .as_ref()
            .is_some_and(|c| c.platform == platform)
        {
            self.active_call = None;
            changed = true;
        }
        changed
    }

    pub fn expire(&mut self, now: Instant) -> bool {
        if self
            .incoming_call
            .as_ref()
            .is_some_and(|c| now >= c.expires_at)
        {
            if let Some(call) = self.incoming_call.take() {
                self.record_log(CallLogEntry {
                    account_id: call.account_id.clone(),
                    outgoing: false,
                    duration_sec: 0,
                    platform: call.platform,
                    thread_id: call.log_thread_id,
                    call_id: call.call_id,
                    mode: call.mode,
                    state: CallState::Missed,
                    timestamp: epoch_ms(),
                    detail: "Cuộc gọi đến đã hết thời gian đổ chuông.".to_owned(),
                });
            }
            true
        } else {
            false
        }
    }

    pub fn incoming_snapshot(&self) -> Value {
        self.incoming_call
            .as_ref()
            .map(IncomingCall::to_json)
            .unwrap_or(Value::Null)
    }

    pub fn active_snapshot(&self) -> Value {
        self.active_call
            .as_ref()
            .map(ActiveCall::to_json)
            .unwrap_or(Value::Null)
    }

    pub fn snapshot(&self) -> Value {
        let mut caps = Map::new();
        for p in &self.providers {
            caps.insert(p.platform().to_owned(), p.capabilities().to_json());
        }
        json!({
            "incoming": self.incoming_snapshot(),
            "active": self.active_snapshot(),
            "capabilities": Value::Object(caps),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct MockHost {
        online: HashMap<String, bool>,
        sent: Vec<(String, Value)>,
    }

    impl MockHost {
        fn new() -> Self {
            Self {
                online: HashMap::new(),
                sent: vec![],
            }
        }
    }

    impl CallHost for MockHost {
        fn is_online(&self, platform: &str) -> bool {
            self.online.get(platform).copied().unwrap_or(false)
        }

        fn send_worker(&mut self, platform: &str, command: &Value) -> Result<(), String> {
            self.sent.push((platform.to_owned(), command.clone()));
            Ok(())
        }
    }

    #[test]
    fn capabilities_report_in_app_calling_for_both_platforms() {
        let mgr = CallManager::new();
        let snap = mgr.snapshot();
        assert_eq!(snap["capabilities"]["messenger"]["can_start"], true);
        assert_eq!(snap["capabilities"]["messenger"]["can_answer_in_app"], true);
        assert_eq!(snap["capabilities"]["messenger"]["can_reject"], true);
        assert_eq!(snap["capabilities"]["messenger"]["has_incoming_ring"], true);

        assert_eq!(snap["capabilities"]["zalo"]["can_start"], true);
        assert_eq!(snap["capabilities"]["zalo"]["can_answer_in_app"], true);
        assert_eq!(snap["capabilities"]["zalo"]["can_reject"], true);
        assert_eq!(snap["capabilities"]["zalo"]["has_incoming_ring"], true);
        assert!(snap["incoming"].is_null());
        assert!(snap["active"].is_null());
    }

    #[test]
    fn messenger_and_zalo_outbound_calls_forward_worker_commands_and_end_cleanly() {
        let mut mgr = CallManager::new();
        let mut host = MockHost::new();

        // Messenger outbound video call
        let m_target = CallTarget {
            platform: "messenger".into(),
            account_id: "self-1".into(),
            thread_id: "555".into(),
            thread_kind: 0,
            title: "Minh Thư".into(),
            avatar_url: "https://example.test/ava.jpg".into(),
        };
        assert!(mgr.start_call(&mut host, &m_target, CallMode::Video).is_err());
        assert!(mgr.active_call.is_none());

        host.online.insert("messenger".into(), true);
        mgr.start_call(&mut host, &m_target, CallMode::Video).unwrap();
        assert_eq!(host.sent.len(), 1);
        assert_eq!(host.sent[0].0, "messenger");
        assert_eq!(host.sent[0].1["cmd"], "open_call");
        assert_eq!(host.sent[0].1["thread_id"], "555");
        assert_eq!(host.sent[0].1["mode"], "video");

        let m_snap = mgr.snapshot();
        assert_eq!(m_snap["active"]["platform"], "messenger");
        assert_eq!(m_snap["active"]["call_id"], host.sent[0].1["call_id"]);
        assert_eq!(m_snap["active"]["state"], "connecting");
        assert_eq!(m_snap["active"]["muted"], false);

        mgr.end_call(&mut host, "").unwrap();
        assert!(mgr.active_call.is_none());
        assert_eq!(host.sent.len(), 2, "Messenger end_call forwards end_call to worker");
        assert_eq!(host.sent[1].0, "messenger");
        assert_eq!(host.sent[1].1["cmd"], "end_call");
        assert_eq!(mgr.recent_events().back().unwrap().state, CallState::Ended);

        // Zalo outbound 1:1 audio & video call
        host.sent.clear();
        let z_target = CallTarget {
            platform: "zalo".into(),
            account_id: "z-self".into(),
            thread_id: "123456789".into(),
            thread_kind: 0,
            title: "Nguyễn An".into(),
            avatar_url: "https://example.test/z.jpg".into(),
        };
        assert!(mgr.start_call(&mut host, &z_target, CallMode::Audio).is_err());

        host.online.insert("zalo".into(), true);
        // Video mode now succeeds in Phase 2 and forwards start_call(mode=video)
        mgr.start_call(&mut host, &z_target, CallMode::Video).unwrap();
        assert_eq!(host.sent.len(), 1);
        assert_eq!(host.sent[0].1["cmd"], "start_call");
        assert_eq!(host.sent[0].1["mode"], "video");
        assert!(mgr.active_call.as_ref().unwrap().camera_enabled);
        mgr.set_call_camera(&mut host, "", Some(false)).unwrap();
        assert_eq!(host.sent.last().unwrap().1["cmd"], "set_call_camera");
        assert_eq!(host.sent.last().unwrap().1["enabled"], false);
        mgr.set_call_screen_share(&mut host, "", Some(true), Some("monitor:0@1080p60"))
            .unwrap();
        assert_eq!(host.sent.last().unwrap().1["cmd"], "set_call_screen_share");
        assert_eq!(host.sent.last().unwrap().1["source"], "monitor:0@1080p60");
        assert_eq!(host.sent.last().unwrap().1["enabled"], true);
        assert_eq!(sanitize_screen_source("window:0x1A2B@1080p30"), "window:0x1a2b@1080p30");
        assert_eq!(sanitize_screen_source("monitor:0@9999p99"), "monitor:0");
        assert_eq!(sanitize_screen_source("bad@1080p60"), "");
        mgr.end_call(&mut host, "").unwrap();
        host.sent.clear();

        // Group call rejected cleanly until Phase 3
        let mut z_group = z_target.clone();
        z_group.thread_kind = 1;
        assert!(mgr.start_call(&mut host, &z_group, CallMode::Audio).is_err());
        assert!(host.sent.is_empty());

        // 1:1 audio forwards start_call to zalo worker and enters Connecting
        mgr.start_call(&mut host, &z_target, CallMode::Audio).unwrap();
        assert_eq!(host.sent.len(), 1);
        assert_eq!(host.sent[0].0, "zalo");
        assert_eq!(host.sent[0].1["cmd"], "start_call");
        assert_eq!(host.sent[0].1["account_id"], "z-self");
        assert_eq!(host.sent[0].1["thread_id"], "123456789");
        assert_eq!(host.sent[0].1["thread_type"], 0);
        assert_eq!(host.sent[0].1["mode"], "audio");
        assert_eq!(host.sent[0].1["title"], "Nguyễn An");

        let z_snap = mgr.snapshot();
        assert_eq!(z_snap["active"]["platform"], "zalo");
        assert_eq!(z_snap["active"]["state"], "connecting");
        assert_eq!(z_snap["active"]["muted"], false);

        // call_status adopts real server call_id, transitions ringing -> open, updates detail/mute
        mgr.on_status_update(CallStatusUpdate {
            platform: "zalo",
            call_id: "zcall-999",
            thread_id: "123456789",
            ok: true,
            state: Some(CallState::Ringing),
            detail: "Đang đổ chuông…",
            ..Default::default()
        });
        assert_eq!(mgr.active_call.as_ref().unwrap().call_id, "zcall-999");
        assert_eq!(mgr.active_call.as_ref().unwrap().state, CallState::Ringing);
        assert_eq!(mgr.active_call.as_ref().unwrap().status_note, "Đang đổ chuông…");

        mgr.on_status_update(CallStatusUpdate {
            platform: "zalo",
            call_id: "zcall-999",
            thread_id: "123456789",
            ok: true,
            state: Some(CallState::Open),
            muted: Some(false),
            remote_video_url: Some("http://127.0.0.1:45555/remote?token=abc"),
            local_video_url: Some("https://evil.example/local"),
            screen_video_url: Some("https://evil.example/local"),
            detail: "Đã kết nối thoại Zalo.",
            ..Default::default()
        });
        assert_eq!(mgr.active_call.as_ref().unwrap().state, CallState::Open);
        assert_eq!(
            mgr.active_call.as_ref().unwrap().remote_video_url,
            "http://127.0.0.1:45555/remote?token=abc"
        );
        assert_eq!(mgr.active_call.as_ref().unwrap().local_video_url, "");
        assert_eq!(mgr.active_call.as_ref().unwrap().screen_video_url, "");

        // set_call_mute toggles and forwards set_call_mute to zalo worker
        assert!(mgr.set_call_mute(&mut host, "zcall-999", None).unwrap());
        assert!(mgr.active_call.as_ref().unwrap().muted);
        assert_eq!(host.sent.len(), 2);
        assert_eq!(host.sent[1].0, "zalo");
        assert_eq!(host.sent[1].1["cmd"], "set_call_mute");
        assert_eq!(host.sent[1].1["call_id"], "zcall-999");
        assert_eq!(host.sent[1].1["muted"], true);

        assert!(!mgr.set_call_mute(&mut host, "", Some(false)).unwrap());
        assert!(!mgr.active_call.as_ref().unwrap().muted);
        assert_eq!(host.sent[2].1["muted"], false);

        // end_call forwards end_call to zalo worker with real call_id
        mgr.end_call(&mut host, "zcall-999").unwrap();
        assert!(mgr.active_call.is_none());
        assert_eq!(host.sent.len(), 4);
        assert_eq!(host.sent[3].0, "zalo");
        assert_eq!(host.sent[3].1["cmd"], "end_call");
        assert_eq!(host.sent[3].1["call_id"], "zcall-999");
        assert_eq!(host.sent[3].1["thread_id"], "123456789");
        assert_eq!(mgr.recent_events().back().unwrap().state, CallState::Ended);
    }

    #[test]
    fn zalo_incoming_answer_reject_and_terminal_status_forward_commands() {
        let mut mgr = CallManager::new();
        let mut host = MockHost::new();
        host.online.insert("zalo".into(), true);
        let base = Instant::now();

        assert!(mgr.on_incoming(
            IncomingCallInput {
                platform: "zalo".into(),
                account_id: "z-self".into(),
                thread_id: "123456789".into(),
                call_id: "zc-1".into(),
                caller: "Nguyễn An".into(),
                caller_avatar: String::new(),
                mode: CallMode::Audio,
                raw_call_url: String::new(),
                timestamp: 5000,
            },
            base,
        ));

        mgr.answer_call(&mut host, "zc-1", 0).unwrap();
        assert!(mgr.incoming_call.is_none());
        assert_eq!(mgr.active_call.as_ref().unwrap().call_id, "zc-1");
        assert_eq!(mgr.active_call.as_ref().unwrap().state, CallState::Connecting);
        assert_eq!(host.sent.len(), 1);
        assert_eq!(host.sent[0].0, "zalo");
        assert_eq!(host.sent[0].1["cmd"], "answer_call");
        assert_eq!(host.sent[0].1["call_id"], "zc-1");
        assert_eq!(host.sent[0].1["thread_id"], "123456789");

        // Terminal call_status (state=ended) clears active_call cleanly
        let banner = mgr.on_status_update(CallStatusUpdate {
            platform: "zalo",
            call_id: "zc-1",
            thread_id: "123456789",
            ok: true,
            state: Some(CallState::Ended),
            detail: "Đầu kia đã kết thúc cuộc gọi.",
            ..Default::default()
        });
        assert_eq!(banner.as_deref(), Some("Đầu kia đã kết thúc cuộc gọi."));
        assert!(mgr.active_call.is_none());

        // Incoming reject forwards reject_call to zalo worker
        assert!(mgr.on_incoming(
            IncomingCallInput {
                platform: "zalo".into(),
                account_id: "z-self".into(),
                thread_id: "123456789".into(),
                call_id: "zc-2".into(),
                caller: "Nguyễn An".into(),
                caller_avatar: String::new(),
                mode: CallMode::Audio,
                raw_call_url: String::new(),
                timestamp: 6000,
            },
            base,
        ));
        assert!(mgr.dismiss_call(&mut host, "zc-2"));
        assert!(mgr.incoming_call.is_none());
        assert_eq!(host.sent.len(), 2);
        assert_eq!(host.sent[1].0, "zalo");
        assert_eq!(host.sent[1].1["cmd"], "reject_call");
        assert_eq!(host.sent[1].1["call_id"], "zc-2");
        assert_eq!(host.sent[1].1["thread_id"], "123456789");
    }

    #[test]
    fn incoming_answer_dismiss_reject_and_expiry_work_cleanly() {
        let mut mgr = CallManager::new();
        let mut host = MockHost::new();
        host.online.insert("messenger".into(), true);

        let base = Instant::now();
        assert!(mgr.on_incoming(
            IncomingCallInput {
                platform: "messenger".into(),
                account_id: "m-self".into(),
                thread_id: "555".into(),
                call_id: "c-1".into(),
                caller: "Minh".into(),
                caller_avatar: "https://example.test/m.jpg".into(),
                mode: CallMode::Video,
                raw_call_url: "https://www.facebook.com/messages/e2ee/t/555/".into(),
                timestamp: 1000,
            },
            base,
        ));
        let snap = mgr.snapshot();
        assert_eq!(snap["incoming"]["call_id"], "c-1");

        // answer_call opens ActiveCall AND forwards open_call with call_url for Messenger
        mgr.answer_call(&mut host, "c-1", 1).unwrap();
        assert!(mgr.incoming_call.is_none());
        assert_eq!(mgr.active_call.as_ref().unwrap().call_id, "c-1");
        assert_eq!(mgr.active_call.as_ref().unwrap().title, "Minh");
        assert_eq!(host.sent.len(), 1);
        assert_eq!(host.sent[0].1["cmd"], "open_call");
        assert_eq!(host.sent[0].1["call_id"], "c-1");
        assert_eq!(
            host.sent[0].1["call_url"],
            "https://www.facebook.com/messages/e2ee/t/555/"
        );

        // dismiss_call still forwards Messenger reject_call
        mgr.on_incoming(
            IncomingCallInput {
                platform: "messenger".into(),
                account_id: "m-self".into(),
                thread_id: "555".into(),
                call_id: "c-2".into(),
                caller: "Minh".into(),
                caller_avatar: String::new(),
                mode: CallMode::Audio,
                raw_call_url: "https://evil.example/hijack".into(),
                timestamp: 2000,
            },
            base,
        );
        assert_eq!(mgr.incoming_call.as_ref().unwrap().call_url, "");
        assert!(mgr.dismiss_call(&mut host, "c-2"));
        assert_eq!(host.sent.len(), 2);
        assert_eq!(host.sent[1].1["cmd"], "reject_call");
        assert_eq!(host.sent[1].1["call_id"], "c-2");

        // 60s expiry clears stale incoming call
        mgr.on_incoming(
            IncomingCallInput {
                platform: "messenger".into(),
                account_id: "m-self".into(),
                thread_id: "555".into(),
                call_id: "c-3".into(),
                caller: "Minh".into(),
                caller_avatar: String::new(),
                mode: CallMode::Audio,
                raw_call_url: String::new(),
                timestamp: 3000,
            },
            base,
        );
        assert!(!mgr.expire(base + Duration::from_secs(30)));
        assert!(mgr.expire(base + Duration::from_secs(60)));
        assert!(mgr.incoming_call.is_none());
        assert_eq!(mgr.recent_events().back().unwrap().state, CallState::Missed);
    }

    #[test]
    fn build_zalo_call_uri_validates_digits_strictly() {
        assert_eq!(
            build_zalo_call_uri("1234567890", 0).unwrap(),
            "zalo://conversation?id=1234567890"
        );
        assert_eq!(
            build_zalo_call_uri("987654321", 1).unwrap(),
            "zalo://conversation?id=g987654321"
        );
        for bad in [
            "",
            "abc",
            "123&exec=calc",
            "123\" --evil",
            "g12345",
            "123456789012345678901234567890123",
        ] {
            assert!(build_zalo_call_uri(bad, 0).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn recent_call_log_is_bounded() {
        let mut mgr = CallManager::new();
        let base = Instant::now();
        for i in 0..(MAX_CALL_LOG_ENTRIES + 20) {
            mgr.on_incoming(
                IncomingCallInput {
                    platform: "messenger".into(),
                    account_id: "m".into(),
                    thread_id: "1".into(),
                    call_id: format!("c-{i}"),
                    caller: "A".into(),
                    caller_avatar: String::new(),
                    mode: CallMode::Audio,
                    raw_call_url: String::new(),
                    timestamp: i as i64,
                },
                base,
            );
        }
        assert_eq!(mgr.recent_events().len(), MAX_CALL_LOG_ENTRIES);
    }
}
