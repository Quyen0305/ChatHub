# Zalo phone history — 2026-11-10

## Implemented

- One automatic transfer attempt per authenticated worker, after first cipher key. Saved-session login counts as a new worker login. Reconnect, repeated cipher keys, repeated/foreign/late control events never trigger another attempt.
- Source-evidenced legacy `pull_mobile_msg` request with fresh RSA-2048 public key and current device IMEI; preserves phone confirmation. Request acceptance alone is not import success.
- Observes controls alongside zca-js without replacing its live message/history listener. Existing session AES/cookies/API helpers and server ID mapping are reused; no credentials logged.
- Downloads into a private per-worker temporary directory; HTTPS Zalo-owned hosts, at most five redirects, cookies scoped independently to each target, 512 MiB/10-minute limits, optional recognized checksum verification. No phone-provided filename is used as a filesystem path.
- Installed compatible Zalo runtime/addon only, no copied Zalo binaries or app bundle execution. Checks x86 executable and enabled RunAsNode fuse, probes native exports, then launches hidden child to unwrap RSA key/decode. Keys travel over stdin, never command line or logs. Native stdout is framed and bounded; children have timeout and close handling.
- SQLite formats 0 and 1: validate file signature, quick_check, required columns, raw counts, positive usable count, exact sender/thread/account ID mapping. Current IDs never pass through Number. Reject unsafe original numeric IDs rather than rounding them. Already-expired TTL messages are excluded using the installed app's millisecond expiry rule.
- Personal/group recent pages seed automatically. Local archive pages and server pages merge by time/ID with at most 100 emitted per scroll. Reset cursor when truncation would skip server rows. Same-timestamp numeric IDs sort consistently through worker, Rust model and browser UI. A late phone import reopens exhausted paging without replacing current visible window or draft.
- Archive lives only for this authenticated worker. Close aborts downloads, stops owned native children and removes this worker's directory. Forced termination can leave protected temporary files; no secure deletion claim.

## Verified and unverified boundaries

Static research used installed Zalo PC 26.10.20.3253 JavaScript package/native addon. Reports are in task research directory `research/zalo-pc/`. Source default sync_2_pc flag is false, but server can override; presence of v1 code does not prove this account accepts it.

Real installed isolated decoder loads successfully. A synthetic RSA-wrapped junk format0 archive is rejected by SQLite validation even though native decoder returns result0. This proves the failure path and runtime integration, not positive backup decryption.

Tests use synthetic SQLite, controls and HTTP responses. No real-account login, phone request, history download, PIN or send was used. Current-account v1 acceptance, temp-key timing, phone approval and positive decoding of real backup remain unverified. sync-v2 requires its shipped WASM crypto/codec/protobuf work and is not implemented. Other Zalo releases are unverified.

Imported raw records are not equivalent to fully rendered messages: unsupported message types, missing stable server IDs, excluded service records and unavailable attachments may not appear. Success status says history was opened; it does not promise all original messages/media. An archive with no readable messages never produces success.

## Checks

- `node --test --test-isolation=none workers/zalo/normalize.test.mjs workers/zalo/history.test.mjs workers/zalo/phone-sync.test.mjs`: 24 passed, including installed isolated native helper smoke.
- `cargo test --offline --locked`: 24 passed, one internal lifecycle fixture entry ignored directly.
- `node --test --test-isolation=none tests/ui.test.cjs`: 14 passed in isolated headless Edge.
- Full Messenger Go suite passed; no Messenger worker code changes in this task.

Read-only review identified timestamp-tie pagination stall and raw-count-only false success. Both reproduced RED, fixed, and covered by passing regression suites. An existing UI test raced its render scroll-suppression animation frame; it now waits for render readiness before simulating user scroll.
