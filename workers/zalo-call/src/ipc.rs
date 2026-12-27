//! Strictly NDJSON stdin/stdout IPC schema for `chathub-zcall.exe`.
//!
//! Canonical format is snake_case on both stdin and stdout. Stdin also accepts
//! camelCase aliases and stringified numeric IDs defensively. Secrets (`srtp_key`,
//! `session`) are NEVER serialized to stdout or logged.

use serde::{Deserialize, Deserializer, Serialize};
use std::io::{self, Write};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayEndpoint {
    pub ip: String,
    pub port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CallRole {
    Caller,
    Callee,
}

fn deserialize_u32_flexible<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum NumOrStr {
        Num(u64),
        Str(String),
    }

    match NumOrStr::deserialize(deserializer)? {
        NumOrStr::Num(n) => {
            u32::try_from(n).map_err(|_| serde::de::Error::custom(format!("u32 overflow: {n}")))
        }
        NumOrStr::Str(s) => s
            .trim()
            .parse::<u32>()
            .map_err(|_| serde::de::Error::custom(format!("invalid u32 string: {s}"))),
    }
}

fn deserialize_opt_bool_flexible<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum BoolOrInt {
        Bool(bool),
        Int(u64),
    }

    Option::<BoolOrInt>::deserialize(deserializer).map(|opt| {
        opt.map(|v| match v {
            BoolOrInt::Bool(b) => b,
            BoolOrInt::Int(n) => n != 0,
        })
    })
}

/// Stdin commands sent by `workers/zalo/call-signaling.mjs`.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum EngineCommand {
    ProbeRelays {
        #[serde(default, alias = "reqId")]
        req_id: Option<String>,
        #[serde(alias = "relays")]
        servers: Vec<RelayEndpoint>,
        #[serde(default, alias = "timeoutMs")]
        timeout_ms: Option<u64>,
    },
    StartSession {
        #[serde(default, alias = "reqId")]
        req_id: Option<String>,
        #[serde(default)]
        video: bool,
        #[serde(default, alias = "videoCodec")]
        video_codec: Option<String>,
        #[serde(default, alias = "videoPayloadType")]
        video_payload_type: Option<u8>,
        #[serde(default, alias = "cameraEnabled")]
        camera_enabled: Option<bool>,
        #[serde(default, alias = "screenShare")]
        screen_share: Option<bool>,
        #[serde(default, alias = "screenSource")]
        screen_source: Option<String>,
        role: CallRole,
        #[serde(alias = "callId")]
        call_id: String,
        #[serde(deserialize_with = "deserialize_u32_flexible", alias = "userId")]
        user_id: u32,
        #[serde(deserialize_with = "deserialize_u32_flexible", alias = "partnerId")]
        partner_id: u32,
        session: String,
        #[serde(alias = "relay")]
        server: RelayEndpoint,
        #[serde(default)]
        codec: Option<String>,
        #[serde(default, alias = "payloadType")]
        payload_type: Option<u8>,
        #[serde(default, alias = "srtpMode")]
        srtp_mode: Option<u8>,
        #[serde(default, deserialize_with = "deserialize_opt_bool_flexible")]
        srtcp: Option<bool>,
        #[serde(default, alias = "localSrtpKey")]
        local_srtp_key: Option<String>,
        #[serde(default, alias = "remoteSrtpKey")]
        remote_srtp_key: Option<String>,
        #[serde(default, alias = "localSsrc")]
        local_ssrc: Option<u32>,
        #[serde(default)]
        extra: Option<String>,
        #[serde(default, alias = "subCmd")]
        sub_cmd: Option<u8>,
        #[serde(default, alias = "p2pCandidates")]
        p2p_candidates: Option<Vec<String>>,
        #[serde(default, alias = "startMedia")]
        start_media: Option<bool>,
        #[serde(default)]
        muted: Option<bool>,
    },
    SetRemote {
        #[serde(default, alias = "reqId")]
        req_id: Option<String>,
        #[serde(default, alias = "callId")]
        call_id: Option<String>,
        #[serde(default)]
        codec: Option<String>,
        #[serde(default)]
        video: Option<bool>,
        #[serde(default, alias = "videoCodec")]
        video_codec: Option<String>,
        #[serde(default, alias = "videoPayloadType")]
        video_payload_type: Option<u8>,

        #[serde(default, alias = "payloadType")]
        payload_type: Option<u8>,
        #[serde(default, alias = "srtpMode")]
        srtp_mode: Option<u8>,
        #[serde(default, deserialize_with = "deserialize_opt_bool_flexible")]
        srtcp: Option<bool>,
        #[serde(default, alias = "remoteSrtpKey")]
        remote_srtp_key: Option<String>,
        #[serde(default, alias = "relay")]
        server: Option<RelayEndpoint>,
        #[serde(default)]
        extra: Option<String>,
        #[serde(default, alias = "p2pCandidates")]
        p2p_candidates: Option<Vec<String>>,
        #[serde(default, alias = "startMedia")]
        start_media: Option<bool>,
    },
    SetMute {
        #[serde(default, alias = "reqId")]
        req_id: Option<String>,
        muted: bool,
    },
    SetCamera {
        #[serde(default, alias = "reqId")]
        req_id: Option<String>,
        enabled: bool,
    },
    SetScreenShare {
        #[serde(default, alias = "reqId")]
        req_id: Option<String>,
        enabled: bool,
        #[serde(default, alias = "screenSource")]
        screen_source: Option<String>,
    },
    RequestKeyframe {
        #[serde(default, alias = "reqId")]
        req_id: Option<String>,
    },
    EndSession {
        #[serde(default, rename = "req_id", alias = "reqId")]
        _req_id: Option<String>,
        #[serde(default, alias = "callId")]
        call_id: Option<String>,
        #[serde(default)]
        reason: Option<String>,
    },
    Shutdown {
        #[serde(default, rename = "req_id", alias = "reqId")]
        _req_id: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RelayProbeResult {
    pub ip: String,
    pub port: u16,
    pub rtt_ms: u32,
    pub ok: bool,
}

/// Stdout events emitted to `workers/zalo/call-signaling.mjs`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum EngineEvent {
    Ready {
        version: u32,
    },
    RelaysProbed {
        #[serde(skip_serializing_if = "Option::is_none")]
        req_id: Option<String>,
        results: Vec<RelayProbeResult>,
    },
    ZrtpReady {
        #[serde(skip_serializing_if = "Option::is_none")]
        req_id: Option<String>,
        call_id: String,
        res_code: u32,
        assigned_token: u32,
        param: String,
        local_ssrc: u32,
    },
    VideoStreamReady {
        call_id: String,
        remote_video_url: String,
        local_video_url: String,
        screen_video_url: String,
        camera_enabled: bool,
        screen_sharing: bool,
    },
    State {
        call_id: String,
        state: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        camera_enabled: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        screen_sharing: Option<bool>,
        muted: bool,
        detail: String,
    },
    Stats {
        call_id: String,
        tx_packets: u64,
        rx_packets: u64,
        rtt_ms: u32,
        muted: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        video_tx_packets: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        video_rx_packets: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        video_rx_frames: Option<u64>,
    },
    Ended {
        call_id: String,
        reason: String,
    },
    Error {
        #[serde(skip_serializing_if = "Option::is_none")]
        req_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        code: &'static str,
        message: String,
    },
}

