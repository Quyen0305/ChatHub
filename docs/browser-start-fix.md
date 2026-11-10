# browser_start investigation

User reports the Facebook browser opens/sign-in completes but ChatHub shows browser_start. Old implementation collapses discovery, profile validation, process launch, endpoint parsing, websocket handshake and timeout into that single code, so the original failing substage cannot be recovered from it.

Read-only checks: Edge 157 and Chrome 156 installed; the ChatHub-owned profile had a structurally valid DevToolsActivePort within one second of worker startup. No cookie stores, credentials or page content read. Existing process details via CIM were unavailable; no security settings changed.

Controlled reproduction: fresh blank Edge profile, two nested Windows Jobs, identical proxy-free websocket transport, and profile inside ChatHub's private data directory all passed. These probes do not reproduce the user's authenticated attempt and must not be presented as proof of account login.

Confirmed source defects addressed: aborting on a transient partially published endpoint or first websocket failure; treating launcher exit as browser-tree exit; generic error code obscuring failing stage. Now retry readiness within the original bounded startup deadline, cap each handshake attempt, allow launcher handoff, and display sanitized browser_missing/profile/spawn/endpoint/bridge/exit codes. Fatal startup/handoff exits worker so Rust closes its child job/profile; retain Messenger error dialog after worker exit. Preserve Zalo cleanup behavior.

Review also found that launcher handoff invalidated the old close assumption. Close now reports whether CDP shutdown was confirmed; failed shutdown prevents connector use and exits the worker for Rust job cleanup. Cancel always exits the worker. The profile is retained for owner cleanup if browser shutdown is unconfirmed. Deadline error classification uses a single path.

Tests: five startup/cleanup regression tests plus opt-in real installed-browser about:blank startup/version/shutdown roundtrip; 15 Go tests passed. 14 Rust tests passed (one fixture entry is ignored as a standalone test and exercised by lifecycle tests). No user authentication or real message send performed. User must retry account login to establish whether this resolves their specific failing attempt.
