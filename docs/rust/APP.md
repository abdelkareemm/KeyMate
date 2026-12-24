# APP: keymate-app and keymate-overlay

Owner: APP agent. Binary: `KeyMate.exe` (`crates/keymate-app`, `[[bin]] name = "KeyMate"`). Library: `crates/keymate-overlay`.

## Build and run

```powershell
$env:CARGO_TARGET_DIR = "target/app"
cargo build --release -p keymate-app          # features "router" + "sdk" on by default
target/app/release/KeyMate.exe                # dashboard
target/app/release/KeyMate.exe --safe         # start without sharing (used by Start with Windows)
target/app/release/KeyMate.exe --theme Dark   # Light | Dark | System
target/app/release/KeyMate.exe --selftest-routing report.json   # 12 routing checks, exit code 0/1/2
target/app/release/KeyMate.exe --capture <dir>                 # screenshot every page and exit
```

`--no-default-features` builds the UI without `keymate-win32` (no input routing; the emergency hotkey is still registered on the host thread).

## Architecture

| Module | Role |
|---|---|
| `main.rs` | argument parsing, single instance (`Local\KeyMate.Rust.SingleInstance`, activates the existing window), panic hook → emergency restore + `last-crash.txt`, eframe (glow) start |
| `app.rs` | `App` state, rail/header/status bar, timers (UI refresh 100 ms only while something is live, heartbeat thread 2 s, save debounce 450 ms), sharing start/pause, mode/preset changes, events from host and tray, `--capture` |
| `pages.rs` | the eight pages (Overview, People, Devices, Workspaces, Applications, Collaboration, Diagnostics, Settings) and the diagnostics report |
| `host.rs` | input host: one dedicated thread owns `RawInputService` + `SharedDesktopRouter` (ROUTER), registers **Ctrl+Alt+F11 with `RegisterHotKey` on that thread** (so it works while the UI is busy), forwards owner/sensitivity maps through atomically swapped `Arc<HashMap>`, identify-by-pressing, per-person shortcuts, collaboration key capture, and feeds `keymate-overlay` from router snapshots. `adapter` submodule is the only place that touches `keymate_win32` |
| `tray.rs` | `Shell_NotifyIconW` (v4) on its own thread: Open, Start/Pause sharing, Operating mode, Workspace layout, People with input, Clear annotations, Emergency restore, Exit; re-added on `TaskbarCreated` |
| `config.rs` | Thin layer over `keymate_core` (model, `ConfigStore`, `routing::RoutingSettings`, `portability`): enum display labels, theme choice, rule delivery level, assignment/profile editing helpers |
| `logic.rs` | pure view-model logic: palettes, WCAG contrast notes, shortcut chords and conflicts, executable normalisation and rule matching, workspace presets, region parsing, hero/pill/person state text |
| `collab.rs` | multi-caret shared text surface |
| `sdk.rs` | hosts CORE's `keymate_ipc::SdkServer` (feature `sdk`, default on; server itself off until Settings enables it): publishes people, routing state, pointer positions + keyboard targets and routed key/button packets of assigned devices; the router's `claimed_window` asks it so claimed windows are not injected into. Tested with a real `KeyMateClient` round trip |
| `automation.rs` | Applications → *Accessibility actions at a pointer*: inspects the control under a person's KeyMate pointer and runs Invoke/Toggle/Select/Scroll through `keymate_uia::client::run` (out-of-process `KeyMate.AutomationHost.exe`, 4 s timeout) on a background thread; refuses password fields; never shows control names |
| `selftest.rs` | `--selftest-routing` |
| `platform.rs` | Win32 helpers: theme/registry, Start with Windows (`HKCU\...\Run\KeyMate = "<exe>" --safe`), dialogs, monitors, top-level windows, process metrics, watchdog spawn, heartbeat |
| `theme.rs` | custom egui style (Segoe UI / Segoe UI Semibold / Segoe Fluent Icons, light and dark palettes from the legacy design, cards, switch, banners, pills) |
| `icon.rs` + `build.rs` | the app icon is drawn with the overlay rasteriser at build time and embedded with a manifest (asInvoker, PerMonitorV2, longPathAware, Common Controls 6) and VERSIONINFO via `embed-resource` |

Accessibility: eframe's AccessKit integration is on; custom widgets (switch, cards with buttons, nav rail) publish `WidgetInfo` with roles, labels and selected state; every page is reachable with Ctrl+1…8 and Tab.

Recovery: on start (including `--safe`, which Start with Windows uses; not in `--capture`) KeyMate spawns `KeyMate.Recovery.exe --watch <pid> <heartbeat> <startTicks>` (falls back to `keymate-recovery.exe` next to the exe) and writes `%LOCALAPPDATA%\KeyMate\heartbeat-<pid>.txt` every 2 s from a background thread; it is deleted on clean exit.

Per-app rules: each `ApplicationRule.CompatibilityLevel` maps to `RouterOptions.keyboard_delivery_by_process` (lowercase name without `.exe`): FullyIndependent→Posted, Targetable→Auto, Coordinated→Coordinated, MonitorOnly/Unsupported→Native.

Presentation pointer-only: `RoutingSettings::pointer_only_users` → `RouterOptions.pointer_only_users`; the self-test verifies clicks are seen in the snapshot but neither background clicks nor injected mouse counters move.

## keymate-overlay

`OverlayHost::start() -> Handle`; `Handle::update(Vec<PointerFrame>)` (latest-value handoff, render thread repaints only when a frame differs), `set_presentation(Option<Tool>)`, `clear_ink`, `hide_all`, `stats() -> OverlayStats` (frames, skipped, sprite renders, moves, ink redraws, latency p50/p95/p99/max from `update` to `UpdateLayeredWindowIndirect` return). One layered `WS_EX_LAYERED|TRANSPARENT|NOACTIVATE|TOOLWINDOW|TOPMOST` window per pointer, per-monitor DPI scale, sprites cached per style/state, a pure move only updates the window position, without re-rendering the sprite; ink window per presentation session with dirty-rect updates.

## Integration notes / gaps

