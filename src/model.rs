use serde_json::{Value, json};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const TYPING_TTL: Duration = Duration::from_secs(8);
pub const MAX_THREAD_MEMBERS: usize = 300;
pub const CALL_SIGNAL_PREFIX: &str = "[CHATHUB_CALL:v1:";
pub const LIVE_NOTIF_MAX_AGE_MS: i64 = 120_000;
pub const MAX_LIVE_NOTIFICATIONS: usize = 20;

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn is_fresh_for_live_notification(ev_ts: i64, now_ms: i64) -> bool {
    if ev_ts < 1_000_000_000_000 || now_ms < 1_000_000_000_000 {
        return true;
    }
    now_ms.saturating_sub(ev_ts) <= LIVE_NOTIF_MAX_AGE_MS
}

pub fn is_call_signal(text: &str) -> bool {
    text.trim_start().starts_with(CALL_SIGNAL_PREFIX)
}

/// Normalizes Unix timestamps into exact Unix epoch milliseconds while leaving
/// small synthetic test timestamps (< 1_000_000_000) and zero/negative values intact.
pub fn normalize_ts_ms(ts: i64) -> i64 {
    if ts <= 0 {
        return 0;
    }
    if (1_000_000_000..10_000_000_000).contains(&ts) {
        ts.saturating_mul(1000)
    } else if ts >= 1_000_000_000_000_000_000 {
        ts / 1_000_000
    } else if ts >= 1_000_000_000_000_000 {
        ts / 1000
    } else {
        ts
    }
}

pub fn connection_state(current: bool, event: &str) -> bool {
    match event {
        "connected" => true,
        "error" | "offline" | "worker_exit" => false,
        _ => current,
    }
}

fn is_numeric_id(s: &str) -> bool {
    !s.is_empty() && s.len() >= 6 && s.chars().all(|c| c.is_ascii_digit())
}

fn is_dm_thread(platform: &str, kind: u32) -> bool {
    (platform == "messenger" && matches!(kind, 0 | 1 | 7 | 10 | 13 | 15)) || (platform == "zalo" && kind == 0)
}

fn clean_str(s: &str) -> Cow<'_, str> {
    if s.contains('\0') {
        Cow::Owned(s.replace('\0', ""))
    } else {
        Cow::Borrowed(s)
    }
}

fn get_str<'a>(event: &'a Value, key: &str) -> Cow<'a, str> {
    match event.get(key).and_then(Value::as_str) {
        Some(s) => clean_str(s),
        None => Cow::Borrowed(""),
    }
}

fn get_id<'a>(event: &'a Value, key: &str) -> Cow<'a, str> {
    match event.get(key) {
        Some(Value::String(s)) => clean_str(s),
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                Cow::Owned(i.to_string())
            } else if let Some(u) = n.as_u64() {
                Cow::Owned(u.to_string())
            } else {
                Cow::Borrowed("")
            }
        }
        _ => Cow::Borrowed(""),
    }
}

fn normalize_f64_ts_ms(f: f64) -> i64 {
    if !f.is_finite() || f <= 0.0 {
        return 0;
    }
    if (1_000_000_000.0..10_000_000_000.0).contains(&f) {
        (f * 1000.0).round() as i64
    } else {
        normalize_ts_ms(f as i64)
    }
}

fn get_timestamp(event: &Value, key: &str) -> i64 {
    match event.get(key) {
        Some(Value::Number(n)) => n
            .as_i64()
            .map(normalize_ts_ms)
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()).map(normalize_ts_ms))
            .or_else(|| n.as_f64().map(normalize_f64_ts_ms))
            .unwrap_or(0),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if let Ok(v) = trimmed.parse::<i64>() {
                normalize_ts_ms(v)
            } else if let Ok(f) = trimmed.parse::<f64>() {
                normalize_f64_ts_ms(f)
            } else {
                0
            }
        }
        _ => 0,
    }
}

