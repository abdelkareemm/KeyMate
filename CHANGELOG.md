# Changelog

This file lists the changes in each KeyMate release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

Every push to `main` also publishes an automatic prerelease named **KeyMate &lt;version&gt; build N**. Its "What's new" section lists the commits since the previous build, followed by the section of this file for that version. The notes are made by `scripts/release-notes.ps1`.

Builds are unsigned. None of these releases has been verified with physical multi-device hardware yet. See [docs/hardware-verification.md](docs/hardware-verification.md).

## [Unreleased]

### Automatic updates
- KeyMate checks GitHub for new builds (about 30 s after start, every 6 h, or from Settings), asks, verifies an Ed25519-signed manifest and the SHA-256 of the download, and installs it on Windows (installer or portable copy, with rollback) and macOS (in place). See [docs/UPDATES.md](docs/UPDATES.md).
- macOS builds are signed with one stable self-signed identity so permissions persist across updates. The first update to this version needs one last permission re-grant.
- The MSI version is now `major.minor.<build>` so every build upgrades the previous one.

### One program on each system
- KeyMate is now a single program: `KeyMate.exe` on Windows and `KeyMate.app` on macOS. The separate `KeyMate.Remote.exe` / *KeyMate Remote.app* viewer, `KeyMate.Mcp.exe`, `KeyMate.Recovery.exe`, `KeyMate.AutomationHost.exe` and `KeyMate.Relay.exe` are gone; their code runs inside KeyMate. Upgrading removes the old files and the *KeyMate Remote* Start menu shortcut.
- Join another computer from the **Remote Desktop** page, or start `KeyMate.exe --connect <address> --code <code>`.
- AI agents: `claude mcp add keymate -- "%LOCALAPPDATA%\KeyMate\Application\KeyMate.exe" --mcp --name "Claude"` (replace any `KeyMate.Mcp.exe` entry). On macOS use `/Applications/KeyMate.app/Contents/MacOS/KeyMate --mcp`.
- Recovery: Start menu → *Restore normal input* now runs `KeyMate.exe --recover`; every former recovery command works as `KeyMate.exe --recovery <command>`. The crash watchdog is a hidden second process of `KeyMate.exe`, so it still restores input when the app crashes.
- The relay server is `KeyMate.exe --relay [bind]`.
- Still separate on Windows, inside the install folder only: `KeyMate.Hook64.dll`, `KeyMate.Hook32.dll` and `KeyMate.Hook32Host.exe`. Windows loads hooks into other programs, which needs a DLL, and 32-bit programs need 32-bit code. See [docs/EXECUTABLES.md](docs/EXECUTABLES.md).

### Windows and macOS releases
- Every release now ships `KeyMate-macOS-universal.dmg` and `.zip` (Apple silicon and Intel, macOS 11+) next to the Windows MSI and portable zip, with one combined `SHA256SUMS.txt`. The Mac apps are ad-hoc signed and not notarized; see the README for the first-open steps and permissions.
- Remote sessions work between Windows and macOS in both directions. Remote protocol version 2 tells each side the other's OS, negotiates the version so mismatched builds are refused with a message naming which side to update, and still accepts version 1 viewers.
- The viewer matches shortcut keys across systems by default (⌘C on a Mac copies on a Windows host, Ctrl+C on Windows copies on a Mac); a status-bar switch sends modifiers by physical position instead.

## [0.4.0] - 2026-12-27

### Driverless input and remote desktop preview

- Added shared capture, semantic routing and overlay contracts, drag ownership and timeout release.
- Added x64/x86 Windows cursor, focus and modifier API detours with per-thread shared snapshots, 100 ms stale-state passthrough, panic/SEH containment and alias-aware trampolines.
- Added background semantic click routing and RangeValue automation while preserving physical drags.
- Added overlay foreground/reorder monitoring, a 300 ms recovery watchdog, and display/session surface recovery.
- Added opt-in signed UIAccess packaging and development certificate instructions.
- Added the native macOS backend preview, permission diagnostics, selective external-device capture, AX/PID routing, overlays and verification tooling. Native hardware validation remains required.
- Added remote connections inside the main app, opt-in direct Internet/VPN hosting and an optional self-hosted relay. Pairing and host approval remain required.
- Documented helper executables and standalone tools.

### Added
- **Find my pointer.** If you lose your pointer among the others, tap **Ctrl** twice quickly on your own keyboard. Your pointer pulses with rings and shows your name for about a second, and nobody else's pointer changes.
  - Ctrl used in a shortcut, held down or pressed with a click never triggers it.
  - **Find pointer** on the People page pulses one person's pointer.
  - **Find pointers** on the Overview page and **Show everyone's pointer** in the tray pulse every pointer.
  - You can turn it off in Settings, or bind it to a personal shortcut.

### Changed
- The README now has screenshots of the app, a short demo video and an animated preview.
- Each automatic release now has a title and a "What's new" description. The CI runner identity diagnostic step has been removed.
- `deny.toml` now accepts the permissive IJG licence used by `jpeg-encoder`.
- `deny.toml` also ignores RUSTSEC-2026-0620, with the reason written next to it. The bug is in the AVX-512 backend of curve25519-dalek 4.x, which is only built with a nightly compiler, and KeyMate is built with the pinned stable 1.93.0 toolchain.

