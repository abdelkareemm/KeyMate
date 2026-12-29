# RELEASE agent: recovery, UI Automation worker, sample, packaging, CI

> **History.** The C#/C implementation this describes was removed in 0.3.0. It is legacy, preserved in git tag `legacy-csharp-0.2.0` (`git checkout legacy-csharp-0.2.0`). Paths such as `src/`, `tests/`, `native/` and `samples/` below refer to that tag, not to the current tree.

## Crates

| Crate | Cargo target | Shipped as | Purpose |
|---|---|---|---|
| `keymate-recovery` | lib `keymate_recovery` (`cli_main`), dev bin `keymate-recovery`, example `recovery_fixture` | inside `KeyMate.exe` (`--recovery`, `--recover`, `--watch`) | Restore normal input: cursors, stuck modifiers and buttons, leftover Hook32Host, stale heartbeats. Watchdog, safe-mode launch, settings reset, uninstall cleanup. |
| `keymate-uia` | lib `keymate_uia` (`host::worker_main`), dev bin `keymate-automation-host` | inside `KeyMate.exe` (`--automation-host`) | Disposable UI Automation worker (Invoke / Toggle / Select / Scroll / SetValue, never SetFocus) and the client the app calls |
| `keymate-sample-whiteboard` | lib + bin `keymate-sample-whiteboard` | not shipped (sample) | Multi-user whiteboard built on the `keymate-ipc` SDK client |

Since 0.4 the release ships one program, `KeyMate.exe`; recovery, the watchdog, the UIA worker, the MCP server (`--mcp`) and the relay (`--relay`) are modes of it (`crates/keymate-app/src/modes.rs`). Helper-mode processes mark themselves with a `Local\KeyMateHelper-<pid>` event so recovery never mistakes them for the app (`keymate_recovery::helper`). The dev bins exist for tests only. Cargo does not allow `.` in target names, so `scripts/build-release-rust.ps1` renames the hook binaries.

### Recovery CLI (`KeyMate.exe --recovery <command>`)
```
--recover [--keep-app] [--json]   stop KeyMate (current session), restore cursors, release stuck input, stop Hook32Host
--restore-input [--json]          restore cursors + release stuck input only
--status [--json]                 cursor state, marker, processes, keys down, heartbeats (exit 0 healthy / 1 not)
--watch PID [HEARTBEAT START_TICKS]  watchdog started by KeyMate.exe
--safe-mode | --safe              restore input, then start KeyMate.exe --safe
--reset                           move config.json aside as config.json.reset-<stamp>
--uninstall [--json]              (MSI) recover + remove HKCU Run "KeyMate", markers, heartbeats; keeps config/logs
--isolation-status | --sandbox OUT.wsb [--clipboard] | --self-test
```
- **Watchdog contract for APP:** HEARTBEAT must be `%LOCALAPPDATA%\KeyMate\heartbeat-<PID>.txt`. Touch it at least every 15 s and delete it on a clean exit. START_TICKS is the process creation time in .NET UTC ticks (`FILETIME + 504_911_232_000_000_000`), checked to ±1 ms. The watchdog notices the exit at once (kernel wait), waits 150 ms for the hook host to unhook, restores input, logs `detect_to_restored_ms`, and exits. A clean exit (code 0, no heartbeat, no marker) triggers no recovery and writes no log.
- **Cursor marker:** `%LOCALAPPDATA%\KeyMate\cursor-hidden.marker`, containing the owner PID. While that PID is a live `KeyMate.exe`, recovery leaves its cursors alone, except under `--recover`, which stops KeyMate first.
- **Log:** `%LOCALAPPDATA%\KeyMate\logs\recovery.log`, rotated at 256 KiB to `.old`. It records repairs only, never typed text.
- Library: `keymate_recovery::{recover, status, watch, safe_mode, reset_settings, restore, uninstall}`.

### UIA client (`keymate_uia::client`)
`run(&WorkerRequest) -> WorkerResponse`, or `run_with(req, worker_path, timeout, Option<&AtomicBool>)`. The default timeout is 4 s, after which the worker is killed. The worker defaults to the current `KeyMate.exe` started with `--automation-host` (`keymate-automation-host.exe` beside a dev/test exe). The protocol is one JSON line in and one out, using the C# field names (`X, Y, Action, Value, ExpectedTargetId`), so it is wire-compatible with the 0.2 worker. `Target.Name` is always empty.

## Packaging

