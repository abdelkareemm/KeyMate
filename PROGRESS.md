# KeyMate progress (Rust 0.3.x)

Checklist mapped to the sections of `masterprompt.md` (the spec; kept locally, not in git). Status:
**[x]** implemented and tested automatically · **[~]** implemented, needs physical-hardware confirmation or has a
documented limit · **[ ]** not done · **[n/a]** intentionally not done (reason given).

Evidence commands are in `HANDOFF.md` and `README.md`. "E2E" = `keymate-e2e` (64 functional checks with virtual
devices), "selftest" = `KeyMate.exe --selftest-routing` (13 checks). Launch audit: docs/LAUNCH-AUDIT.md.

## §4 Architecture research
- [x] Approaches compared and chosen (docs/architecture-feasibility.md, docs/rust/ROUTER.md): LL mouse hook blocks
  physical pointer input, Raw Input attributes it per device, the router multiplexes the one system pointer
  (hover/drag leases, background posted clicks). Keyboard: global WH_KEYBOARD hook DLL asks the router per key;
  delivery native / posted to the person's target window / coordinated (brief foreground switch).
- [x] No kernel drivers, no test signing, no UAC/UIPI bypass, no anti-cheat interference (§23, docs/architecture-feasibility.md).

## §5 Operating modes
- [x] A Shared Desktop (default): independent pointers and keyboards on one desktop. E2E, selftest.
- [x] B Dedicated Workspaces: presets (side by side, stacked, per monitor, quadrants), regions, keep-inside bounds
  enforced by the router (selftest "workspace confinement").
- [~] C Isolated Workstations: honest prerequisites check and Windows Sandbox `.wsb` generation
  (`KeyMate.exe --recovery --isolation-status/--sandbox`); no Hyper-V VM automation (docs/isolation.md).