## [0.3.0] - 2026-12-24

The whole app has been rewritten in Rust. It is faster, much smaller and uses less memory. It also adds per-person clipboards, a first-run setup, AI agent seats and remote participants.

### Added
- **First-run setup.** Name the people sharing the PC. Each person then claims their devices by moving their own mouse and pressing a key on their own keyboard, and picks a colour. Before sharing turns on, a live check confirms that each person's input stays separate. You can open it again from **Run setup** on the Overview page.
- **Per-person clipboards.** Each person's Ctrl+C, Ctrl+X and Ctrl+V use their own clipboard on the shared desktop. On the Collaboration page you can see who has copied what and send a copy to someone else. You can also keep one shared Windows clipboard, or turn clipboard access off.
- **AI agent seats.** Programs such as Claude Code or Codex connect through `KeyMate.Mcp.exe`, a stdio MCP server, and get their own pointer and keyboard. Seats are off by default.
  - You approve each new agent by name.
  - An agent waits while a person is using the same window.
  - Each seat is limited to 120 actions per second.
  - You can pause agents from the tray or the Collaboration page, or with Ctrl+Alt+F11.
  - The action log records counts, never the text that was typed.
  - See [docs/AGENTS-SEATS.md](docs/AGENTS-SEATS.md).
- **Remote participants.** Someone on the same local network joins with a 6-digit pairing code. They see an encrypted screen stream in `KeyMate.Remote.exe`, and their input arrives as their own seat. You approve each person and choose their permission level, and you can remove them at any time. See [docs/REMOTE.md](docs/REMOTE.md).
- **Stress suite** (`keymate-e2e --stress`).
  - It covers mouse bursts with 1, 2 and 4 mice, four people typing at once, 200 simultaneous button presses, 100 unplug and reconnect cycles, window churn, 200 start/stop cycles, a removed monitor, and a 30-minute run with nothing else on the desktop.
  - It passed 22 of 22 checks.
  - In the 30-minute run no key was lost and memory and handle counts did not grow.
- **Sleep and lock handling.** Sharing stops before the PC sleeps or locks, so the lock screen always gets normal input. After waking from sleep, sharing restarts by itself. After a lock, KeyMate asks before it restarts sharing.
- **Compatibility probe.** A probe tests eleven apps for independent and coordinated typing, including Win32 EDIT (x64 and x86), Notepad, Windows Terminal, Explorer, WPF, Edge, Chrome and VS Code.
- `KEYMATE_TRACE=<file>` writes a log of each routing decision. It is off by default.
- `docs/TESTING.md` explains how to run every test.

### Changed
- The rewrite covers the core, input router, keyboard hook (x64 and x86), app, pointer overlays, recovery tool, UI Automation worker, installer and CI. The earlier C# version is kept at the git tag `legacy-csharp-0.2.0`.
- Speed and size compared with 0.2.0:

  | | 0.2.0 | 0.3.0 |
  |---|---|---|
  | Keyboard decision, average | 71 µs | 23 µs |
  | Mouse handling | 36 µs | 4.7 µs |
  | Routing memory | 57 MB | 10 MB |
  | Startup | 1.7 s | 0.25–0.6 s |
  | Installer | 60 MB | about 7 MB |

  See [docs/rust/PERFORMANCE.md](docs/rust/PERFORMANCE.md).
- The router wakes up for mouse input at most once per millisecond. With two people sharing, the router now uses about 5% of one CPU core instead of about 10%.
- Several router behaviours changed:
  - Switching the foreground window runs on its own thread.
  - Every key that is already on its way is delivered before the foreground moves back.
  - Each queued key remembers whether Shift, Ctrl and Alt were held when it was pressed.
  - Coordinated shortcuts such as Ctrl+V always send their Ctrl press.
- The layout handles small windows (down to 900×560), 150% display scaling, and names up to 50 characters. The setup window now dims the page behind it.

### Fixed
- Programs that use the SDK can now connect when KeyMate runs as an elevated administrator. The pipe now names the current user as its owner, where it used to name the Administrators group.
- A key released after the foreground window moved is now sent to the window that received the key press.

## [0.2.0] - 2026-12-24

The last C# release. It is kept at the git tag `legacy-csharp-0.2.0`.

### Added
- Input routing on the shared desktop: each person types into their own window and has their own pointer on the same desktop.
- The recovery tool and watchdog restore the system cursors and release keys and buttons left held down.
- The installer has a Start-menu entry, **Restore normal input**, and restores normal input before it uninstalls.

[Unreleased]: https://github.com/abdelkareemm/KeyMate/compare/build-20...HEAD
[0.3.0]: https://github.com/abdelkareemm/KeyMate/compare/legacy-csharp-0.2.0...build-20
[0.2.0]: https://github.com/abdelkareemm/KeyMate/releases/tag/legacy-csharp-0.2.0
