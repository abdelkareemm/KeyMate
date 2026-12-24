# KeyMate progress against masterprompt.md

Audited 2026-12-24 by the core/docs agent against the code in this repository (not against older docs). Legend:

- `[x]` verified — evidence named (test name in a runner, artifact file, or code location that was built and exercised)
- `[~]` partial — exists but incomplete, or only verified indirectly
- `[ ]` missing
- `[hw]` implemented, needs physical multi-device verification (script: `docs/hardware-verification.md`)
- *in progress (agent: UI / router / release)* — another swarm agent was actively changing this area at audit time

Evidence artifacts (all in `artifacts/`): `core-test-report.json` (Core unit tests, `tests/KeyMate.Tests`), `windows-native-tests.json` (`tests/KeyMate.Windows.Tests`), `router-e2e-report.json` (`tests/KeyMate.RouterE2E`, virtual devices), `recovery-test-report.json` (`scripts/test-recovery.ps1`). Latest numbers are in `HANDOFF.md` §"Latest test results".

## Critical architecture correction (shared desktop by default)

- [x] Shared desktop is the default; ownership/workspace restrictions opt-in and off — Core test "Shared desktop defaults"; `WindowOwnershipManager.Enabled=false`; `WorkspacePresets.Build(..., restrict=false)` test "Workspace presets cover single and multi-monitor setups".
- [x] Per-user logical cursor position, keyboard target, buttons, modifiers — `SharedDesktopRouter` per-user state; E2E "independent pointer positions", "keyboard targets", "alice typed into background", "no buttons left pressed".
- [x] Per-user modifier isolation — Windows test `translation-modifier-isolation`; Core engine tests.
- [~] Per-user hover — single system pointer; hover follows the user holding the hover lease (140 ms). Inherent Windows limitation, documented in README.
- [x] Only conflicting interaction is arbitrated — router drag arbitration (E2E "bob holds system pointer during drag", "background click during drag"); Core `ConflictArbiter` for resource conflicts.
- [~] Per-user selection/scroll/touch contexts — scroll posted to window under each pointer (router); selection is the target app's; touch passes through natively (no per-user touch attribution).
- [hw] All of the above with physical devices.

## §5 Operating modes

- [x] A Shared desktop (default) — router + defaults.
- [~] B Dedicated workspaces — layouts + confinement (`RestrictToWorkspace`, `InputEngine.SetPosition` clamp test "Position reset uses validated monitor and workspace bounds"); router does **not** confine pointers yet (no router API; Workspaces page says so).
- [~] C Isolated workstations — documented as Windows Sandbox/Hyper-V guidance (`docs/isolation.md`, `KeyMate.Recovery --sandbox`); no per-user isolated input into a VM.
- [~] D Presentation — `WorkspacePreset.PresenterAudience` in Core (tested); no dedicated UI flow.

## §6 Device management

- [x] Enumerate keyboards/mice/HID touch/pen/touchpad with kind + connection — `RawInputService`; Windows tests `enumeration`, `distinct-interface-identities`.
- [x] Stable identities, identical models distinguished by path — Core test "Stable identities and identical models".
- [x] Hot-plug / disconnect releases held state — Core "Repeated activation/reconnect stress"; router `ReleaseUser`.
- [~] Identity across USB port changes — only with serial/container id; otherwise path-based (documented limitation).
- [~] Precision touchpads — Raw Input zero handle → unattributable; passes through natively. [hw] Boot Camp trackpad behaviour unknown.
- [hw] Bluetooth reconnection, USB receivers, built-in MacBook keyboard/trackpad.

## §7 Setup wizard

- [x] Identify pointer / keyboard per user by activity, review, explicit confirmation — `Pages.cs` (Devices identify-by-use card + setup flow); App builds clean (0 warnings) and `--capture` rendered all 8 pages (UI agent).
- [~] Dedicated "test your setup" step with live two-cursor check — not present as a wizard step; Overview readiness checks cover part of it.
- [hw] Wizard with real devices.

## §8 Profiles and appearance

- [x] Profile fields (name, initials, colour, size 12–128, shape, outline, label, trails, click indicators, sensitivity, scroll speed, double-click) with validation — Core "Config validation rejects privilege and geometry mistakes".
- [x] Default colour order blue/emerald/purple/orange/pink/cyan — Core "Color palettes: defaults, high contrast and next color".
- [x] High-contrast and colour-blind-safe palettes, WCAG contrast — `ColorPalettes` (same test; HighContrast ≥4.5:1 on white).
- [x] Single-profile export/import with id collision handling and rollback — Core "Profile export/import with collision handling and rollback".
- [ ] Profile import/export exposed in UI (whole-config import/export exists) — for UI agent.
- [~] Cursor rendering of shape/trails/labels — `CursorOverlay` (Windows test `two-independent-overlay-windows`); visual quality [hw].