`scripts/build-release-rust.ps1` (PowerShell 7):
1. `cargo build --release --workspace` (x64), then `cargo build --release --target i686-pc-windows-msvc -p keymate-hook -p keymate-hook32host`. The build uses `-C control-flow-guard=checks -C link-arg=/CETCOMPAT` (`-NoHardening` turns this off).
2. Stage `dist/portable`: `KeyMate.exe`, `KeyMate.Hook64.dll`, `KeyMate.Hook32.dll`, `KeyMate.Hook32Host.exe`, `README.md`, `docs/*.md`.
3. `dist/KeyMate-Portable-x64.zip`. Then WiX 5 (`installer/KeyMate.wxs`, local `.tools/wix.exe` or `dotnet tool install wix 5.0.2`) builds `dist/KeyMate-Setup-x64.msi`. Finally `dist/SHA256SUMS.txt`.

The MSI is per-user and installs to `%LOCALAPPDATA%\KeyMate\Application`. It uses the same UpgradeCode as the C# package, `DC7BF24D-F3EE-42EF-B529-750B9C985B5B`, so 0.3.0 does a major upgrade over 0.2.0. It creates Start menu shortcuts **KeyMate** and **Restore normal input**. A desktop shortcut (`DESKTOPSHORTCUT=1`) and start with Windows (`STARTUP=1`, Run value `"…\KeyMate.exe" --safe`) are opt-in. `util:CloseApplication` closes KeyMate.exe and the legacy KeyMate.App.exe. Custom actions:
- `--uninstall` before RemoveFiles on a full uninstall
- `--recover` when an upgrade removes the old product
- `--restore-input` after InstallFiles on upgrade

Uninstall removes payload, shortcuts, `HKCU\Software\KeyMate\Installer`, the Run value, markers and heartbeats. It keeps `config.json`, profiles and logs.

Other scripts:
- `scripts/test-recovery-rust.ps1`: 12 live recovery checks (takes `artifacts/.live-input.lock`).
- `scripts/test-installer-rust.ps1`: static MSI checks plus live install, upgrade from `artifacts/legacy/KeyMate-Setup-x64-0.2.0.msi`, launch, watchdog, uninstall while running, and leftovers. `-StaticOnly` is what CI runs.
- `scripts/compare-release-size.ps1` writes `artifacts/rust-release-compare.json`. `scripts/check-pe-hardening.ps1` checks ASLR, NX, CFG and CET.

The legacy C# scripts (`build-release.ps1`, `test-installer.ps1`, `test-recovery.ps1`) still work against the C# tree until final cleanup.

## CI (`.github/workflows/release.yml`)
Runs on push to main and on workflow_dispatch, on `windows-latest`. Steps: rust stable with rustfmt and clippy, targets x86_64 and i686, cache. Then `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, `cargo deny check` (cargo-deny 0.21.0, `deny.toml`), `build-release-rust.ps1 -Locked`, `test-installer-rust.ps1 -StaticOnly`, and finally a prerelease `build-<run_number>` with the MSI, zip and SHA256SUMS. Live recovery and installer tests change the desktop's input state, so they run on a developer machine, not on the hosted runner.

## Results (2026-12-24, this machine)

| | Legacy 0.2.0 (C#) | Rust 0.3.0 |
|---|---:|---:|
| MSI | 60,384,431 B | ≈ 3.9 MB |
| Portable zip | 72,792,495 B | ≈ 3.9 MB |
| Portable dir | 169,315,712 B (496 files) | ≈ 8.7 MB (6 binaries + docs) |
| `--status` | 260.7 ms | 47.3 ms |
| `--restore-input` | 310 ms | 60.5 ms |
| watchdog kill → input restored | 589 ms | 235 ms (detect→restored 218 ms) |

Timings are from a quiet machine; under heavy parallel compilation the same 12 checks measured 331 / 339 / 509 ms (`--status` / `--restore-input` / watchdog). Exact per-file numbers are in `artifacts/rust-release-compare.json`. Measured legacy numbers are in `artifacts/baseline-csharp-release.json`. The Rust `KeyMate.exe` is larger than the C# apphost plus `KeyMate.App.dll` because egui/eframe (glow renderer) are linked statically; the C# app relied on a ≈ 160 MB bundled .NET runtime.

Tests: recovery 23 unit + 12/12 live, UIA 12 unit + 2 end-to-end against real controls, whiteboard 11 unit + 1 real-pipe test, installer static 6/6 and live 24/25. The one live failure is `Live.WatchdogSpawned`: `KeyMate.exe --safe` does not start the watchdog yet (requested from APP).
