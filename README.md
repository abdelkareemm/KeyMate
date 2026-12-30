# KeyMate

**One desktop, many hands.** KeyMate lets two or more people use **one Windows desktop at the same time**, each with their own keyboard, mouse, touchpad or touchscreen. Everyone gets a coloured, labelled pointer of their own and can point, click, drag and type in a different window from everyone else, while ordinary Windows apps keep working. There is no second login, no virtual machine, and no split screen unless you want one.

<p align="center">
  <img src="docs/media/keymate-demo.gif" alt="Illustration: three people with their own coloured pointers typing into two windows and drawing at the same time" width="720"><br>
  <sub>Illustration of the idea (drawn, not a screen recording). <a href="docs/media/keymate-demo.mp4">Watch the 35-second tour (MP4)</a>, which also shows the real app.</sub>
</p>

> **Development preview (December 2026):** Windows isolation probes and portable tests pass. Native macOS device/TCC testing, physical multi-device hardware and public-network deployment still need validation. Ordinary builds are unsigned; UIAccess is an opt-in signed build. See [PROGRESS.md](PROGRESS.md).

## Highlights

The current development update adds a **Remote Desktop** page inside KeyMate, direct Internet/VPN hosting and an optional self-hosted relay. See [remote connections](docs/REMOTE.md), [relay setup](docs/REMOTE-RELAY.md), and the [executable inventory](docs/EXECUTABLES.md). Internet hosting is opt-in; NAT traversal requires the configured relay or a reachable direct endpoint.

Driverless input isolation, fail-open virtual API snapshots, drag arbitration and overlay recovery are described in [the input architecture](docs/rust/DRIVERLESS-INPUT.md). The macOS preview and its native verification requirements are documented in [macOS support](docs/MACOS.md).

| | |
|---|---|
| ![Overview page](docs/media/overview-dark.png) | **See who is sharing.** The Overview shows each person, their devices, whether their pointer is active and which window they are typing into. A large **Start shared desktop** button starts sharing and **Ctrl+Alt+F11** stops it from any keyboard. |
| ![First-run setup](docs/media/setup-wizard.png) | **Set up in a minute.** The first-run setup asks who is sharing the PC, then has each person move their mouse and press a key to claim their devices, choose a colour and try a live isolation test. Nothing you type is kept. |
| ![People page](docs/media/people.png) | **Your own pointer.** Each person has a colour (with a contrast check), a name label, pointer size, shape, speed, scroll speed, trails and click ripples. Profiles can be exported and imported. |
| ![Devices page](docs/media/devices.png) | **Every device belongs to someone.** Assign each mouse, touchpad and keyboard by picking a person and using the device. Hot-plugged and reconnected devices keep their owner. |
| ![Collaboration page](docs/media/collaboration.png) | **Work together.** A shared note where everyone types at once with their own caret, per-person clipboards, and optional **AI agent seats** (Claude Code, Codex and others via `KeyMate.exe --mcp`) and **remote seats** on your local network. They are off until you allow them, and each new connection asks you first. |
| ![Diagnostics in the light theme](docs/media/diagnostics-light.png) | **Light and dark themes, honest diagnostics.** Router and hook counters, input-service health, device counts, memory and CPU are shown live, and you can export a report. Diagnostics never contain typed text. |

### What you can do

- **Shared desktop (default):** anyone can use any window, and two people can type into two different windows at the same time. When one person drags, the others can still click.
- **Same app together:** two people can work in different parts of the same app where the app allows it. See the [compatibility matrix](docs/compatibility.md).
- **Workspaces (optional):** layouts include side by side, top and bottom, one monitor each, and presenter and audience. You can also keep a pointer inside its own region.
- **Presentation mode:** presenters get pointers, a laser and ink, and clicks never reach the apps underneath.
- **Per-person clipboards:** each person's Ctrl+C and Ctrl+V use their own clipboard, and you can pass a copy to someone else.
- **Find my pointer:** tap Ctrl twice on your own keyboard and only your pointer pulses and shows your name.
- **Per-person shortcuts:** shortcuts can be set per person, and KeyMate warns when one clashes with a Windows shortcut.
- **AI agent seats:** an AI agent gets its own pointer and keyboard, waits while a person is using the same window, is rate-limited and can be paused from the tray. Agents read windows as a compact accessibility tree (`snapshot`) and act on elements by ref, chaining steps with `batch`, instead of screenshotting every step. See [docs/AGENTS-SEATS.md](docs/AGENTS-SEATS.md).
- **Remote participants:** someone on your local network joins with a 6-digit code over an encrypted screen stream, after you approve them. See [docs/REMOTE.md](docs/REMOTE.md).
- **Safe by design:** emergency stop, a watchdog that restores input after a crash, a Start-menu "Restore normal input" entry, safe mode, and automatic pausing before sleep or lock.

## Install

1. Download `KeyMate-Setup-x64.msi` (or the portable zip) from the latest release, and check it against `SHA256SUMS.txt`.
2. Run the installer. It installs per user, so you don't need admin rights. It adds the Start-menu entries **KeyMate** and **Restore normal input**.
3. Start KeyMate and follow the setup. The full guide is in [docs/user-guide.md](docs/user-guide.md).