## §9 Cursor engine

- [x] Per-user click-through, no-activate overlay cursors — Windows tests `overlay-click-through-and-noactivate`, `overlay-does-not-steal-focus`.
- [x] System cursor hidden while routing, restored on stop/crash — E2E "cursor hidden", "cursor restored after stop"; recovery report `A.WatchdogRestoredCursor`.
- [~] DPI / mixed-DPI correctness — process is per-monitor-v2 DPI aware; not verified on mixed-DPI monitors [hw].

## §10 Mouse

- [x] Physical mouse blocked and re-attributed via Raw Input, per-user pointers — E2E.
- [x] Clicks at the user's own position; background clicks during another user's drag — E2E "bob click foreground", "background click during drag".
- [x] Wheel to window under the user's pointer — router (posted wheel when not owner); E2E does not cover scroll explicitly → [~] automated, [hw].
- [~] Ballistics — approximation using SPI_GETMOUSESPEED; [hw] feel comparison.
- [~] Simultaneous drags — serialized (one system pointer); second drag waits. Documented limitation.

## §11 Keyboard

- [x] Per-key device attribution via native WH_KEYBOARD hook DLL + Raw Input — E2E "alice typed into background 'hello aliceX'", "bob native 'hi bob'", "foreground unchanged", "no hook timeouts".
- [x] Background user's text into own focus window with own modifier state — E2E + `translation-modifier-isolation`.
- [x] Ctrl/Alt shortcuts of background users via coordinated foreground switch — router `Route=2`; [~] not in E2E report checks explicitly → [hw] step 4.5.
- [x] Win/lock keys/secure attention stay native — router route 0.
- [~] IME / dead keys for background users — `ToUnicodeEx` handles dead keys partially; IME not supported.
- [~] UWP/WinUI targets — coordinated class list (CoreWindow, ApplicationFrameWindow, DesktopChildSiteBridge); [hw].
- [ ] Elevated target windows — blocked by UIPI unless KeyMate runs elevated/uiAccess; documented.

## §12 Touch / pen

- [~] Touch passes through natively; touch-promoted mouse not blocked — router (`0xFF5157xx` extra info). Windows test `touch capability query`. No per-user touch ownership.
- [hw] Touchscreen with concurrent users.

## §13 Routing pipeline

- [x] Raw Input → attribution → per-user state → SendInput/PostMessage/native, with KeyMate-marked injection ignored — router + E2E.
- [x] Fail-open watchdogs (hook timeout 35 ms per key, 300 ms watchdog, Raw-Input-silence fail-open, hook reinstall) — router code; E2E "no hook timeouts". Fault-injection test of fail-open: [ ] not automated.

## §14 Ownership

- [x] Opt-in window ownership with HWND-reuse-safe identity — `WindowOwnershipManager` Core tests.
- [x] Per-app rules model: matching, auto-owner for new windows, locks, compatibility level — Core "Application rules: matching, auto-ownership, locks, compatibility".
- [~] Rules enforced by router / UI rule editor — UI has "Save executable rule"; router enforcement *in progress (agent: router/UI)*.

## §15 Conflict policies

- [x] First-interaction, owner-priority, explicit-handoff, shared; timeout; request-control notification; destructive/global actions special — Core "Conflict arbiter first-interaction with timeout and request-control", "Conflict arbiter owner priority, handoff and shared policies", "Action scope classification".
- [x] Legacy `ConflictManager` lease — Core tests.
- [ ] Arbiter wired into router/UI notifications — for UI/router agents (API in `docs/CORE-API.md`).

## §16 Compatibility classes

- [x] Five compatibility levels + per-app override resolution — Core `CompatibilityLevel`, `ApplicationRuleResolver.Compatibility` (tested).
- [~] Real per-app compatibility matrix — `docs/compatibility.md` *in progress (agent: router)*; [hw] step 4.7.

## §17 Workspace presets

- [x] 1 monitor/2 users (side by side, top/bottom), 2 monitors/2 users, 3 monitors, shared primary, presenter & audience — Core "Workspace presets cover single and multi-monitor setups".
- [x] Persist across reconnections / resolution changes — Core "Layouts survive monitor reconnection and resolution change", "Saved layout persistence roundtrip".
- [~] UI uses its own inline layout math (Shared/Vertical/Horizontal/Monitors) — switching to `WorkspacePresets` requested from UI agent (artifacts/swarm-requests.md).

## §18 Clipboard

