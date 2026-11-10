# Persistent sync and bounded UI implementation plan

**Goal:** Receive the Zalo phone backup, preserve it across restarts, and reduce embedded UI memory.

**Architecture:** Handle the installed client's `syncmsgmb` backup controls alongside `transfer_msg`. Store validated SQLite and exact identity mappings under the protected account directory; publish by rename. Persist one request marker per account. Send full message buffers only for the selected conversation, with one state poll in flight.

**Tech Stack:** Existing Rust, Node stdlib SQLite, WebView2; no new dependencies.

**Spec:** User requests one initial phone sync across application restarts, automatic scroll history, and fixes embedded Out of Memory.

## Constraints and review focus

- Never log keys, URLs, cookies, or message bodies; never commit runtime data.
- Wrong account, damaged cache, or failed decoding must not appear successful.
- Preserve draft, send routing, sidebar ordering and group paging.
- Failed/interrupted phone requests must not loop on restart; report incomplete state.
- Real account transfer remains unverified until observed; tests use synthetic backups.

## Tasks

- [x] RED: real `syncmsgmb` controls import; restore cache without phone/network mapping; restart after failed request does not request again; bounded UI snapshot and overlapping poll regression.
- [x] GREEN: extend control filter, persist verified cache and request marker, seed one preview per thread and selected recent page on open.
- [x] GREEN: snapshot selected messages plus sidebar preview, serialize polls, preserve selection/drafts.
- [x] Verify complete Rust/Zalo/UI suites; inspect branch with fresh reviewer; fix important findings.
- [x] Build release and install verified files with backup; process guard confirmed app closed. GitHub branch/PR publication follows final commit.

## Evidence

Installed Zalo package routes `syncmsgmb` to SyncMessageController.handleCtrlEvents and `transfer_msg` to handleTransferAfterLoginCtrlEvents. Current ChatHub only accepts `transfer_msg`. Current archive close deletes the temporary directory. Current UI polls every 350 ms without single-flight and serializes every thread buffer. System commit was near limit; these code fixes cannot establish that ChatHub alone caused the crash.

## Verification ledger

Final suites: Rust25 passed/one fixture entry ignored, Zalo31 passed, UI16 passed, Messenger Go suite passed. Fresh read-only review identified closed archive poisoning server fallback, native selection missing lazy load, and post-close emits; all fixed. Added RED/GREEN regressions for closed cache and awaited close; media-heavy sidebar snapshot regression now excludes inline media bodies. No real-account transfer or actual-backup decryption tested. No pagefile or unrelated process changes.

Ruling: work in existing dedicated source export on fix/persistent-sync-memory branch; user authorizes fixing installed app and updating existing GitHub repo. No extra checkout needed. Failed/interrupted initial requests remain incomplete with no automatic retry, matching explicit one-request requirement.

Deployment: D:/ChatHub/ChatHub.exe SHA256 527FFCCA57FE97961801576F0DBD8692DD1FF6C5CF4408CC61D8F5DE8AA7CA0C; backup D:/ChatHub/backups/20261110-111711-sync-cache-memory. Installer verified each copied file; installed worker EOF startup exits0. Existing Messenger binary unchanged.

Installed GUI smoke: isolated LOCALAPPDATA + --no-resume, main window created. Initial CloseMainWindow check could not see hidden window; enumerated only owned PID windows, confirmed ChatHub title and closed normally through WM_CLOSE. Confirmed owned process exited; no real account resumed.
