# KeyMate release and recovery

KeyMate runs as the current user. It never installs a driver or service and never elevates. Since 0.2, Shared Desktop routing uses a low-level mouse hook, a global keyboard hook DLL and (optionally) hidden system cursors; all of these are fail-open and repairable as described below. Profiles are logical collaboration identities, not Windows security accounts.

## Recovery

In order of preference:

1. **Ctrl+Alt+F11** or the in-app Emergency restore button.
2. Start menu → KeyMate → **Restore normal input** (runs `KeyMate.Recovery.exe --recover`). Works with any keyboard/mouse because it does not depend on KeyMate.
3. Sign out of Windows — resets hooks and cursors unconditionally.

### `KeyMate.Recovery.exe` commands

| Command | What it does |
|---|---|
| `--recover [--keep-app] [--json]` | Stops every KeyMate.App in the current session (graceful close, then terminate) and any lingering watchdog, kills `KeyMate.Hook32Host.exe`, **always** reloads the system cursor scheme (`SPI_SETCURSORS`) and reports whether `cursor-hidden.marker` existed, injects key-up for any Shift/Ctrl/Alt/Win and mouse-up for any button Windows reports down, deletes the marker and stale heartbeat files. `--keep-app` skips stopping processes. Exit 0 = cursors normal, 1 = cursors still hidden. |
| `--restore-input [--json]` | Cursor restore + stuck-input release only (safe while KeyMate runs). |
| `--status [--json]` | Cursor state (`normal`/`hidden`, measured from the IDC_ARROW mask), marker, KeyMate/Hook32Host process counts, keys/buttons down, heartbeat files. |
| `--watch PID HEARTBEAT START_TICKS` / `--watch PID` | Watchdog (spawned by the app). See below. |
| `--reset` | Preserves `config.json` as a dated backup; next launch uses defaults. Close KeyMate first. |
| `--isolation-status`, `--sandbox OUT.wsb [--clipboard]`, `--self-test` | Isolation helpers and built-in checks. |

Every repair is logged as one line in `%LOCALAPPDATA%\KeyMate\recovery.log` (what was repaired; never typed content).

### Watchdog
The UI launches an independent `KeyMate.Recovery.exe --watch <pid> <heartbeat> <startTicks>`. It validates the exact install-directory path, session, start time and per-user heartbeat filename, so PID reuse cannot redirect it. If the heartbeat is older than 15 s it closes, then terminates, the app. When the app exits **unexpectedly** (non-zero exit code, heartbeat or cursor marker left behind, or stopped as hung) it restores the cursors, releases stuck modifiers/buttons and stops a stray Hook32Host (only if no other KeyMate instance is running). A clean exit triggers no action. Tested live on the development workstation: `scripts/test-recovery.ps1` → `artifacts/recovery-test-report.json` (hidden cursor + injected stuck Right-Shift + decoy Hook32Host restored after `TerminateProcess`; heartbeat form; identity mismatch rejected; hung app stopped; clean exit ignored; manual `--recover` after an unwatched crash).

Hooks themselves cannot outlive the process: Windows removes `WH_MOUSE_LL` and `WH_KEYBOARD` hooks when their owner exits, and Hook32Host exits when its parent does.

Run `KeyMate.App.exe --safe` to open without automatic activation.

## Installation, upgrade and uninstall

The unsigned per-user MSI (`KeyMate-Setup-x64.msi`, version 0.2.0) installs under `%LOCALAPPDATA%\KeyMate\Application` (including `KeyMate.Hook64.dll`, `KeyMate.Hook32.dll`, `KeyMate.Hook32Host.exe`), adds Start menu shortcuts **KeyMate** and **Restore normal input**, and registers normal Windows uninstallation. No administrator rights are needed.

- **Upgrade:** Windows Installer major upgrade (same UpgradeCode). A running KeyMate is closed first (`util:CloseApplication`: WM_CLOSE, terminate after 5 s), and `KeyMate.Recovery.exe --restore-input` runs after the new files are installed.
- **Uninstall:** a running KeyMate is closed, then a deferred custom action runs `KeyMate.Recovery.exe --recover` before files are removed (stops KeyMate, Hook32Host and watchdogs, restores cursors, releases stuck keys). It is best-effort (`Return="ignore"`) and never blocks uninstall. If you prefer, run **Restore normal input** manually before uninstalling.
- **User data:** `%LOCALAPPDATA%\KeyMate\config.json`, its backups and `recovery.log` live outside the payload directory and are **preserved** on upgrade and uninstall. Delete `%LOCALAPPDATA%\KeyMate` manually to remove all data.
- **Rollback:** Windows Installer transactions roll back a failed install/upgrade.

Optional properties: `msiexec /i KeyMate-Setup-x64.msi DESKTOPSHORTCUT=1 STARTUP=1`. Startup invokes `--safe`, leaving routing inactive until verified. Default installation enables neither. No signing certificate was supplied; verify with `SHA256SUMS.txt`.

For portable use, extract `KeyMate-Portable-x64.zip` to a user-owned directory and run `KeyMate.App.exe` (hook DLLs and Hook32Host must stay next to it). The x64 .NET runtime is bundled. Windows 10/11 x64 desktop is required.

## Building

Requirements: .NET 8 SDK and MSVC Build Tools 2022 (for the native hook). From the repository root run `./scripts/build-release.ps1` (`-Version 0.2.0` default; `-SkipNative` to reuse `native/bin`). The script builds `native/build-native.cmd` (x64 + x86 hook DLLs, x86 host), cleans `dist/`, publishes self-contained app/recovery/automation payloads with the version stamped, copies the native binaries and verifies all six executables/DLLs are present, restores pinned WiX 5.0.2 with UI and Util extensions into `.tools`, and builds the MSI, portable ZIP and `SHA256SUMS.txt`.

Tests: `./scripts/test-recovery.ps1` (live watchdog/cursor test) and `./scripts/test-installer.ps1 [-OldMsi older.msi]` (static MSI checks plus live per-user install, upgrade, launch, uninstall-while-running and data-preservation; report in `artifacts/installer-test-report.json`). The live installer test refuses to run if KeyMate is already installed for the user.