- [x] Modes: shared system (default), per-user logical, explicit commands, disabled; receiver-approved transfer; memory only — Core "Clipboard modes and approval flow", "Clipboard sharing needs approval and remains memory-only".
- [~] Per-user logical clipboard integrated with real Ctrl+C/Ctrl+V of background users — not wired; the router delivers Ctrl+C/V natively via coordinated foreground (shared system clipboard).

## §19 Shortcuts

- [x] Parsing/normalization, per-user tables, conflict detection vs Windows global shortcuts, emergency reservation, duplicates — Core "Shortcut parsing normalizes and rejects malformed chords", "Shortcut conflicts detected per user and across Windows".
- [~] UI only accepts Ctrl+Alt+F6–F10 — could adopt `ShortcutPolicy.Validate` (requested).

## §20 UI (8 pages) / §21 Tray

- [x] 8 pages (Overview, Users, Devices, Workspaces, Applications, Collaboration, Settings, Diagnostics), light/dark/high-contrast themes — App build 0 warnings/0 errors; `KeyMate.App --capture` screenshots (UI agent). [~] light theme not screenshot-reviewed; scrollbars unthemed.
- [x] App hosts the router (`InputHost`) — `artifacts/app-routing-selftest.json` 9/9 (virtual devices: independent pointers via app host, stop restores, no stuck keys).
- [x] Tray: Open, Activate/resume, Pause, layouts, Connected users, Emergency restore, Exit — `MainWindow.cs` code.
- [~] Diagnostics shows live RouterStats/fail-open/Hook32 status (UI rewrite); re-check that no outdated "no input filter" wording remains.

## §22 Safety / recovery

- [x] Ctrl+Alt+F11 emergency registration — Windows test `emergency-ctrl-alt-f11-registration`.
- [x] Watchdog restores cursors + stuck keys after crash/hang; Start-menu "Restore normal input" (`--recover`) — `recovery-test-report.json` (12/12 per release agent), installer shortcut in `scripts/build-release.ps1`.
- [x] `--safe` start paused, `--reset` with dated backup — code.
- [hw] Ctrl+Alt+F11 / kill / unplug / sleep / lock with real devices — script §7.

## §23 Driver strategy

- [x] No kernel driver; user-mode hooks + Raw Input + SendInput — documented in HANDOFF architecture decisions.

## §24 Privacy

- [x] No typed text / clipboard / key state persisted — Core persistence model; Windows test `worker-inspection-redacted`.

## §25 Performance

- [x] Core engine: ~0.1–0.14 µs/event avg, p99 ≈0.2 µs, 40 B allocated per 1M events, 0 dropped (1/2/4 users) — `core-test-report.json`.
- [ ] End-to-end router latency benchmark (hook → delivery) — not measured; [hw] step 8.

## §26 Persistence

- [x] Versioned schema (v3), atomic write + `.bak`, corrupt-file preservation, backup fallback, future-version protection — Core "Atomic persistence backup and restart", "Malformed import preserves working configuration", "Version migration and future-version recovery".
- [x] Stepwise migration v1→v2→v3 with pre-migration copy `config.json.v<N>.bak` — Core "Schema v2 to v3 migration captures workspaces and preserves original".
- [x] Import/export/reset — Core "Import/export roundtrip"; Recovery `--reset`.

## §28 Tests

- [x] Core unit tests (40) — `dotnet run --project tests/KeyMate.Tests -c Release`.
- [x] Windows-layer tests (45 checks) — `tests/KeyMate.Windows.Tests`.
- [x] Router E2E with virtual devices (15) — `tests/KeyMate.RouterE2E`.
- [x] App routing self-test (9) — `KeyMate.App --selftest-routing artifacts/app-routing-selftest.json`.
- [x] Installer test (23) — `scripts/test-installer.ps1`.
- [x] Recovery tests — `scripts/test-recovery.ps1`.
- [ ] Automated UI tests (`tests/KeyMate.App.Tests` is empty).
- [hw] Physical-device verification.

## §29 Installer / §32 Deliverables

- [x] WiX MSI 0.2.0 (per-user) + portable zip + SHA256SUMS — `artifacts/installer-test-report.json` 23/23 (install 0.1.0, major upgrade, Start-menu shortcuts, uninstall while running restores input, user data preserved). [~] unsigned; tested on dev workstation, not a clean VM.
- [x] README, user guide, hardware verification script, Core API doc — this pass.

## §31 Acceptance criteria

- [~] Two people use one desktop simultaneously with independent pointers and typing — verified with virtual devices (E2E 15/15); [hw] pending.

## Hardware verification results

Not yet run. Fill in from `docs/hardware-verification.md`.