Uninstalling stops KeyMate and restores normal input first. Your settings in `%LOCALAPPDATA%\KeyMate` are kept.

### macOS

macOS builds are published next to the Windows ones in every release. They come from the same source code, and the app has the same pages, settings and behaviour.

1. Download `KeyMate-macOS-universal.dmg` (or `KeyMate-macOS-universal.zip`) and check it against `SHA256SUMS.txt`. One build runs on both Apple silicon and Intel Macs, macOS 11 or later.
2. Open the DMG and drag **KeyMate** to **Applications**. Joining another computer is the **Remote Desktop** page inside KeyMate; there is no second app.
3. The build is ad-hoc signed and **not notarized**, so Gatekeeper blocks it the first time. Right-click (or Control-click) the app, choose **Open**, then **Open** again. Or run `xattr -dr com.apple.quarantine /Applications/KeyMate.app` in Terminal.
4. In **System Settings → Privacy & Security**, give KeyMate the permissions it asks for:
   - **Accessibility**, so it can move the pointers, click and type for each person.
   - **Input Monitoring**, so it can tell which keyboard or mouse each person is using.
   - **Screen Recording**, only if you let people join from another computer. KeyMate needs it to send the screen.

   macOS applies a new permission only after KeyMate restarts.

The emergency restore shortcut on a Mac is **Ctrl+Option+F11**. Settings are kept in `~/Library/Application Support/KeyMate`. You can delete the app to remove it.

**Remote between Windows and Mac.** A Windows PC can join a Mac and a Mac can join a Windows PC: the remote protocol uses the same key codes and screen coordinates on both systems. By default the viewer's shortcut key is matched to the host's, so ⌘C on a Mac copies on a Windows host and Ctrl+C on Windows copies on a Mac. To send modifiers by physical position, turn off **⌘ works as Ctrl** (or **Ctrl works as ⌘**) in the viewer's status bar. If the two computers run incompatible KeyMate versions, the viewer shows a message saying which one to update. It never connects halfway. See [docs/REMOTE.md](docs/REMOTE.md).

The macOS backend is newer than the Windows one, and its hardware coverage is listed in [docs/compatibility.md](docs/compatibility.md). If a macOS release asset is missing from a build, the Mac CI job failed for that build, and the Windows assets were published without it.

## Updates

KeyMate checks GitHub for a newer build (30 seconds after start, then every 6 hours, or **Settings > Updates > Check for updates**), shows the release notes and installs it when you press **Install now**. Updates are Ed25519-signed and SHA-256 checked before anything is installed. On macOS every build is signed with the same identity so the privacy permissions survive updates (one last re-grant is needed the first time). Details and caveats: [docs/UPDATES.md](docs/UPDATES.md).

## How it works

Windows has exactly one system mouse pointer, one keyboard focus and one foreground window. KeyMate multiplexes them:

- **Mouse / touchpad.** A low-level mouse hook blocks the physical pointer movement; Raw Input (which still reports blocked mouse input together with the device it came from) tells KeyMate which device moved. Each user has a *logical pointer*, drawn as a click-through overlay cursor. When a user clicks, hovers or drags, KeyMate briefly moves the real system pointer to that user's logical position with `SendInput` (a short "hover lease"); while one user drags, another user's clicks are delivered to the window under their own pointer with window messages so they do not break the drag.
- **Keyboard.** Low-level keyboard hooks hide which keyboard a key came from, and blocking a key in a low-level hook also stops Raw Input from reporting it. KeyMate therefore installs a small native global keyboard hook DLL (`KeyMate.Hook64.dll`, plus a 32-bit host for 32-bit apps) that asks KeyMate, per key, what to do. Keys of the user who owns the foreground window pass through natively. Keys of another user are typed into **that user's own focus window** as characters (`WM_CHAR`, using that user's own Shift/Ctrl/Alt state). Ctrl/Alt shortcuts of a background user, and apps that ignore posted characters (modern UWP/WinUI surfaces), use a brief coordinated foreground switch.
- **Fail-open.** If the hook stops getting answers or Raw Input goes silent, the hooks pass input through unchanged. A separate watchdog process restores the system cursors and releases stuck keys/buttons if KeyMate crashes.

Default mode is **shared desktop**: anyone can use any window. Window/app ownership, restricted workspaces, locks and per-app rules are opt-in.

## Honest limitations