/// Thread-safe NDJSON stdout emitter.
#[derive(Clone)]
pub struct EventEmitter {
    lock: Arc<Mutex<Box<dyn Write + Send>>>,
}

impl EventEmitter {
    pub fn stdout() -> Self {
        Self {
            lock: Arc::new(Mutex::new(Box::new(io::stdout()))),
        }
    }

    #[cfg(test)]
    pub fn with_writer<W: Write + Send + 'static>(writer: W) -> Self {
        Self {
            lock: Arc::new(Mutex::new(Box::new(writer))),
        }
    }

    pub fn emit(&self, event: &EngineEvent) {
        if let Ok(line) = serde_json::to_string(event) {
            if let Ok(mut w) = self.lock.lock() {
                let _ = writeln!(w, "{line}");
                let _ = w.flush();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_canonical_snake_case_commands() {
        let probe: EngineCommand = serde_json::from_str(
            r#"{"cmd":"probe_relays","req_id":"r1","servers":[{"ip":"1.2.3.4","port":8080}],"timeout_ms":1200}"#,
        )
        .unwrap();
        assert!(matches!(probe, EngineCommand::ProbeRelays { .. }));

        let start: EngineCommand = serde_json::from_str(
            r#"{"cmd":"start_session","req_id":"r2","role":"caller","call_id":"c1","user_id":"1001","partner_id":2002,"session":"s1","server":{"ip":"1.2.3.4","port":8080},"codec":"opus","srtp_mode":1,"local_srtp_key":"AAAA","remote_srtp_key":null,"start_media":false,"muted":false}"#,
        )
        .unwrap();
        match start {
            EngineCommand::StartSession {
                user_id,
                partner_id,
                start_media,
                ..
            } => {
                assert_eq!(user_id, 1001);
                assert_eq!(partner_id, 2002);
                assert_eq!(start_media, Some(false));
            }
            _ => panic!("expected StartSession"),
        }
    }

    #[test]
    fn emits_canonical_snake_case_events() {
        let s = serde_json::to_string(&EngineEvent::ZrtpReady {
            req_id: Some("r2".into()),
            call_id: "c1".into(),
            res_code: 0,
            assigned_token: 42,
            param: "p".into(),
            local_ssrc: 99,
        })
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["event"], "zrtp_ready");
        assert_eq!(v["assigned_token"], 42);
        assert_eq!(v["local_ssrc"], 99);
        assert_eq!(v["res_code"], 0);
        assert!(v.get("local_srtp_key").is_none());
    }
}

#[cfg(test)]
mod video_contract_tests {
    use super::*;
    #[test]
    fn video_aliases_defaults_and_commands() {
        let base = serde_json::json!({"cmd":"start_session","role":"caller","call_id":"c","user_id":1,"partner_id":2,"session":"private","server":{"ip":"127.0.0.1","port":9}});
        match serde_json::from_value::<EngineCommand>(base.clone()).unwrap() {
            EngineCommand::StartSession {
                video,
                video_codec,
                video_payload_type,
                camera_enabled,
                screen_share,
                ..
            } => {
                assert!(!video);
                assert_eq!(video_codec, None);
                assert_eq!(video_payload_type, None);
                assert_eq!(camera_enabled, None);
                assert_eq!(screen_share, None);
            }
            _ => panic!("start"),
        }
        let mut with = base;
        with["video"] = true.into();
        with["videoCodec"] = "h264".into();
        with["videoPayloadType"] = 97.into();
        with["cameraEnabled"] = false.into();
        with["screenShare"] = true.into();
        assert!(matches!(
            serde_json::from_value::<EngineCommand>(with).unwrap(),
            EngineCommand::StartSession {
                video: true,
                video_payload_type: Some(97),
                camera_enabled: Some(false),
                screen_share: Some(true),
                ..
            }
        ));
        assert!(matches!(
            serde_json::from_str::<EngineCommand>(
                r#"{"cmd":"set_remote","video":true,"videoCodec":"h264","videoPayloadType":97}"#
            )
            .unwrap(),
            EngineCommand::SetRemote {
                video: Some(true),
                video_payload_type: Some(97),
                ..
            }
        ));
        assert!(matches!(
            serde_json::from_str::<EngineCommand>(
                r#"{"cmd":"set_camera","reqId":"r","enabled":true}"#
            )
            .unwrap(),
            EngineCommand::SetCamera {
                req_id: Some(_),
                enabled: true
            }
        ));
        assert!(matches!(
            serde_json::from_str::<EngineCommand>(
                r#"{"cmd":"set_screen_share","enabled":false,"screenSource":"monitor:1"}"#
            )
            .unwrap(),
            EngineCommand::SetScreenShare {
                req_id: None,
                enabled: false,
                screen_source: Some(ref s),
            } if s == "monitor:1"
        ));
        assert!(matches!(
            serde_json::from_str::<EngineCommand>(r#"{"cmd":"request_keyframe"}"#).unwrap(),
            EngineCommand::RequestKeyframe { req_id: None }
        ));
    }
    #[test]
    fn video_events_and_optional_state_fields() {
        let event = EngineEvent::State {
            call_id: "c".into(),
            state: "open",
            muted: false,
            detail: "audio".into(),
            camera_enabled: None,
            screen_sharing: None,
        };
        let json = serde_json::to_value(event).unwrap();
        assert!(json.get("camera_enabled").is_none());
        assert!(json.get("screen_sharing").is_none());
        let event = EngineEvent::VideoStreamReady {
            call_id: "c".into(),
            remote_video_url: "http://127.0.0.1:1/remote?token=t".into(),
            local_video_url: "http://127.0.0.1:1/local?token=t".into(),
            screen_video_url: "http://127.0.0.1:1/screen?token=t".into(),
            camera_enabled: false,
            screen_sharing: true,
        };
        let json = serde_json::to_value(event).unwrap();
        assert_eq!(json["event"], "video_stream_ready");
        assert_eq!(json["camera_enabled"], false);
        assert_eq!(json["screen_sharing"], true);
    }
}
