# KeyMate release and recovery

KeyMate runs as the current user. It never installs a driver or service and never elevates. Shared Desktop routing uses a low-level mouse hook, a global keyboard hook DLL and (optionally) hidden system cursors; all of these are fail-open and repairable as described below. Profiles are logical collaboration identities, not Windows security accounts.

Since 0.3.0 every KeyMate program is native Rust (no .NET runtime). The installer, file locations, shortcuts and recovery commands are unchanged from 0.2.0 except that the main program is now `KeyMate.exe` (was `KeyMate.App.exe`).

## Recovery

In order of preference:

1. **Ctrl+Alt+F11** or the in-app Emergency restore button.
2. Start menu → KeyMate → **Restore normal input** (runs `KeyMate.exe --recover`). Works with any keyboard/mouse because it does not depend on KeyMate.
3. Sign out of Windows — resets hooks and cursors unconditionally.

### Recovery commands (`KeyMate.exe --recovery <command>`)

Recovery is part of `KeyMate.exe` (older releases shipped a separate `KeyMate.Recovery.exe`). Run `KeyMate.exe --recovery <command>`; `--recover`, `--restore-input`, `--status`, `--uninstall` and `--watch` also work without the prefix. Output goes to the console you started it from (or to a redirected pipe/file). Each command runs as its own process, so it works even when the KeyMate window has crashed or hung.

| Command | What it does |
|---|---|
| `--recover [--keep-app] [--json]` | Stops every KeyMate (`KeyMate.exe`, and legacy `KeyMate.App.exe`) in the current session (WM_CLOSE, terminate after 2 s) and its helper processes (other watchdogs, MCP servers, the relay; also a legacy `KeyMate.Recovery.exe`), kills `KeyMate.Hook32Host.exe`, **always** reloads the system cursor scheme (`SPI_SETCURSORS`) and reports whether `cursor-hidden.marker` existed, injects key-up for any Shift/Ctrl/Alt/Win and mouse-up for any button Windows reports down, deletes the marker and stale heartbeat files. `--keep-app` skips stopping processes. Exit 0 = cursors normal, 1 = cursors still hidden. |
| `--restore-input [--json]` | Cursor restore + stuck-input release only (safe while KeyMate runs). |
| `--status [--json]` | Cursor state (`normal`/`hidden`, measured from the IDC_ARROW mask), marker, KeyMate/Hook32Host process counts, keys/buttons down, heartbeat files. |
| `--watch PID [HEARTBEAT START_TICKS]` | Watchdog (spawned by the app). See below. |
| `--safe-mode` (alias `--safe`) | Full recovery, then starts `KeyMate.exe --safe` from the same folder (routing stays off). |
| `--reset` | Preserves `config.json` as a dated backup (`config.json.reset-<timestamp>`); next launch uses defaults. Close KeyMate first. |
| `--uninstall [--json]` | What the MSI runs on uninstall: `--recover`, then removes the *Start with Windows* entry (only if it points at a KeyMate executable), the cursor marker and heartbeat files. Settings and logs are kept. |
| `--isolation-status`, `--sandbox OUT.wsb [--clipboard]`, `--self-test` | Isolation helpers and built-in checks (7 self-test checks). |

Every repair is logged as one line in `%LOCALAPPDATA%\KeyMate\logs\recovery.log` (rotated to `recovery.log.old` at 256 KiB): trigger, marker, cursor state before/after, released keys/buttons, stopped processes, cleared files and the detect-to-restored time. Typed text is never logged.

### Watchdog
The app launches an independent, hidden second process of itself, `KeyMate.exe --watch <pid> <heartbeat> <startTicks>` (`startTicks` = process start time as .NET ticks, i.e. FILETIME + 504911232000000000). It validates the exact install-directory path, session, start time and per-user heartbeat filename (`%LOCALAPPDATA%\KeyMate\heartbeat-<pid>.txt`), so PID reuse cannot redirect it; a mismatch exits 1 without touching anything. If the heartbeat is older than 15 s it closes, then terminates, the app. When the app exits **unexpectedly** (non-zero exit code, heartbeat or cursor marker left behind, or stopped as hung) it restores the cursors, releases stuck modifiers/buttons and stops a stray Hook32Host (only if no other KeyMate instance is running). A clean exit triggers no action.

Measured on the development workstation (`scripts/test-recovery-rust.ps1` → `artifacts/recovery-test-report-rust.json`, 12/12 checks): crash → input fully restored in ≈ 220 ms (detect-to-restored, logged by the watchdog; legacy 0.2.0 ≈ 590 ms); `--status` ≈ 47 ms (legacy 261 ms); `--restore-input` ≈ 61 ms (legacy 310 ms). The test covers a hidden cursor + injected stuck Right-Shift + decoy Hook32Host restored after `TerminateProcess`, the heartbeat form, identity mismatch rejection, a hung app being stopped, a clean exit being ignored, and a manual `--recover` after an unwatched crash.

Hooks themselves cannot outlive the process: Windows removes `WH_MOUSE_LL` and `WH_KEYBOARD` hooks when their owner exits, and Hook32Host exits when its parent does.

Run `KeyMate.exe --safe` to open without automatic activation.

