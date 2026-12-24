# KeyMate

KeyMate lets two or more people use **one Windows 11 desktop at the same time**, each with their own keyboard, mouse, touchpad or touchscreen. Every person gets a coloured, labelled cursor of their own, can point, click, drag and type in a different window than the other people, and normal Windows apps keep working — there is no second login, no virtual machine and no screen splitting unless you ask for it.

> Status (2026-12-24): the shared-desktop router is implemented and passes automated end-to-end tests that use **virtual** test devices. It has **not yet been verified on physical multi-device hardware**. See [PROGRESS.md](PROGRESS.md) and [docs/hardware-verification.md](docs/hardware-verification.md).

## How it works

Windows has exactly one system mouse pointer, one keyboard focus and one foreground window. KeyMate multiplexes them:

- **Mouse / touchpad.** A low-level mouse hook blocks the physical pointer movement; Raw Input (which still reports blocked mouse input together with the device it came from) tells KeyMate which device moved. Each user has a *logical pointer*, drawn as a click-through overlay cursor. When a user clicks, hovers or drags, KeyMate briefly moves the real system pointer to that user's logical position with `SendInput` (a short "hover lease"); while one user drags, another user's clicks are delivered to the window under their own pointer with window messages so they do not break the drag.
- **Keyboard.** Low-level keyboard hooks hide which keyboard a key came from, and blocking a key in a low-level hook also stops Raw Input from reporting it. KeyMate therefore installs a small native global keyboard hook DLL (`KeyMate.Hook64.dll`, plus a 32-bit host for 32-bit apps) that asks KeyMate, per key, what to do. Keys of the user who owns the foreground window pass through natively. Keys of another user are typed into **that user's own focus window** as characters (`WM_CHAR`, using that user's own Shift/Ctrl/Alt state). Ctrl/Alt shortcuts of a background user, and apps that ignore posted characters (modern UWP/WinUI surfaces), use a brief coordinated foreground switch.
- **Fail-open.** If the hook stops getting answers or Raw Input goes silent, the hooks pass input through unchanged. A separate watchdog process restores the system cursors and releases stuck keys/buttons if KeyMate crashes.

Default mode is **shared desktop**: anyone can use any window. Window/app ownership, restricted workspaces, locks and per-app rules are opt-in.

## Honest limitations

- Not yet verified with physical devices (the target is a 2019 MacBook Pro running Windows 11 via Boot Camp plus external USB/Bluetooth devices). Automated tests use virtual devices that inject input with a test marker.
- Windows itself has one focus and one system pointer. Two people cannot drag in two windows at the exact same millisecond; one drag owns the system pointer and the other person's clicks are delivered by message. Hover effects only follow whoever moved last.
- Background typing via `WM_CHAR` works in classic Win32/WinForms/WPF/most Electron/Chromium editors; some apps (games, UWP/WinUI, apps reading raw keyboard state) need the coordinated foreground switch or are monitor-only. IME composition for background users is not supported.
- Precision touchpads that report through the Windows touchpad stack may not identify which device moved (Raw Input gives a zero device handle); such input is treated as "unattributed" and passes through natively.
- Elevated (administrator) windows cannot be driven by a non-elevated KeyMate (Windows UIPI). The secure desktop (Ctrl+Alt+Del, UAC prompts, lock screen) is always plain Windows input.
- Builds are unsigned unless you sign them; SmartScreen may warn.

## Safety and emergency restore

- **Ctrl+Alt+F11** — emergency stop from any keyboard: routing stops, hooks are removed, the normal Windows cursor comes back.
- **Start menu → "Restore normal input"** (`KeyMate.Recovery.exe --recover`) — stops KeyMate, restores the system cursors and releases any stuck Shift/Ctrl/Alt/Win keys or mouse buttons.
- The tray icon menu has **Pause** and **Emergency restore**.
- If KeyMate crashes or hangs for more than 15 seconds, the watchdog (`KeyMate.Recovery.exe --watch`) restores cursors and stuck input automatically and writes `%LOCALAPPDATA%\KeyMate\recovery.log`.
- `KeyMate.exe --safe` starts KeyMate paused (this is how the "Start with Windows" entry launches it).
- `KeyMate.Recovery.exe --reset` moves the configuration aside as a dated backup so the next start uses defaults.

## Build

KeyMate is written in Rust (the original C#/C version is preserved at git tag `legacy-csharp-0.2.0`).
Requirements: Windows 11 x64, Rust 1.85+ with the `i686-pc-windows-msvc` target (32-bit hook), Visual Studio 2022 Build Tools (MSVC linker), PowerShell 7.

```powershell
cargo test --workspace                                   # unit/integration tests (211)
pwsh crates/keymate-hook/stage.ps1 -Profile release      # build + stage 32/64-bit hook next to the binaries
pwsh scripts/build-release-rust.ps1                      # dist/KeyMate-Setup-x64.msi, portable zip, SHA256SUMS.txt
target/release/keymate-e2e.exe --json out.json           # router end-to-end (54 checks, virtual devices; needs KeyMate.TestTarget32.exe from the i686 build of keymate-e2e)
target/release/keymate-e2e.exe --perf                    # router latency/CPU
dist/portable/KeyMate.exe --selftest-routing out.json    # app routing self-test (12 checks)
pwsh scripts/test-recovery-rust.ps1; pwsh scripts/test-installer-rust.ps1
```

Architecture and per-component docs: `docs/rust/` (start with `MIGRATION-CONTRACT.md`, `PARITY.md`, `PERFORMANCE.md`).

## Install and run

- **Installer:** run `dist/KeyMate-Setup-x64.msi` (per-user, installs to `%LOCALAPPDATA%\KeyMate\Application`, no admin rights). It adds Start-menu entries "KeyMate" and "Restore normal input"; uninstalling stops KeyMate and restores input first.
- **Portable:** unzip `dist/KeyMate-Portable-x64.zip` and run `KeyMate.exe`; run `KeyMate.Recovery.exe --recover` to restore input.
- Settings live in `%LOCALAPPDATA%\KeyMate\config.json` (versioned, written atomically, with a `.bak` backup). Typed text, clipboard contents and key state are never written to disk.

Then follow the setup wizard: [docs/user-guide.md](docs/user-guide.md).

## Repository map

| Path | What |
|---|---|
| `crates/keymate-core` | Platform-independent model: profiles, config + migrations, input state engine, conflict/clipboard/shortcut/layout/rules policies |
| `crates/keymate-ipc` | Local named-pipe protocol + SDK client for KeyMate-aware apps |
| `crates/keymate-win32` | Raw Input device discovery, hot-plug, shared-desktop router, system cursors |
| `crates/keymate-hook`, `keymate-hook32host` | Global keyboard hook DLL (x64 + x86) and 32-bit host |
| `crates/keymate-overlay` | Per-user cursor overlays and presentation ink |
| `crates/keymate-app` | `KeyMate.exe` dashboard (egui), tray, emergency hotkey, self-test |
| `crates/keymate-recovery` | `KeyMate.Recovery.exe` recovery tool and watchdog |
| `crates/keymate-uia` | `KeyMate.AutomationHost.exe` UI Automation worker |
| `crates/keymate-sample-whiteboard` | KeyMate-aware sample app |
| `crates/keymate-e2e` | Router end-to-end, perf and compatibility harness |
| `installer/`, `scripts/` | WiX MSI and build/test scripts |

