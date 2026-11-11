use std::collections::HashMap;
use serde_json::{Value, json};

fn now_ms() -> i64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as i64 }
fn receipt_rank(status: &str) -> u8 { match status { "Đã xem" => 2, "Đã nhận" => 1, _ => 0 } }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Presence { pub state: String, pub until: i64, pub last_active: i64 }
impl Presence {
    pub fn state(&self) -> &str { if self.until > now_ms() && matches!(self.state.as_str(),"online"|"offline") { &self.state } else { "unknown" } }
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Attachment {
    pub kind: String,
    pub url: String,
    pub preview_url: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reaction {
    pub sender_id: String,
    pub emoji: String,
}

#[derive(Clone, Debug, Default)]
pub struct Contact {
    pub name: String,
    pub avatar_url: String,
    pub presence: Presence,
}

#[derive(Clone, Debug, Default)]
pub struct Message {
    pub id: String,
    pub sender_id: String,
    pub sender: String,
    pub sender_avatar: String,
    pub text: String,
    pub own: bool,
    pub timestamp: i64,
    pub status: String,
    pub attachments: Vec<Attachment>,
    pub reactions: Vec<Reaction>,
}

fn message_order(a: &Message, b: &Message) -> std::cmp::Ordering {
    let timestamp = |m: &Message| if m.timestamp <= 0 { i64::MAX } else { m.timestamp };
    timestamp(a).cmp(&timestamp(b)).then_with(|| {
        if a.id.bytes().all(|c|c.is_ascii_digit()) && b.id.bytes().all(|c|c.is_ascii_digit()) {
            a.id.len().cmp(&b.id.len()).then_with(||a.id.cmp(&b.id))
        } else { a.id.cmp(&b.id) }
    })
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
    pub messages: Vec<Message>,
    pending: Vec<Message>,
}

#[derive(Clone, Debug, Default)]
pub struct Thread {
    pub platform: String,
    pub account_id: String,
    pub id: String,
    pub kind: u32,
    pub title: String,
    pub avatar_url: String,
    pub snippet: String,
    pub timestamp: i64,
    pub messages: Vec<Message>,
    pub draft: String,
    pub history: HistoryWindow,
    pub peer_id: String,
    pub presence: Presence,
    pub typing: HashMap<String,(String,i64)>,
    read_before: i64,
    delivered_before: i64,
    receipts: Vec<(String,u8)>,
}

impl Thread {
    pub fn is_direct(&self) -> bool { if self.platform=="zalo" { self.kind==0 } else { matches!(self.kind,0|1|15) } }
    pub fn activity_text(&self) -> String {
        let typing=self.typing_names();
        if !typing.is_empty() { format!("{} đang nhập…",typing.join(", ")) }
        else if !self.is_direct() { "Nhóm trò chuyện".into() }
        else { match self.presence.state() { "online"=>"Đang hoạt động", "offline"=>"Không hoạt động", _=>"Chưa có trạng thái hoạt động" }.into() }
    }
    fn typing_names(&self) -> Vec<String> {
        let now=now_ms();let mut names:Vec<_>=self.typing.iter().filter(|(_,(_,until))|*until>now).collect();names.sort_by_key(|(id,_)|*id);
        names.into_iter().take(3).map(|(_, (name,_))|if name.is_empty() {"Có người".into()} else {name.clone()}).collect()
    }
    fn apply_receipts(&mut self) {
        for m in self.messages.iter_mut().chain(self.history.messages.iter_mut()).chain(self.history.pending.iter_mut()) {
            if !m.own || m.status=="Đang gửi" { continue; }
            let exact=self.receipts.iter().find(|(id,_)|id==&m.id).map(|(_,rank)|*rank).unwrap_or(0);
            let watermark=if m.timestamp>0 && m.timestamp<=self.read_before {2} else if m.timestamp>0 && m.timestamp<=self.delivered_before {1} else {0};
            let rank=exact.max(watermark).max(receipt_rank(&m.status));
            if rank>0 { m.status=if rank==2 {"Đã xem"} else {"Đã nhận"}.into(); }
        }
    }
    pub fn web_snapshot(&self, selected: bool) -> Value {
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
        let msgs = if selected { encode_messages(&self.messages) } else {
            self.messages.last().map(|m|vec![json!({"id":m.id,"sender":m.sender,"own":m.own,
                "text":m.text.chars().take(512).collect::<String>(),"timestamp":m.timestamp,"status":m.status})]).unwrap_or_default()
        };
        json!({
            "platform": self.platform,
            "account_id": self.account_id,
            "id": self.id,
            "kind": self.kind,
            "title": self.title,
            "avatar_url": self.avatar_url,
            "snippet": self.snippet,
            "timestamp": self.timestamp,
            "draft": self.draft,
            "presence": {"state":self.presence.state(),"until":self.presence.until,"last_active":self.presence.last_active},
            "typing":self.typing_names(),
            "messages": msgs,
            "history": {"active":self.history.active,"loading":self.history.loading,"loaded":self.history.loaded,"before":self.history.before,
                "after":self.history.after,"cursor":self.history.cursor,"newer":self.history.newer,"newer_end":self.history.newer_end,"request_id":self.history.request_id,
                "has_more":self.history.has_more,"error":self.history.error,"messages":encode_messages(if selected { &self.history.messages } else { &[] })},
        })
    }

    pub fn activity_ts(&self) -> i64 {
        self.messages.iter().map(|m|m.timestamp).fold(self.timestamp, i64::max)
    }
    pub fn send_command(&self, request_id: &str, text: &str) -> Result<Value, &'static str> {
        if text.trim().is_empty() || text.chars().count() > 10_000 || request_id.is_empty() {
            return Err("Tin nhắn phải có từ 1 đến 10.000 ký tự.");
        }
        Ok(json!({"cmd":"send", "platform":self.platform, "account_id":self.account_id, "thread_id":self.id,
            "thread_type":self.kind, "text":text, "request_id":request_id}))
    }
}

#[derive(Default)]
pub struct Model {
    pub threads: Vec<Thread>,
    pub contacts: HashMap<(String, String, String), Contact>,
    pending_receipts: Vec<Thread>,
}

impl Model {
    pub fn expire_activity(&mut self, now:i64) -> bool {
        let mut changed=false;
        for t in &mut self.threads {
            let old=t.typing.len();t.typing.retain(|_,(_,until)|*until>now);changed|=old!=t.typing.len();
            if t.presence.until>0 && t.presence.until<=now { t.presence=Presence::default();changed=true; }
        }
        for c in self.contacts.values_mut() { if c.presence.until>0 && c.presence.until<=now { c.presence=Presence::default(); } }
        changed
    }
    pub fn inbox_order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.threads.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(self.threads[i].activity_ts()));
        order
    }
    pub fn clear_activity(&mut self, platform: &str) {
        for ((p,_,_),c) in &mut self.contacts { if p==platform {c.presence=Presence::default();} }
        for thread in self.threads.iter_mut().filter(|t| t.platform==platform) {thread.presence=Presence::default();thread.typing.clear();}
    }
    pub fn fail_pending(&mut self, platform: &str) {
        self.clear_activity(platform);
        self.pending_receipts.retain(|t|t.platform!=platform);
        for thread in self.threads.iter_mut().filter(|t| t.platform==platform) {
            for message in thread.messages.iter_mut().filter(|m| m.status=="Đang gửi") { message.status = "Chưa xác nhận gửi".into(); }
            if thread.history.loading {
                thread.history.loading = false;
                thread.history.pending.clear();
                thread.history.request_id.clear();
                thread.history.error = "Kết nối đã dừng khi tải lịch sử. Kết nối lại rồi thử tiếp.".into();
            }
        }
    }
    pub fn queue(&mut self, index: usize, request_id: &str, text: &str) -> Result<Value, &'static str> {
        let platform = &self.threads.get(index).ok_or("Chọn hội thoại trước.")?.platform;
        if self.threads.iter().any(|t| &t.platform==platform && t.messages.iter().any(|m| m.status=="Đang gửi")) {
            return Err("Đang chờ xác nhận tin trước từ kênh này.");
        }
        let thread = self.threads.get_mut(index).ok_or("Chọn hội thoại trước.")?;
        let command = thread.send_command(request_id, text)?;
        thread.draft = text.to_owned();
        let timestamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
        thread.messages.push(Message {
            id: request_id.to_owned(),
            sender_id: String::new(),
            sender: "Bạn".into(),
            sender_avatar: String::new(),
            text: text.into(),
            own: true,
            timestamp,
            status: "Đang gửi".into(),
            attachments: Vec::new(),
            reactions: Vec::new(),
        });
        Ok(command)
    }

    pub fn ack(&mut self, request_id: &str, remote_id: Option<&str>) {
        for thread in &mut self.threads {
            if let Some(index) = thread.messages.iter().position(|m| m.id == request_id && m.status == "Đang gửi") {
                if let Some(remote_id) = remote_id.filter(|id| !id.is_empty()) {
                    if thread.draft == thread.messages[index].text { thread.draft.clear(); }
                    if thread.messages.iter().any(|m| m.id == remote_id) {
                        thread.messages.remove(index);
                    } else {
                        thread.messages[index].id = remote_id.to_owned();
                        thread.messages[index].status = "Đã gửi".into();
                    }
                    thread.apply_receipts();
                } else {
                    thread.messages[index].status = "Chưa xác nhận gửi".into();
                }
                return;
            }
        }
    }

    pub fn apply(&mut self, event: &Value) -> Result<(), &'static str> {
        let get = |key: &str| event[key].as_str().unwrap_or("").replace('\0', "");
        let platform = get("platform");
        let account_id = get("account_id");
        let event_kind = get("event");
        if !matches!(platform.as_str(), "zalo" | "messenger") || account_id.is_empty() {
            return Err("Dữ liệu hội thoại không hợp lệ.");
        }

        if event_kind=="presence" {
            let id=get("id");if id.is_empty() || id==account_id {return Ok(());}
            let until=event["until"].as_i64().unwrap_or(0).min(now_ms()+120_000);
            let state=get("state");
            let presence=if until>now_ms() && matches!(state.as_str(),"online"|"offline") {Presence{state,until,last_active:event["last_active"].as_i64().unwrap_or(0).max(0)}} else {Presence::default()};
            self.contacts.entry((platform.clone(),account_id.clone(),id.clone())).or_default().presence=presence.clone();
            for t in self.threads.iter_mut().filter(|t|t.platform==platform&&t.account_id==account_id&&t.is_direct()&&(t.id==id||t.peer_id==id)) {t.presence=presence.clone();}
            return Ok(());
        }
        if matches!(event_kind.as_str(),"typing"|"receipt") {
            let id=get("thread_id");let sender=get("sender_id");
            if id.is_empty() || id.len()>256 || sender.is_empty() || sender==account_id {return Ok(());}
            let name=self.contacts.get(&(platform.clone(),account_id.clone(),sender.clone())).map(|c|c.name.clone()).unwrap_or_else(||get("sender"));
            let t=if let Some(t)=self.threads.iter_mut().find(|t|t.platform==platform&&t.account_id==account_id&&t.id==id) {t}
            else if event_kind=="receipt" && matches!(get("status").as_str(),"read"|"delivered") {
                let index=self.pending_receipts.iter().position(|t|t.platform==platform&&t.account_id==account_id&&t.id==id).unwrap_or_else(||{
                    if self.pending_receipts.len()>=100 {self.pending_receipts.remove(0);}
                    self.pending_receipts.push(Thread{platform:platform.clone(),account_id:account_id.clone(),id:id.clone(),..Default::default()});self.pending_receipts.len()-1
                });
                &mut self.pending_receipts[index]
            } else {return Ok(());};
            if event_kind=="typing" {
                if event["active"].as_bool()==Some(true) {if t.typing.len()<100||t.typing.contains_key(&sender) {t.typing.insert(sender,(name,now_ms()+5000));}}
                else {t.typing.remove(&sender);}
            } else {
                let rank=match get("status").as_str(){"read"=>2,"delivered"=>1,_=>return Ok(())};
                let before=event["before"].as_i64().unwrap_or(0);
                if before>0&&before<=now_ms()+300_000 {if rank==2 {t.read_before=t.read_before.max(before);}else{t.delivered_before=t.delivered_before.max(before);}}
                if let Some(ids)=event["message_ids"].as_array() {for id in ids.iter().take(100).filter_map(|v|v.as_str()).filter(|v|!v.is_empty()&&v.len()<=256) {
                    if let Some((_,old))=t.receipts.iter_mut().find(|(key,_)|key==id){*old=(*old).max(rank);}else{t.receipts.push((id.into(),rank));}
                }}
                if t.receipts.len()>600 {t.receipts.drain(..t.receipts.len()-600);}
                t.apply_receipts();
            }
            return Ok(());
        }

        if event_kind == "contact" {
            let cid = {
                let id = get("id");
                if id.is_empty() { get("user_id") } else { id }
            };
            if cid.is_empty() {
                return Err("Dữ liệu liên hệ không hợp lệ.");
            }
            let name = get("name");
            let avatar_url = get("avatar_url");
            let entry = self.contacts.entry((platform.clone(), account_id.clone(), cid.clone())).or_default();
            if !name.is_empty() && name != cid {
                entry.name = name;
            }
            if !avatar_url.is_empty() {
                entry.avatar_url = avatar_url;
            }
            let resolved_name = entry.name.clone();
            let resolved_avatar = entry.avatar_url.clone();
            for t in self.threads.iter_mut().filter(|t| t.platform == platform && t.account_id == account_id) {
                if let Some((name,_))=t.typing.get_mut(&cid) {if !resolved_name.is_empty(){*name=resolved_name.clone();}}
                if t.id == cid {
                    if !resolved_name.is_empty() && (t.title.is_empty() || t.title == t.id || is_numeric_id(&t.title)) {
                        t.title = resolved_name.clone();
                    }
                    if !resolved_avatar.is_empty() && ((t.platform == "messenger" && matches!(t.kind, 0 | 1 | 15)) || (t.platform == "zalo" && t.kind == 0)) {
                        t.avatar_url = resolved_avatar.clone();
                    }
                }
                for m in t.messages.iter_mut().chain(t.history.messages.iter_mut()).chain(t.history.pending.iter_mut()) {
                    if m.sender_id == cid || m.sender == cid {
                        if !resolved_name.is_empty() && (m.sender.is_empty() || m.sender == cid || is_numeric_id(&m.sender)) {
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
            let thread_id = get("thread_id");
            let message_id = get("message_id");
            let sender_id = get("sender_id");
            let emoji = get("emoji");
            if thread_id.is_empty() || message_id.is_empty() {
                return Err("Dữ liệu biểu cảm không hợp lệ.");
            }
            if let Some(thread) = self.threads.iter_mut().find(|t| t.platform == platform && t.account_id == account_id && t.id == thread_id) {
                for msg in thread.messages.iter_mut().chain(thread.history.messages.iter_mut()).chain(thread.history.pending.iter_mut()).filter(|m| m.id == message_id) {
                    if !sender_id.is_empty() {
                        msg.reactions.retain(|r| r.sender_id != sender_id);
                    }
                    if !emoji.is_empty() {
                        msg.reactions.push(Reaction { sender_id: sender_id.clone(), emoji: emoji.clone() });
                    }
                }
            }
            return Ok(());
        }

        let id = get("thread_id");
        let message_id = get("id");
        if id.is_empty() || (event_kind == "message" && message_id.is_empty()) {
            return Err("Dữ liệu hội thoại không hợp lệ.");
        }
        if event_kind == "history_page" {
            // Error replies can belong to a newly logged-in account. Correlate the
            // rejected request, but never accept another account's message page.
            if let Some(thread) = self.threads.iter_mut().find(|t| t.platform == platform && t.id == id && t.history.loading && t.history.request_id == get("request_id")) {
                let error = get("error");
                if thread.account_id != account_id && error.is_empty() { return Ok(()); }
                thread.history.loading = false;
                thread.history.error = error;
                if thread.history.error.is_empty() {
                    let h = &mut thread.history;
                    for message in std::mem::take(&mut h.pending) {
                        if let Some(existing) = h.messages.iter_mut().find(|m|m.id==message.id) { *existing=message; }
                        else { h.messages.push(message); }
                    }
                    h.messages.sort_by(message_order);
                    if h.messages.len()>300 {
                        if h.newer { h.messages.drain(..h.messages.len()-300); }
                        else { h.messages.truncate(300); }
                    }
                    if h.newer {
                        h.before=h.messages.first().map(|m|m.timestamp).unwrap_or(0);
                        h.has_more=true;
                        h.cursor.clear();
                        h.newer_end=event["has_more"].as_bool()==Some(false);
                    } else {
                        h.before=event["before"].as_i64().unwrap_or(0);
                        h.newer_end=false;
                        h.has_more=event["has_more"].as_bool().unwrap_or(false);
                        h.cursor=get("cursor");
                    }
                    h.after=h.messages.last().map(|m|m.timestamp).unwrap_or(0).max(event["after"].as_i64().unwrap_or(0));
                    thread.history.loaded = true;
                    thread.apply_receipts();
                } else { thread.history.pending.clear(); }
            }
            return Ok(());
        }
        if event_kind == "history_page_start" {
            // Only the selected archive window occupies RAM.
            for t in &mut self.threads {
                if t.platform != platform || t.account_id != account_id || t.id != id { t.history = HistoryWindow::default(); }
            }
        }
        let kind = event["thread_type"].as_u64().unwrap_or(0) as u32;
        let index = self.threads.iter().position(|t| t.platform == platform && t.account_id == account_id && t.id == id);
        let index = index.unwrap_or_else(|| {
            self.threads.push(Thread {
                platform: platform.clone(),
                account_id: account_id.clone(),
                id: id.clone(),
                kind,
                title: id.clone(),
                avatar_url: String::new(),
                snippet: String::new(),
                timestamp: 0,
                messages: vec![],
                draft: String::new(),
                history: HistoryWindow::default(),
                ..Default::default()
            });
            self.threads.len() - 1
        });
        let thread = &mut self.threads[index];
        if let Some(pending)=self.pending_receipts.iter().position(|t|t.platform==platform&&t.account_id==account_id&&t.id==id) {
            let pending=self.pending_receipts.remove(pending);
            thread.read_before=pending.read_before;thread.delivered_before=pending.delivered_before;thread.receipts=pending.receipts;
            thread.apply_receipts();
        }
        if event_kind == "history_available" {
            thread.history.has_more = true;
            thread.history.newer_end = false;
            return Ok(());
        }
        if event_kind == "history_latest" {
            thread.history = HistoryWindow::default();
            return Ok(());
        }
        if event_kind == "history_page_start" {
            if !thread.history.active { thread.history.messages = thread.messages.clone(); }
            thread.history.active = true;
            thread.history.loading = true;
            thread.history.request_id = get("request_id");
            thread.history.pending.clear();
            thread.history.error.clear();
            thread.history.newer = event["newer"].as_bool().unwrap_or(false);
            return Ok(());
        }
        let paged = event["history_page"].as_bool() == Some(true);
        if paged {
            if !thread.history.loading || thread.history.request_id != get("request_id") { return Ok(()); }
        }
        if let Some(title) = event["title"].as_str().filter(|s| !s.is_empty()) {
            thread.title = title.replace('\0', "");
        }
        if let Some(avatar) = event["avatar_url"].as_str().filter(|s| !s.is_empty()) {
            thread.avatar_url = avatar.replace('\0', "");
        }
        if let Some(snippet) = event["snippet"].as_str().filter(|s| !s.is_empty()) {
            thread.snippet = snippet.replace('\0', "");
        }
        let ev_ts = event["timestamp"].as_i64().unwrap_or(0);
        if !paged && ev_ts > thread.timestamp {
            thread.timestamp = ev_ts;
        }
        if event["thread_type"].is_u64() {
            thread.kind = kind;
        }
        if let Some(peer)=event["peer_id"].as_str().filter(|s|!s.is_empty()) {thread.peer_id=peer.into();}
        let peer=if thread.peer_id.is_empty(){&id}else{&thread.peer_id};
        if thread.is_direct() {if let Some(c)=self.contacts.get(&(platform.clone(),account_id.clone(),peer.clone())) {thread.presence=c.presence.clone();}}
        if let Some(c) = self.contacts.get(&(platform.clone(), account_id.clone(), id.clone())) {
            if !c.name.is_empty() && (thread.title.is_empty() || thread.title == thread.id || is_numeric_id(&thread.title)) {
                thread.title = c.name.clone();
            }
            if !c.avatar_url.is_empty() && thread.avatar_url.is_empty() {
                thread.avatar_url = c.avatar_url.clone();
            }
        }
        if event_kind == "message" {
            let sender_id = get("sender_id");
            if event["historical"].as_bool()!=Some(true) {thread.typing.remove(&sender_id);}
            let mut sender = get("sender");
            let mut sender_avatar = get("sender_avatar");
            let lookup_id = if !sender_id.is_empty() { sender_id.clone() } else { sender.clone() };
            if !lookup_id.is_empty() {
                if let Some(c) = self.contacts.get(&(platform.clone(), account_id.clone(), lookup_id.clone())) {
                    if !c.name.is_empty() && (sender.is_empty() || sender == lookup_id || is_numeric_id(&sender)) {
                        sender = c.name.clone();
                    }
                    if sender_avatar.is_empty() && !c.avatar_url.is_empty() {
                        sender_avatar = c.avatar_url.clone();
                    }
                }
                if !sender.is_empty() && sender != lookup_id && !is_numeric_id(&sender) {
                    let entry = self.contacts.entry((platform.clone(), account_id.clone(), lookup_id)).or_default();
                    entry.name = sender.clone();
                    if !sender_avatar.is_empty() {
                        entry.avatar_url = sender_avatar.clone();
                    }
                }
            }
            let own = event["own"].as_bool().unwrap_or(false);
            if !own && (thread.kind == 0 || thread.kind == 1 || thread.kind == 15) {
                if !sender.is_empty() && !is_numeric_id(&sender) && (thread.title.is_empty() || thread.title == thread.id || is_numeric_id(&thread.title)) {
                    thread.title = sender.clone();
                }
                if !sender_avatar.is_empty() && thread.avatar_url.is_empty() {
                    thread.avatar_url = sender_avatar.clone();
                }
            }
            let attachments = event["attachments"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let url = item["url"].as_str().unwrap_or("").replace('\0', "");
                            let preview_url = item["preview_url"].as_str().unwrap_or("").replace('\0', "");
                            if url.is_empty() && preview_url.is_empty() {
                                return None;
                            }
                            Some(Attachment {
                                kind: item["kind"].as_str().unwrap_or("file").replace('\0', ""),
                                url: if url.is_empty() { preview_url.clone() } else { url },
                                preview_url,
                                name: item["name"].as_str().unwrap_or("").replace('\0', ""),
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();

            let text = get("text");
            if !paged && !text.is_empty() && ev_ts >= thread.timestamp {
                thread.snippet = text.clone();
            } else if !paged && thread.snippet.is_empty() && !text.is_empty() {
                thread.snippet = text.clone();
            }

            let mut message = Message {
                id: message_id,
                sender_id,
                sender,
                sender_avatar,
                text,
                own,
                timestamp: ev_ts,
                status: String::new(),
                attachments,
                reactions: Vec::new(),
            };
            if own {if let Some(existing)=thread.messages.iter().chain(thread.history.messages.iter()).chain(thread.history.pending.iter()).filter(|m|m.own&&m.id==message.id).max_by_key(|m|receipt_rank(&m.status)) {message.status=existing.status.clone();}}
            let messages = if paged { &mut thread.history.pending } else { &mut thread.messages };
            if let Some(existing) = messages.iter_mut().find(|m| m.id == message.id) {
                if message.sender_avatar.is_empty() {
                    message.sender_avatar = existing.sender_avatar.clone();
                }
                if message.reactions.is_empty() && !existing.reactions.is_empty() {
                    message.reactions = existing.reactions.clone();
                }
                if message.attachments.is_empty() && !existing.attachments.is_empty() {
                    message.attachments = existing.attachments.clone();
                }
                *existing = message;
            } else {
                messages.push(message);
            }
            messages.sort_by(message_order);
            let limit = if paged { 100 } else { 300 };
            if messages.len() > limit { messages.remove(0); }
            thread.apply_receipts();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn receipts_before_thread_are_retained_without_creating_inbox_entries() {
        let mut model=super::Model::default();
        for account in ["self","other"] {model.apply(&serde_json::json!({"event":"receipt","platform":"zalo","account_id":account,"thread_id":"42","sender_id":"42","status":"read","message_ids":["m"]})).unwrap();}
        assert!(model.threads.is_empty());
        model.apply(&serde_json::json!({"event":"message","platform":"zalo","account_id":"self","thread_id":"42","id":"m","own":true,"timestamp":100})).unwrap();
        assert_eq!(model.threads.len(),1);
        assert_eq!(model.threads[0].messages[0].status,"Đã xem");
    }

    #[test]
    fn history_receipt_never_regresses_after_exact_receipt_cache_eviction() {
        let mut model=super::Model::default();
        let message=serde_json::json!({"event":"message","platform":"zalo","account_id":"self","thread_id":"42","id":"m","own":true,"timestamp":100});
        model.apply(&message).unwrap();
        model.apply(&serde_json::json!({"event":"receipt","platform":"zalo","account_id":"self","thread_id":"42","sender_id":"42","status":"read","message_ids":["m"]})).unwrap();
        model.threads[0].history.messages=model.threads[0].messages.clone();
        for n in 0..600 {model.apply(&serde_json::json!({"event":"receipt","platform":"zalo","account_id":"self","thread_id":"42","sender_id":"42","status":"delivered","message_ids":[format!("other{n}")]})).unwrap();}
        model.apply(&serde_json::json!({"event":"history_page_start","platform":"zalo","account_id":"self","thread_id":"42","request_id":"page"})).unwrap();
        let mut duplicate=message;duplicate["history_page"]=serde_json::json!(true);duplicate["request_id"]=serde_json::json!("page");model.apply(&duplicate).unwrap();
        model.apply(&serde_json::json!({"event":"history_page","platform":"zalo","account_id":"self","thread_id":"42","request_id":"page","has_more":false})).unwrap();
        assert_eq!(model.threads[0].history.messages[0].status,"Đã xem");
    }

    #[test]
    fn presence_and_typing_are_remote_account_scoped_and_expire_without_inbox_activity() {
        let mut model=super::Model::default();
        for platform in ["messenger","zalo"] {
            model.apply(&serde_json::json!({"event":"thread","platform":platform,"account_id":"self","thread_id":"42","thread_type":0,"timestamp":100})).unwrap();
        }
        let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        model.apply(&serde_json::json!({"event":"presence","platform":"zalo","account_id":"self","id":"42","state":"online","until":now+5000})).unwrap();
        model.apply(&serde_json::json!({"event":"typing","platform":"zalo","account_id":"self","thread_id":"42","sender_id":"42","active":true})).unwrap();
        assert_eq!(model.threads.len(),2);
        assert_eq!(model.threads[0].web_snapshot(true)["presence"]["state"],"unknown");
        assert_eq!(model.threads[1].web_snapshot(true)["presence"]["state"],"online");
        assert_eq!(model.threads[1].web_snapshot(true)["typing"].as_array().unwrap().len(),1);
        assert_eq!(model.threads[1].activity_ts(),100);
        model.fail_pending("zalo");
        assert_eq!(model.threads[1].web_snapshot(true)["presence"]["state"],"unknown");
        assert_eq!(model.threads[1].web_snapshot(true)["typing"],serde_json::json!([]));
        model.apply(&serde_json::json!({"event":"presence","platform":"zalo","account_id":"self","id":"42","state":"online","until":now-1})).unwrap();
        assert_eq!(model.threads[1].web_snapshot(true)["presence"]["state"],"unknown");
    }

    #[test]
    fn receipts_survive_ack_and_duplicate_messages_without_regressing_or_marking_incoming_read() {
        let mut model=super::Model::default();
        model.apply(&serde_json::json!({"event":"thread","platform":"zalo","account_id":"self","thread_id":"42"})).unwrap();
        model.queue(0,"pending","hello").unwrap();
        model.apply(&serde_json::json!({"event":"receipt","platform":"zalo","account_id":"self","thread_id":"42","sender_id":"42","status":"read","message_ids":["remote"]})).unwrap();
        assert_eq!(model.threads[0].messages[0].status,"Đang gửi");
        model.ack("pending",Some("remote"));
        assert_eq!(model.threads[0].messages[0].status,"Đã xem");
        let message=serde_json::json!({"event":"message","platform":"zalo","account_id":"self","thread_id":"42","id":"remote","sender_id":"self","own":true,"timestamp":100,"text":"hello"});
        model.apply(&message).unwrap();
        model.apply(&serde_json::json!({"event":"receipt","platform":"zalo","account_id":"self","thread_id":"42","sender_id":"42","status":"delivered","message_ids":["remote"]})).unwrap();
        assert_eq!(model.threads[0].messages[0].status,"Đã xem");
        model.apply(&serde_json::json!({"event":"message","platform":"zalo","account_id":"self","thread_id":"42","id":"incoming","own":false,"timestamp":200})).unwrap();
        model.apply(&serde_json::json!({"event":"receipt","platform":"zalo","account_id":"self","thread_id":"42","sender_id":"42","status":"read","before":300})).unwrap();
        assert_eq!(model.threads[0].messages[1].status,"");
        assert_eq!(model.threads[0].draft,"");
    }

    #[test]
    fn receipt_watermarks_apply_to_late_history_and_ignore_own_and_other_account_receipts() {
        let mut model=super::Model::default();
        model.apply(&serde_json::json!({"event":"thread","platform":"messenger","account_id":"self","thread_id":"42"})).unwrap();
        for (account,sender,before) in [("other","42",999),("self","self",999),("self","42",200)] {
            model.apply(&serde_json::json!({"event":"receipt","platform":"messenger","account_id":account,"thread_id":"42","sender_id":sender,"status":"delivered","before":before})).unwrap();
        }
        for (id,ts) in [("old",100),("new",300)] {
            model.apply(&serde_json::json!({"event":"message","platform":"messenger","account_id":"self","thread_id":"42","id":id,"own":true,"timestamp":ts})).unwrap();
        }
        assert_eq!(model.threads.len(),1);
        assert_eq!(model.threads[0].messages[0].status,"Đã nhận");
        assert_eq!(model.threads[0].messages[1].status,"");
    }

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
}
