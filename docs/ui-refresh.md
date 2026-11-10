# Native UI refresh

User requested a better-looking interface for existing Windows prototype. Continue authorized work in D:\ChatHub; native execution.

Design choice: light white/slate surfaces, indigo accent, Segoe UI, generous spacing. Retain native controls and accessibility, keyboard navigation, selectable transcript text. Shared inbox gets initial avatars, channel labels and message previews. Selected thread gets a clear title; messages use native RichEdit typography and alignment. Buttons have rounded fills and visible keyboard focus. Do not add browser engines, dependencies or messaging features.

Approaches considered: restyle existing Win32 controls (chosen: small runtime and reusable code); replace UI framework (larger change and dependencies); browser UI (conflicts with user constraint).

Plan:
- [x] Update src/ui.rs: layout, GDI painting, owner-drawn native inbox/buttons, native RichEdit transcript. Preserve routing/drafts/connectors.
- [x] Compile and run Rust suite; verify no connector changes. Check UI where permitted; never log in or send traffic.
- [x] Review changes; build D:\ChatHub\ChatHub-Preview.exe; update user-facing handoff.

Visual-only work: no new tests mirroring colors/layout. Existing behavioral tests remain regression gate. Native empty-state and keyboard focus require visual inspection.

Verification: 12 Rust tests passed, Release built. Empty state, native accessible labels, Tab focus and maximize layout observed. Final regular-window screenshot exported to task outputs. App opened with --no-resume; no login or send was attempted. Populated conversation styling is implemented but not observed with real traffic. Windows 11 caption color is optional on older Windows.

Independent review: one Important DPI issue fixed by scaling authentication window and all its controls with the shared font. Static review found no further Important regression. High-DPI authentication not runtime-tested. Minor deferred: minimum window dimensions may exceed a small display work area at high system scaling; no system display settings were changed.

Final executable: D:\ChatHub\ChatHub-Preview.exe, 439808 bytes.
SHA256: 98D46359020B1BEEB68CE59E21391BB26AE3D656DFA7DA3AF4EDB298D861DCBC.
