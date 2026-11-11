# Correct chat activity and receipt display

Scope: existing Windows app and both connectors. Reuse installed libraries and UI; no new runtime/dependency or architecture migration. User requested accurate remote online, delivered, read and typing indicators.

Root cause: Web UI presents channel connectivity as peer presence. Both connectors ignore upstream typing/receipt events; model/UI only understand send acknowledgment.

Behavior: only explicit server presence can show online; expired/hidden/unavailable presence is unknown. Typing is per sender/thread with short expiry and clears on disconnect. Delivered/read affect own messages only, never regress, and survive event/message/ack ordering and history merges. Group confirmation means at least one other member, not everyone. Activity events never reorder inbox or alter drafts. Display received remote signals; no automatic outgoing read receipts or typing messages added.

User follow-up: keep successfully synchronized Zalo messages on disk across restart, without another phone request. Preserve existing verified phone archive. Add per-account SQLite WAL/FULL cache for live, confirmed sent and fetched server messages; replay previews and page on demand. Preserve disappearing-message TTL. Cache write failures must report clearly and must never delete existing history.

- [x] Regression tests for model, connector normalization and UI; reproduce false online and ignored events before fixes.
- [x] Normalize existing Messenger plain/encrypted and Zalo receipt/typing events; obtain bounded, explicit presence where supported. Messenger numeric LS presence intentionally remains unknown without a verified enum.
- [x] Apply account/thread/sender isolation, expiry and receipt precedence in shared Rust model; update web and native displays.
- [x] Run relevant full suites, review, release builds and hash-verified installation after app is closed. Preserve sessions/cache and one-time phone sync.
- [x] Upload source/tests/docs to existing GitHub branch/PR; state limits of actual-account verification. Runtime source commit `7e9e041`, existing draft PR1 updated.

Verification: Rust28 library +2 host tests passed (one internal fixture ignored), Zalo55, Edge UI19, and Go suite passed. Release builds succeeded. Independent review found TTL loss, receipt ordering/history regression and optional-cache fallback; fixed and regression-tested, then re-reviewed with no remaining Important/Critical findings. Actual existing cache reopened twice:172 threads /89,995 stored rows, personal/group previews readable, no phone or mapping network request. Installed with hash verification on2026-11-11; backup `D:\ChatHub\backups\20261111-152644-activity-cache`. Real counterpart signal delivery remains unverified.

Post-install startup: both channels connected. Existing phone history recorded `cache_opened` and `imported`, zero `request_sent`. New message store read twice while app ran:311 messages across162 conversations,263 metadata rows, SQLite quick_check `ok` both times. Presence/typing/read counts were zero at the observation time; this is not evidence of complete real-account signal delivery.
