# Launch audit (0.3.x, 25 Dec 2026)

Every section of the specification (`masterprompt.md`), checked against the code rather than earlier claims.
Status: **verified** (an automated test exercises it on this machine) · **implemented** (code and UI present,
checked by hand or by unit test only) · **awaiting hardware** (needs two physical keyboard/mouse sets or a
touchscreen; see docs/hardware-verification.md) · **limited** (works with a documented Windows limit) ·
**unsupported** (not done, reason given).

Test names: E2E = `target/release/keymate-e2e.exe` (64 checks), selftest = `KeyMate.exe --selftest-routing`
(13), seats = `KeyMate.exe --selftest-seats` (14), recovery = `scripts/test-recovery-rust.ps1`, installer =
`scripts/test-installer-rust.ps1`.

## What this audit found and fixed

Settings that were shown in the UI but had no effect (spec §31 "No fake buttons"):

| Control | Before | Now |
|---|---|---|
| Application rule owner / Shared / Locked to owner / Restricted | Saved, never consulted by the router | Router asks `ownership::may_use` before each click, wheel turn and key (`crates/keymate-app/src/ownership.rs`, `crates/keymate-win32/src/router/engine.rs` `may_use`, `keyboard.rs` route); E2E "window ownership: …" (3 checks) |
| Conflict policy + "Temporary control lasts" | Saved, unused | Drives `Policy::decide`: Shared / first interaction (holder keeps it until idle for the timeout) / owner priority / explicit hand-off; unit tests in ownership.rs |
| Scroll speed (per person) | Slider only | `scale_wheel` in the router (`router/mod.rs`), unit tests `wheel_tests` |
| Double-click speed (per person) | Field only | Background (posted) clicks now produce WM_*DBLCLK with the person's own timing and the system double-click box (`is_double_click`, `BUTTON_DBLCLK_MSG`); E2E "background double-click selects a word" |
| Preferred applications | Field only, no editor | Editable list on People; new windows of those programs belong to that person when ownership is on (`logic::preferred_owner`) |
| Initials | Derived only, no editor | Editable on People (blank → derived) |

Added because the spec asked for them and they were missing:

- Per-window claims (one instance instead of the whole program), "Request control" prompt shown to the owner
  with *Allow 2 minutes* / *Not now* (§14, §15), owner-coloured window frames on Windows 11 (DWM border colour,
  restored on stop/exit/emergency), optional "new windows belong to the person who used KeyMate last".
- Shortcut actions: claim or release the window under my pointer, move it into my region, open Applications,
  stop sharing (§19).
- Workspace-specific launcher (§5 B): Applications → Launch → *For* a person; the program's first window moves
  into that person's region and, with ownership on, belongs to them.

Bugs fixed:

- A display change (monitor unplugged, resolution change) paused sharing for everyone; regions are now re-clamped
  onto the remaining screens and sharing continues (`logic::region_on_screen`, unit test).
- The remote loopback test listened on all interfaces, which raised a Windows Firewall prompt that stole the
  foreground and broke the live test runs; `HostConfig::bind` added, tests bind to 127.0.0.1.
- Posted background clicks never produced double-clicks (see above).

## Requirement-by-requirement

| § | Requirement | Status | Evidence |
|---|---|---|---|
| 4 | Architecture research, legitimate APIs only | verified | docs/architecture-feasibility.md, docs/rust/ROUTER.md |
| 5A | Shared desktop: independent pointers, targets, ownership, conflicts, coordinated focus without thrash | verified | E2E, selftest; ownership checks in E2E |
| 5B | Workspaces: monitors, split, custom regions, assigned windows, launchers, keep-inside | verified (launcher: implemented) | selftest "workspace confinement"; Workspaces page; Applications → Launch for |
| 5C | Isolated workstations | limited | Windows Sandbox `.wsb` + prerequisite check (`KeyMate.exe --recovery --isolation-status/--sandbox`); no Hyper-V VM automation (docs/isolation.md) |
| 5D | Presentation: colours, annotations, trails, click indicators, labels, highlight, laser, draw/erase | verified | selftest "presentation pointer-only", overlay ink tests |
| 6 | Enumeration, stable ids, hot-plug, reconnect keeps assignment, no stuck keys on disconnect | verified (virtual devices) / awaiting hardware | E2E "device disconnect", stress 100 disconnect cycles |
| 6 | Built-in touchpad | awaiting hardware | handle-less pseudo-device |
| 7 | Identification wizard | implemented | crates/keymate-app/src/wizard.rs |
| 8 | Profiles: all listed fields, import/export, persistence | verified | config tests; People page (initials, preferred apps, double-click now real) |
| 9 | Cursor rendering: per-person overlays, DPI, latency | verified | overlay tests, Diagnostics latency |
| 10 | Mouse: buttons, double-click, wheel, drag, background clicks, sensitivity, scroll speed | verified | E2E (double-click, wheel), wheel_tests |
| 11 | Keyboard: independent targets, modifiers, dead keys, no stuck keys | verified (virtual) / awaiting hardware | E2E, compat 11/11 |
| 12 | Touch | limited | Windows cannot attribute touchscreen fingers to people; touch passes through as the shared pointer |
| 13 | Routing engine, fail-open, watchdog | verified | E2E "a panicking check fails open", recovery |
| 14 | Window ownership: claim/release/move, focus per person | verified | E2E ownership checks, ownership.rs tests |
| 15 | Conflict resolution policies, request control, automatic arbitration | verified (policy unit tests) / implemented (prompt) | ownership.rs tests, E2E |
| 16 | Compatibility classes, matrix, SDK, UI Automation | verified | docs/compatibility.md, SDK tests |
| 17 | Monitors, presets, reconcile on change without stopping | verified | region_tests, stress "monitor removal" |
| 18 | Per-person clipboard | verified / limited | E2E clipboard checks; context-menu paste uses the system clipboard |
| 19 | Per-user shortcuts with conflict detection | verified | shortcut tests; 11 actions |
| 20 | UI: eight pages, themes, keyboard, accessibility, every control wired | implemented | `KeyMate.exe --capture`; this audit's wire-up pass |
| 21 | Tray | implemented | tray.rs |
| 22 | Emergency stop, watchdog, recovery tool, safe mode | verified | recovery 12/12, E2E "cursor restored", "no keys left pressed" |
| 23 | No drivers | n/a by design | — |
| 24 | Privacy: no keylogging, no telemetry, pipe ACL | verified | docs/security-audit.md, cargo-deny |
| 25 | Performance measured | verified | docs/rust/PERFORMANCE.md, E2E stats |
| 26 | Versioned settings, atomic writes, import/export/reset | verified | config tests |
| 28 | Tests | verified | `cargo test --workspace` 283, E2E 64/64, selftest 13/13, seats 14/14, stress 22/22 |
| 29 | Installer, uninstaller, portable | verified | installer 25/25 |
| 29 | Code signing | unsupported | no certificate |
| Corr. | Same-application interaction | limited | Win32 edit controls fully independent; Chromium/Electron/WPF coordinated (docs/compatibility.md) |

## Known limits that stay

- A foreground (injected) double-click uses Windows' single global double-click detector, so another person's
  click in between can break it; background double-clicks are per person.
- DWM frame colours need Windows 11; on Windows 10 ownership works without the coloured frame.
- Ownership checks top-level windows. Elevated windows are never routed (UIPI), so ownership does not apply to them.
- Window claims last while KeyMate runs; program rules are saved.