## Installation, upgrade and uninstall

The unsigned per-user MSI (`KeyMate-Setup-x64.msi`, version 0.3.0, ≈ 3.9 MB; the 0.2.0 .NET MSI was ≈ 60 MB) installs under `%LOCALAPPDATA%\KeyMate\Application`: `KeyMate.exe` (the one program), the hook support files `KeyMate.Hook64.dll`, `KeyMate.Hook32.dll` and `KeyMate.Hook32Host.exe` (see [EXECUTABLES.md](EXECUTABLES.md) for why these three are separate), `README.md` and `docs\`. Upgrading removes the separate executables of older releases. It adds Start menu shortcuts **KeyMate** and **Restore normal input**, and registers normal Windows uninstallation. No administrator rights are needed.

- **Upgrade from 0.2.0:** Windows Installer major upgrade (same UpgradeCode `DC7BF24D-F3EE-42EF-B529-750B9C985B5B`). A running KeyMate (`KeyMate.exe` or the old `KeyMate.App.exe`) is closed first (`util:CloseApplication`: WM_CLOSE, terminate after 5 s); the old product's files (including the .NET runtime) are removed, and `KeyMate.exe --restore-input` runs after the new files are installed. A *Start with Windows* entry written by 0.2.0 points at `KeyMate.App.exe`; turn the option off and on again in Settings to update it (the 0.3.0 uninstaller removes either form).
- **Uninstall:** a running KeyMate is closed, then a deferred custom action runs `KeyMate.exe --uninstall` before files are removed (stops KeyMate, Hook32Host and watchdogs, restores cursors, releases stuck keys, removes the *Start with Windows* entry, the cursor marker and heartbeat files). It is best-effort (`Return="ignore"`) and never blocks uninstall.
- **User data:** `%LOCALAPPDATA%\KeyMate\config.json`, its backups and `logs\` live outside the payload directory and are **preserved** on upgrade and uninstall. Delete `%LOCALAPPDATA%\KeyMate` manually to remove all data.
- **Rollback:** Windows Installer transactions roll back a failed install/upgrade.

Optional properties: `msiexec /i KeyMate-Setup-x64.msi DESKTOPSHORTCUT=1 STARTUP=1`. Startup invokes `KeyMate.exe --safe`, leaving routing inactive until verified. Default installation enables neither. No signing certificate was supplied; verify with `SHA256SUMS.txt`.

For portable use, extract `KeyMate-Portable-x64.zip` (≈ 3.9 MB; ≈ 8.7 MB extracted) to a user-owned directory and run `KeyMate.exe` (hook DLLs, Hook32Host, Recovery and AutomationHost must stay next to it). No runtime is required: the executables link the C runtime statically and only use the OS-provided Universal CRT. Windows 10/11 x64 desktop is required.

## Building

Requirements: Rust 1.85+ (stable, MSVC toolchain) with targets `x86_64-pc-windows-msvc` and `i686-pc-windows-msvc`, MSVC Build Tools 2022, PowerShell 7, and the .NET SDK only for installing the pinned WiX 5.0.2 tool.

```
rustup target add x86_64-pc-windows-msvc i686-pc-windows-msvc
pwsh ./scripts/build-release-rust.ps1            # -Version (default: workspace version), -SkipBuild, -SkipMsi, -Locked
```

The script runs `cargo build --release --workspace` (x64) and `cargo build --release --target i686-pc-windows-msvc -p keymate-hook -p keymate-hook32host`, stages `dist/portable` with the shipped names (only `KeyMate.exe` plus the hook files; cargo names cannot contain dots, so `keymate_hook.dll` → `KeyMate.Hook64.dll`/`KeyMate.Hook32.dll` and `keymate-hook32host.exe` → `KeyMate.Hook32Host.exe`), checks the ProductVersion, builds `installer/KeyMate.wxs` with WiX 5.0.2 (UI + Util extensions, restored into `.tools`) into `dist/KeyMate-Setup-x64.msi`, zips the portable folder and writes `dist/SHA256SUMS.txt`.

Tests:

- `pwsh ./scripts/test-recovery-rust.ps1` — live watchdog/cursor test (12 checks, report `artifacts/recovery-test-report-rust.json`).
- `pwsh ./scripts/test-installer-rust.ps1 [-OldMsi artifacts/legacy/KeyMate-Setup-x64-0.2.0.msi] [-StaticOnly]` — 6 static MSI table checks plus live per-user install, upgrade from 0.2.0, launch in safe mode, watchdog, uninstall-while-running, startup-entry cleanup and data preservation (report `artifacts/installer-test-report-rust.json`). The live test refuses to run if KeyMate is already installed for the user.
- `pwsh ./scripts/compare-release-size.ps1` — legacy vs Rust sizes (`artifacts/rust-release-compare.json`).
- `cargo deny check` — advisories, licenses, bans (no async runtime), sources (`deny.toml`).

CI (`.github/workflows/release.yml`) runs fmt, clippy `-D warnings`, `cargo test --workspace`, cargo-deny, the release build and the static installer checks on every push to `main`, then publishes a prerelease `build-N` with the MSI, ZIP and `SHA256SUMS.txt`.
