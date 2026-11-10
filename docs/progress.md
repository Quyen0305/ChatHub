# Execution ledger — docs/plan.md

User approved execution on D:. Native execution chosen as smallest workflow; no repeat design approval requested.

Pre-flight: both connectors share NDJSON with Rust UI; platform+account_id+thread_id is routing key, request_id identifies outgoing acknowledgement. No local TCP server is needed.

Ruling: use native Windows controls rather than a GPU GUI framework — smallest installed-dependency set and native accessibility; appearance is intentionally basic.

Ruling: reuse TypeScript/Go protocol libraries, not rewrite protocols in Rust — makes feasibility testable sooner; total memory includes connector processes and will be measured.

Ruling: Messenger key database uses Windows per-user ACL, sessions use DPAPI — avoids writing custom crypto/database VFS; SQLite device keys are not encrypted at rest and must be disclosed.

Task 1: implemented direct connectors and routing; account/ID isolation, send validation and payload tests pass. No actual account authentication or delivery has been verified.

Task 2: implemented Rust Win32 UI, DPAPI sessions, user-only data directory, private pipe workers and kill-on-close Job Object. Initial native UI observed with accessible controls. Idle UI working set was about 20 MB before starting connectors; connected memory is unmeasured.

Final review: five Important findings reproduced and fixed: account mixing, pending send after connector restart, unsaved draft on worker exit, blocking UI pipe writes, and unbounded Zalo send. Regression tests cover account separation, failure/draft state and Zalo timeout. Writes now use bounded per-worker queue/thread. Bulk inbox rendering batched per timer.

Final: Ruling: upstream Messenger library retransmits the same frame/message ID once following a disconnect — documented rather than forking cryptographic transport — remote deduplication remains unverified; app never creates a new send automatically.

Final: Ruling: keep the already-open initial binary untouched when user stops Computer Use; package updated build as ChatHub-Preview.exe — user must close old window before opening Preview.

Task 3: offline tests/build and worker smoke tests completed; live sign-in, encrypted key restoration with real account and actual send/receive are pending user participation. User pressed physical Escape during UI check; no further Computer Use actions were taken.