- Not yet verified with physical devices (the target is a 2019 MacBook Pro running Windows 11 via Boot Camp plus external USB/Bluetooth devices). Automated tests use virtual devices that inject input with a test marker.
- Windows itself has one focus and one system pointer. Two people cannot drag in two windows at the exact same millisecond; one drag owns the system pointer and the other person's clicks are delivered by message. Hover effects only follow whoever moved last.
- Background typing via `WM_CHAR` works in plain Win32 and WinForms apps, Notepad, Windows Terminal and Explorer. WPF apps and Chromium/Electron apps (Edge, Chrome, VS Code) are briefly brought to the front to receive each burst of typing (coordinated delivery). Games, UWP/WinUI apps and apps that read raw keyboard state need the coordinated foreground switch or are monitor-only. IME composition for background users is not supported. See [docs/compatibility.md](docs/compatibility.md).
- Precision touchpads that report through the Windows touchpad stack may not identify which device moved (Raw Input gives a zero device handle); such input is treated as "unattributed" and passes through natively.
- Elevated (administrator) windows cannot be driven by a non-elevated KeyMate (Windows UIPI). The secure desktop (Ctrl+Alt+Del, UAC prompts, lock screen) is always plain Windows input.
- Builds are unsigned unless you sign them; SmartScreen may warn.

## Safety and emergency restore

- **Ctrl+Alt+F11** — emergency stop from any keyboard: routing stops, hooks are removed, the normal Windows cursor comes back.
- **Start menu → "Restore normal input"** (`KeyMate.exe --recover`) — stops KeyMate, restores the system cursors and releases any stuck Shift/Ctrl/Alt/Win keys or mouse buttons.
- The tray icon menu has **Pause** and **Emergency restore**.
- If KeyMate crashes or hangs for more than 15 seconds, the watchdog (a hidden second `KeyMate.exe --watch` process) restores cursors and stuck input automatically and writes `%LOCALAPPDATA%\KeyMate\recovery.log`.
- `KeyMate.exe --safe` starts KeyMate paused (this is how the "Start with Windows" entry launches it).
- `KeyMate.exe -dev` (or `--dev`) opens a developer console with a live log: startup, devices connecting and who they belong to, each person's pointer and typing target, sharing on/off, router counters and errors. The same log goes to `%LOCALAPPDATA%\KeyMate\logs\dev.log` (`~/Library/Application Support/KeyMate/logs/dev.log` on a Mac, where `KeyMate.app/Contents/MacOS/KeyMate -dev` shows it in Terminal). A normal launch opens no terminal. Typed characters are never logged.
- `KeyMate.exe --recovery --reset` moves the configuration aside as a dated backup so the next start uses defaults.

## Build

KeyMate is written in Rust (the original C#/C version is preserved at git tag `legacy-csharp-0.2.0`).
Windows requirements: Windows 11 x64, Rust 1.93 (pinned in rust-toolchain.toml) with the `i686-pc-windows-msvc` target (32-bit hook), Visual Studio 2022 Build Tools (MSVC linker), PowerShell 7.

```powershell
cargo test --workspace                                   # unit/integration tests (260+)
pwsh crates/keymate-hook/stage.ps1 -Profile release      # build + stage 32/64-bit hook next to the binaries
pwsh scripts/build-release-rust.ps1                      # dist/KeyMate-Setup-x64.msi, portable zip, SHA256SUMS.txt
target/release/keymate-e2e.exe --json out.json           # router end-to-end (60 checks, virtual devices; needs KeyMate.TestTarget32.exe from the i686 build of keymate-e2e)
target/release/keymate-e2e.exe --perf                    # router latency/CPU
dist/portable/KeyMate.exe --selftest-routing out.json    # app routing self-test (12 checks)
target/release/keymate-e2e.exe --stress out.json --minutes 1   # stress suite (needs an otherwise idle desktop)
pwsh scripts/test-recovery-rust.ps1; pwsh scripts/test-installer-rust.ps1
```

macOS (on a Mac with Xcode command-line tools and the same pinned Rust):

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo test --workspace                 # crates that build on macOS
scripts/build-release-macos.sh         # dist/KeyMate-macOS-universal.dmg, .zip, SHA256SUMS-macOS.txt
```

Architecture and per-component docs: `docs/rust/` (start with `MIGRATION-CONTRACT.md`, `PARITY.md`, `PERFORMANCE.md`).

## Install and run (details)

- **Installer:** run `dist/KeyMate-Setup-x64.msi` (per-user, installs to `%LOCALAPPDATA%\KeyMate\Application`, no admin rights). It adds Start-menu entries "KeyMate" and "Restore normal input"; uninstalling stops KeyMate and restores input first.
- **Portable:** unzip `dist/KeyMate-Portable-x64.zip` and run `KeyMate.exe`; run `KeyMate.exe --recover` to restore input.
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
| `crates/keymate-recovery` | Recovery modes and watchdog (`KeyMate.exe --recover`, `--watch`) |
| `crates/keymate-uia` | UI Automation worker (`KeyMate.exe --automation-host`) |
| `crates/keymate-sample-whiteboard` | KeyMate-aware sample app |
| `crates/keymate-e2e` | Router end-to-end, perf and compatibility harness |
| `crates/keymate-mcp` | MCP server for AI agent seats (`KeyMate.exe --mcp`) |
| `crates/keymate-remote` | Encrypted screen stream, the Remote Desktop viewer page and the relay (`KeyMate.exe --relay`) |
| `installer/`, `scripts/` | WiX MSI and build/test scripts |
| `docs/media/` | README screenshots and demo video |


Changes per release: [CHANGELOG.md](CHANGELOG.md). Testing guide: [docs/TESTING.md](docs/TESTING.md).
