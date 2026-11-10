# Messenger: đăng nhập trong trình duyệt

User reported native login accepts input but does not connect, then requested ordinary browser sign-in. Exact Meta rejection remains unknown: old worker suppresses raw errors to avoid leaking credentials. Replace default login flow rather than claim the old path's cause has been proven.

Design: launch installed Edge/Chrome in a new, private, temporary ChatHub-owned profile, at https://www.facebook.com/. User completes password/2FA/checkpoint themselves. ChatHub shows an explicit “Tôi đã đăng nhập” action. Only on that action, collect required Facebook session cookies from this dedicated browser via local CDP; never inspect existing browser profiles. Close the dedicated browser after successful local handoff and continue direct Go connections. Browser is not part of the ongoing chat runtime. Not official OAuth; no official personal Messenger OAuth inbox API is available here.

Alternatives: opening default browser alone cannot return a personal Messenger session to the app; extension import adds installation steps. Dedicated temporary browser chosen for explicit scope and no extra dependency. Reuse existing Go websocket dependency, never disable TLS or browser sandbox, no remote-debugging exposure beyond loopback.

Plan (native execution):
- [x] Tests first: restrict CDP endpoint, target URLs, cookie domains/names, require valid logged-in session; session JSON preserves platform; CDP fake-server integration for explicit import.
- [x] Implement browser_login.go with bounded startup/import, scoped CDP, cleanup limited to own profile and browser; default login/auth/cancel command routing.
- [x] Native UI browser instructions/action, cancellation and persistent readable errors. No password fields in browser flow.
- [x] Run Rust/Go tests and builds, independent review, stage updated files/binaries on D, update handoff.

Constraints: no live authentication by agent; no real messages. Do not replace the running app until user closes it (current active worker may belong to user's login attempt). Runtime account validation remains a user step. Do not promise browser login implies E2EE/history works.

Execution: saved-session platform loss reproduced as failing Go assertion, then fixed. Browser endpoint/scope/profile/fake-CDP tests added before implementation. Independent review found force-kill bypassed browser cleanup: fixed with bounded graceful worker shutdown, separate kill-on-close job per worker, exact Rust-owned profile path, retry cleanup, and joining background cleanup on app exit. Two native regression tests verify graceful shutdown and forced shutdown of a fake child plus grandchild, and profile removal. Browser uses InPrivate/incognito to reduce persistence during sign-in. Cleanup remains best effort on Windows file locks or abrupt parent termination; README discloses this limit.

Verification: 14 Rust tests passed, 9 Go tests passed, 5 Node tests passed. One Rust ignored function is a subprocess fixture exercised by the two lifecycle tests, not an omitted product test. Rust Release and Go static build passed. Offline helper smoke emitted ready, rejected disconnected send/invalid command, and shut down. No browser login or account session was tested. Running old app/worker left untouched.

Deliverable: D:\ChatHub\ChatHub-BrowserLogin.exe (463360 bytes), helper bin\messenger-browser.exe (24324608 bytes). Build script now produces these paths.
GUI SHA256 C8362299C27CB7F1C16984ACDBBB649A4A10535BF12398F60C3D5BBD54F4553F.
Helper SHA256 F8EEB18E17BC73F345245D2E8B5E62064CD31FDAEBDA9A038E737D17B3E5E193.
