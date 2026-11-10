# Chat Hub native Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build Windows chat app on D: with one shared inbox for personal Zalo and Messenger, without a browser engine.

**Architecture:** Native Rust/Win32 UI communicates with direct-protocol Node and Go connectors using private stdin/stdout pipes. Reuse zca-js for Zalo and messagix/whatsmeow from mautrix-meta for Messenger, without a Matrix server. Authentication and real traffic require user participation.

**Tech Stack:** Rust, existing windows-sys/serde_json crates, Node.js + zca-js, Go + messagix + whatsmeow + SQLite.

**Spec:** `design.md`

## Global Constraints

- Final folder: `D:\ChatHub`; stage edits in task work directory and copy to D for compilation.
- One common native UI, no Chromium/WebView2, no hosted backend.
- Do not send messages automatically or inspect existing browser credentials.
- Protect sessions using Windows DPAPI; SQLite device keys stay under user-only data directory, explicitly document that SQLite is not encrypted.
- No automatic send retries; no success indicator before connector acknowledgement.
- Include source and upstream license notices; local prototype is AGPL-3.0-or-later for linked Messenger code.

## Review Focus

- Same thread ID on two platforms must not merge.
- Duplicate message events and acknowledgements must not duplicate a message.
- Offline/failed sends preserve unsent draft; ambiguous delivery never silently retries.
- Malformed worker messages and worker exits produce visible errors without logging credentials.
- App shutdown terminates worker descendants, not unrelated Node/Go processes.

### Task 1: Direct connectors and routing

Files: `src/model.rs`, `workers/zalo/{package.json,worker.mjs,normalize.mjs,normalize.test.mjs}`, `workers/messenger/{go.mod,main.go}`, `docs/progress.md`.

- [x] Write and run failing Rust tests for cross-platform isolation, duplicate message IDs, UTF-8 text and invalid send requests.
- [x] Implement model and Node normalization; run `cargo test` and `node --test`.
- [x] Implement direct QR login/session restore/listen/send for Zalo; native login/E2EE device persistence/listen/send for Messenger. Secrets travel only on anonymous pipes. Real authentication and traffic remain unverified.
- [x] Build Go connector with existing GCC; resolve upstream APIs from source rather than assuming signatures. Smoke-test invalid command and disconnected send without logging in.

Interfaces: connectors consume NDJSON `{cmd, ...}` and emit `{event, platform, ...}`; message events include stable ID, thread_id, thread_type, sender, text, own, timestamp. `send` carries request_id; `sent` echoes it only after remote response, `send_error` preserves draft.

### Task 2: Native UI and credential storage

Files: `src/{main.rs,ui.rs,secure.rs}`, `build.ps1`, `README.md`, `THIRD_PARTY_NOTICES.md`.

- [x] Implement native controls, shared inbox and composer, dynamic login fields and in-app QR bitmap, accessible labels/tab navigation.
- [x] Start connectors lazily using hidden subprocesses and kill-on-close Windows Job Object. Parse bounded messages, never show raw secret-bearing event data.
- [x] Persist login blobs via DPAPI and atomic replacement; test protect/unprotect round-trip and rejection of corrupt data. Device DB uses user-only ACL; document plaintext-at-rest limit.
- [ ] Complete GUI lifecycle verification: Release built and initial UI inspected; updated Preview startup/shutdown not observed after user stopped Computer Use. Build report supplied in handoff.

### Task 3: Verification and handoff

- [x] Run project tests and offline worker smoke tests; inspect native app via computer-use tooling if available. Initial UI inspected; user stopped subsequent UI checks with Escape.
- [ ] Let user sign in locally; do not ask for passwords/cookies in chat. Only claim end-to-end chat when user chooses recipients and verifies actual traffic.
- [x] One independent code review; fix substantive findings. Update README with verified/unverified functionality and exact run path.
- [x] Copy handoff note to task outputs; leave all project source/build files in `D:\ChatHub`.

