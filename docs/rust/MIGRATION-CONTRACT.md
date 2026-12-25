# KeyMate Rust migration — shared contract (read before editing)

> **History.** The C#/C implementation this describes was removed in 0.3.0. It is legacy, preserved in git tag `legacy-csharp-0.2.0` (`git checkout legacy-csharp-0.2.0`). Paths such as `src/`, `tests/`, `native/` and `samples/` below refer to that tag, not to the current tree.

The original C#/C implementation is preserved at git tag `legacy-csharp-0.2.0`. During the migration it stayed in `src/`, `tests/`, `native/`, `samples/`; those folders were removed in the final cleanup step. It is the behavioral reference: read it, run it for baselines, do not edit it.

## Decisions (coordinator, 2026-12-24)

| Area | Decision | Why |
|---|---|---|
| Workspace | Root `Cargo.toml`, `members = ["crates/*"]`, edition 2021, `windows-sys` 0.61 (workspace dep) | one build, glob membership so each agent adds its own crate |
| Win32 bindings | `windows-sys` for hot paths and plain Win32; `windows` crate allowed only for COM (UI Automation) | zero-cost FFI, minimal deps |
| Async | none (no tokio). Native message loops + std threads + bounded `std::sync::mpsc::sync_channel` | lowest latency, fewest deps |
| UI | `eframe`/`egui` (glow backend, `default-features=false` where possible) for the dashboard; overlays (cursors, presentation ink) are raw Win32 layered click-through windows, not egui | MIT/Apache, accessibility via AccessKit (UIA), event-driven repaint (≈0 CPU idle), small; Slint rejected over license attribution terms, Iced/wgpu heavier, hand-written Win32 UI too costly to make polished |
| Global keyboard hook | Rust `cdylib` with shared data section (`#[link_section=".kmshr"]` + linker `/SECTION:.kmshr,RWS`), built for x86_64 and i686; 32-bit host exe in Rust | must be a DLL loaded into other processes; Rust can do it with no C |
| Installer | WiX 5 MSI (tooling, not product code) + portable zip + SHA256SUMS | existing tested pipeline |
| Config | same file and JSON schema as C# (`%LOCALAPPDATA%\KeyMate\config.json`, SchemaVersion 2, atomic write + `.bak`, v1→v2 migration, corrupt-file preservation), so upgrades keep user settings | parity |
| Errors | `thiserror`-free: small hand-written error enums, `std::io::Error` at FFI edges; no panics on input paths; every unsafe block has a `// SAFETY:` comment | audited boundary |
| Commits | agents do NOT commit or push. Never add AI attribution anywhere. | user rule |

## Crates and owners

| Crate | Kind | Owner agent | Replaces |
|---|---|---|---|
| `keymate-core` | lib, no Windows deps (pure, unit-testable) | CORE | KeyMate.Core (+ App Features logic: palettes, presets, ApplicationRuleResolver, ShortcutPolicy, ConflictArbiter, ClipboardBroker, WorkspacePresets) |
| `keymate-ipc` | lib: local named-pipe protocol + SDK client | CORE | KeyMate.Sdk + App SdkServer protocol types |
| `keymate-hook` | cdylib (x64 + i686) | ROUTER | native/keymate_hook.c |
| `keymate-hook32host` | bin (i686) | ROUTER | native/keymate_hook32host.c |
| `keymate-win32` | lib: raw input, SetupAPI device discovery, hot-plug, SharedDesktopRouter, system cursors, monitors, window targeting | ROUTER | KeyMate.Windows (RawInputService, SharedDesktopRouter, Native, DesktopWindows, SystemCursors) |
| `keymate-e2e` | bin: router E2E (54 checks), `--perf`, `--compat` | ROUTER | tests/KeyMate.RouterE2E |
| `keymate-overlay` | lib: per-user cursor overlays, presentation ink/laser, click indicators, trails (Win32 layered windows, GDI/Direct2D) | APP | CursorOverlay.cs, Presentation overlays |
| `keymate-app` | bin `KeyMate.exe`: egui dashboard (Overview/Users/Devices/Workspaces/Applications/Collaboration/Diagnostics/Settings), tray, emergency hotkey, single instance, input host thread, `--selftest-routing`, SDK server | APP | KeyMate.App |
| `keymate-uia` | bin `KeyMate.AutomationHost.exe` + lib client: UIA patterns worker (killable) | RELEASE | KeyMate.AutomationHost, AutomationAdapter |
| `keymate-recovery` | bin `KeyMate.Recovery.exe`: `--recover`, `--watch <pid>`, safe mode | RELEASE | KeyMate.Recovery |
| `keymate-sample-whiteboard` | bin: KeyMate-aware sample using keymate-ipc | RELEASE | samples/KeyMate.Sample.Whiteboard |

