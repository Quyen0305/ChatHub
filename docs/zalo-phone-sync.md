# Zalo phone history — 2026-11-10

## Current behavior

- One automatic phone-transfer request per account, remembered across ChatHub restarts in a protected account request marker. Reconnect and ordinary reopen do not request again. Failed, rejected, timed-out or interrupted attempts remain incomplete; they never become success or automatically retry.
- After a matched backup control, preserve its bounded metadata and generated RSA private key inside the existing DPAPI-protected Zalo session. Wait for the Rust host's correlated save acknowledgment before downloading. An unfinished transfer can resume its download/import once at startup without a fresh phone request, for up to24 hours; invalid/expired records stop without requesting again. Clear pending metadata after verified cache creation. Cleanup-save failures never hide verified history.
- Maintenance-only `retry_phone_sync` allows one explicit repair attempt per worker, preferring an existing pending transfer. It cannot overlap an unresolved original request. Ordinary startup never resets the account attempt marker; there is no load/retry button.
- Installed Zalo legacy routing distinguishes `transfer_msg` (after-login trigger) and `syncmsgmb` (phone confirmation/backup). Both are observed alongside zca-js without replacing live/history listeners. Foreign public keys, late controls and other accounts are rejected.
- Fresh RSA-2048 request preserves phone approval. HTTPS Zalo-owned download hosts only; scoped cookies, five redirects, 512 MiB/10-minute bounds, checksum validation when present. The observed backup host `trans-bin.zaloapp.com` additionally requires auth-domain `zpw_sek`; only that cookie is copied, only to that exact host, and redirect cookies are rebuilt for each target. Keys travel over stdin to installed compatible hidden native helper, never command line/logs. No shipped Zalo binaries copied.
- ID mapping at the fixed `https://zwid.api.zalo.me/api/znoise` endpoint also requires auth-domain `zpw_sek`; redirects are forbidden. Reuse zca-js default lowercase content-type instead of adding uppercase Content-Type, which would create a duplicate MIME header. Native format1 decoder requires its output directory to end with a path separator because it concatenates filenames.
- Decoded SQLite formats 0/1 require valid signature, quick_check, columns, counts, positive readable rows, exact identity mappings and matching account. Follow installed client's origin_db count precedence. Read-only pages exclude expired TTL/service/unstable-ID records and preserve timestamp ties.
- After validation, save SQLite plus exact mappings in `%LOCALAPPDATA%/ChatHub/zalo-history-<account>`, publishing staged directory with rename. Read static backup databases through SQLite immutable URI mode, preventing WAL/SHM sidecars that ordinary readOnly opens otherwise create. Restore requires matching account/version and validated SQLite; no network ID mapping or phone request. Windows user/SYSTEM ACL inherited from protected data root. SQLite and mapping cache are local plaintext under that ACL; session credentials remain DPAPI-protected. Cache is never committed to repository.
- Close stops owned children/downloads and deletes unpublished staging only. Published cache survives close and is preserved on read failure. Forced termination may leave staging. No secure-deletion or power-loss durability claim.
- One preview per imported conversation; up to100 recent rows when selected, including native fallback. Scroll merges local/server pages, bounded to100 per request. Late import reopens exhausted paging without replacing active history/draft. Unreadable cache is detached so server history can keep working.
- Safe stage codes distinguish BACKUP_METADATA, BACKUP_DOWNLOAD, BACKUP_DECODE, ARCHIVE_VALIDATE, CACHE_SAVE and CACHE_READ. No message bodies, cookies, keys or download URLs appear in status.
- A bounded diagnostic records only known stages/actions, booleans, numeric status/counts and whitelisted downloader reasons (URL/host, checksum format, cookies, network, redirects, HTTP status, body, size, disk, empty archive, checksum mismatch). Raw errors and signed URLs are excluded.

## Embedded UI memory

Previously every state update copied all message buffers and history into WebView2; slow 350 ms polls overlapped. Snapshot now includes full buffers only for selected chat; others carry a text preview capped at512 characters without inline message media. One state request at a time,10-second timeout. All messages/drafts remain in backend model and selected buffers reload on selection. Existing per-thread300 / history300 limits remain. This reduces frontend allocation but is not a global backend memory cap.

Windows commit usage was near its limit when original OOM was investigated. This does not prove ChatHub alone caused crash; no pagefile settings or unrelated processes changed.

## Verified and unverified boundaries

Static evidence: installed Zalo PC26.10.20.3253 JavaScript/native addon, including distinct legacy control routes. Installed isolated native helper loads. Synthetic junk format0 is rejected by SQLite validation even when native decoder reports success. Synthetic verified caches reopen across importer instances without mapping network access.

Tests cover control routing, no repeat after restart, pending-transfer resume, persistence failure, cached previews/selected pages, account mismatch, invalid archive, page read failure, close during awaited read, paging/timestamp ties, bounded browser snapshots, single-flight polls, drafts/selection and existing media preservation. Synthetic tests do not prove actual-backup restoration.

Real-account diagnostics on2026-11-10: first approved repair exposed BACKUP_DOWNLOAD and discarded transfer metadata in the older version. A second explicitly approved transfer was retained in DPAPI and reused throughout subsequent checks without another phone request. Verified failure chain: HTTP400 from missing auth-domain cookie; decoded DBs written beside output directory without trailing separator; mapping API600 from missing auth cookie then111 from duplicate Content-Type; cached reopen rejecting SQLite-generated empty WAL/SHM files. Each production correction has a RED/GREEN regression.

Actual approved backup now downloads with checksum validation, decrypts, passes SQLite/schema/count checks, maps personal/group IDs and matches account. Verified cache restores172 conversations and89,995 stored rows without network mapping. During repair, only generated empty WAL and SHM files were moved to a recoverable folder under the protected data root; all172 database files were retained. Final UI/restart observations belong in the task ledger. No messages were sent. Sync-v2 remains unsupported. Unsupported message types, expired disappearing messages and unavailable attachments may not render; stored row count is not a claim that every message/media type is supported.

## Verification

Final command results recorded in task response and implementation ledger. Messenger helper unchanged; its suite is checked for compatibility.
