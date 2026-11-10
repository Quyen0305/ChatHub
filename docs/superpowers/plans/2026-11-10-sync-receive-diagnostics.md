# Investigate real phone transfer boundary

User reports phone transfer reaches completed but ChatHub0 for conversation shown populated in official Zalo. Installed hash matches847ac65. Account attempt marker exists; no decoded cache or temp backup. Current status is overwritten by group-history error. A single targeted server scroll request on provided conversation returned empty successful page; this is not evidence that phone has no history.

- [x] Add bounded safe diagnostics for request accepted/rejected, matching phone controls, backup received/import/cache phases. Whitelist metadata only; never keys, URLs, IDs or bodies in file content.
- [x] Add explicit maintenance retry once per worker after inactive failed attempt, preserving durable ordinary-start guard and cached-history guard. No load button and no automatic retry.
- [x] RED/GREEN: explicit retry across restart, confirmation correlation trace, bounded privacy filter. Zalo34 and Rust25 passed.
- [x] Build, read-only review, verified backup/install after user closes app. Installed diagnostic release F7CF66671E46E233E2517AA6861142C78287101ECC357AB0ADF955D52C7BBB98.
- [x] Observe one deliberately initiated repair transfer; identify actual failure boundary and fix it. Do not claim phone restore fixed based on fixture tests.

Matched phone approval and backup control observed on2026-11-10. Actual failure is BACKUP_DOWNLOAD, approximately74 ms after receipt; exact subreason unavailable in installed version. Prior transfer metadata/key were discarded on failure, so they cannot be resumed.

- [x] RED/GREEN: safe downloader subreasons; preserve approved pending transfer before import and resume without a new request; reject wrong-account/expired pending transfers; failed secure save stops import.
- [x] Reuse existing Rust DPAPI session save and correlated `session_saved` acknowledgment. No plaintext transfer/key files.
- [x] Read-only review found cleanup save could disable verified cached history; reproduced RED and fixed shared nonfatal cleanup, GREEN.
- [x] Install updated worker after safe app restart, then obtain explicit approval for one further diagnostic transfer. Retain that transfer for downloader fixes instead of repeated phone requests.

## Verified repair

- [x] Reuse the explicitly approved transfer retained in DPAPI. Exact backup host requires the auth-domain `zpw_sek` cookie; forward only that cookie to that host and rebuild cookies at each redirect.
- [x] Give native format1 decoder a trailing output-directory separator; otherwise it writes databases beside the directory.
- [x] Authenticate the fixed ID mapping endpoint and reuse default content-type. Reject redirects to prevent auth-cookie forwarding.
- [x] Open static decoded SQLite databases with an immutable URI. Ordinary read-only opens generated empty WAL/SHM files, which correctly failed strict cache validation. Move only verified empty generated sidecars into a recoverable protected backup; retain every database.
- [x] Real backup passes download/checksum, decode, SQLite/schema/count and account-mapping validation. Cache restores172 conversations and89,995 stored rows; this count includes unsupported/service records, not a claim of complete media support.
- [x] Installed worker hashes match source. On final startup, trace records `preparing`, `restoring`, `cache_opened`, `imported`; no `request_sent`. Pending-transfer data is cleared from DPAPI session.
- [x] Live local app API verifies previously empty personal chat opens100 recent messages and an older page extends its window to200. A group opens120 recent messages and an older page extends its window to220. Both include older timestamps, chronological ordering, no history error and more history available. All drafts and previous backend selection are preserved.
- [x] Final source verification: Zalo44/44, UI16/16, Rust25 passed with one internal lifecycle fixture entry ignored, Messenger `go test ./...` passed using installed dependency cache and Go1.27.3. `git diff --check` clean.

Runtime diagnostic is protected account data and excluded from repository. Do not reset/remove marker silently. User is required only for phone approval and to close the running app when deployment is ready.