- [x] D Presentation: pointer-only participants, ink, highlighter, laser, eraser, clear (selftest "presentation
  pointer-only", ink tests).

## §6 Device management
- [x] Enumeration with stable ids (interface path hash, serial/container), kind, connection, manufacturer, hardware
  id, capabilities, last activity; hot-plug (WM_INPUT_DEVICE_CHANGE) with pause when no assigned device remains.
- [x] Assignment persisted; reconnect keeps assignment (stable id). Disconnect releases held keys/buttons.
- [~] Built-in touchpad: handle-less pointer pseudo-device ("BUILTIN-HANDLELESS-POINTER"); Apple Boot Camp
  trackpad needs hardware confirmation (docs/hardware-verification.md).

## §7 Device identification wizard
- [x] First-run setup (crates/keymate-app/src/wizard.rs): name people, each person moves their mouse then presses
  a key (identify mode assigns the first matching device; keys never kept), touchpads/touchscreens, colours with
  contrast warning, live isolation test (pointer moved / clicked into a window / keyboard reached KeyMate), start.
  "Run setup" on Overview; Identify on Devices page.

## §8 User profiles
- [x] Name, display name, initials, colour (palettes + hex + contrast note), cursor size/shape/outline/label,
  trails, click indicators, sensitivity, scroll speed, double-click time, workspace, allow input/collaboration,
  shortcuts, preferred apps; import/export per person; presets.

## §9 Cursor rendering
- [x] Per-person layered click-through overlays (colour, size, shape, outline, name label, trail, click ripple,
  per-monitor DPI), latest-value rendering; overlay latency p50/p95/p99 on Diagnostics.

## §10 Mouse
- [x] Independent pointers, buttons, double-click, wheel (vertical/horizontal), drag with lease, background clicks
  while another person drags, sensitivity. E2E.
- [~] Physical-device suppression path verified with injected input carrying device markers; real USB/Bluetooth
  mice need hardware confirmation.

## §11 Keyboard
- [x] Independent keyboard targets (click to focus), per-person modifier/dead-key state (ToUnicodeEx), interleaved
  typing into different windows, shortcuts coordinated, no stuck keys on stop/disconnect. E2E, compat 11/11.
- [~] Physical keyboard attribution needs hardware confirmation (same hook path as virtual devices).

## §12 Touch
- [~] Touchscreen input is passed through natively as the shared Windows pointer (Windows cannot attribute fingers
  to people; documented). Touchpad gestures (pinch/swipe/scroll) are the touchpad driver's own Windows gestures;
  per-person gesture state is not separated. Needs hardware confirmation on the Boot Camp trackpad.
- [n/a] Identifying people by finger on a shared touchscreen (spec forbids pretending).

## §13 Routing engine
- [x] Per-device → per-person routing, hover lease 140 ms, drag lease, posted vs coordinated delivery, per-app
  overrides, watchdog fail-open, hook reinstall, 1 ms wakeup coalescing (docs/rust/ROUTER.md).

## §14 Window ownership and focus
- [x] Optional ownership (off by default), enforced by the router for clicks, wheel and keys: program rules
  (owner, shared, locked, restricted), per-window claims, preferred apps, owner-coloured frames (Windows 11),
  request-control prompt; focus follows each person's own clicks. E2E ownership checks (launch audit).

## §15 Conflict resolution
- [x] Leases and policies (first interaction with timeout, owner priority, explicit hand-off, shared) applied by
  `ownership::Policy::decide`; automatic arbitration of simultaneous drags.

## §16 Application compatibility
- [x] Compatibility classes and per-app rules; measured matrix (docs/compatibility.md): FullyIndependent Win32
  editors, Notepad, Terminal, Explorer; Coordinated Chromium/Electron/WPF; MonitorOnly UWP/elevated.
- [x] KeyMate-aware SDK (named pipe, ACL to current user) + whiteboard sample with true multi-user input.
- [x] UI Automation actions at a pointer (Invoke/Toggle/Select/Scroll/SetValue, password fields refused).

## §17 Workspaces and monitors
- [x] Monitor map, presets, regions, saved layouts, launcher "for" a person, reconcile on monitor changes
  without stopping sharing.

## §18 Clipboard
- [x] Per-person clipboards on the shared desktop (clipboard broker swaps each person's copy in before their paste;
  E2E "per-user clipboards"), transfers between people on Collaboration page, modes incl. shared system clipboard.
- [~] Paste via context menu uses the system clipboard (documented limit).

## §19 Per-user shortcuts
- [x] Per-person chords, conflict detection with Windows/global shortcuts, distinct from OS shortcuts.

## §20 UI
- [x] Eight pages (Overview, People, Devices, Workspaces, Applications, Collaboration, Diagnostics, Settings), light
  and dark themes, keyboard navigation, AccessKit; page screenshots via `KeyMate.exe --capture <dir>`.

## §21 Tray
- [x] Open, start/pause, mode, preset, people with input, clear annotations, emergency restore, exit.

## §22 Safety and recovery
- [x] Ctrl+Alt+F11 emergency stop (works while UI busy), watchdog process with heartbeat (restores input ~235 ms
  after a crash), `KeyMate.exe --recover`, safe mode, Start-menu "Restore normal input", LL-hook fail-open,
  cursor restore marker. Recovery test 12/12.

## §23 Drivers
- [n/a] No drivers by design (user-mode hooks only).

## §24 Privacy and security
- [x] No typed-text logging, no telemetry, clipboard snapshots in memory only and excluded from history/cloud,
  SDK pipe restricted to the current user, cargo-deny in CI (docs/security-audit.md).

## §25 Performance
- [x] Benchmarks 1/2/4 people with percentiles (docs/rust/PERFORMANCE.md): router CPU 2.4–3.3 / 4.0–5.6 / 5.5–7.2 %
  of one core, keyboard decide ~22 µs avg, idle ~0 %, 10 MB routing memory.

## §26 Settings and persistence
- [x] Versioned config (schema migration, atomic writes, .bak, corrupt preservation), import/export/reset,
  routing.json.

## §27 Architecture
- [x] Cargo workspace: keymate-core, -win32, -hook, -hook32host, -overlay, -ipc, -uia, -app, -recovery, -e2e,
  -sample-whiteboard.

## §28 Testing
- [x] Stress suite (`keymate-e2e --stress`, docs/TESTING.md): bursts, interleaved typing, held modifiers, 200
  simultaneous presses, 100 disconnect cycles, window churn, 200 start/stop cycles, monitor removal, 30-min soak:
  22/22, no keys lost, no resource growth (docs/rust/PERFORMANCE.md).
- [x] Sleep/lock: sharing stops before sleep and lock (window thread, before Windows suspends), restarts ~2.5 s
  after wake, asks after unlock (crates/keymate-app/src/power.rs, 5 unit tests). Manual check still to do on hardware.
- [x] Visual QA via `KeyMate.exe --capture` at 900x560 to 1280x860, 150 % scaling, light/dark, 8 people with long
  names: overflow fixed on all pages.
- [x] 283 unit/integration tests (`cargo test --workspace`), E2E 64/64, compat 11/11, selftest 13/13, recovery
  12/12, installer 25/25, perf harness.
- [~] Hardware verification checklist (docs/hardware-verification.md) needs a person with two physical keyboard and
  mouse sets.

## §29 Installer and distribution
- [x] WiX per-user MSI (~4 MB), portable zip, SHA256SUMS; install/upgrade/uninstall tested; CI prerelease on push.
- [n/a] Code signing (no certificate; documented, not claimed).

## Correction section (shared desktop first)
- [x] Shared desktop is the default; workspaces/ownership optional and off by default.
- [x] Same-application interaction: different people type into different windows of the same app (posted keys);
  same-window multi-caret only in KeyMate-aware apps (SDK) and the Collaboration surface — Windows controls have one
  caret (documented).

## Remote participants (extension beyond the specification)
- [x] crates/keymate-remote: SPAKE2 6-digit pairing, HKDF + ChaCha20-Poly1305, GDI capture → JPEG, one-use
  invites (10 min, 5 wrong codes revoke), LAN-only filter, approval, permission levels, kick, stop-all
  (commits f24ecf2, fa154cb). `cargo test -p keymate-remote`: 17 unit + 4 loopback pass (6 runs in a row).
- [x] Remote viewer (eframe) built into the Remote Desktop page of KeyMate.exe (`--connect` opens it); the separate KeyMate.Remote.exe was retired (one program, docs/EXECUTABLES.md); docs/REMOTE.md.
- [~] App glue crates/keymate-app/src/remote.rs (Collaboration "Remote people" card, approval window, "Remote: name"
  badge, stop on Ctrl+Alt+F11 / stop sharing / exit; seat via keymate-ipc SeatClient) written, clippy clean, not
  committed until the seat API (SEATS) is committed. Viewer↔demo host verified on loopback; not yet tested
  between two physical PCs.

## AI agent seats (owner-requested extension; docs/AGENTS-SEATS.md)
- [x] Seat API in keymate-ipc (crates/keymate-ipc/src/seat*.rs): per-session pipe ACL'd to the current user,
  register (agent/remote) with approval, move/button/click/wheel/key/type/list windows/screenshot/claim/status.
- [x] Seats are virtual devices `seat-<n>` (extra-info marker 0x4B53_00nn) routed by the same router paths as
  physical devices (LL hook blocks them, raw input attributes them, hover/drag leases, posted/coordinated keys).
- [x] Safety: off by default; Approve/Deny per new name (remember optional); Pause agents (tray + Collaboration);
  Ctrl+Alt+F11 pauses seats; yield to people (500 ms, same window); 120 actions/s rate limit; action log without
  typed text; seat removed when its connection drops; refused while sharing is off.
- [x] MCP server (crates/keymate-mcp, `KeyMate.exe --mcp`): stdio MCP server (screenshot, move, click, drag, scroll, type_text, key,
  list_windows, claim_window, status) — `claude mcp add keymate -- <path>\KeyMate.exe --mcp`; a mode of KeyMate.exe (no separate exe).
- [x] Tests: keymate-ipc seat unit + real-pipe round trip, keymate-mcp protocol tests, live
  `KeyMate.exe --selftest-seats` (artifacts/seat-selftest.json).
- [ ] Not yet tried with a real Claude Code / Codex session against the installed build.

## Open items
- Hardware verification on the target MacBook (Boot Camp keyboard + trackpad) and with external USB devices.
- Per-person touchpad gesture separation is not possible from user mode with the inbox driver.

## macOS port audit (2026-12-26)

- Preserved the existing uncommitted cross-platform refactor. Initial Windows `cargo check --workspace` and `cargo build --workspace` passed; core tests passed (82 tests across unit/integration suites), and the macOS portable logic tests passed (19).
- Initial Apple app check used an empty platform stub and concealed six missing native backend modules. Added the HID service, background input router/injection, AppKit overlays, pasteboard broker and clock module; wired the app to the native backend with TCC status and Setup/Diagnostics links.
- Added Apple-target checks and native universal packaging workflow in `.github/workflows/macos.yml`, plus ignored non-intercepting native smoke checks. Native device capture, TCC, Secure Input, wake/display changes, crash recovery, and application acceptance still require a Mac; see `docs/MACOS.md`.
- The current host is Windows. No macOS DMG has been generated or runtime-verified here. Developer ID signing/notarization remains unavailable. Full Apple workspace checking includes Windows-only E2E/sample binaries; production Apple targets are checked separately.

## Driverless isolation and Internet remoting update (2026-12-27)

- Windows package unit tests and strict Clippy passed; live separate-process isolation probe passed all five checks (virtual APIs, expiry, real cursor, foreground and competing topmost recovery).
- Main-app Remote Desktop viewer and opt-in Internet/VPN/relay hosting integrated. Relay interoperability testing and final release validation are in progress.
- ARM64 and Intel macOS metadata checks and 19 portable tests passed; native hardware/TCC validation remains outstanding.

- Final Windows workspace run passed 326 tests; strict workspace Clippy and dependency policy checks passed. Fixed native CI fixture line endings without changing serializer bytes; native app packaging is still being checked.