fn attachment_fallback_snippet(attachments: &[Attachment]) -> &'static str {
    match attachments.first().map(|a| a.kind.as_str()) {
        Some("image") => "[Hình ảnh]",
        Some("video") => "[Video]",
        Some("audio") => "[Âm thanh]",
        Some("sticker") => "[Nhãn dán]",
        Some(_) => "[Tệp đính kèm]",
        None => "",
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Attachment {
    pub kind: String,
    pub url: String,
    pub preview_url: String,
    pub name: String,
    pub subtitle: String,
    pub header: String,
    pub header_avatar: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reaction {
    pub sender_id: String,
    pub emoji: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallInfo {
    pub mode: String,
    pub state: String,
    pub duration_sec: u64,
    pub paired: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThreadMember {
    pub id: String,
    pub name: String,
    pub avatar_url: String,
    pub role: String,
}

#[derive(Clone, Debug, Default)]
pub struct Contact {
    pub name: String,
    pub avatar_url: String,
    pub cover_url: String,
    pub online: bool,
    presence_until: i64,
    pub last_active_ts: i64,
}

#[derive(Clone, Debug, Default)]
pub struct LiveNotification {
    pub seq: u64,
    pub platform: String,
    pub account_id: String,
    pub thread_id: String,
    pub message_id: String,
    pub sender: String,
    pub sender_avatar: String,
    pub text: String,
    pub timestamp: i64,
    pub attachment_kind: String,
}

#[derive(Clone, Debug, Default)]
pub struct Message {
    pub id: String,
    pub sender_id: String,
    pub sender: String,
    pub sender_avatar: String,
    pub text: String,
    pub recalled_text: Option<String>,
    pub quote: Option<Value>,
    pub own: bool,
    pub historical: bool,
    pub timestamp: i64,
    pub status: String,
    pub attachments: Vec<Attachment>,
    pub reactions: Vec<Reaction>,
    pub call: Option<CallInfo>,
}

fn message_order(a: &Message, b: &Message) -> Ordering {
    let timestamp = |m: &Message| {
        if m.timestamp <= 0 && m.status == "Đang gửi" {
            i64::MAX
        } else {
            m.timestamp.max(0)
        }
    };
    timestamp(a).cmp(&timestamp(b)).then_with(|| {
        if !a.id.is_empty()
            && !b.id.is_empty()
            && a.id.bytes().all(|c| c.is_ascii_digit())
            && b.id.bytes().all(|c| c.is_ascii_digit())
        {
            a.id.len().cmp(&b.id.len()).then_with(|| a.id.cmp(&b.id))
        } else {
            a.id.cmp(&b.id)
        }
    })
}

const RECALLED_TEXT: &str = "[Tin nhắn đã được thu hồi]";

fn recallable(text: &str) -> bool {
    !text.trim().is_empty() && !is_call_signal(text) && !matches!(text, RECALLED_TEXT
        | "[Hình ảnh]" | "[Nhãn dán]" | "[Video]" | "[Tin nhắn thoại]"
        | "[Tin nhắn không phải văn bản]" | "[Liên kết]" | "[Tệp]")
}

fn received_quote(value: &Value) -> Option<Value> {
    let id = value.get("id")?.as_str()?;
    let text = value["text"].as_str().unwrap_or_default();
    if id.len() > 512 || (id.is_empty() && text.is_empty()) { return None; }
    Some(json!({
        "id":id, "sender_id":value["sender_id"].as_str().unwrap_or_default(),
        "sender":value["sender"].as_str().unwrap_or_default().chars().take(120).collect::<String>(),
        "text":text.chars().take(200).collect::<String>(),
        "own":value["own"].as_bool().unwrap_or(false)
    }))
}

// Some delivery echoes only carry a reference, or omit it altogether.
fn merge_quote(quote: &mut Option<Value>, previous: Option<Value>) {
    let Some(old) = previous else { return; };
    let Some(new) = quote else { *quote = Some(old); return; };
    if new["id"] == old["id"] {
        for key in ["text", "sender", "sender_id"] {
            if new[key].as_str().unwrap_or_default().is_empty() { new[key] = old[key].clone(); }
        }
        if old["own"] == true { new["own"] = json!(true); }
    }
}

fn merge_message(existing: &mut Message, mut incoming: Message, recalled: bool) {
    if existing.text == RECALLED_TEXT {
        if existing.recalled_text.is_none() && incoming.text == RECALLED_TEXT {
            existing.recalled_text = incoming.recalled_text;
        }
        return;
    }
    let is_recalled = recalled || incoming.text == RECALLED_TEXT;
    if is_recalled {
        incoming.own = existing.own;
        if existing.call.is_none() && recallable(&existing.text) {
            incoming.recalled_text = Some(std::mem::take(&mut existing.text));
        }
    }
    if incoming.sender_avatar.is_empty() && !existing.sender_avatar.is_empty() {
        incoming.sender_avatar = std::mem::take(&mut existing.sender_avatar);
    }
    if (incoming.sender.is_empty() || is_numeric_id(&incoming.sender))
        && !existing.sender.is_empty()
        && !is_numeric_id(&existing.sender)
    {
        incoming.sender = std::mem::take(&mut existing.sender);
    }
    if incoming.sender_id.is_empty() && !existing.sender_id.is_empty() {
        incoming.sender_id = std::mem::take(&mut existing.sender_id);
    }
    if incoming.text.is_empty() && !existing.text.is_empty() {
        incoming.text = std::mem::take(&mut existing.text);
    }
    if (incoming.timestamp <= 0 || is_recalled) && existing.timestamp > 0 {
        incoming.timestamp = existing.timestamp;
    }
    if incoming.status.is_empty() && existing.status == "Đã gửi" {
        incoming.status = std::mem::take(&mut existing.status);
    }
    if !is_recalled && incoming.reactions.is_empty() && !existing.reactions.is_empty() {
        incoming.reactions = std::mem::take(&mut existing.reactions);
    }
    if !is_recalled && incoming.attachments.is_empty() && !existing.attachments.is_empty() {
        incoming.attachments = std::mem::take(&mut existing.attachments);
    }
    if !is_recalled {
        merge_quote(&mut incoming.quote, existing.quote.take());
        if let (Some(old), Some(new)) = (&existing.call, &mut incoming.call) {
            new.paired |= old.paired;
            if old.paired && (old.state == "rejected" || matches!(new.state.as_str(), "ongoing" | "started")) {
                new.state.clone_from(&old.state);
                incoming.text.clone_from(&existing.text);
            }
        } else if incoming.call.is_none() {
            incoming.call = existing.call.take();
        }
    }
    incoming.historical = existing.historical || incoming.historical;
    *existing = incoming;
}

/// Inserts or updates a message while preserving `message_order` and bounding length.
/// Returns `true` if the buffer evicted at least one item to enforce `limit`.
fn upsert_message(
    messages: &mut Vec<Message>,
    message: Message,
    limit: usize,
    keep_oldest: bool,
    recalled: bool,
) -> bool {
    if let Some(pos) = messages.iter().rposition(|m| m.id == message.id) {
        let old_ts = messages[pos].timestamp;
        let old_status_pending = messages[pos].status == "Đang gửi";
        merge_message(&mut messages[pos], message, recalled);
        let new_status_pending = messages[pos].status == "Đang gửi";
        if messages[pos].timestamp != old_ts || old_status_pending != new_status_pending {
            let item = messages.remove(pos);
            let insert_at =
                messages.partition_point(|m| message_order(m, &item) == Ordering::Less);
            messages.insert(insert_at, item);
        }
    } else if messages
        .last()
        .is_none_or(|last| message_order(last, &message) != Ordering::Greater)
    {
        messages.push(message);
    } else {
        let insert_at =
            messages.partition_point(|m| message_order(m, &message) == Ordering::Less);
        messages.insert(insert_at, message);
    }
    if messages.len() > limit {
        if keep_oldest {
            messages.truncate(limit);
        } else {
            messages.drain(..messages.len() - limit);
        }
        true
    } else {
        false
    }
}

#[derive(Clone, Debug, Default)]
pub struct HistoryWindow {
    pub active: bool,
    pub loading: bool,
    pub loaded: bool,
    pub request_id: String,
    pub before: i64,
    pub after: i64,
    pub cursor: String,
    pub newer: bool,
    pub newer_end: bool,
    pub has_more: bool,
    pub error: String,
    pub pin_required: bool,
    pub messages: Vec<Message>,
    pending: Vec<Message>,
    detached_tail: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Thread {
    pub platform: String,
    pub account_id: String,
    pub id: String,
    pub kind: u32,
    pub title: String,
    pub avatar_url: String,
    pub cover_url: String,
    pub cover_state: CoverState,
    pub snippet: String,
    pub timestamp: i64,
    pub online: bool,
    presence_until: i64,
    pub last_active_ts: i64,
    pub typing: Vec<(String, Instant)>,
    pub mute_until: i64,
    pub member_count: u32,
    pub members: Vec<ThreadMember>,
    pub unread_count: u32,
    pub last_read_ts: i64,
    peer_read_ts: i64,
    peer_delivered_ts: i64,
    peer_receipts: HashMap<String, ReceiptStatus>,
    peer_receipt_order: std::collections::VecDeque<String>,
    pub reported_read: HashSet<String>,
    pub messages: Vec<Message>,
    pub draft: String,
    pub history: HistoryWindow,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CoverState {
    #[default]
    Idle,
    Loading,
    Ready,
    Unavailable,
}

impl CoverState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Loading => "loading",
            Self::Ready => "ready",
            Self::Unavailable => "unavailable",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ReceiptStatus {
    Delivered,
    Read,
}

impl Thread {
    pub fn message_status<'a>(&self, message: &'a Message) -> &'a str {
        if !message.own || message.text == RECALLED_TEXT || message.id.starts_with("local-call:") {
            return "";
        }
        if !matches!(message.status.as_str(), "" | "Đã gửi") {
            return &message.status;
        }
        let exact = self.peer_receipts.get(&message.id).copied();
        if exact == Some(ReceiptStatus::Read)
            || (message.timestamp > 0 && message.timestamp <= self.peer_read_ts)
        {
            "Đã xem"
        } else if exact == Some(ReceiptStatus::Delivered)
            || (message.timestamp > 0 && message.timestamp <= self.peer_delivered_ts)
        {
            "Đã nhận"
        } else {
            "Đã gửi"
        }
    }

    fn record_peer_receipt(&mut self, event: &Value, status: ReceiptStatus) {
        let watermark = get_timestamp(event, "watermark_ts");
        if watermark > 0 {
            let target = match status {
                ReceiptStatus::Delivered => &mut self.peer_delivered_ts,
                ReceiptStatus::Read => &mut self.peer_read_ts,
            };
            *target = (*target).max(watermark);
        }
        for id in event["message_ids"].as_array().into_iter().flatten().take(512) {
            let Some(id) = id.as_str().filter(|id| !id.is_empty() && id.len() <= 200) else {
                continue;
            };
            if let Some(previous) = self.peer_receipts.get_mut(id) {
                *previous = (*previous).max(status);
            } else {
                if self.peer_receipt_order.len() >= 1024
                    && let Some(old) = self.peer_receipt_order.pop_front()
                {
                    self.peer_receipts.remove(&old);
                }
                self.peer_receipt_order.push_back(id.to_owned());
                self.peer_receipts.insert(id.to_owned(), status);
            }
        }
    }

    pub fn web_snapshot(&self, selected: bool) -> Value {
        let encode_messages = |messages: &[Message]| -> Vec<Value> {
            messages
                .iter()
                .map(|m| {
                    let atts: Vec<Value> = m
                        .attachments
                        .iter()
                        .map(|a| {
                            let mut obj = json!({
                                "kind": a.kind,
                                "url": a.url,
                                "preview_url": a.preview_url,
                                "name": a.name,
                            });
                            if !a.subtitle.is_empty() {
                                obj["subtitle"] = json!(a.subtitle);
                            }
                            if !a.header.is_empty() {
                                obj["header"] = json!(a.header);
                            }
                            if !a.header_avatar.is_empty() {
                                obj["header_avatar"] = json!(a.header_avatar);
                            }
                            obj
                        })
                        .collect();
                    let reacts: Vec<Value> = m
                        .reactions
                        .iter()
                        .map(|r| {
                            json!({
                                "sender_id": r.sender_id,
                                "emoji": r.emoji,
                            })
                        })
                        .collect();
                    let mut obj = json!({
                        "id": m.id,
                        "sender_id": m.sender_id,
                        "sender": m.sender,
                        "sender_avatar": m.sender_avatar,
                        "text": m.text,
                        "own": m.own,
                        "historical": m.historical,
                        "timestamp": m.timestamp,
                        "status": self.message_status(m),
                        "attachments": atts,
                        "reactions": reacts,
                    });
                    if let Some(call) = &m.call {
                        obj["call"] = json!({
                            "mode": call.mode,
                            "state": call.state,
                            "duration_sec": call.duration_sec,
                        });
                    }
                    if selected && let Some(original) = &m.recalled_text {
                        obj["recalled_text"] = json!(original);
                    }
                    if selected && let Some(quote) = &m.quote {
                        obj["quote"] = quote.clone();
                    }
                    obj
                })
                .collect()
        };
        let msgs = if selected {
            encode_messages(&self.messages)
        } else {
            self.messages
                .last()
                .map(|m| {
                    vec![json!({
                        "id": m.id,
                        "sender": m.sender,
                        "own": m.own,
                        "historical": m.historical,
                        "text": if is_call_signal(&m.text) {
                            if m.text.len() <= 8192 && m.text.ends_with(']') {
                                m.text.clone()
                            } else {
                                "📞 Cuộc gọi P2P ChatHub".to_owned()
                            }
                        } else {
                            m.text.chars().take(512).collect::<String>()
                        },
                        "timestamp": m.timestamp,
                        "status": self.message_status(m),
                    })]
                })
                .unwrap_or_default()
        };
        let typing_names: Vec<&str> = self.typing.iter().map(|(name, _)| name.as_str()).collect();
        let members_json: Vec<Value> = if selected {
            self.members
                .iter()
                .map(|m| {
                    json!({
                        "id": m.id,
                        "name": m.name,
                        "avatar_url": m.avatar_url,
                        "role": m.role,
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        json!({
            "platform": self.platform,
            "account_id": self.account_id,
            "id": self.id,
            "kind": self.kind,
            "title": self.title,
            "avatar_url": self.avatar_url,
            "cover_url": self.cover_url,
            "cover_state": self.cover_state.as_str(),
            "snippet": self.snippet,
            "timestamp": self.activity_ts(),
            "online": self.online,
            "last_active_ts": self.last_active_ts,
            "presence_until": self.presence_until,
            "typing": typing_names,
            "mute_until": self.mute_until,
            "member_count": self.member_count.max(self.members.len() as u32),
            "members": members_json,
            "unread_count": self.unread_count,
            "last_read_ts": self.last_read_ts,
            "draft": self.draft,
            "messages": msgs,
            "history": {
                "active": self.history.active,
                "loading": self.history.loading,
                "loaded": self.history.loaded,
                "before": self.history.before,
                "after": self.history.after,
                "cursor": self.history.cursor,
                "newer": self.history.newer,
                "newer_end": self.history.newer_end,
                "detached_tail": self.history.detached_tail,
                "request_id": self.history.request_id,
                "has_more": self.history.has_more,
                "error": self.history.error,
                "pin_required": self.history.pin_required,
                "messages": encode_messages(if selected { &self.history.messages } else { &[] }),
            },
        })
    }

    pub fn activity_ts(&self) -> i64 {
        self.messages
            .iter()
            .map(|m| m.timestamp)
            .fold(self.timestamp, i64::max)
    }

    pub fn reply_quote(&self, id: &str) -> Result<Option<Value>, &'static str> {
        if id.is_empty() { return Ok(None); }
        let m = self.messages.iter().chain(&self.history.messages)
            .find(|m| m.id == id)
            .filter(|m| m.text != RECALLED_TEXT && m.call.is_none() && !is_call_signal(&m.text)
                && !matches!(m.status.as_str(), "Đang gửi" | "Chưa xác nhận gửi"))
            .ok_or("Tin nhắn gốc không còn khả dụng. Hãy chọn lại tin cần trả lời.")?;
        let sender_id = if m.own { &self.account_id } else { &m.sender_id };
        let text = if m.text.is_empty() { attachment_fallback_snippet(&m.attachments) } else { &m.text };
        Ok(Some(json!({"id":m.id, "sender_id":sender_id, "sender":m.sender, "own":m.own,
            "text":text.chars().take(200).collect::<String>()})))
    }

    pub fn send_command(&self, request_id: &str, text: &str) -> Result<Value, &'static str> {
        if text.trim().is_empty() || text.chars().count() > 10_000 || request_id.is_empty() {
            return Err("Tin nhắn phải có từ 1 đến 10.000 ký tự.");
        }
        Ok(json!({
            "cmd": "send",
            "platform": self.platform,
            "account_id": self.account_id,
            "thread_id": self.id,
            "thread_type": self.kind,
            "text": text,
            "request_id": request_id,
        }))
    }
}

#[derive(Default)]
pub struct Model {
    pub threads: Vec<Thread>,
    pub contacts: HashMap<(String, String, String), Contact>,
    pub live_notifications: Vec<LiveNotification>,
    next_notif_seq: u64,
    // A server mute list can arrive before the inbox. Do not create phantom chats.
    pending_mutes: HashMap<(String, String, String), i64>,
    early_activity: std::collections::VecDeque<(Instant, Value)>,
    thread_index: HashMap<(String, String, String), usize>,
    sender_threads: HashMap<(String, String, String), Vec<usize>>,
}

impl Model {
    pub fn clear_platform(&mut self, platform: &str) {
        self.threads.retain(|thread| thread.platform != platform);
        self.contacts.retain(|(p, _, _), _| p != platform);
        self.live_notifications.retain(|n| n.platform != platform);
        self.pending_mutes.retain(|(p,_,_),_| p != platform);
        self.early_activity.retain(|(_,e)| e["platform"] != platform);
        self.thread_index.clear();
        self.sender_threads.clear();
        self.sync_indices();
    }

    pub fn live_notifications_snapshot(&self) -> Vec<Value> {
        self.live_notifications
            .iter()
            .map(|n| {
                json!({
                    "seq": n.seq,
                    "platform": n.platform,
                    "account_id": n.account_id,
                    "thread_id": n.thread_id,
                    "message_id": n.message_id,
                    "sender": n.sender,
                    "sender_avatar": n.sender_avatar,
                    "text": n.text,
                    "timestamp": n.timestamp,
                    "attachment_kind": n.attachment_kind,
                })
            })
            .collect()
    }

    fn sync_indices(&mut self) {
        if self.thread_index.len() == self.threads.len() {
            return;
        }
        self.thread_index.clear();
        self.sender_threads.clear();
        for (idx, t) in self.threads.iter().enumerate() {
            self.thread_index
                .insert((t.platform.clone(), t.account_id.clone(), t.id.clone()), idx);
            for m in t
                .messages
                .iter()
                .chain(t.history.messages.iter())
                .chain(t.history.pending.iter())
            {
                if !m.sender_id.is_empty() {
                    let list = self
                        .sender_threads
                        .entry((
                            t.platform.clone(),
                            t.account_id.clone(),
                            m.sender_id.clone(),
                        ))
                        .or_default();
                    if !list.contains(&idx) {
                        list.push(idx);
                    }
                }
                if !m.sender.is_empty() && m.sender != m.sender_id {
                    let list = self
                        .sender_threads
                        .entry((t.platform.clone(), t.account_id.clone(), m.sender.clone()))
                        .or_default();
                    if !list.contains(&idx) {
                        list.push(idx);
                    }
                }
            }
            for member in &t.members {
                if !member.id.is_empty() {
                    let list = self
                        .sender_threads
                        .entry((
                            t.platform.clone(),
                            t.account_id.clone(),
                            member.id.clone(),
                        ))
                        .or_default();
                    if !list.contains(&idx) {
                        list.push(idx);
                    }
                }
            }
        }
    }

    fn record_sender(&mut self, platform: &str, account_id: &str, key: &str, thread_idx: usize) {
        if key.is_empty() {
            return;
        }
        let list = self
            .sender_threads
            .entry((platform.to_owned(), account_id.to_owned(), key.to_owned()))
            .or_default();
        if !list.contains(&thread_idx) {
            list.push(thread_idx);
        }
    }

    pub fn find_thread_index(&mut self, platform: &str, account_id: &str, id: &str) -> Option<usize> {
        self.sync_indices();
        self.thread_index
            .get(&(platform.to_owned(), account_id.to_owned(), id.to_owned()))
            .copied()
    }

    pub fn inbox_order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.threads.len()).collect();
        order.sort_by(|&a, &b| {
            let ta = &self.threads[a];
            let tb = &self.threads[b];
            tb.activity_ts()
                .cmp(&ta.activity_ts())
                .then_with(|| ta.platform.cmp(&tb.platform))
                .then_with(|| ta.id.cmp(&tb.id))
                .then_with(|| ta.account_id.cmp(&tb.account_id))
        });
        order
    }

    pub fn expire_activity(&mut self, now: Instant) -> bool {
        let mut changed = false;
        let wall = now_epoch_ms();
        for thread in &mut self.threads {
            if thread.online && thread.presence_until <= wall {
                thread.online = false;
                changed = true;
            }
            if thread.mute_until > 0 && thread.mute_until <= wall {
                thread.mute_until = 0;
                changed = true;
            }
            let before = thread.typing.len();
            thread.typing.retain(|(_, expires_at)| *expires_at > now);
            if thread.typing.len() != before {
                changed = true;
            }
        }
        changed
    }

    pub fn mark_thread_read(&mut self, index: usize) -> bool {
        let Some(thread) = self.threads.get_mut(index) else {
            return false;
        };
        let activity = thread.activity_ts();
        let changed = thread.unread_count != 0 || activity > thread.last_read_ts;
        thread.unread_count = 0;
        if activity > thread.last_read_ts {
            thread.last_read_ts = activity;
        }
        changed
    }

    pub fn fail_pending(&mut self, platform: &str) {
        for ((contact_platform, _, _), contact) in &mut self.contacts {
            if contact_platform == platform {
                contact.online = false;
                contact.presence_until = 0;
            }
        }
        for thread in self.threads.iter_mut().filter(|t| t.platform == platform) {
            thread.online = false;
            thread.presence_until = 0;
            thread.typing.clear();
            for message in thread
                .messages
                .iter_mut()
                .chain(thread.history.messages.iter_mut())
                .filter(|m| m.status == "Đang gửi")
            {
                message.status = "Chưa xác nhận gửi".into();
            }
            if thread.history.loading {
                thread.history.loading = false;
                thread.history.pending.clear();
                thread.history.request_id.clear();
                thread.history.pin_required = false;
                thread.history.error =
                    "Kết nối đã dừng khi tải lịch sử. Kết nối lại rồi thử tiếp.".into();
                if !thread.history.loaded {
                    thread.history.active = false;
                }
            }
        }
    }

    #[cfg(test)]
    pub fn queue(&mut self, index: usize, request_id: &str, text: &str) -> Result<Value, &'static str> {
        self.queue_reply(index, request_id, text, "")
    }

    pub fn queue_reply(
        &mut self,
        index: usize,
        request_id: &str,
        text: &str,
        reply_to: &str,
    ) -> Result<Value, &'static str> {
        let platform = &self
            .threads
            .get(index)
            .ok_or("Chọn hội thoại trước.")?
            .platform;
        if self
            .threads
            .iter()
            .any(|t| &t.platform == platform && t.messages.iter().any(|m| m.status == "Đang gửi"))
        {
            return Err("Đang chờ xác nhận tin trước từ kênh này.");
        }
        let thread = self.threads.get_mut(index).ok_or("Chọn hội thoại trước.")?;
        let mut command = thread.send_command(request_id, text)?;
        let quote = thread.reply_quote(reply_to)?;
        if let Some(q) = &quote { command["quote"] = q.clone(); }
        if !request_id.starts_with("forward-") { thread.draft = text.to_owned(); }
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        if timestamp >= thread.timestamp {
            thread.timestamp = timestamp;
            thread.snippet = text.to_owned();
        } else if thread.snippet.is_empty() {
            thread.snippet = text.to_owned();
        }
        if !request_id.starts_with("forward-") {
            thread.unread_count = 0;
            thread.last_read_ts = thread.last_read_ts.max(timestamp);
        }
        let optimistic = Message {
            id: request_id.to_owned(),
            sender_id: String::new(),
            sender: "Bạn".into(),
            sender_avatar: String::new(),
            text: text.into(),
            recalled_text: None,
            quote,
            own: true,
            historical: false,
            timestamp,
            status: "Đang gửi".into(),
            attachments: Vec::new(),
            reactions: Vec::new(),
            call: None,
        };
        upsert_message(&mut thread.messages, optimistic.clone(), 300, false, false);
        if thread.history.active {
            if thread.history.detached_tail {
                let had_more = thread.history.has_more || !thread.history.messages.is_empty();
                thread.history = HistoryWindow::default();
                thread.history.has_more = had_more;
            } else if upsert_message(&mut thread.history.messages, optimistic, 300, false, false) {
                thread.history.has_more = true;
            }
        }
        Ok(command)
    }

    pub fn queue_attachment(
        &mut self,
        index: usize,
        request_id: &str,
        caption: &str,
        attachment: Attachment,
        quote: Option<Value>,
    ) -> Result<(), &'static str> {
        if request_id.is_empty() {
            return Err("Mã yêu cầu gửi tệp không hợp lệ.");
        }
        if caption.chars().count() > 10_000 {
            return Err("Chú thích tệp không được vượt quá 10.000 ký tự.");
        }
        let platform = &self
            .threads
            .get(index)
            .ok_or("Chọn hội thoại trước.")?
            .platform;
        if self
            .threads
            .iter()
            .any(|t| &t.platform == platform && t.messages.iter().any(|m| m.status == "Đang gửi"))
        {
            return Err("Đang chờ xác nhận tin trước từ kênh này.");
        }
        let thread = self.threads.get_mut(index).ok_or("Chọn hội thoại trước.")?;
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        let attachments = vec![attachment];
        let snippet = if !caption.trim().is_empty() {
            caption.to_owned()
        } else {
            attachment_fallback_snippet(&attachments).to_owned()
        };
        if timestamp >= thread.timestamp {
            thread.timestamp = timestamp;
            thread.snippet = snippet;
        } else if thread.snippet.is_empty() {
            thread.snippet = snippet;
        }
        if !request_id.starts_with("forward-") {
            thread.unread_count = 0;
            thread.last_read_ts = thread.last_read_ts.max(timestamp);
        }
        let optimistic = Message {
            id: request_id.to_owned(),
            sender_id: String::new(),
            sender: "Bạn".into(),
            sender_avatar: String::new(),
            text: caption.to_owned(),
            recalled_text: None,
            quote,
            own: true,
            historical: false,
            timestamp,
            status: "Đang gửi".into(),
            attachments,
            reactions: Vec::new(),
            call: None,
        };
        upsert_message(&mut thread.messages, optimistic.clone(), 300, false, false);
        if thread.history.active {
            if thread.history.detached_tail {
                let had_more = thread.history.has_more || !thread.history.messages.is_empty();
                thread.history = HistoryWindow::default();
                thread.history.has_more = had_more;
            } else if upsert_message(&mut thread.history.messages, optimistic, 300, false, false) {
                thread.history.has_more = true;
            }
        }
        Ok(())
    }

    pub fn ack(&mut self, request_id: &str, remote_id: Option<&str>) {
        let apply_ack = |messages: &mut Vec<Message>, draft: Option<&mut String>| -> bool {
            if let Some(index) = messages
                .iter()
                .position(|m| m.id == request_id && m.status == "Đang gửi")
            {
                if let Some(remote_id) = remote_id.filter(|id| !id.is_empty()) {
                    if let Some(d) = draft
                        && !request_id.starts_with("forward-") && *d == messages[index].text
                    {
                        d.clear();
                    }
                    if let Some(echo_idx) = messages.iter().position(|m| m.id == remote_id) {
                        if messages[echo_idx].status.is_empty() {
                            messages[echo_idx].status = "Đã gửi".into();
                        }
                        if echo_idx == index {
                            messages[index].status = "Đã gửi".into();
                            return true;
                        }
                        if messages[echo_idx].text != RECALLED_TEXT
                            && messages[echo_idx].attachments.is_empty()
                            && !messages[index].attachments.is_empty()
                        {
                            let atts = std::mem::take(&mut messages[index].attachments);
                            messages[echo_idx].attachments = atts;
                        }
                        if messages[echo_idx].text != RECALLED_TEXT {
                            let previous = messages[index].quote.take();
                            merge_quote(&mut messages[echo_idx].quote, previous);
                        }
                        messages.remove(index);
                    } else {
                        messages[index].id = remote_id.to_owned();
                        messages[index].status = "Đã gửi".into();
                        messages.sort_by(message_order);
                    }
                } else {
                    messages[index].status = "Chưa xác nhận gửi".into();
                }
                true
            } else {
                false
            }
        };
        for thread in &mut self.threads {
            let matched_live = apply_ack(&mut thread.messages, Some(&mut thread.draft));
            let matched_hist = apply_ack(&mut thread.history.messages, None);
            if matched_live || matched_hist {
                return;
            }
        }
    }

    fn apply_history_page_error(
        &mut self,
        platform: &str,
        id: &str,
        req_id: &str,
        error: String,
    ) {
        if let Some(thread) = self.threads.iter_mut().find(|t| {
            t.platform == platform
                && t.id == id
                && t.history.loading
                && t.history.request_id == req_id
        }) {
            thread.history.loading = false;
            thread.history.pin_required = false;
            thread.history.error = error;
            thread.history.pending.clear();
            if !thread.history.loaded {
                thread.history.active = false;
            }
        }
    }

    pub fn apply(&mut self, event: &Value) -> Result<(), &'static str> {
        self.apply_with_selected(event, None)
    }

    pub fn apply_with_selected(
        &mut self,
        event: &Value,
        selected: Option<usize>,
    ) -> Result<(), &'static str> {
        self.sync_indices();
        let platform = get_str(event, "platform");
        let account_id = get_id(event, "account_id");
        let event_kind = get_str(event, "event");
        if !matches!(platform.as_ref(), "zalo" | "messenger") {
            return Err("Dữ liệu hội thoại không hợp lệ.");
        }
        if account_id.is_empty() {
            if event_kind == "history_page" {
                let id = get_id(event, "thread_id");
                let error = get_str(event, "error");
                if !id.is_empty() && !error.is_empty() {
                    let req_id = get_str(event, "request_id");
                    self.apply_history_page_error(
                        platform.as_ref(),
                        id.as_ref(),
                        req_id.as_ref(),
                        error.into_owned(),
                    );
                    return Ok(());
                }
            }
            return Err("Dữ liệu hội thoại không hợp lệ.");
        }

        if event_kind == "presence" {
            let peer_id = {
                let tid = get_id(event, "thread_id");
                if !tid.is_empty() {
                    tid
                } else {
                    let id = get_id(event, "id");
                    if !id.is_empty() {
                        id
                    } else {
                        get_id(event, "user_id")
                    }
                }
            };
            if peer_id.is_empty() {
                return Err("Dữ liệu trạng thái hoạt động không hợp lệ.");
            }
            let online = event["online"].as_bool().or_else(|| match event["state"].as_str() {
                Some("online") => Some(true),
                Some("offline" | "unknown") => Some(false),
                _ => None,
            });
            let last_active_ts = get_timestamp(event, "last_active_ts");
            let contact_key = (
                platform.as_ref().to_owned(),
                account_id.as_ref().to_owned(),
                peer_id.as_ref().to_owned(),
            );
            let entry = self.contacts.entry(contact_key.clone()).or_default();
            if event["hidden"] == true {
                entry.online = false;
                entry.presence_until = 0;
                entry.last_active_ts = 0;
            } else {
                if let Some(online) = online {
                    let until = get_timestamp(event, "until");
                    entry.presence_until = if until > 0 { until } else { now_epoch_ms() + 90_000 };
                    entry.online = online && entry.presence_until > now_epoch_ms();
                }
                entry.last_active_ts = entry.last_active_ts.max(last_active_ts);
            }
            if let Some(&idx) = self.thread_index.get(&contact_key)
                && let Some(thread) = self.threads.get_mut(idx)
                && is_dm_thread(&thread.platform, thread.kind)
            {
                thread.online = entry.online && entry.presence_until > now_epoch_ms();
                thread.presence_until = entry.presence_until;
                thread.last_active_ts = entry.last_active_ts;
            }
            return Ok(());
        }

        if event_kind == "thread_cover" {
            let id = get_id(event, "thread_id");
            let cover = get_str(event, "cover_url");
            if platform == "messenger"
                && let Some(idx) = self.find_thread_index(&platform, &account_id, &id)
                && is_dm_thread(&platform, self.threads[idx].kind)
            {
                let thread = &mut self.threads[idx];
                thread.cover_state = if cover.is_empty() {
                    CoverState::Unavailable
                } else {
                    thread.cover_url = cover.into_owned();
                    CoverState::Ready
                };
            }
            return Ok(());
        }

        if event_kind == "thread_mute" {
            let id = get_id(event, "thread_id");
            let until = event["mute_until"].as_i64().ok_or("Thiếu hạn tắt thông báo.")?;
            if id.is_empty() { return Err("Thiếu hội thoại."); }
            let key = (platform.into_owned(), account_id.into_owned(), id.into_owned());
            if let Some(&idx) = self.thread_index.get(&key) {
                self.threads[idx].mute_until = until;
            } else if until == 0 {
                self.pending_mutes.remove(&key);
            } else if self.pending_mutes.len() < 20_000 {
                self.pending_mutes.insert(key, until);
            }
            return Ok(());
        }
        if platform == "messenger" && matches!(event_kind.as_ref(), "typing" | "receipt") {
            let id = get_id(event, "thread_id");
            if !id.is_empty() && self.find_thread_index(&platform, &account_id, &id).is_none() {
                if self.early_activity.len() >= 512 { self.early_activity.pop_front(); }
                self.early_activity.push_back((Instant::now(), event.clone()));
                return Ok(());
            }
        }
        if event_kind == "typing" {
            let thread_id = get_id(event, "thread_id");
            if thread_id.is_empty() {
                return Err("Dữ liệu trạng thái đang gõ không hợp lệ.");
            }
            let thread_key = (
                platform.as_ref().to_owned(),
                account_id.as_ref().to_owned(),
                thread_id.as_ref().to_owned(),
            );
            let Some(&idx) = self.thread_index.get(&thread_key) else {
                return Ok(());
            };
            let active = event.get("active").and_then(Value::as_bool).unwrap_or(true);
            let sender_id = get_id(event, "sender_id").into_owned();
            if !sender_id.is_empty() && sender_id == account_id.as_ref() {
                return Ok(());
            }
            let raw_sender = get_str(event, "sender").into_owned();
            let mut resolved_name = raw_sender.clone();
            let lookup_id = if !sender_id.is_empty() {
                sender_id.as_str()
            } else {
                raw_sender.as_str()
            };
            if !lookup_id.is_empty()
                && (resolved_name.is_empty()
                    || resolved_name == lookup_id
                    || is_numeric_id(&resolved_name))
            {
                let lookup_key = (
                    platform.as_ref().to_owned(),
                    account_id.as_ref().to_owned(),
                    lookup_id.to_owned(),
                );
                if let Some(c) = self.contacts.get(&lookup_key)
                    && !c.name.is_empty()
                {
                    resolved_name = c.name.clone();
                }
            }
            if let Some(thread) = self.threads.get_mut(idx) {
                if resolved_name.is_empty() {
                    if !sender_id.is_empty() {
                        resolved_name = sender_id.clone();
                    } else if is_dm_thread(&thread.platform, thread.kind) && !thread.title.is_empty()
                    {
                        resolved_name = thread.title.clone();
                    } else if active {
                        resolved_name = "Ai đó".to_owned();
                    }
                }
                if !active && raw_sender.is_empty() && sender_id.is_empty() {
                    thread.typing.clear();
                } else {
                    thread.typing.retain(|(name, _)| {
                        name != &resolved_name
                            && (raw_sender.is_empty() || name != &raw_sender)
                            && (sender_id.is_empty() || name != &sender_id)
                    });
                    if active && !resolved_name.is_empty() {
                        thread.typing.push((resolved_name, Instant::now() + TYPING_TTL));
                        if thread.typing.len() > 10 {
                            let excess = thread.typing.len() - 10;
                            thread.typing.drain(..excess);
                        }
                    }
                }
            }
            return Ok(());
        }

        if event_kind == "read" || event_kind == "receipt" {
            let thread_id = get_id(event, "thread_id");
            if thread_id.is_empty() {
                return Err("Dữ liệu đã đọc không hợp lệ.");
            }
            let thread_key = (
                platform.as_ref().to_owned(),
                account_id.as_ref().to_owned(),
                thread_id.as_ref().to_owned(),
            );
            let Some(&idx) = self.thread_index.get(&thread_key) else {
                return Ok(());
            };
            let sender_id = get_id(event, "sender_id");
            let is_self = event["own"].as_bool() == Some(true)
                || event["self"].as_bool() == Some(true)
                || sender_id.is_empty()
                || sender_id.as_ref() == account_id.as_ref();
            let status = get_str(event, "status");
            let is_read_status =
                event_kind == "read" || status.is_empty() || status == "read" || status == "seen";
            let thread = &mut self.threads[idx];
            if is_self && is_read_status {
                let watermark = get_timestamp(event, "watermark_ts");
                if watermark > 0 {
                    thread.last_read_ts = thread.last_read_ts.max(watermark);
                    if thread.last_read_ts >= thread.activity_ts() {
                        thread.unread_count = 0;
                    }
                    return Ok(());
                }
                let read_ts = get_timestamp(event, "last_read_ts")
                    .max(get_timestamp(event, "timestamp"))
                    .max(thread.activity_ts());
                if read_ts > thread.last_read_ts {
                    thread.last_read_ts = read_ts;
                }
                thread.unread_count = 0;
            } else if !is_self {
                if is_read_status {
                    thread.record_peer_receipt(event, ReceiptStatus::Read);
                } else if status == "delivered" {
                    thread.record_peer_receipt(event, ReceiptStatus::Delivered);
                }
            }
            return Ok(());
        }

        if event_kind == "contact" {
            let cid = {
                let id = get_id(event, "id");
                if id.is_empty() {
                    get_id(event, "user_id")
                } else {
                    id
                }
            };
            if cid.is_empty() {
                return Err("Dữ liệu liên hệ không hợp lệ.");
            }
            let name = get_str(event, "name");
            let avatar_url = get_str(event, "avatar_url");
            let cover_url = get_str(event, "cover_url");
            let contact_key = (
                platform.as_ref().to_owned(),
                account_id.as_ref().to_owned(),
                cid.as_ref().to_owned(),
            );
            let entry = self.contacts.entry(contact_key.clone()).or_default();
            if !name.is_empty() && name.as_ref() != cid.as_ref() {
                entry.name = name.into_owned();
            }
            if !avatar_url.is_empty() {
                entry.avatar_url = avatar_url.into_owned();
            }
            if !cover_url.is_empty() {
                entry.cover_url = cover_url.into_owned();
            }
            let resolved_cover = entry.cover_url.clone();
            let resolved_name = entry.name.clone();
            let resolved_avatar = entry.avatar_url.clone();
            if resolved_name.is_empty() && resolved_avatar.is_empty() && resolved_cover.is_empty() {
                return Ok(());
            }

            let mut affected = self
                .sender_threads
                .get(&contact_key)
                .cloned()
                .unwrap_or_default();
            if let Some(&dm_idx) = self.thread_index.get(&contact_key)
                && !affected.contains(&dm_idx)
            {
                affected.push(dm_idx);
            }
            for idx in affected {
                let Some(t) = self.threads.get_mut(idx) else {
                    continue;
                };
                if t.id == cid.as_ref() {
                    if !resolved_cover.is_empty() && is_dm_thread(&t.platform, t.kind) {
                        t.cover_url = resolved_cover.clone();
                    }
                    if !resolved_name.is_empty()
                        && (t.title.is_empty() || t.title == t.id || is_numeric_id(&t.title))
                    {
                        t.title = resolved_name.clone();
                    }
                    if !resolved_avatar.is_empty() && is_dm_thread(&t.platform, t.kind) {
                        t.avatar_url = resolved_avatar.clone();
                    }
                }
                for member in &mut t.members {
                    if member.id == cid.as_ref() {
                        if !resolved_name.is_empty()
                            && (member.name.is_empty()
                                || member.name == member.id
                                || is_numeric_id(&member.name))
                        {
                            member.name = resolved_name.clone();
                        }
                        if !resolved_avatar.is_empty() {
                            member.avatar_url = resolved_avatar.clone();
                        }
                    }
                }
                for m in t
                    .messages
                    .iter_mut()
                    .chain(t.history.messages.iter_mut())
                    .chain(t.history.pending.iter_mut())
                {
                    if m.sender_id == cid.as_ref() || m.sender == cid.as_ref() {
                        if !resolved_name.is_empty()
                            && (m.sender.is_empty()
                                || m.sender == cid.as_ref()
                                || is_numeric_id(&m.sender))
                        {
                            m.sender = resolved_name.clone();
                        }
                        if !resolved_avatar.is_empty() {
                            m.sender_avatar = resolved_avatar.clone();
                        }
                    }
                }
            }
            return Ok(());
        }

        if event_kind == "reaction" {
            let thread_id = get_id(event, "thread_id");
            let message_id = get_id(event, "message_id");
            let sender_id = get_id(event, "sender_id");
            let emoji = get_str(event, "emoji");
            if thread_id.is_empty() || message_id.is_empty() {
                return Err("Dữ liệu biểu cảm không hợp lệ.");
            }
            let thread_key = (
                platform.as_ref().to_owned(),
                account_id.as_ref().to_owned(),
                thread_id.as_ref().to_owned(),
            );
            if let Some(&idx) = self.thread_index.get(&thread_key)
                && let Some(thread) = self.threads.get_mut(idx)
            {
                for msg in thread
                    .messages
                    .iter_mut()
                    .chain(thread.history.messages.iter_mut())
                    .chain(thread.history.pending.iter_mut())
                    .filter(|m| m.id == message_id.as_ref() && m.text != RECALLED_TEXT)
                {
                    if !sender_id.is_empty() {
                        msg.reactions.retain(|r| r.sender_id != sender_id.as_ref());
                        if !emoji.is_empty() {
                            msg.reactions.push(Reaction {
                                sender_id: sender_id.as_ref().to_owned(),
                                emoji: emoji.as_ref().to_owned(),
                            });
                        }
                    } else if emoji.is_empty() {
                        msg.reactions.retain(|r| !r.sender_id.is_empty());
                    } else if !msg
                        .reactions
                        .iter()
                        .any(|r| r.sender_id.is_empty() && r.emoji == emoji.as_ref())
                    {
                        msg.reactions.push(Reaction {
                            sender_id: String::new(),
                            emoji: emoji.as_ref().to_owned(),
                        });
                    }
                }
            }
            return Ok(());
        }

        let id = get_id(event, "thread_id");
        let mut message_id = get_id(event, "id");
        if id.is_empty() || (event_kind == "message" && message_id.is_empty()) {
            return Err("Dữ liệu hội thoại không hợp lệ.");
        }

        if event_kind == "history_page" {
            // Error replies can belong to a newly logged-in account. Correlate the
            // rejected request, but never accept another account's message page.
            let req_id = get_str(event, "request_id");
            if let Some(thread) = self.threads.iter_mut().find(|t| {
                t.platform == platform.as_ref()
                    && t.id == id.as_ref()
                    && t.history.loading
                    && t.history.request_id == req_id.as_ref()
            }) {
                let error = get_str(event, "error");
                if thread.account_id != account_id.as_ref() && error.is_empty() {
                    return Ok(());
                }
                thread.history.loading = false;
                thread.history.error = error.into_owned();
                thread.history.pin_required = event["pin_required"] == true && !thread.history.error.is_empty();
                if thread.history.error.is_empty() {
                    let h = &mut thread.history;
                    let was_loaded = h.loaded;
                    let oldest_before_merge =
                        h.messages.first().map(|m| (m.timestamp, m.id.clone()));
                    let pending = std::mem::take(&mut h.pending);
                    if !pending.is_empty() {
                        let mut index_by_id: HashMap<String, usize> = h
                            .messages
                            .iter()
                            .enumerate()
                            .map(|(i, m)| (m.id.clone(), i))
                            .collect();
                        for message in pending {
                            if let Some(&pos) = index_by_id.get(&message.id) {
                                merge_message(&mut h.messages[pos], message, false);
                            } else {
                                index_by_id.insert(message.id.clone(), h.messages.len());
                                h.messages.push(message);
                            }
                        }
                    }
                    h.messages.sort_by(message_order);
                    let mut trimmed_older = false;
                    let mut trimmed_newer = false;
                    if h.messages.len() > 300 {
                        if h.newer {
                            h.messages.drain(..h.messages.len() - 300);
                            trimmed_older = true;
                        } else {
                            h.messages.truncate(300);
                            trimmed_newer = true;
                        }
                    }
                    if trimmed_newer {
                        h.detached_tail = true;
                    }
                    if h.newer {
                        h.before = h.messages.first().map(|m| m.timestamp).unwrap_or(0);
                        if trimmed_older {
                            h.has_more = true;
                        }
                        h.cursor.clear();
                        h.newer_end = event["has_more"].as_bool() == Some(false);
                        if h.newer_end
                            && let (Some(h_last), Some(live_first)) =
                                (h.messages.last(), thread.messages.first())
                            && message_order(h_last, live_first) != Ordering::Less
                        {
                            let tail_anchor = h_last.clone();
                            h.detached_tail = false;
                            let mut merged_tail = false;
                            for live_msg in &thread.messages {
                                if message_order(live_msg, &tail_anchor) == Ordering::Greater {
                                    upsert_message(
                                        &mut h.messages,
                                        live_msg.clone(),
                                        usize::MAX,
                                        false,
                                        false,
                                    );
                                    merged_tail = true;
                                }
                            }
                            if merged_tail && h.messages.len() > 300 {
                                h.messages.drain(..h.messages.len() - 300);
                                h.before = h.messages.first().map(|m| m.timestamp).unwrap_or(0);
                                h.has_more = true;
                            }
                        }
                    } else {
                        h.before = get_timestamp(event, "before");
                        h.newer_end = false;
                        h.has_more = event["has_more"].as_bool().unwrap_or(false);
                        h.cursor = get_str(event, "cursor").into_owned();
                        let oldest_after_merge =
                            h.messages.first().map(|m| (m.timestamp, m.id.clone()));
                        if !was_loaded
                            && !h.has_more
                            && !trimmed_newer
                            && oldest_after_merge == oldest_before_merge
                            && h.messages.len() == thread.messages.len()
                        {
                            h.active = false;
                        }
                    }
                    h.after = h
                        .messages
                        .last()
                        .map(|m| m.timestamp)
                        .unwrap_or(0)
                        .max(get_timestamp(event, "after"));
                    h.loaded = true;
                } else {
                    thread.history.pending.clear();
                    if !thread.history.loaded {
                        thread.history.active = false;
                    }
                }
            }
            return Ok(());
        }

        if event_kind == "history_page_start" {
            // Release archive message RAM on other inactive threads while preserving
            // `has_more` flags (e.g. set by Zalo phone-sync `history_available`) and
            // not clobbering an in-flight load on the other platform.
            for t in &mut self.threads {
                if t.platform != platform.as_ref()
                    || t.account_id != account_id.as_ref()
                    || t.id != id.as_ref()
                {
                    if t.history.loading && t.platform != platform.as_ref() {
                        continue;
                    }
                    let keep_has_more = t.history.has_more;
                    t.history = HistoryWindow::default();
                    t.history.has_more = keep_has_more;
                }
            }
        }

        let kind = event["thread_type"].as_u64().unwrap_or(0) as u32;
        let thread_key = (
            platform.as_ref().to_owned(),
            account_id.as_ref().to_owned(),
            id.as_ref().to_owned(),
        );
        let paged = event["history_page"].as_bool() == Some(true);
        if event["recall_cached_only"] == true
            && !self.thread_index.get(&thread_key).is_some_and(|&idx| {
                let t = &self.threads[idx];
                t.messages.iter().chain(&t.history.messages).chain(&t.history.pending)
                    .any(|m| m.id == message_id)
            })
        {
            return Ok(());
        }
        if paged && !self.thread_index.get(&thread_key).is_some_and(|&idx| {
            let h = &self.threads[idx].history;
            h.loading && h.request_id == get_str(event, "request_id").as_ref()
        }) {
            return Ok(());
        }
        let index = match self.thread_index.get(&thread_key).copied() {
            Some(i) => i,
            None => {
                let idx = self.threads.len();
                self.threads.push(Thread {
                    platform: thread_key.0.clone(),
                    account_id: thread_key.1.clone(),
                    id: thread_key.2.clone(),
                    kind,
                    title: thread_key.2.clone(),
                    avatar_url: String::new(),
                    cover_url: String::new(),
                    cover_state: CoverState::Idle,
                    snippet: String::new(),
                    timestamp: 0,
                    online: false,
                    presence_until: 0,
                    last_active_ts: 0,
                    typing: Vec::new(),
                    mute_until: 0,
                    member_count: 0,
                    members: Vec::new(),
                    unread_count: 0,
                    last_read_ts: 0,
                    peer_read_ts: 0,
                    peer_delivered_ts: 0,
                    peer_receipts: HashMap::new(),
                    peer_receipt_order: std::collections::VecDeque::new(),
                    reported_read: HashSet::new(),
                    messages: vec![],
                    draft: String::new(),
                    history: HistoryWindow::default(),
                });
                self.thread_index.insert(thread_key.clone(), idx);
                if let Some(until) = self.pending_mutes.remove(&thread_key) {
                    self.threads[idx].mute_until = until;
                }
                if platform == "messenger" && !self.early_activity.is_empty() {
                    for _ in 0..self.early_activity.len() {
                        let Some((when, ev)) = self.early_activity.pop_front() else { break };
                        let ttl = if ev["event"] == "typing" { TYPING_TTL } else { Duration::from_secs(300) };
                        if when.elapsed() >= ttl { continue; }
                        if ev["account_id"] == thread_key.1 && ev["thread_id"] == thread_key.2 {
                            self.apply_with_selected(&ev, selected)?;
                        } else {
                            self.early_activity.push_back((when, ev));
                        }
                    }
                }
                idx
            }
        };

        if event_kind == "history_available" {
            let thread = &mut self.threads[index];
            thread.history.has_more = true;
            thread.history.newer_end = false;
            return Ok(());
        }
        if event_kind == "history_latest" {
            let thread = &mut self.threads[index];
            thread.history = HistoryWindow::default();
            return Ok(());
        }
        if event_kind == "history_page_start" {
            let thread = &mut self.threads[index];
            if !thread.history.active {
                thread.history.messages = thread.messages.clone();
                thread.history.detached_tail = false;
            }
            thread.history.active = true;
            thread.history.loading = true;
            thread.history.request_id = get_str(event, "request_id").into_owned();
            thread.history.pending.clear();
            thread.history.error.clear();
            thread.history.pin_required = false;
            thread.history.newer = event["newer"].as_bool().unwrap_or(false);
            return Ok(());
        }

        let is_recalled = event_kind == "message"
            && (event["recalled"].as_bool() == Some(true) || event["text"] == RECALLED_TEXT);
        let mut ev_ts = get_timestamp(event, "timestamp");
        let mut recalled_text = None;
        if event_kind == "message" {
            let t = &self.threads[index];
            // An undo can arrive while an older copy is still being paged in.
            let mut copies = t.messages.iter().chain(&t.history.messages)
                .chain(&t.history.pending).filter(|m| m.id == message_id);
            if is_recalled {
                recalled_text = copies.clone().find_map(|m| {
                    m.recalled_text.clone().or_else(|| (m.call.is_none() && recallable(&m.text)).then(|| m.text.clone()))
                }).or_else(|| event["recalled_text"].as_str().filter(|s| recallable(s)).map(str::to_owned));
                if let Some(original) = copies.find(|m| m.timestamp > 0) {
                    ev_ts = original.timestamp;
                }
                self.live_notifications.retain(|n| {
                    n.platform != t.platform || n.account_id != t.account_id
                        || n.thread_id != t.id || n.message_id != message_id
                });
            } else if copies.any(|m| m.text == RECALLED_TEXT) {
                let original = get_str(event, "text");
                if event["own"] == false && event["call"].is_null() && recallable(&original) {
                    let t = &mut self.threads[index];
                    for window in [&mut t.messages, &mut t.history.messages, &mut t.history.pending] {
                        if let Some(m) = window.iter_mut().find(|m| m.id == message_id
                            && m.text == RECALLED_TEXT && m.recalled_text.is_none())
                        {
                            m.recalled_text = Some(original.to_string());
                            if ev_ts > 0 {
                                m.timestamp = ev_ts;
                                window.sort_by(message_order);
                            }
                        }
                    }
                }
                return Ok(());
            }
        }
        let ev_last_active = get_timestamp(event, "last_active_ts");
        let ev_last_read = get_timestamp(event, "last_read_ts");
        let ev_online = event.get("online").and_then(Value::as_bool).or_else(|| {
            event
                .get("state")
                .and_then(Value::as_str)
                .map(|s| s == "online")
        });
        let mut member_ids_to_index: Vec<String> = Vec::new();
        let mut update_contact_presence = None;
        {
            let thread = &mut self.threads[index];
            if let Some(title) = event["title"].as_str().filter(|s| !s.is_empty()) {
                thread.title = clean_str(title).into_owned();
            }
            if let Some(avatar) = event["avatar_url"].as_str().filter(|s| !s.is_empty()) {
                thread.avatar_url = clean_str(avatar).into_owned();
            }
            if let Some(cover) = event["cover_url"].as_str().filter(|s| !s.is_empty()) {
                thread.cover_url = clean_str(cover).into_owned();
            }
            if !paged
                && let Some(snippet) = event["snippet"].as_str().filter(|s| !s.is_empty())
                && (ev_ts >= thread.timestamp || thread.snippet.is_empty())
            {
                let cleaned = clean_str(snippet);
                thread.snippet = if is_call_signal(&cleaned) {
                    "📞 Cuộc gọi P2P ChatHub".to_owned()
                } else {
                    cleaned.into_owned()
                };
            }
            if !paged && ev_ts > thread.timestamp {
                thread.timestamp = ev_ts;
            }
            if event_kind == "thread" {
                if let Some(until) = event["mute_until"].as_i64() {
                    thread.mute_until = until;
                }
                if platform == "messenger" {
                    thread.peer_read_ts = thread.peer_read_ts.max(get_timestamp(event, "peer_read_ts"));
                    thread.peer_delivered_ts = thread.peer_delivered_ts.max(get_timestamp(event, "peer_delivered_ts"));
                }
            }
            if event["thread_type"].is_u64() {
                thread.kind = kind;
            }
            if is_dm_thread(&thread.platform, thread.kind) {
                if let Some(online) = ev_online {
                    let until = get_timestamp(event, "until");
                    thread.presence_until = if until > 0 { until } else { now_epoch_ms() + 90_000 };
                    thread.online = online && thread.presence_until > now_epoch_ms();
                }
                if ev_last_active > thread.last_active_ts {
                    thread.last_active_ts = ev_last_active;
                }
                if ev_online.is_some() || ev_last_active > 0 {
                    update_contact_presence = Some((thread.online, thread.presence_until, thread.last_active_ts));
                }
            }
            if let Some(mc) = event.get("member_count").and_then(Value::as_u64) {
                thread.member_count = mc.min(u32::MAX as u64) as u32;
            }
            if let Some(arr) = event.get("members").and_then(Value::as_array)
                && !arr.is_empty()
            {
                let mut seen = HashSet::new();
                let mut parsed = Vec::with_capacity(arr.len().min(MAX_THREAD_MEMBERS));
                for item in arr {
                    if parsed.len() >= MAX_THREAD_MEMBERS {
                        break;
                    }
                    let mid = {
                        let id_v = get_id(item, "id");
                        if id_v.is_empty() {
                            get_id(item, "user_id").into_owned()
                        } else {
                            id_v.into_owned()
                        }
                    };
                    if mid.is_empty() || !seen.insert(mid.clone()) {
                        continue;
                    }
                    let mut mname = get_str(item, "name").into_owned();
                    let mut mavatar = get_str(item, "avatar_url").into_owned();
                    let mut mrole = get_str(item, "role").into_owned();
                    if mrole.is_empty() {
                        mrole = "member".to_owned();
                    }
                    let mkey = (
                        platform.as_ref().to_owned(),
                        account_id.as_ref().to_owned(),
                        mid.clone(),
                    );
                    if let Some(c) = self.contacts.get(&mkey) {
                        if !c.name.is_empty()
                            && (mname.is_empty() || mname == mid || is_numeric_id(&mname))
                        {
                            mname = c.name.clone();
                        }
                        if mavatar.is_empty() && !c.avatar_url.is_empty() {
                            mavatar = c.avatar_url.clone();
                        }
                    }
                    if mname.is_empty() {
                        mname = mid.clone();
                    }
                    member_ids_to_index.push(mid.clone());
                    parsed.push(ThreadMember {
                        id: mid,
                        name: mname,
                        avatar_url: mavatar,
                        role: mrole,
                    });
                }
                if !parsed.is_empty() {
                    thread.members = parsed;
                    thread.member_count = thread.member_count.max(thread.members.len() as u32);
                }
            }
            if ev_last_read > thread.last_read_ts {
                thread.last_read_ts = ev_last_read;
            }
            if event_kind == "thread" {
                let activity = thread.activity_ts();
                if selected == Some(index) {
                    thread.unread_count = 0;
                    if activity > thread.last_read_ts {
                        thread.last_read_ts = activity;
                    }
                } else if thread.last_read_ts > 0 && activity > 0 && thread.last_read_ts >= activity
                {
                    thread.unread_count = 0;
                } else if let Some(uc) = event.get("unread_count").and_then(Value::as_u64) {
                    thread.unread_count = uc.min(u32::MAX as u64) as u32;
                }
            }
            if let Some(c) = self.contacts.get(&thread_key) {
                if !c.name.is_empty()
                    && (thread.title.is_empty()
                        || thread.title == thread.id
                        || is_numeric_id(&thread.title))
                {
                    thread.title = c.name.clone();
                }
                if is_dm_thread(&thread.platform, thread.kind) {
                    if thread.cover_url.is_empty() {
                        thread.cover_url.clone_from(&c.cover_url);
                    }
                    if !c.avatar_url.is_empty() && thread.avatar_url.is_empty() {
                        thread.avatar_url = c.avatar_url.clone();
                    }
                    if ev_online.is_none() && c.online && c.presence_until > now_epoch_ms() {
                        thread.online = true;
                        thread.presence_until = c.presence_until;
                    }
                    if thread.last_active_ts == 0 && c.last_active_ts > 0 {
                        thread.last_active_ts = c.last_active_ts;
                    }
                }
            }
        }
        if let Some((online, until, last_active)) = update_contact_presence {
            let entry = self.contacts.entry(thread_key.clone()).or_default();
            entry.online = online;
            entry.presence_until = until;
            if last_active > entry.last_active_ts {
                entry.last_active_ts = last_active;
            }
        }
        for mid in member_ids_to_index {
            self.record_sender(platform.as_ref(), account_id.as_ref(), &mid, index);
        }

        if event_kind == "message" {
            let sender_id = get_id(event, "sender_id").into_owned();
            let mut sender = get_str(event, "sender").into_owned();
            let mut sender_avatar = get_str(event, "sender_avatar").into_owned();
            let own = event["own"].as_bool().unwrap_or(false);
            let lookup_id = if !sender_id.is_empty() {
                sender_id.clone()
            } else {
                sender.clone()
            };
            if !lookup_id.is_empty() {
                let lookup_key = (
                    platform.as_ref().to_owned(),
                    account_id.as_ref().to_owned(),
                    lookup_id.clone(),
                );
                if let Some(c) = self.contacts.get(&lookup_key) {
                    if !c.name.is_empty()
                        && (sender.is_empty()
                            || sender == lookup_id
                            || is_numeric_id(&sender))
                    {
                        sender = c.name.clone();
                    }
                    if sender_avatar.is_empty() && !c.avatar_url.is_empty() {
                        sender_avatar = c.avatar_url.clone();
                    }
                }
                if !own
                    && !sender.is_empty()
                    && sender != lookup_id
                    && sender != "Bạn"
                    && !is_numeric_id(&sender)
                {
                    let entry = self.contacts.entry(lookup_key).or_default();
                    entry.name = sender.clone();
                    if !sender_avatar.is_empty() {
                        entry.avatar_url = sender_avatar.clone();
                    }
                }
            }

            let attachments = event["attachments"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let url = get_str(item, "url").into_owned();
                            let preview_url = get_str(item, "preview_url").into_owned();
                            if url.is_empty() && preview_url.is_empty() {
                                return None;
                            }
                            let kind = {
                                let k = get_str(item, "kind");
                                if k.is_empty() {
                                    "file".to_owned()
                                } else {
                                    k.into_owned()
                                }
                            };
                            Some(Attachment {
                                url: if url.is_empty() && !matches!(kind.as_str(), "link" | "video") {
                                    preview_url.clone()
                                } else {
                                    url
                                },
                                kind,
                                preview_url,
                                name: get_str(item, "name").into_owned(),
                                subtitle: get_str(item, "subtitle").into_owned(),
                                header: get_str(item, "header").into_owned(),
                                header_avatar: get_str(item, "header_avatar").into_owned(),
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();

            let mut call = event.get("call").and_then(Value::as_object).map(|c| {
                let mode = if c.get("mode").and_then(Value::as_str) == Some("video") {
                    "video".to_owned()
                } else {
                    "audio".to_owned()
                };
                let state = match c.get("state").and_then(Value::as_str) {
                    Some(s @ ("missed" | "ended" | "rejected" | "ongoing" | "started")) => {
                        s.to_owned()
                    }
                    _ => "ended".to_owned(),
                };
                let duration_sec = c
                    .get("duration_sec")
                    .and_then(|v| {
                        v.as_u64()
                            .or_else(|| v.as_i64().filter(|&n| n >= 0).map(|n| n as u64))
                    })
                    .unwrap_or(0);
                CallInfo {
                    mode,
                    state,
                    duration_sec,
                    paired: c.get("paired").and_then(Value::as_bool).unwrap_or(false),
                }
            });

            let mut text = if is_recalled {
                RECALLED_TEXT.to_owned()
            } else {
                get_str(event, "text").into_owned()
            };
            let sender_id_for_index = sender_id.clone();
            let sender_for_index = sender.clone();

            {
                let thread = &mut self.threads[index];
                // A local hangup and Meta's RTC card have different message IDs.
                // Pair only opposite sources, once, in the same account and thread.
                let local = message_id.starts_with("local-call:");
                if platform == "messenger" && !is_recalled && ev_ts > 0
                    && let Some(info) = &mut call
                    && !info.paired && !matches!(info.state.as_str(), "ongoing" | "started")
                    && !thread.messages.iter().any(|m| m.id == message_id)
                {
                    let nearest = thread.messages.iter().filter_map(|m| {
                        let other = m.call.as_ref()?;
                        if other.paired || m.id.starts_with("local-call:") == local || m.own != own
                            || info.mode != other.mode || m.timestamp <= 0 { return None; }
                        let (local_id, remote_id) = if local { (message_id.as_ref(), m.id.as_str()) }
                            else { (m.id.as_str(), message_id.as_ref()) };
                        if local_id.strip_prefix("local-call:") == Some(remote_id) { return Some((0, m)); }
                        if matches!(other.state.as_str(), "ongoing" | "started") { return None; }
                        let gap = m.timestamp.abs_diff(ev_ts);
                        let duration = info.duration_sec.max(other.duration_sec).saturating_mul(1000);
                        let delta = gap.min(gap.abs_diff(duration));
                        (delta <= 4000).then_some((delta + 1, m))
                    }).min_by_key(|(delta, _)| *delta);
                    if let Some((_, m)) = nearest {
                        let other = m.call.as_ref().unwrap();
                        info.paired = true;
                        info.duration_sec = info.duration_sec.max(other.duration_sec);
                        if other.state == "rejected" || (local && other.state == "missed" && info.state != "rejected") {
                            info.state.clone_from(&other.state);
                            text.clone_from(&m.text);
                        }
                        if local {
                            message_id = Cow::Owned(m.id.clone());
                        } else {
                            let old = m.id.clone();
                            for window in [&mut thread.messages, &mut thread.history.messages, &mut thread.history.pending] {
                                if let Some(entry) = window.iter_mut().find(|x| x.id == old) {
                                    entry.id = message_id.to_string();
                                    entry.call.clone_from(&call);
                                    entry.text.clone_from(&text);
                                }
                            }
                        }
                    }
                }
                if !own && is_dm_thread(&thread.platform, thread.kind) {
                    if !sender.is_empty()
                        && !is_numeric_id(&sender)
                        && (thread.title.is_empty()
                            || thread.title == thread.id
                            || is_numeric_id(&thread.title))
                    {
                        thread.title = sender.clone();
                    }
                    if !sender_avatar.is_empty() && thread.avatar_url.is_empty() {
                        thread.avatar_url = sender_avatar.clone();
                    }
                }
                if !paged {
                    let snippet_src = if is_call_signal(&text) {
                        Some("📞 Cuộc gọi P2P ChatHub")
                    } else if !text.is_empty() {
                        Some(text.as_str())
                    } else if let Some(c) = &call {
                        Some(if c.mode == "video" {
                            "[Cuộc gọi video]"
                        } else {
                            "[Cuộc gọi thoại]"
                        })
                    } else if !attachments.is_empty() {
                        Some(attachment_fallback_snippet(&attachments))
                    } else {
                        None
                    };
                    if let Some(s) = snippet_src
                        && !s.is_empty()
                        && (ev_ts >= thread.timestamp || thread.snippet.is_empty())
                    {
                        thread.snippet = s.to_owned();
                    }
                }

                let historical = event["historical"].as_bool() == Some(true);
                let is_new_message =
                    !paged && !thread.messages.iter().any(|m| m.id == message_id.as_ref());
                if !paged && !own && !historical {
                    thread.typing.retain(|(name, _)| {
                        name != &sender && (sender_id.is_empty() || name != &sender_id)
                    });
                }
                let message = Message {
                    id: message_id.into_owned(),
                    sender_id,
                    sender,
                    sender_avatar,
                    text,
                    recalled_text,
                    quote: if is_recalled { None } else { received_quote(&event["quote"]) },
                    own,
                    historical,
                    timestamp: ev_ts,
                    status: String::new(),
                    attachments: if is_recalled { Vec::new() } else { attachments },
                    reactions: Vec::new(),
                    call: if is_recalled { None } else { call },
                };
                let mut pending_live_notif: Option<LiveNotification> = None;
                if is_recalled {
                    for window in [&mut thread.messages, &mut thread.history.messages, &mut thread.history.pending] {
                        if let Some(old) = window.iter_mut().find(|m| m.id == message.id) {
                            merge_message(old, message.clone(), true);
                        }
                    }
                }
                if paged {
                    let keep_oldest = !thread.history.newer;
                    upsert_message(
                        &mut thread.history.pending,
                        message,
                        100,
                        keep_oldest,
                        is_recalled,
                    );
                } else {
                    let mirror_live = thread.history.active && !thread.history.detached_tail;
                    if mirror_live {
                        let evicted = upsert_message(
                            &mut thread.history.messages,
                            message.clone(),
                            300,
                            false,
                            is_recalled,
                        );
                        if evicted {
                            thread.history.has_more = true;
                        }
                    }
                    let notif_candidate = if !own
                        && thread.mute_until >= 0 && thread.mute_until <= now_epoch_ms()
                        && !historical
                        && !is_recalled
                        && is_new_message
                        && !is_call_signal(&message.text)
                        && (selected == Some(index) || thread.last_read_ts == 0
                            || ev_ts == 0 || ev_ts > thread.last_read_ts)
                        && is_fresh_for_live_notification(ev_ts, now_epoch_ms())
                    {
                        Some(LiveNotification {
                            seq: 0,
                            platform: thread.platform.clone(),
                            account_id: thread.account_id.clone(),
                            thread_id: thread.id.clone(),
                            message_id: message.id.clone(),
                            sender: message.sender.clone(),
                            sender_avatar: message.sender_avatar.clone(),
                            text: message.text.chars().take(240).collect(),
                            timestamp: ev_ts,
                            attachment_kind: message
                                .attachments
                                .first()
                                .map(|a| a.kind.clone())
                                .unwrap_or_default(),
                        })
                    } else {
                        None
                    };
                    upsert_message(&mut thread.messages, message, 300, false, is_recalled);
                    if own && !historical && !is_recalled {
                        thread.unread_count = 0;
                        let activity = thread.activity_ts();
                        if activity > thread.last_read_ts {
                            thread.last_read_ts = activity;
                        }
                    } else if own && historical && !is_recalled && !local {
                        if ev_ts > thread.last_read_ts {
                            thread.last_read_ts = ev_ts;
                        }
                        if thread.last_read_ts > 0 && thread.last_read_ts >= thread.activity_ts() {
                            thread.unread_count = 0;
                        }
                    } else if !own && !historical && !is_recalled && is_new_message {
                        if selected == Some(index) {
                            thread.unread_count = 0;
                            let activity = thread.activity_ts().max(ev_ts);
                            if activity > thread.last_read_ts {
                                thread.last_read_ts = activity;
                            }
                        } else if thread.last_read_ts == 0
                            || ev_ts == 0
                            || ev_ts > thread.last_read_ts
                        {
                            thread.unread_count = thread.unread_count.saturating_add(1);
                        }
                        pending_live_notif = notif_candidate;
                    }
                }
                if let Some(mut notif) = pending_live_notif {
                    self.next_notif_seq = self.next_notif_seq.saturating_add(1);
                    notif.seq = self.next_notif_seq;
                    self.live_notifications.push(notif);
                    if self.live_notifications.len() > MAX_LIVE_NOTIFICATIONS {
                        let excess = self.live_notifications.len() - MAX_LIVE_NOTIFICATIONS;
                        self.live_notifications.drain(..excess);
                    }
                }
            }

            self.record_sender(
                platform.as_ref(),
                account_id.as_ref(),
                &sender_id_for_index,
                index,
            );
            if sender_for_index != sender_id_for_index {
                self.record_sender(
                    platform.as_ref(),
                    account_id.as_ref(),
                    &sender_for_index,
                    index,
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn inbox_snapshot_keeps_only_preview_for_unselected_conversations() {
        let mut t = super::Thread {id:"42".into(),draft:"keep draft".into(),..Default::default()};
        for n in 0..300 {t.messages.push(super::Message {id:n.to_string(),text:"x".repeat(1024),timestamp:n,..Default::default()});}
        t.history.messages=t.messages.clone();
        let preview=t.web_snapshot(false);
        assert_eq!(preview["messages"].as_array().unwrap().len(),1);
        assert_eq!(preview["messages"][0]["id"],"299");
        assert_eq!(preview["history"]["messages"].as_array().unwrap().len(),0);
        assert_eq!(preview["draft"],"keep draft");
        let selected=t.web_snapshot(true);
        assert_eq!(selected["messages"].as_array().unwrap().len(),300);
        assert_eq!(selected["history"]["messages"].as_array().unwrap().len(),300);
        assert!(preview.to_string().len()<2000);
        t.messages.last_mut().unwrap().sender_avatar="data:image/jpeg;base64,".to_string()+&"A".repeat(500_000);
        t.messages.last_mut().unwrap().attachments.push(super::Attachment {kind:"image".into(),url:"data:image/jpeg;base64,".to_string()+&"A".repeat(500_000),..Default::default()});
        assert!(t.web_snapshot(false).to_string().len()<2000,"sidebar must not carry inline media bodies");
    }
    use super::*;
    use serde_json::json;

    #[test]
    fn older_archive_window_survives_full_live_buffer_and_keeps_latest_preview() {
        let mut model = Model::default();
        for i in 1..=310 {
            model.apply(&json!({"event":"message","platform":"messenger","account_id":"self-1","thread_id":"42","id":format!("live-{i}"),"timestamp":10000+i,"text":"Mới"})).unwrap();
        }
        let event = |kind: &str, request: &str| json!({"event":kind,"platform":"messenger","account_id":"self-1","thread_id":"42","request_id":request});
        model.apply(&event("history_page_start","p1")).unwrap();
        let mut old = msg("messenger","year-2020");
        old["request_id"]=json!("p1"); old["history_page"]=json!(true);
        model.apply(&old).unwrap();
        let mut done=event("history_page","p1"); done["before"]=json!(500); done["has_more"]=json!(true);
        model.apply(&done).unwrap();
        assert_eq!(model.threads[0].messages.len(),300);
        assert_eq!(model.threads[0].history.messages[0].id,"year-2020");
        assert_eq!(model.threads[0].snippet,"Mới");
        assert_eq!(model.threads[0].history.before,500);
        model.apply(&event("history_page_start","p2")).unwrap();
        old["request_id"]=json!("p1");old["id"]=json!("stale");model.apply(&old).unwrap();
        old["request_id"]=json!("p2");old["id"]=json!("year-2019");model.apply(&old).unwrap();
        done["request_id"]=json!("p2");done["has_more"]=json!(false);model.apply(&done).unwrap();
        assert_eq!(model.threads[0].history.messages.len(),300);
        assert!(model.threads[0].history.messages.iter().any(|m|m.id=="year-2019"));
        assert!(model.threads[0].history.messages.iter().any(|m|m.id=="year-2020"));
        assert!(!model.threads[0].history.messages.iter().any(|m|m.id=="stale"));
        assert!(!model.threads[0].history.has_more);
        assert!(!model.threads[0].history.loading);
        model.apply(&event("history_latest","")).unwrap();
        assert!(!model.threads[0].history.active);
        assert_eq!(model.threads[0].messages.last().unwrap().id,"live-310");
    }

    #[test]
    fn imported_phone_history_reopens_paging_without_replacing_visible_messages_or_draft() {
        let mut model=Model::default();
        let mut e=msg("zalo","visible");
        model.apply(&e).unwrap();
        let t=&mut model.threads[0];
        t.draft="draft".into();t.history.active=true;t.history.loaded=true;
        t.history.has_more=false;t.history.newer_end=true;t.history.before=123;
        t.history.messages=t.messages.clone();
        e["event"]=json!("history_available");
        model.apply(&e).unwrap();
        let t=&model.threads[0];
        assert!(t.history.has_more);assert!(!t.history.newer_end);
        assert_eq!(t.history.before,123);assert_eq!(t.history.messages[0].id,"visible");assert_eq!(t.draft,"draft");
    }

    #[test]
    fn same_timestamp_messages_use_numeric_ids_in_recent_and_paged_windows() {
        let mut model=Model::default();
        for mid in ["100","9","10"] {let mut e=msg("zalo",mid);e["timestamp"]=json!(1000);model.apply(&e).unwrap();}
        assert_eq!(model.threads[0].messages.iter().map(|m|m.id.as_str()).collect::<Vec<_>>(),vec!["9","10","100"]);
        let mut e=msg("zalo","");e["event"]=json!("history_page_start");e["request_id"]=json!("same-ts");model.apply(&e).unwrap();
        e["event"]=json!("message");e["id"]=json!("8");e["timestamp"]=json!(1000);e["history_page"]=json!(true);model.apply(&e).unwrap();
        e["event"]=json!("history_page");e["before"]=json!(1000);e["has_more"]=json!(true);model.apply(&e).unwrap();
        assert_eq!(model.threads[0].history.messages.iter().map(|m|m.id.as_str()).collect::<Vec<_>>(),vec!["8","9","10","100"]);
    }

    #[test]
    fn sliding_group_history_prepends_without_gaps_and_can_move_forward_in_bounded_ram() {
        for platform in ["messenger","zalo"] {
            let mut model=Model::default();
            let ev=|kind:&str|json!({"event":kind,"platform":platform,"account_id":"self","thread_id":"group","thread_type":if platform=="zalo"{1}else{16},"request_id":"page"});
            for i in 301..=600 {let mut m=ev("message");m["id"]=json!(i.to_string());m["timestamp"]=json!(i);model.apply(&m).unwrap();}
            model.apply(&ev("history_page_start")).unwrap();
            for i in 201..=300 {let mut m=ev("message");m["id"]=json!(i.to_string());m["timestamp"]=json!(i);m["history_page"]=json!(true);model.apply(&m).unwrap();}
            let mut done=ev("history_page");done["before"]=json!(200);done["has_more"]=json!(true);model.apply(&done).unwrap();
            let h=&model.threads[0].history;
            assert_eq!(h.messages.len(),300);assert_eq!(h.messages.first().unwrap().timestamp,201);assert_eq!(h.messages.last().unwrap().timestamp,500);
            let mut start=ev("history_page_start");start["newer"]=json!(true);model.apply(&start).unwrap();
            for i in 501..=600 {let mut m=ev("message");m["id"]=json!(i.to_string());m["timestamp"]=json!(i);m["history_page"]=json!(true);model.apply(&m).unwrap();}
            done["after"]=json!(600);model.apply(&done).unwrap();
            let h=&model.threads[0].history;
            assert_eq!(h.messages.len(),300);assert_eq!(h.messages.first().unwrap().timestamp,301);assert_eq!(h.messages.last().unwrap().timestamp,600);
            let mut terminal=ev("history_page_start");terminal["newer"]=json!(true);model.apply(&terminal).unwrap();
            done["has_more"]=json!(false);model.apply(&done).unwrap();assert!(model.threads[0].history.newer_end);
            model.apply(&ev("history_page_start")).unwrap();model.apply(&done).unwrap();assert!(!model.threads[0].history.newer_end);
        }
    }

    #[test]
    fn disconnect_cancels_history_request_but_keeps_displayed_page_and_allows_retry() {
        let mut model=Model::default();
        model.apply(&msg("messenger","live")).unwrap();
        let event=|kind:&str,request:&str|json!({"event":kind,"platform":"messenger","account_id":"self-1","thread_id":"42","request_id":request});
        model.apply(&event("history_page_start","p1")).unwrap();
        let mut old=msg("messenger","old");old["history_page"]=json!(true);old["request_id"]=json!("p1");model.apply(&old).unwrap();
        let mut done=event("history_page","p1");done["before"]=json!(500);done["has_more"]=json!(true);model.apply(&done).unwrap();
        model.apply(&event("history_page_start","p2")).unwrap();
        model.fail_pending("zalo");assert!(model.threads[0].history.loading);
        model.fail_pending("messenger");
        assert!(!model.threads[0].history.loading);
        assert!(!model.threads[0].history.error.is_empty());
        assert!(model.threads[0].history.messages.iter().any(|m|m.id=="old"));
        model.apply(&event("history_page","p2")).unwrap();
        assert!(model.threads[0].history.messages.iter().any(|m|m.id=="old"));
        model.apply(&event("history_page_start","p3")).unwrap();
        assert!(model.threads[0].history.loading);
        done["request_id"]=json!("p3");done["error"]=json!("Failed");model.apply(&done).unwrap();
        assert_eq!(model.threads[0].history.before,500);
        assert!(model.threads[0].history.messages.iter().any(|m|m.id=="old"));
    }

    #[test]
    fn inactive_account_rejection_finishes_only_matching_request_without_importing_another_account() {
        let mut model=Model::default();model.apply(&msg("messenger","live")).unwrap();
        model.apply(&json!({"event":"history_page_start","platform":"messenger","account_id":"self-1","thread_id":"42","request_id":"p1"})).unwrap();
        let mut reply=json!({"event":"history_page","platform":"messenger","account_id":"self-2","thread_id":"42","request_id":"wrong","error":"Inactive account"});
        model.apply(&reply).unwrap();assert!(model.threads[0].history.loading);
        reply["request_id"]=json!("p1");reply["error"]=json!("");model.apply(&reply).unwrap();
        assert!(model.threads[0].history.loading);
        reply["error"]=json!("Inactive account");model.apply(&reply).unwrap();
        assert!(!model.threads[0].history.loading);
        assert_eq!(model.threads[0].history.error,"Inactive account");
        assert_eq!(model.threads.len(),1);
        assert_eq!(model.threads[0].history.messages.len(),1);
        assert_eq!(model.threads[0].history.messages[0].id,"live");
    }

    #[test]
    fn muted_messages_still_arrive_and_unmute_restores_notifications() {
        for (platform, kind) in [("messenger", 15), ("zalo", 0)] {
            let mut model = Model::default();
            let mut mute = json!({"event":"thread_mute","platform":platform,"account_id":"1",
                "thread_id":"42","mute_until":-1});
            model.apply(&mute).unwrap();
            assert!(model.threads.is_empty());
            let mut message = json!({"event":"message","platform":platform,"account_id":"1",
                "thread_id":"42","thread_type":kind,"id":"m1","text":"hello","timestamp":now_epoch_ms()});
            model.apply(&message).unwrap();
            assert_eq!(model.threads[0].web_snapshot(true)["mute_until"], -1);
            assert_eq!(model.threads[0].unread_count, 1);
            assert!(model.live_notifications.is_empty());
            mute["mute_until"] = json!(0);
            model.apply(&mute).unwrap();
            message["id"] = json!("m2");
            model.apply(&message).unwrap();
            assert_eq!(model.live_notifications.len(), 1);
            assert_eq!(model.threads[0].messages.len(), 2);
        }
    }

    #[test]
    fn messenger_activity_can_precede_thread_metadata() {
        let mut model = Model::default();
        model.apply(&json!({"event":"typing","platform":"messenger","account_id":"1",
            "thread_id":"42","sender_id":"42","sender":"An","active":true})).unwrap();
        model.apply(&json!({"event":"receipt","platform":"messenger","account_id":"1",
            "thread_id":"42","sender_id":"42","message_ids":["sent"],"status":"read"})).unwrap();
        assert!(model.threads.is_empty());
        model.apply(&json!({"event":"thread","platform":"messenger","account_id":"1",
            "thread_id":"42","thread_type":15,"title":"An","peer_read_ts":1500})).unwrap();
        for (id, ts) in [("earlier",1000),("sent",2000),("newer",3000)] {
            model.apply(&json!({"event":"message","platform":"messenger","account_id":"1",
                "thread_id":"42","thread_type":15,"id":id,"timestamp":ts,"text":"hi","own":true})).unwrap();
        }
        let snap = model.threads[0].web_snapshot(true);
        assert_eq!(snap["typing"], json!(["An"]));
        assert_eq!(snap["messages"][0]["status"], "Đã xem");
        assert_eq!(snap["messages"][1]["status"], "Đã xem");
        assert_eq!(snap["messages"][2]["status"], "Đã gửi");
    }

    #[test]
    fn receipts_survive_out_of_order_echoes_and_keep_unread_separate() {
        let mut model = Model::default();
        model.apply(&json!({"event":"message","platform":"messenger","account_id":"1",
            "thread_id":"42","thread_type":1,"id":"incoming","text":"hi","own":false,"timestamp":4000})).unwrap();
        for (status, ids, watermark) in [("read", vec!["seen"], 0), ("delivered", vec!["seen", "delivered"], 2000)] {
            model.apply(&json!({"event":"receipt","platform":"messenger","account_id":"1",
                "thread_id":"42","sender_id":"42","status":status,"message_ids":ids,"watermark_ts":watermark})).unwrap();
        }
        assert_eq!(model.threads[0].unread_count, 1);
        for (id, ts) in [("seen",1000), ("delivered",2500), ("sent",3500), ("watermarked",1500)] {
            model.apply(&json!({"event":"message","platform":"messenger","account_id":"1",
                "thread_id":"42","thread_type":1,"id":id,"text":"reply","own":true,"timestamp":ts,"historical":true})).unwrap();
        }
        let snap = model.threads[0].web_snapshot(true);
        let statuses: Vec<_> = snap["messages"].as_array().unwrap().iter().map(|m| m["status"].as_str().unwrap()).collect();
        assert_eq!(statuses, ["Đã xem", "Đã nhận", "Đã nhận", "Đã gửi", ""]);
        model.apply(&json!({"event":"thread_cover","platform":"messenger","account_id":"1",
            "thread_id":"42","cover_url":"https://scontent.fbcdn.net/cover.jpg"})).unwrap();
        assert_eq!(model.threads[0].cover_url, "https://scontent.fbcdn.net/cover.jpg");
        assert_eq!(model.threads[0].activity_ts(), 4000);
    }

    #[test]
    fn cover_and_video_poster_are_scoped_to_the_correct_chat() {
        let mut model = Model::default();
        for (platform, kind) in [("zalo", 0), ("messenger", 15)] {
            model.apply(&json!({"event":"message","platform":platform,"account_id":"a",
                "thread_id":"42","thread_type":kind,"id":"v","timestamp":1234,"text":"[Video]",
                "attachments":[{"kind":"video","url":"","preview_url":"https://example.test/p.jpg"}]})).unwrap();
        }
        model.apply(&json!({"event":"contact","platform":"zalo","account_id":"a","id":"42",
            "cover_url":"https://example.test/cover.jpg"})).unwrap();
        let snap = model.threads[0].web_snapshot(true);
        assert_eq!(snap["cover_url"], "https://example.test/cover.jpg");
        assert_eq!(snap["messages"][0]["attachments"][0]["url"], "");
        assert_eq!(snap["messages"][0]["attachments"][0]["preview_url"], "https://example.test/p.jpg");
        assert!(model.threads[1].cover_url.is_empty());
    }

    #[test]
    fn refreshed_contact_photo_replaces_old_photo_in_dm_and_existing_messages() {
        let mut model = Model::default();
        for account in ["self-1", "self-2"] {
            model.apply(&json!({"event":"message","platform":"messenger","account_id":account,"thread_id":"42","thread_type":1,"id":"m","sender_id":"42","sender":"An","avatar_url":"https://example.test/old.jpg","sender_avatar":"https://example.test/old.jpg","text":"hello"})).unwrap();
        }
        model.apply(&json!({"event":"contact","platform":"messenger","account_id":"self-1","user_id":"42","avatar_url":"https://example.test/new.jpg"})).unwrap();
        assert_eq!(model.threads[0].avatar_url, "https://example.test/new.jpg");
        assert_eq!(model.threads[0].messages[0].sender_avatar, "https://example.test/new.jpg");
        assert_eq!(model.threads[1].avatar_url, "https://example.test/old.jpg");
    }

    #[test]
    fn duplicate_without_photo_does_not_erase_known_sender_photo() {
        let mut model = Model::default();
        let mut event = msg("messenger", "m");
        event["sender_avatar"] = json!("https://example.test/an.jpg");
        model.apply(&event).unwrap();
        event.as_object_mut().unwrap().remove("sender_avatar");
        model.apply(&event).unwrap();
        assert_eq!(model.threads[0].messages[0].sender_avatar, "https://example.test/an.jpg");
    }

    #[test]
    fn inbox_uses_latest_sent_or_received_and_old_history_keeps_identity_and_draft() {
        let mut model = Model::default();
        for (thread,id,ts,own) in [("42","received",100,false),("43","other",150,false),("42","sent",200,true),("42","history",5,false)] {
            model.apply(&json!({"event":"message","platform":"messenger","account_id":"self","thread_id":thread,"id":id,"timestamp":ts,"own":own,"text":id})).unwrap();
        }
        model.threads[0].draft = "Bản nháp".into();
        assert_eq!(model.inbox_order(),vec![0,1]);
        assert_eq!(model.threads[0].messages.iter().map(|m|m.id.as_str()).collect::<Vec<_>>(),vec!["history","received","sent"]);
        assert_eq!(model.threads[0].draft,"Bản nháp");
        model.apply(&json!({"event":"message","platform":"messenger","account_id":"self","thread_id":"43","id":"new","timestamp":300,"text":"new"})).unwrap();
        assert_eq!(model.inbox_order(),vec![1,0]);
        assert_eq!(model.threads[0].id,"42");
    }

    fn msg(platform: &str, id: &str) -> serde_json::Value {
        json!({"event":"message","platform":platform,"account_id":"self-1","thread_id":"42","id":id,"text":"Tiếng Việt 👋","sender":"An","own":false,"timestamp":1})
    }

    #[test]
    fn same_thread_on_two_platforms_stays_separate() {
        let mut model = Model::default();
        model.apply(&msg("zalo", "1")).unwrap();
        model.apply(&msg("messenger", "1")).unwrap();
        assert_eq!(model.threads.len(), 2);
    }

    #[test]
    fn duplicate_event_updates_without_duplicating() {
        let mut model = Model::default();
        model.apply(&msg("zalo", "1")).unwrap();
        model.apply(&msg("zalo", "1")).unwrap();
        assert_eq!(model.threads[0].messages.len(), 1);
        assert_eq!(model.threads[0].messages[0].text, "Tiếng Việt 👋");
    }

    #[test]
    fn invalid_platform_and_missing_id_are_rejected() {
        let mut model = Model::default();
        assert!(model.apply(&msg("unknown", "1")).is_err());
        assert!(model.apply(&msg("zalo", "")).is_err());
        assert!(model.threads.is_empty());
    }

    #[test]
    fn send_uses_selected_platform_and_preserves_text() {
        let mut model = Model::default();
        model.apply(&msg("zalo", "1")).unwrap();
        let cmd = model.threads[0].send_command("req-1", "Xin chào\n👋").unwrap();
        assert_eq!(cmd["platform"], "zalo");
        assert_eq!(cmd["account_id"], "self-1");
        assert_eq!(cmd["thread_id"], "42");
        assert_eq!(cmd["text"], "Xin chào\n👋");
        assert!(model.threads[0].send_command("req-2", "  ").is_err());
    }

    #[test]
    fn failed_send_preserves_draft_and_never_retries_itself() {
        let mut model = Model::default();
        model.apply(&msg("zalo", "1")).unwrap();
        model.queue(0,"req-1","Bản nháp 👋").unwrap();
        assert!(model.queue(0,"req-2","duplicate").is_err());
        model.ack("req-1",None);
        assert_eq!(model.threads[0].draft,"Bản nháp 👋");
        assert_eq!(model.threads[0].messages.last().unwrap().status,"Chưa xác nhận gửi");
    }

    #[test]
    fn ack_preserves_same_id_and_resorts_equal_timestamps() {
        let mut model = Model::default();
        model.apply(&msg("zalo", "10")).unwrap();
        model.queue(0, "req", "hello").unwrap();
        model.threads[0].messages[0].timestamp = model.threads[0].messages[1].timestamp;
        model.ack("req", Some("2"));
        assert_eq!(model.threads[0].messages[0].id, "2");
        model.queue(0, "same", "again").unwrap();
        model.ack("same", Some("same"));
        assert_eq!(model.threads[0].messages.len(), 3);
        assert_eq!(model.threads[0].messages.last().unwrap().status, "Đã gửi");
    }

    #[test]
    fn replies_keep_original_separate_across_echo_and_ack() {
        let mut model = Model::default();
        let mut original = msg("messenger", "first");
        original["sender_id"] = json!("42");
        model.apply(&original).unwrap();
        model.apply(&msg("zalo", "other")).unwrap();
        assert!(model.queue_reply(0, "req", "reply", "other").is_err());
        let cmd = model.queue_reply(0, "req", "reply", "first").unwrap();
        assert_eq!(cmd["text"], "reply");
        assert_eq!(cmd["quote"]["sender_id"], "42");
        assert_eq!(cmd["quote"]["id"], "first");
        let mut echo = msg("messenger", "second");
        echo["own"] = json!(true);
        echo["text"] = json!("reply");
        echo["quote"] = json!({"id":"first"});
        model.apply(&echo).unwrap();
        model.ack("req", Some("second"));
        echo["quote"] = Value::Null;
        model.apply(&echo).unwrap();
        let thread = &model.threads[0];
        let snapshot = thread.web_snapshot(true);
        assert_eq!(snapshot["messages"][1]["quote"]["text"], original["text"]);
        assert_eq!(snapshot["messages"][1]["text"], "reply");
        assert!(thread.web_snapshot(false)["messages"][0]["quote"].is_null());
    }

    #[test]
    fn reply_resolves_history_before_detaching_and_rejects_recalled_messages() {
        let mut model = Model::default();
        model.apply(&msg("zalo", "live")).unwrap();
        let thread = &mut model.threads[0];
        thread.history.active = true;
        thread.history.detached_tail = true;
        thread.history.messages.push(super::Message {
            id:"old".into(), own:true, text:"old message".into(), ..Default::default()
        });
        thread.messages[0].text = super::RECALLED_TEXT.to_owned();
        assert!(thread.reply_quote("live").is_err());
        let cmd = model.queue_reply(0, "req", "answer", "old").unwrap();
        assert_eq!(cmd["quote"]["sender_id"], "self-1");
        assert_eq!(cmd["quote"]["text"], "old message");
        assert!(!model.threads[0].history.active);
    }

    #[test]
    fn echo_before_ack_does_not_duplicate_confirmed_message() {
        let mut model = Model::default();
        model.apply(&msg("zalo", "1")).unwrap();
        model.queue(0,"req-1","Xin chào").unwrap();
        let mut echo = msg("zalo","remote-1");
        echo["own"] = json!(true);
        model.apply(&echo).unwrap();
        model.ack("req-1",Some("remote-1"));
        assert_eq!(model.threads[0].messages.len(),2);
        assert_eq!(model.threads[0].draft,"");
    }

    #[test]
    fn same_thread_in_different_accounts_keeps_history_and_drafts_separate() {
        let mut model = Model::default();
        model.apply(&msg("zalo","1")).unwrap();
        model.threads[0].draft = "private draft".into();
        let mut other = msg("zalo","1");
        other["account_id"] = json!("self-2");
        model.apply(&other).unwrap();
        assert_eq!(model.threads.len(),2);
        assert!(model.threads[1].draft.is_empty());
        assert_eq!(model.threads[0].send_command("request","hello").unwrap()["account_id"],"self-1");
    }

    #[test]
    fn disconnect_fails_only_pending_for_that_platform() {
        let mut model = Model::default();
        model.apply(&msg("zalo","1")).unwrap();
        model.apply(&msg("messenger","1")).unwrap();
        model.queue(0,"req-zalo","draft").unwrap();
        model.queue(1,"req-meta","other").unwrap();
        model.fail_pending("zalo");
        assert_eq!(model.threads[0].messages.last().unwrap().status,"Chưa xác nhận gửi");
        assert_eq!(model.threads[1].messages.last().unwrap().status,"Đang gửi");
    }

    #[test]
    fn one_pending_send_per_platform_avoids_a_hidden_network_queue() {
        let mut model = Model::default();
        model.apply(&msg("zalo","1")).unwrap();
        let mut second = msg("zalo","2");
        second["thread_id"] = json!("other-thread");
        model.apply(&second).unwrap();
        model.queue(0,"req-1","first").unwrap();
        assert!(model.queue(1,"req-2","second").is_err());
    }

    #[test]
    fn send_result_does_not_disconnect_but_worker_exit_does() {
        assert!(connection_state(true,"sent"));
        assert!(connection_state(true,"send_error"));
        assert!(!connection_state(true,"worker_exit"));
        assert!(!connection_state(true,"offline"));
        assert!(connection_state(false,"connected"));
    }

    #[test]
    fn contact_and_reaction_events_enrich_numeric_senders_avatars_and_messages() {
        let mut model = Model::default();
        model.apply(&json!({
            "event": "message",
            "platform": "messenger",
            "account_id": "self-1",
            "thread_id": "100031078537664",
            "thread_type": 1,
            "id": "m1",
            "sender_id": "100031078537664",
            "sender": "100031078537664",
            "text": "[Hình ảnh]",
            "own": false,
            "timestamp": 100,
            "attachments": [{"kind": "image", "url": "https://example.test/img.jpg", "preview_url": "https://example.test/thumb.jpg"}]
        })).unwrap();
        assert_eq!(model.threads[0].title, "100031078537664");
        assert_eq!(model.threads[0].messages[0].sender, "100031078537664");
        assert_eq!(model.threads[0].messages[0].attachments.len(), 1);

        model.apply(&json!({
            "event": "contact",
            "platform": "messenger",
            "account_id": "self-1",
            "user_id": "100031078537664",
            "name": "Minh Thư",
            "avatar_url": "https://example.test/ava.jpg"
        })).unwrap();
        assert_eq!(model.threads[0].title, "Minh Thư");
        assert_eq!(model.threads[0].avatar_url, "https://example.test/ava.jpg");
        assert_eq!(model.threads[0].messages[0].sender, "Minh Thư");
        assert_eq!(model.threads[0].messages[0].sender_avatar, "https://example.test/ava.jpg");

        model.apply(&json!({
            "event": "reaction",
            "platform": "messenger",
            "account_id": "self-1",
            "thread_id": "100031078537664",
            "message_id": "m1",
            "sender_id": "100031078537664",
            "emoji": "❤️"
        })).unwrap();
        assert_eq!(model.threads[0].messages[0].reactions.len(), 1);
        assert_eq!(model.threads[0].messages[0].reactions[0].emoji, "❤️");
    }

    #[test]
    fn live_and_sent_messages_stay_visible_when_archive_attached_to_tail() {
        let mut model = Model::default();
        for i in 10..=15 {
            let mut m = msg("zalo", &format!("live-{i}"));
            m["timestamp"] = json!(i * 100);
            model.apply(&m).unwrap();
        }
        let ev = |kind: &str, req: &str| {
            json!({"event": kind, "platform": "zalo", "account_id": "self-1", "thread_id": "42", "request_id": req})
        };
        model.apply(&ev("history_page_start", "p1")).unwrap();
        for i in 1..=5 {
            let mut old = msg("zalo", &format!("old-{i}"));
            old["timestamp"] = json!(i * 100);
            old["history_page"] = json!(true);
            old["request_id"] = json!("p1");
            model.apply(&old).unwrap();
        }
        let mut done = ev("history_page", "p1");
        done["before"] = json!(100);
        done["has_more"] = json!(false);
        model.apply(&done).unwrap();
        assert!(model.threads[0].history.active);
        assert_eq!(model.threads[0].history.messages.len(), 11);

        // New live incoming message must appear in history.messages too!
        let mut live_new = msg("zalo", "live-16");
        live_new["timestamp"] = json!(1600);
        live_new["text"] = json!("Tin mới tới");
        model.apply(&live_new).unwrap();
        assert!(model.threads[0].history.messages.iter().any(|m| m.id == "live-16"));

        // Outgoing send + ack must also appear and transition in history.messages!
        model.queue(0, "req-1", "Mình trả lời").unwrap();
        assert!(model.threads[0].history.messages.iter().any(|m| m.id == "req-1" && m.status == "Đang gửi"));
        model.ack("req-1", Some("remote-99"));
        assert!(model.threads[0].history.messages.iter().any(|m| m.id == "remote-99" && m.status == "Đã gửi"));
    }

    #[test]
    fn sending_while_detached_in_old_archive_exits_archive_and_preserves_has_more() {
        let mut model = Model::default();
        for i in 301..=600 {
            let mut m = msg("messenger", &i.to_string());
            m["timestamp"] = json!(i);
            model.apply(&m).unwrap();
        }
        let ev = |kind: &str| {
            json!({"event": kind, "platform": "messenger", "account_id": "self-1", "thread_id": "42", "request_id": "p1"})
        };
        model.apply(&ev("history_page_start")).unwrap();
        let mut old = msg("messenger", "100");
        old["timestamp"] = json!(100);
        old["history_page"] = json!(true);
        old["request_id"] = json!("p1");
        model.apply(&old).unwrap();
        let mut done = ev("history_page");
        done["before"] = json!(100);
        done["has_more"] = json!(true);
        model.apply(&done).unwrap();
        assert!(model.threads[0].history.active);
        assert!(model.threads[0].history.detached_tail);

        model.queue(0, "req-send", "Nhắn mới").unwrap();
        assert!(!model.threads[0].history.active);
        assert!(model.threads[0].history.has_more);
        assert_eq!(model.threads[0].messages.last().unwrap().id, "req-send");
    }

    #[test]
    fn failed_or_empty_first_history_page_exits_active_without_freezing_live_chat() {
        let mut model = Model::default();
        model.apply(&msg("zalo", "live-1")).unwrap();
        let ev = |kind: &str, req: &str| {
            json!({"event": kind, "platform": "zalo", "account_id": "self-1", "thread_id": "42", "request_id": req})
        };

        // Failure on first page exits active=false while keeping error
        model.apply(&ev("history_page_start", "p1")).unwrap();
        let mut fail = ev("history_page", "p1");
        fail["error"] = json!("Tạm lỗi mạng");
        model.apply(&fail).unwrap();
        assert!(!model.threads[0].history.active);
        assert_eq!(model.threads[0].history.error, "Tạm lỗi mạng");

        // Empty first page with has_more=false also exits active=false
        model.apply(&ev("history_page_start", "p2")).unwrap();
        let mut empty = ev("history_page", "p2");
        empty["has_more"] = json!(false);
        model.apply(&empty).unwrap();
        assert!(!model.threads[0].history.active);
        assert!(!model.threads[0].history.has_more);
    }

    #[test]
    fn empty_account_id_history_page_error_clears_loading_without_deadlock() {
        let mut model = Model::default();
        model.apply(&msg("zalo", "live-1")).unwrap();
        model.apply(&json!({
            "event": "history_page_start",
            "platform": "zalo",
            "account_id": "self-1",
            "thread_id": "42",
            "request_id": "req-empty-acc"
        })).unwrap();
        assert!(model.threads[0].history.loading);

        // Worker rejects before account_id is populated
        model.apply(&json!({
            "event": "history_page",
            "platform": "zalo",
            "account_id": "",
            "thread_id": "42",
            "request_id": "req-empty-acc",
            "error": "Zalo chưa kết nối đúng tài khoản."
        })).unwrap();
        assert!(!model.threads[0].history.loading);
        assert!(!model.threads[0].history.active);
        assert_eq!(model.threads[0].history.error, "Zalo chưa kết nối đúng tài khoản.");
    }

    #[test]
    fn history_page_start_preserves_other_threads_has_more_and_other_platform_loading() {
        let mut model = Model::default();
        model.apply(&msg("zalo", "z1")).unwrap();
        let mut z2 = msg("zalo", "z2");
        z2["thread_id"] = json!("43");
        model.apply(&z2).unwrap();
        model.apply(&msg("messenger", "m1")).unwrap();

        // Phone-sync marks thread 42 as having history available
        model.apply(&json!({
            "event": "history_available",
            "platform": "zalo",
            "account_id": "self-1",
            "thread_id": "42"
        })).unwrap();
        assert!(model.threads[0].history.has_more);

        // Start Messenger history load
        model.apply(&json!({
            "event": "history_page_start",
            "platform": "messenger",
            "account_id": "self-1",
            "thread_id": "42",
            "request_id": "m-req"
        })).unwrap();
        assert!(model.threads[2].history.loading);
        assert!(model.threads[0].history.has_more, "Zalo history_available must survive Messenger paging");

        // Now start Zalo history load on thread 43 -> must preserve thread 42's has_more AND Messenger's active loading!
        model.apply(&json!({
            "event": "history_page_start",
            "platform": "zalo",
            "account_id": "self-1",
            "thread_id": "43",
            "request_id": "z-req"
        })).unwrap();
        assert!(model.threads[0].history.has_more, "Zalo thread 42 has_more must survive scrolling thread 43");
        assert!(model.threads[2].history.loading, "Messenger loading must survive Zalo paging");
    }

    #[test]
    fn older_history_page_over_100_keeps_oldest_without_gap_and_merge_preserves_metadata() {
        let mut model = Model::default();
        let mut existing = msg("messenger", "200");
        existing["timestamp"] = json!(200);
        existing["sender_avatar"] = json!("https://example.test/ava.jpg");
        existing["attachments"] = json!([{"kind": "image", "url": "https://example.test/pic.jpg"}]);
        model.apply(&existing).unwrap();
        model.apply(&json!({
            "event": "reaction",
            "platform": "messenger",
            "account_id": "self-1",
            "thread_id": "42",
            "message_id": "200",
            "sender_id": "u1",
            "emoji": "👍"
        })).unwrap();

        model.apply(&json!({
            "event": "history_page_start",
            "platform": "messenger",
            "account_id": "self-1",
            "thread_id": "42",
            "request_id": "p1",
            "newer": false
        })).unwrap();
        // Stream 105 older messages (timestamps 100..=204), including overlapping id "200" without avatar/attachments
        for ts in 100..=204 {
            let mut m = msg("messenger", &ts.to_string());
            m["timestamp"] = json!(ts);
            m["history_page"] = json!(true);
            m["request_id"] = json!("p1");
            model.apply(&m).unwrap();
        }
        model.apply(&json!({
            "event": "history_page",
            "platform": "messenger",
            "account_id": "self-1",
            "thread_id": "42",
            "request_id": "p1",
            "before": 100,
            "has_more": true
        })).unwrap();

        // Must keep oldest timestamp 100 (no gap with before=100)
        assert_eq!(model.threads[0].history.messages.first().unwrap().timestamp, 100);
        // Overlapping id "200" must retain avatar, attachment, and reaction!
        let m200 = model.threads[0].history.messages.iter().find(|m| m.id == "200").unwrap();
        assert_eq!(m200.sender_avatar, "https://example.test/ava.jpg");
        assert_eq!(m200.attachments.len(), 1);
        assert_eq!(m200.reactions.len(), 1);
    }

    #[test]
    fn zalo_group_kind_1_not_overwritten_by_member_message() {
        let mut model = Model::default();
        model.apply(&json!({
            "event": "message",
            "platform": "zalo",
            "account_id": "self-1",
            "thread_id": "999888777",
            "thread_type": 1,
            "id": "m1",
            "sender_id": "111222333",
            "sender": "Nguyễn An",
            "sender_avatar": "https://example.test/an.jpg",
            "text": "Chào cả nhóm",
            "own": false,
            "timestamp": 500
        })).unwrap();
        assert_eq!(model.threads[0].title, "999888777");
        assert!(model.threads[0].avatar_url.is_empty());
    }

    #[test]
    fn older_snippet_does_not_clobber_newer_and_echo_preserves_sent_status() {
        let mut model = Model::default();
        let mut newest = msg("zalo", "m2");
        newest["timestamp"] = json!(2000);
        newest["text"] = json!("Tin mới nhất");
        model.apply(&newest).unwrap();

        // Older thread metadata must not clobber newer snippet
        model.apply(&json!({
            "event": "thread",
            "platform": "zalo",
            "account_id": "self-1",
            "thread_id": "42",
            "timestamp": 1000,
            "snippet": "Tin cũ từ hôm qua"
        })).unwrap();
        assert_eq!(model.threads[0].snippet, "Tin mới nhất");

        // Undated message (timestamp 0) must not sort after timestamp 2000
        let mut undated = msg("zalo", "m0");
        undated["timestamp"] = json!(0);
        undated["text"] = json!("Không có giờ");
        model.apply(&undated).unwrap();
        assert_eq!(model.threads[0].messages.last().unwrap().id, "m2");

        // Queue updates snippet, ack sets Đã gửi, subsequent echo preserves Đã gửi
        model.queue(0, "req-1", "Mới gửi").unwrap();
        assert_eq!(model.threads[0].snippet, "Mới gửi");
        model.ack("req-1", Some("remote-3"));
        let mut echo = msg("zalo", "remote-3");
        echo["own"] = json!(true);
        echo["text"] = json!("Mới gửi");
        echo["timestamp"] = json!(model.threads[0].timestamp + 1);
        model.apply(&echo).unwrap();
        assert_eq!(
            model.threads[0].messages.iter().find(|m| m.id == "remote-3").unwrap().status,
            "Đã gửi"
        );
    }

    #[test]
    fn empty_sender_reaction_deduplicates_own_ban_preserved_and_numeric_ids_accepted() {
        let mut model = Model::default();
        model.apply(&json!({
            "event": "contact",
            "platform": "zalo",
            "account_id": "self-1",
            "id": "self-1",
            "name": "Tên Thật Của Tôi"
        })).unwrap();
        model.apply(&json!({
            "event": "message",
            "platform": "zalo",
            "account_id": "self-1",
            "thread_id": 123456,
            "id": 987654,
            "sender_id": "self-1",
            "sender": "Bạn",
            "own": true,
            "text": "Hello",
            "timestamp": "1710000000000"
        })).unwrap();
        assert_eq!(model.threads.len(), 1);
        assert_eq!(model.threads[0].id, "123456");
        assert_eq!(model.threads[0].messages[0].id, "987654");
        assert_eq!(model.threads[0].messages[0].timestamp, 1_710_000_000_000);
        assert_eq!(
            model.contacts.get(&("zalo".into(), "self-1".into(), "self-1".into())).unwrap().name,
            "Tên Thật Của Tôi"
        );

        for _ in 0..3 {
            model.apply(&json!({
                "event": "reaction",
                "platform": "zalo",
                "account_id": "self-1",
                "thread_id": 123456,
                "message_id": 987654,
                "sender_id": "",
                "emoji": "🔥"
            })).unwrap();
        }
        assert_eq!(model.threads[0].messages[0].reactions.len(), 1);
    }

    #[test]
    fn recalled_text_stays_in_selected_chat_only() {
        for platform in ["zalo", "messenger"] {
            let mut model = Model::default();
            let mut event = msg(platform, "a");
            model.apply(&event).unwrap();
            event["text"] = json!("[Tin nhắn đã được thu hồi]");
            model.apply(&event).unwrap();
            model.apply(&event).unwrap();
            let t = &model.threads[0];
            assert_eq!(t.web_snapshot(true)["messages"][0]["recalled_text"], "Tiếng Việt 👋");
            assert!(!t.web_snapshot(false).to_string().contains("Tiếng Việt"));
            assert!(model.live_notifications.is_empty());
            event["account_id"] = json!("other");
            model.apply(&event).unwrap();
            assert!(model.threads[1].messages[0].recalled_text.is_none());
        }
    }

    #[test]
    fn local_and_meta_call_cards_merge_in_either_order() {
        for local_first in [true, false] {
            let mut model = Model::default();
            let mut local = msg("messenger", "local-call:a");
            local["timestamp"] = json!(50000);
            local["call"] = json!({"mode":"video","state":"ended","duration_sec":20});
            let mut remote = local.clone();
            remote["id"] = json!("mid.1");
            remote["timestamp"] = json!(30000);
            for m in if local_first { [&local,&remote] } else { [&remote,&local] } {
                model.apply(m).unwrap();
            }
            assert_eq!(model.threads[0].messages.len(), 1);
            assert_eq!(model.threads[0].messages[0].id, "mid.1");
            local["id"] = json!("local-call:b");
            local["timestamp"] = json!(51000);
            model.apply(&local).unwrap();
            assert_eq!(model.threads[0].messages.len(), 2);
        }
    }

    #[test]
    fn recalled_message_clears_attachments_and_reactions_while_keeping_position() {
        let mut model = Model::default();
        model.apply(&json!({
            "event": "message",
            "platform": "zalo",
            "account_id": "self-1",
            "thread_id": "42",
            "id": "m1",
            "sender_id": "u1",
            "sender": "An",
            "text": "[Hình ảnh]",
            "timestamp": 1000,
            "attachments": [{"kind": "image", "url": "https://example.test/pic.jpg"}]
        })).unwrap();
        model.apply(&json!({
            "event": "message",
            "platform": "zalo",
            "account_id": "self-1",
            "thread_id": "42",
            "id": "m2",
            "sender_id": "u1",
            "sender": "An",
            "text": "Tin sau đó",
            "timestamp": 2000
        })).unwrap();
        model.apply(&json!({
            "event": "reaction",
            "platform": "zalo",
            "account_id": "self-1",
            "thread_id": "42",
            "message_id": "m1",
            "sender_id": "u2",
            "emoji": "❤️"
        })).unwrap();
        assert_eq!(model.threads[0].messages[0].attachments.len(), 1);
        assert_eq!(model.threads[0].messages[0].reactions.len(), 1);

        // Zalo undo event with recalled=true and newer undo timestamp
        model.apply(&json!({
            "event": "message",
            "platform": "zalo",
            "account_id": "self-1",
            "thread_id": "42",
            "id": "m1",
            "sender_id": "u1",
            "text": "[Tin nhắn đã được thu hồi]",
            "timestamp": 9999,
            "attachments": [],
            "recalled": true
        })).unwrap();
        let m1 = &model.threads[0].messages[0];
        assert_eq!(m1.id, "m1", "recalled message must keep original chronological position");
        assert_eq!(m1.timestamp, 1000);
        assert_eq!(m1.text, "[Tin nhắn đã được thu hồi]");
        assert!(m1.attachments.is_empty(), "recalled attachments must be cleared");
        assert!(m1.reactions.is_empty(), "recalled reactions must be cleared");
        assert_eq!(model.threads[0].timestamp, 2000);
        assert_eq!(model.threads[0].snippet, "Tin sau đó");
    }

    #[test]
    fn history_replay_cannot_restore_recalled_content_or_move_the_live_tail() {
        let mut model = Model::default();
        let mut original = msg("messenger", "m1");
        original["timestamp"] = json!(1000);
        original["attachments"] = json!([{"kind":"image","url":"https://example.test/a.jpg"}]);
        model.apply(&original).unwrap();
        let mut recall = original.clone();
        recall["text"] = json!("[Tin nhắn đã được thu hồi]");
        recall["timestamp"] = json!(9999);
        model.apply(&recall).unwrap();
        let mut page = original.clone();
        page["event"] = json!("history_page_start");
        page["request_id"] = json!("p1");
        model.apply(&page).unwrap();
        original["historical"] = json!(true);
        model.apply(&original).unwrap();
        original["history_page"] = json!(true);
        original["request_id"] = json!("p1");
        model.apply(&original).unwrap();
        page["event"] = json!("history_page");
        model.apply(&page).unwrap();
        let thread = &model.threads[0];
        for m in [&thread.messages[0], &thread.history.messages[0]] {
            assert_eq!(m.text, "[Tin nhắn đã được thu hồi]");
            assert_eq!(m.recalled_text.as_deref(), Some("Tiếng Việt 👋"));
            assert!(m.attachments.is_empty());
            assert_eq!(m.timestamp, 1000);
        }
        assert_eq!(thread.snippet, "[Tin nhắn đã được thu hồi]");
        assert_eq!(thread.timestamp, 1000);
    }

    #[test]
    fn stale_page_from_another_account_does_not_create_a_phantom_thread() {
        let mut model = Model::default();
        let mut late = msg("zalo", "old");
        late["history_page"] = json!(true);
        late["request_id"] = json!("expired");
        model.apply(&late).unwrap();
        assert!(model.threads.is_empty());
    }

    #[test]
    fn reattaching_detached_tail_on_newer_end_merges_newer_live_messages_without_gap() {
        let mut model = Model::default();
        for i in 301..=600 {
            let mut m = msg("messenger", &i.to_string());
            m["timestamp"] = json!(i);
            model.apply(&m).unwrap();
        }
        let ev = |kind: &str, req: &str| {
            json!({"event": kind, "platform": "messenger", "account_id": "self-1", "thread_id": "42", "request_id": req})
        };
        // Scroll back: h.messages becomes 201..=500, detached_tail = true
        model.apply(&ev("history_page_start", "p1")).unwrap();
        for i in 201..=300 {
            let mut m = msg("messenger", &i.to_string());
            m["timestamp"] = json!(i);
            m["history_page"] = json!(true);
            m["request_id"] = json!("p1");
            model.apply(&m).unwrap();
        }
        let mut done1 = ev("history_page", "p1");
        done1["before"] = json!(200);
        done1["has_more"] = json!(true);
        model.apply(&done1).unwrap();
        assert!(model.threads[0].history.detached_tail);

        // Live messages 601 and 602 arrive into thread.messages while detached
        for i in 601..=602 {
            let mut m = msg("messenger", &i.to_string());
            m["timestamp"] = json!(i);
            model.apply(&m).unwrap();
        }

        // Scroll forward with newer=true returning 501..=600 and has_more=false (newer_end=true)
        let mut start2 = ev("history_page_start", "p2");
        start2["newer"] = json!(true);
        model.apply(&start2).unwrap();
        for i in 501..=600 {
            let mut m = msg("messenger", &i.to_string());
            m["timestamp"] = json!(i);
            m["history_page"] = json!(true);
            m["request_id"] = json!("p2");
            model.apply(&m).unwrap();
        }
        let mut done2 = ev("history_page", "p2");
        done2["after"] = json!(600);
        done2["has_more"] = json!(false);
        model.apply(&done2).unwrap();

        let h = &model.threads[0].history;
        assert!(!h.detached_tail);
        assert_eq!(h.messages.len(), 300);
        assert_eq!(h.messages.first().unwrap().timestamp, 303);
        assert_eq!(h.messages.last().unwrap().timestamp, 602);
        assert_eq!(h.before, 303);
        assert_eq!(h.after, 602);
        assert!(h.has_more);

        // Subsequent live message 603 appends directly with no gap
        let mut m603 = msg("messenger", "603");
        m603["timestamp"] = json!(603);
        model.apply(&m603).unwrap();
        assert_eq!(model.threads[0].history.messages.last().unwrap().timestamp, 603);
        assert_eq!(
            model.threads[0].history.messages[model.threads[0].history.messages.len() - 2].timestamp,
            602
        );
    }

    #[test]
    fn call_info_parses_serializes_merges_and_clears_on_recall() {
        let mut model = Model::default();
        model.apply(&json!({
            "event": "message",
            "platform": "messenger",
            "account_id": "self-1",
            "thread_id": "42",
            "id": "call-1",
            "text": "Cuộc gọi video · 05:24",
            "timestamp": 1000,
            "call": {"mode": "video", "state": "ended", "duration_sec": 324}
        })).unwrap();
        model.apply(&json!({
            "event": "message",
            "platform": "messenger",
            "account_id": "self-1",
            "thread_id": "42",
            "id": "plain-1",
            "text": "Bình thường",
            "timestamp": 1001
        })).unwrap();

        let snap = model.threads[0].web_snapshot(true);
        let msgs = snap["messages"].as_array().unwrap();
        assert_eq!(msgs[0]["call"]["mode"], "video");
        assert_eq!(msgs[0]["call"]["state"], "ended");
        assert_eq!(msgs[0]["call"]["duration_sec"], 324);
        assert!(msgs[1].get("call").is_none(), "non-call messages must omit call field");

        // Duplicate update without call preserves CallInfo
        model.apply(&json!({
            "event": "message",
            "platform": "messenger",
            "account_id": "self-1",
            "thread_id": "42",
            "id": "call-1",
            "text": "Cuộc gọi video · 05:24",
            "timestamp": 1000
        })).unwrap();
        assert_eq!(model.threads[0].messages[0].call.as_ref().unwrap().duration_sec, 324);

        // Recalled message clears CallInfo
        model.apply(&json!({
            "event": "message",
            "platform": "messenger",
            "account_id": "self-1",
            "thread_id": "42",
            "id": "call-1",
            "text": "[Tin nhắn đã được thu hồi]",
            "timestamp": 2000,
            "recalled": true
        })).unwrap();
        assert!(model.threads[0].messages[0].call.is_none());
    }

    #[test]
    fn timestamp_normalization_exact_ms_and_deterministic_inbox_order() {
        assert_eq!(normalize_ts_ms(0), 0);
        assert_eq!(normalize_ts_ms(-100), 0);
        assert_eq!(normalize_ts_ms(500), 500);
        assert_eq!(normalize_ts_ms(1_710_000_000), 1_710_000_000_000);
        assert_eq!(normalize_ts_ms(1_710_000_000_123), 1_710_000_000_123);
        assert_eq!(normalize_ts_ms(1_710_000_000_123_456), 1_710_000_000_123);
        assert_eq!(
            normalize_ts_ms(1_710_000_000_123_456_789),
            1_710_000_000_123
        );

        let mut model = Model::default();
        // Thread A: 10-digit seconds (1_710_000_010 -> 1_710_000_010_000)
        model.apply(&json!({
            "event": "thread",
            "platform": "zalo",
            "account_id": "self",
            "thread_id": "t-sec",
            "title": "Sec",
            "timestamp": 1_710_000_010
        })).unwrap();
        // Thread B: 13-digit ms (1_710_000_010_500 -> newer by 500ms!)
        model.apply(&json!({
            "event": "thread",
            "platform": "messenger",
            "account_id": "self",
            "thread_id": "t-ms",
            "title": "Ms",
            "timestamp": 1_710_000_010_500i64
        })).unwrap();
        // Thread C: 16-digit microseconds (1_710_000_010_500_000 -> ties with B; "messenger" < "zalo")
        model.apply(&json!({
            "event": "thread",
            "platform": "zalo",
            "account_id": "self",
            "thread_id": "t-us",
            "title": "Us",
            "timestamp": 1_710_000_010_500_000i64
        })).unwrap();

        assert_eq!(model.threads[0].timestamp, 1_710_000_010_000);
        assert_eq!(model.threads[1].timestamp, 1_710_000_010_500);
        assert_eq!(model.threads[2].timestamp, 1_710_000_010_500);
        // Order: B (messenger, 500ms) -> C (zalo, 500ms) -> A (zalo, 000ms)
        assert_eq!(model.inbox_order(), vec![1, 2, 0]);
        assert_eq!(
            model.threads[0].web_snapshot(false)["timestamp"],
            1_710_000_010_000i64
        );
    }

    #[test]
    fn presence_typing_expiry_and_group_members_capped_at_300() {
        let mut model = Model::default();
        // Presence before thread arrives must NOT create a phantom thread, but should cache in contacts
        model.apply(&json!({
            "event": "presence",
            "platform": "zalo",
            "account_id": "self",
            "thread_id": "peer-1",
            "online": true,
            "last_active_ts": 1_710_000_050
        })).unwrap();
        assert!(model.threads.is_empty(), "presence must not create phantom thread");

        // Now DM thread arrives -> inherits cached presence & normalized last_active_ts
        model.apply(&json!({
            "event": "thread",
            "platform": "zalo",
            "account_id": "self",
            "thread_id": "peer-1",
            "thread_type": 0,
            "title": "Minh",
            "timestamp": 1_710_000_000_000i64
        })).unwrap();
        assert!(model.threads[0].online);
        assert_eq!(model.threads[0].last_active_ts, 1_710_000_050_000);

        // Presence offline update
        model.apply(&json!({
            "event": "presence",
            "platform": "zalo",
            "account_id": "self",
            "id": "peer-1",
            "state": "offline",
            "last_active_ts": 1_710_000_060_000i64
        })).unwrap();
        assert!(!model.threads[0].online);
        assert_eq!(model.threads[0].last_active_ts, 1_710_000_060_000);

        // Typing starts, serializes, and expires after 8s
        model.apply(&json!({
            "event": "typing",
            "platform": "zalo",
            "account_id": "self",
            "thread_id": "peer-1",
            "sender_id": "peer-1",
            "sender": "Minh",
            "active": true
        })).unwrap();
        assert_eq!(model.threads[0].web_snapshot(true)["typing"], json!(["Minh"]));
        assert!(!model.expire_activity(Instant::now() + Duration::from_secs(3)));
        assert!(model.expire_activity(Instant::now() + Duration::from_secs(9)));
        assert_eq!(model.threads[0].web_snapshot(true)["typing"], json!([]));

        // Typing clears immediately when sender delivers a live message
        model.apply(&json!({
            "event": "typing",
            "platform": "zalo",
            "account_id": "self",
            "thread_id": "peer-1",
            "sender_id": "peer-1",
            "sender": "Minh",
            "active": true
        })).unwrap();
        model.apply(&json!({
            "event": "message",
            "platform": "zalo",
            "account_id": "self",
            "thread_id": "peer-1",
            "id": "m-live",
            "sender_id": "peer-1",
            "sender": "Minh",
            "text": "Xong rồi",
            "timestamp": 1_710_000_070_000i64
        })).unwrap();
        assert!(model.threads[0].typing.is_empty());

        // Group thread with >300 members caps at 300, enriches on contact, and only emits full members when selected
        let members: Vec<Value> = (0..320)
            .map(|i| json!({"id": format!("10000{i}"), "name": format!("10000{i}"), "role": if i == 0 { "owner" } else { "member" }}))
            .collect();
        model.apply(&json!({
            "event": "thread",
            "platform": "zalo",
            "account_id": "self",
            "thread_id": "grp-1",
            "thread_type": 1,
            "title": "Nhóm Dev",
            "member_count": 320,
            "members": members
        })).unwrap();
        let grp_idx = model.find_thread_index("zalo", "self", "grp-1").unwrap();
        assert_eq!(model.threads[grp_idx].members.len(), 300);
        assert_eq!(model.threads[grp_idx].member_count, 320);

        // Contact update enriches member name/avatar
        model.apply(&json!({
            "event": "contact",
            "platform": "zalo",
            "account_id": "self",
            "id": "100000",
            "name": "Trưởng Nhóm",
            "avatar_url": "https://example.test/boss.jpg"
        })).unwrap();
        assert_eq!(model.threads[grp_idx].members[0].name, "Trưởng Nhóm");
        assert_eq!(model.threads[grp_idx].members[0].avatar_url, "https://example.test/boss.jpg");

        let unsel = model.threads[grp_idx].web_snapshot(false);
        assert_eq!(unsel["member_count"], 320);
        assert_eq!(unsel["members"].as_array().unwrap().len(), 0);
        let sel = model.threads[grp_idx].web_snapshot(true);
        assert_eq!(sel["members"].as_array().unwrap().len(), 300);
        assert_eq!(sel["members"][0]["name"], "Trưởng Nhóm");
    }

    #[test]
    fn unread_count_ignores_historical_sync_and_tracks_real_live_messages() {
        let mut model = Model::default();
        // Initial synced thread with unread_count=0 and historical messages MUST NOT get false "1" badge
        model.apply(&json!({
            "event": "thread",
            "platform": "zalo",
            "account_id": "self",
            "thread_id": "t1",
            "title": "Lan",
            "timestamp": 1_710_000_000_000i64,
            "unread_count": 0
        })).unwrap();
        for i in 1..=5 {
            model.apply(&json!({
                "event": "message",
                "platform": "zalo",
                "account_id": "self",
                "thread_id": "t1",
                "id": format!("hist-{i}"),
                "sender": "Lan",
                "own": false,
                "historical": true,
                "text": "Tin cũ",
                "timestamp": 1_710_000_000_000i64 + i
            })).unwrap();
        }
        assert_eq!(model.threads[0].unread_count, 0, "historical sync must not create false unread badge");

        // Live incoming message while unselected increments unread_count to 1
        model.apply_with_selected(&json!({
            "event": "message",
            "platform": "zalo",
            "account_id": "self",
            "thread_id": "t1",
            "id": "live-1",
            "sender": "Lan",
            "own": false,
            "text": "Alo",
            "timestamp": 1_710_000_010_000i64
        }), None).unwrap();
        assert_eq!(model.threads[0].unread_count, 1);

        // Duplicate delivery of live-1 must not double-increment
        model.apply_with_selected(&json!({
            "event": "message",
            "platform": "zalo",
            "account_id": "self",
            "thread_id": "t1",
            "id": "live-1",
            "sender": "Lan",
            "own": false,
            "text": "Alo",
            "timestamp": 1_710_000_010_000i64
        }), None).unwrap();
        assert_eq!(model.threads[0].unread_count, 1);

        // Receipt from ANOTHER peer reading our message must NOT clear our unread_count
        model.apply(&json!({
            "event": "receipt",
            "platform": "zalo",
            "account_id": "self",
            "thread_id": "t1",
            "sender_id": "lan-uid",
            "status": "read"
        })).unwrap();
        assert_eq!(model.threads[0].unread_count, 1);

        // Selecting thread marks read & advances last_read_ts
        assert!(model.mark_thread_read(0));
        assert_eq!(model.threads[0].unread_count, 0);
        assert_eq!(model.threads[0].last_read_ts, 1_710_000_010_000);

        // Stale thread metadata with older last_read_ts and unread_count=2 cannot re-mark as unread
        model.apply(&json!({
            "event": "thread",
            "platform": "zalo",
            "account_id": "self",
            "thread_id": "t1",
            "timestamp": 1_710_000_010_000i64,
            "unread_count": 2,
            "last_read_ts": 1_710_000_000_000i64
        })).unwrap();
        assert_eq!(model.threads[0].unread_count, 0);

        // Live message arriving while thread IS selected stays at unread_count=0
        model.apply_with_selected(&json!({
            "event": "message",
            "platform": "zalo",
            "account_id": "self",
            "thread_id": "t1",
            "id": "live-2",
            "sender": "Lan",
            "own": false,
            "text": "Đang xem",
            "timestamp": 1_710_000_020_000i64
        }), Some(0)).unwrap();
        assert_eq!(model.threads[0].unread_count, 0);
        assert_eq!(model.threads[0].last_read_ts, 1_710_000_020_000);

        // Live message arriving while unselected increments, then self read event clears
        model.apply_with_selected(&json!({
            "event": "message",
            "platform": "zalo",
            "account_id": "self",
            "thread_id": "t1",
            "id": "live-3",
            "sender": "Lan",
            "own": false,
            "text": "Chưa xem",
            "timestamp": 1_710_000_030_000i64
        }), Some(99)).unwrap();
        assert_eq!(model.threads[0].unread_count, 1);
        model.apply(&json!({
            "event": "read",
            "platform": "zalo",
            "account_id": "self",
            "thread_id": "t1",
            "last_read_ts": 1_710_000_030_000i64
        })).unwrap();
        assert_eq!(model.threads[0].unread_count, 0);
    }

    #[test]
    fn queue_attachment_creates_optimistic_message_and_acks_cleanly() {
        let mut model = Model::default();
        model.apply(&msg("zalo", "m0")).unwrap();
        model.threads[0].unread_count = 3;

        model.queue_attachment(
            0,
            "upload-1",
            "",
            Attachment {
                kind: "image".into(),
                url: String::new(),
                preview_url: String::new(),
                name: "anh.png".into(),
                ..Default::default()
            },
            None,
        ).unwrap();
        assert_eq!(model.threads[0].unread_count, 0);
        assert_eq!(model.threads[0].snippet, "[Hình ảnh]");
        let last = model.threads[0].messages.last().unwrap();
        assert_eq!(last.id, "upload-1");
        assert_eq!(last.status, "Đang gửi");
        assert_eq!(last.attachments.len(), 1);
        assert_eq!(last.attachments[0].name, "anh.png");

        // Second concurrent send on same platform blocked until ack
        assert!(model.queue(0, "req-2", "hello").is_err());

        // Ack transitions to Đã gửi with remote id
        model.ack("upload-1", Some("zalo-att-99"));
        let confirmed = model.threads[0].messages.last().unwrap();
        assert_eq!(confirmed.id, "zalo-att-99");
        assert_eq!(confirmed.status, "Đã gửi");
        assert_eq!(confirmed.attachments[0].name, "anh.png");
    }

    #[test]
    fn call_signal_masks_snippet_while_preserving_raw_message_text() {
        let mut model = Model::default();
        let raw_signal = "[CHATHUB_CALL:v1:j:eyJ0Ijoib2ZmZXIiLCJjaWQiOiJjMSJ9]";
        model
            .apply(&json!({
                "event": "thread",
                "platform": "zalo",
                "account_id": "self",
                "thread_id": "t1",
                "title": "Minh",
                "snippet": raw_signal,
                "timestamp": 1_710_000_000_000i64
            }))
            .unwrap();
        assert_eq!(model.threads[0].snippet, "📞 Cuộc gọi P2P ChatHub");

        model
            .apply(&json!({
                "event": "message",
                "platform": "zalo",
                "account_id": "self",
                "thread_id": "t1",
                "id": "sig-1",
                "sender": "Minh",
                "text": raw_signal,
                "timestamp": 1_710_000_001_000i64
            }))
            .unwrap();
        assert_eq!(model.threads[0].snippet, "📞 Cuộc gọi P2P ChatHub");
        assert_eq!(
            model.threads[0].messages[0].text, raw_signal,
            "raw signal text must remain on Message for UI WebRTC decoder"
        );
        let long_signal = format!("{CALL_SIGNAL_PREFIX}j:{}]", "x".repeat(1600));
        model.threads[0].messages[0].text = long_signal.clone();
        assert_eq!(model.threads[0].web_snapshot(false)["messages"][0]["text"], long_signal);
    }

    #[test]
    fn live_notifications_ignore_historical_stale_duplicates_and_own_messages() {
        let mut model = Model::default();
        let now = now_epoch_ms();
        // Historical backfill message (even with fresh timestamp) must NOT notify, and preserves historical=true in snapshot.
        model
            .apply(&json!({
                "event": "message",
                "platform": "messenger",
                "account_id": "u1",
                "thread_id": "t-hist",
                "id": "m-hist",
                "sender": "Minh Thư",
                "text": "Tin cũ đồng bộ",
                "timestamp": now - 1_000,
                "historical": true
            }))
            .unwrap();
        assert!(model.live_notifications.is_empty());
        let snap = model.threads[0].web_snapshot(false);
        assert_eq!(snap["messages"][0]["historical"], json!(true));

        // Stale message (> 2 min old) without historical flag (e.g. offline catch-up) must NOT notify.
        model
            .apply(&json!({
                "event": "message",
                "platform": "messenger",
                "account_id": "u1",
                "thread_id": "t-stale",
                "id": "m-stale",
                "sender": "Minh Thư",
                "text": "Tin từ hôm qua",
                "timestamp": now - 600_000
            }))
            .unwrap();
        assert!(model.live_notifications.is_empty());

        // Own message must NOT notify.
        model
            .apply(&json!({
                "event": "message",
                "platform": "messenger",
                "account_id": "u1",
                "thread_id": "t-live",
                "id": "m-own",
                "sender": "Bạn",
                "own": true,
                "text": "Tự nhắn",
                "timestamp": now - 500
            }))
            .unwrap();
        assert!(model.live_notifications.is_empty());

        // Fresh real incoming message DOES emit exactly one live notification; duplicate re-emit does NOT.
        model
            .apply(&json!({
                "event": "message",
                "platform": "messenger",
                "account_id": "u1",
                "thread_id": "t-live",
                "id": "m-live-1",
                "sender": "Minh Thư",
                "text": "Alo mới nè",
                "timestamp": now - 100
            }))
            .unwrap();
        assert_eq!(model.live_notifications.len(), 1);
        assert_eq!(model.live_notifications[0].seq, 1);
        assert_eq!(model.live_notifications[0].message_id, "m-live-1");

        // Duplicate delivery must not emit a second notification.
        model
            .apply(&json!({
                "event": "message",
                "platform": "messenger",
                "account_id": "u1",
                "thread_id": "t-live",
                "id": "m-live-1",
                "sender": "Minh Thư",
                "text": "Alo mới nè",
                "timestamp": now - 100
            }))
            .unwrap();
        assert_eq!(model.live_notifications.len(), 1);

        // Clearing platform removes its notifications.
        model.clear_platform("messenger");
        assert!(model.live_notifications.is_empty());
    }

    #[test]
    fn same_timestamp_live_messages_notify_in_the_open_conversation() {
        let mut model = Model::default();
        let now = now_epoch_ms();
        for (id, own) in [("mine", true), ("reply", false), ("reply", false)] {
            model.apply_with_selected(&json!({
                "event": "message", "platform": "zalo", "account_id": "u1",
                "thread_id": "42", "id": id, "text": id, "own": own, "timestamp": now
            }), Some(0)).unwrap();
        }
        assert_eq!(model.threads[0].unread_count, 0);
        assert_eq!(model.live_notifications.len(), 1);
        assert_eq!(model.live_notifications[0].message_id, "reply");
    }

    #[test]
    fn late_original_fills_recalled_message_without_restoring_it_as_live() {
        for platform in ["zalo", "messenger"] {
            let mut model = Model::default();
            let mut event = json!({
                "event":"message","platform":platform,"account_id":"1","thread_id":"42","id":"10",
                "text":super::RECALLED_TEXT,"timestamp":1_710_000_001_500i64,"historical":true
            });
            model.apply(&event).unwrap();
            event["text"] = json!("nội dung nhận lại lúc đồng bộ");
            event["own"] = json!(false);
            event["timestamp"] = json!(1_710_000_001_000i64);
            model.apply(&event).unwrap();
            let t = &model.threads[0];
            let m = &t.messages[0];
            assert_eq!(m.text, super::RECALLED_TEXT);
            assert_eq!(m.recalled_text.as_deref(), event["text"].as_str());
            assert_eq!(m.timestamp, 1_710_000_001_000);
            assert_eq!(t.snippet, super::RECALLED_TEXT);
            assert!(model.live_notifications.is_empty());
            assert!(t.web_snapshot(false)["messages"][0]["recalled_text"].is_null());
        }
    }

    #[test]
    fn presence_expires_respects_hidden_state_and_does_not_leak_across_platforms() {
        let mut model = Model::default();
        let now = now_epoch_ms();
        for platform in ["zalo", "messenger"] {
            model.apply(&json!({"event":"thread","platform":platform,"account_id":"1",
                "thread_id":"42","thread_type":1u32 - u32::from(platform == "zalo")})).unwrap();
            let mut presence = json!({"event":"presence","platform":platform,"account_id":"1",
                "thread_id":"42","online":true,"until":now + 60_000,"last_active_ts":now - 5_000});
            model.apply(&presence).unwrap();
            let i = model.find_thread_index(platform, "1", "42").unwrap();
            assert!(model.threads[i].online);
            presence["until"] = json!(now - 1);
            model.apply(&presence).unwrap();
            assert!(!model.threads[i].online);
            assert_eq!(model.threads[i].last_active_ts, now - 5_000);
            presence["hidden"] = json!(true);
            model.apply(&presence).unwrap();
            assert_eq!(model.threads[i].last_active_ts, 0);
        }
    }
}
