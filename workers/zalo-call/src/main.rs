//! `chathub-zcall.exe` — Standalone clean-room Zalo 1:1 Voice Call media engine.
//!
//! Communicates over strictly NDJSON stdin/stdout with `workers/zalo/call-signaling.mjs`.
//! Zero dependency on installed Zalo PC or `ZaloCall.exe`.

mod audio;
mod codec;
mod h264;
mod ipc;
mod rtp;
mod session;
mod srtp;
mod video_capture;
mod video_http;
mod zrtc;

use crate::ipc::{EngineCommand, EngineEvent, EventEmitter};
use crate::session::{CallSessionHandle, RemoteUpdate, SessionConfig};
use std::io::{self, BufRead};

fn main() {
    use windows::Win32::UI::HiDpi::*;
    unsafe { let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); }
    let emitter = EventEmitter::stdout();
    emitter.emit(&EngineEvent::Ready { version: 1 });

    let stdin = io::stdin();
    let mut active_session: Option<CallSessionHandle> = None;

    for line_res in stdin.lock().lines() {
        let Ok(line) = line_res else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let cmd: EngineCommand = match serde_json::from_str(trimmed) {
            Ok(c) => c,
            Err(_) => {
                emitter.emit(&EngineEvent::Error {
                    req_id: None,
                    call_id: active_session.as_ref().map(|s| s.call_id.clone()),
                    code: "invalid_command",
                    message: "failed to parse command".into(),
                });
                continue;
            }
        };

        match cmd {
            EngineCommand::ProbeRelays {
                req_id,
                servers,
                timeout_ms,
            } => {
                let results = session::probe_relays(&servers, timeout_ms.unwrap_or(1500));
                emitter.emit(&EngineEvent::RelaysProbed { req_id, results });
            }
            EngineCommand::StartSession {
                req_id,
                role,
                call_id,
                user_id,
                partner_id,
                session: session_str,
                server,
                codec,
                payload_type,
                srtp_mode,
                srtcp,
                local_srtp_key,
                remote_srtp_key,
                local_ssrc,
                extra,
                sub_cmd,
                p2p_candidates,
                start_media,
                muted,
                video,
                video_codec,
                video_payload_type,
                camera_enabled,
                screen_share,
                screen_source,
            } => {
                if let Some(prev) = active_session.take() {
                    prev.end("replaced".into());
                }
                let cfg = SessionConfig {
                    req_id: req_id.clone(),
                    role,
                    call_id: call_id.clone(),
                    user_id,
                    partner_id,
                    session: session_str,
                    server,
                    codec: codec.unwrap_or_else(|| "opus".into()),
                    payload_type,
                    srtp_mode: srtp_mode.unwrap_or(0),
                    srtcp,
                    local_srtp_key,
                    remote_srtp_key,
                    local_ssrc,
                    extra,
                    sub_cmd,
                    p2p_candidates: p2p_candidates.unwrap_or_default(),
                    start_media,
                    video,
                    video_codec,
                    video_payload_type,
                    camera_enabled,
                    screen_share,
                    screen_source,
                    muted: muted.unwrap_or(false),
                    #[cfg(test)]
                    headless_audio: false,
                };
                match CallSessionHandle::spawn(cfg, emitter.clone()) {
                    Ok(handle) => active_session = Some(handle),
                    Err(msg) => {
                        emitter.emit(&EngineEvent::Error {
                            req_id,
                            call_id: Some(call_id.clone()),
                            code: "session_start_failed",
                            message: msg.clone(),
                        });
                        emitter.emit(&EngineEvent::State {
                            call_id,
                            state: "failed",
                            camera_enabled: None,
                            screen_sharing: None,
                            muted: muted.unwrap_or(false),
                            detail: msg,
                        });
                    }
                }
            }
            EngineCommand::SetRemote {
                req_id,
                call_id,
                codec,
                payload_type,
                srtp_mode,
                srtcp,
                remote_srtp_key,
                server,
                extra,
                p2p_candidates,
                start_media,
                video,
                video_codec,
                video_payload_type,
            } => {
                if let Some(ref handle) = active_session {
                    if call_id
                        .as_deref()
                        .is_none_or(|cid| cid.is_empty() || cid == handle.call_id)
                    {
                        handle.set_remote(RemoteUpdate {
                            req_id,
                            codec,
                            payload_type,
                            srtp_mode,
                            srtcp,
                            remote_srtp_key,
                            server,
                            extra,
                            p2p_candidates,
                            start_media,
                            video,
                            video_codec,
                            video_payload_type,
                        });
                    } else {
                        emitter.emit(&EngineEvent::Error {
                            req_id,
                            call_id,
                            code: "call_id_mismatch",
                            message: "set_remote call_id does not match active session".into(),
                        });
                    }
                } else {
                    emitter.emit(&EngineEvent::Error {
                        req_id,
                        call_id,
                        code: "no_active_session",
                        message: "set_remote called with no active session".into(),
                    });
                }
            }
            EngineCommand::SetMute { req_id, muted } => {
                if let Some(ref handle) = active_session {
                    handle.set_mute(muted);
                } else {
                    emitter.emit(&EngineEvent::Error {
                        req_id,
                        call_id: None,
                        code: "no_active_session",
                        message: "set_mute called with no active session".into(),
                    });
                }
            }
            EngineCommand::SetCamera { req_id, enabled } => {
                if let Some(handle) = &active_session {
                    handle.set_camera(enabled);
                } else {
                    emitter.emit(&EngineEvent::Error {
                        req_id,
                        call_id: None,
                        code: "no_active_session",
                        message: "set_camera called with no active session".into(),
                    });
                }
            }
            EngineCommand::SetScreenShare {
                req_id,
                enabled,
                screen_source,
            } => {
                if let Some(handle) = &active_session {
                    handle.set_screen_share(enabled, screen_source);
                } else {
                    emitter.emit(&EngineEvent::Error {
                        req_id,
                        call_id: None,
                        code: "no_active_session",
                        message: "set_screen_share called with no active session".into(),
                    });
                }
            }
            EngineCommand::RequestKeyframe { req_id } => {
                if let Some(handle) = &active_session {
                    handle.request_keyframe();
                } else {
                    emitter.emit(&EngineEvent::Error {
                        req_id,
                        call_id: None,
                        code: "no_active_session",
                        message: "request_keyframe called with no active session".into(),
                    });
                }
            }
            EngineCommand::EndSession {
                _req_id: _,
                call_id,
                reason,
            } => {
                if let Some(handle) = active_session.take() {
                    handle.end(reason.unwrap_or_else(|| "hangup".into()));
                } else if let Some(cid) = call_id {
                    emitter.emit(&EngineEvent::Ended {
                        call_id: cid,
                        reason: reason.unwrap_or_else(|| "hangup".into()),
                    });
                }
            }
            EngineCommand::Shutdown { _req_id: _ } => {
                if let Some(handle) = active_session.take() {
                    handle.end("shutdown".into());
                }
                break;
            }
        }
    }

    if let Some(handle) = active_session.take() {
        handle.end("stdin_closed".into());
    }
}
