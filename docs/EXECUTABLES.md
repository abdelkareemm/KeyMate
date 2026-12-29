# KeyMate programs

KeyMate is **one program**: `KeyMate.exe` on Windows, `KeyMate.app` on macOS. Everything that used to be a separate
executable (the remote viewer, the MCP server, the recovery tool and watchdog, the UI Automation worker and the relay)
is now part of it. Some of those run as a second process of the same executable, started with a command-line mode,
so they keep working when the app's own process crashes or is busy.

| How you start it | What it is |
|---|---|
| `KeyMate.exe` (Start menu → **KeyMate**) | Dashboard, local sharing, remote hosting (**Collaboration → Remote people**) and the **Remote Desktop** page for joining another computer. |
| `KeyMate.exe --connect <host[:port] or relay://...> [--code <code>] [--name <name>]` | Opens KeyMate on the Remote Desktop page and connects (replaces `KeyMate.Remote.exe --connect`). If KeyMate is already running, its window is shown instead and you connect from the page. |
| `KeyMate.exe --mcp [--name N] [--remote A --code C]` | MCP stdio server for AI agent seats, started by your agent client (Claude Code, Codex). See [AGENTS-SEATS.md](AGENTS-SEATS.md). |
| `KeyMate.exe --recover` (Start menu → **Restore normal input**) | Stops KeyMate and restores the normal cursor, keyboard and mouse. All recovery commands: `KeyMate.exe --recovery <command>`; `--recover`, `--restore-input`, `--status` and `--uninstall` also work without the prefix. See [recovery-and-release.md](recovery-and-release.md). |
| `KeyMate.exe --watch ...` | The watchdog. The app starts it of itself as a hidden second process; you never run it. |
| `KeyMate.exe --automation-host` | Short-lived UI Automation worker the app starts and stops for accessibility actions; you never run it. |
| `KeyMate.exe --relay [bind]` | Self-hosted relay for peers behind NAT, on a reachable server. See [relay setup](REMOTE-RELAY.md). |

On macOS the same modes are flags of `/Applications/KeyMate.app/Contents/MacOS/KeyMate`.

## What is still a separate file, and why

| File | Why it cannot be part of KeyMate.exe |
|---|---|
| `KeyMate.Hook64.dll` | The keyboard hook. Windows loads hook code into *other* programs, and it can only load a DLL, not an executable. |
| `KeyMate.Hook32.dll` | The same hook for 32-bit programs. A 32-bit program can only load a 32-bit DLL, and KeyMate.exe is 64-bit. |
| `KeyMate.Hook32Host.exe` | A tiny 32-bit process that installs the 32-bit hook. Windows only installs a 32-bit hook from a 32-bit process. KeyMate starts and stops it; it never runs on its own. |

These three live only in the install folder (`%LOCALAPPDATA%\KeyMate\Application`, or the portable folder) next to
`KeyMate.exe`. They have no shortcuts and are not apps to launch. Keep them beside `KeyMate.exe`. macOS needs none of
them.

## Developer-only programs (never shipped)

| Program | Purpose |
|---|---|
| `keymate-e2e` | Functional, compatibility, isolation, performance and stress checks. |
| `keymate-sample-whiteboard` | SDK demonstration app. |
| `keymate-recovery`, `keymate-automation-host`, `keymate-relay` | Development builds of the recovery, automation-worker and relay modes, for tests (`scripts/test-recovery-rust.ps1`, `cargo test -p keymate-uia`) and for running a relay server without building the app. The release runs the same code inside `KeyMate.exe`. |

Remote audio, file transfer, and arbitrary rich clipboard synchronization are not currently provided. macOS
capabilities differ; see MACOS.md.