Build artifacts must keep the user-facing exe names: `KeyMate.exe` (was KeyMate.App.exe — installer shortcut updated), `KeyMate.Recovery.exe`, `KeyMate.AutomationHost.exe`, `KeyMate.Hook64.dll`, `KeyMate.Hook32.dll`, `KeyMate.Hook32Host.exe` (use `[[bin]] name` / `[lib] name` + post-build copy in the release script).

## Public API contracts (owners implement; consumers code against these names)

`keymate-core`:
- `DeviceId(String)`, `UserId(String)`; `InputEvent { device: DeviceId-index or u32 handle, kind: InputKind, x, y, code, value, timestamp_us, synthetic, contact_id }`
- `UserProfile` (all C# fields, serde names identical to C# JSON), `KeyMateConfig { schema_version, profiles, assignments: BTreeMap<String,String>, mode, ownership_enabled, theme, start_with_windows, setup_verified, conflict_timeout_ms, application_rules, compatibility_overrides, ... }` + `validate()`
- `config::ConfigStore::{load(path) -> LoadResult, save(&cfg)}`, `config::default_path()`
- `engine::InputEngine` (per-user state machines, refcounted keys/buttons, disconnect release), `ownership::*`, `conflict::*`, `clipboard::*`, `layouts::*`, `rules::ApplicationRuleResolver`, `shortcuts::ShortcutPolicy`, `palettes::*`, `presets::*`
- `diagnostics::DiagnosticsReport` (serializable; never contains typed text)

`keymate-win32` (router):
- `RawInputService::start(...) -> Result<Self>` on its own thread; `devices() -> Vec<InputDevice>`; callback/channel of `RawPacket`; `UNATTRIBUTED_POINTER_ID = "BUILTIN-HANDLELESS-POINTER"`
- `router::RouterOptions` (incl. per-app delivery overrides by process name / window class, user bounds, pointer-only users, hover lease 140 ms, hook timeout 35 ms), `router::SharedDesktopRouter::{start(opts, owner_of, sensitivity_of) -> Result<Handle>, configure, snapshot() -> Vec<PointerSnapshot>, stats() -> RouterStats, release_user, place_user, set_user_bounds, refresh_owners, stop}`; `Drop` = stop + restore cursors + release all keys/buttons (fail-open)
- `cursors::{hide_system_cursor, restore_system_cursor}` with marker file `%LOCALAPPDATA%\KeyMate\cursor-hidden.marker`

`keymate-overlay`: `OverlayHost::start() -> Handle`, `Handle::update(&[PointerSnapshot + style])` (lock-free latest-value handoff), presentation ink API.

Injected-input marker: `dwExtraInfo` `0x4B4D5445` for router injections; virtual test devices use `0x4B4D00nn`. Router message to hook: `WM_APP + 0x4B`. Keep these values (tests and hook depend on them).

## Coordination

- Each agent builds with its own target dir to avoid lock contention: `CARGO_TARGET_DIR=target/<agent>` (e.g. `target/core`). Final release build uses default `target/`.
- Cross-agent API requests: append to `artifacts/rust-swarm-requests.md`. Status: append to `artifacts/rust-swarm-status.md`.
- Live input tests (inject input / move windows): exclusive lock file `artifacts/.live-input.lock` (create with noclobber, delete after). Never leave a hidden cursor or stuck keys.
- Repo rule: run `graphify query "<question>"` before your first grep/source read of a codebase question; run `graphify update .` after modifying code.
- Quality gates per crate: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
- Checklist: `docs/rust/PARITY.md` (feature-parity table, one row per C# feature/test → Rust location → status). Each agent fills its rows.
