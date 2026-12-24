# KeyMate — future implementations

Ideas queued for after the Rust migration reaches full parity. Not implemented yet; each needs its own design and security review.

## Requested by the owner

### 1. Remote participants (network seats)
Let a person on a different computer join a KeyMate host and use the shared desktop as if they had a local mouse and keyboard.
- Host streams the desktop (Windows.Graphics.Capture / Desktop Duplication → hardware H.264/HEVC/AV1 via Media Foundation) to the remote viewer; viewer sends input events back.
- Remote input enters the router as a **virtual device** owned by that remote user, so it gets its own colored cursor, keyboard target and conflict rules exactly like a local device (the router already supports virtual devices via the injected-marker path used by tests).
- Transport: QUIC or WebRTC (NAT traversal), end-to-end encryption, per-session pairing code, host-side consent prompt, per-user permission levels (view only / pointer only / full), instant kick, visible "remote user connected" indicator.
- Audio and clipboard optional, off by default.
- Rust client for Windows first; browser viewer later.

### 2. AI agent seats (Codex, Claude Code, other computer-use agents)
Give an AI agent its own cursor and keyboard target so it can work on the same desktop while people keep using theirs.
- Agent connects over the local IPC/SDK (keymate-ipc) or an MCP server exposed by KeyMate, and is registered as a virtual device + user ("Agent" profile with its own color and label).
- Tools: screenshot (whole desktop or its claimed window), move/click/drag/scroll its own pointer, type into its own keyboard target, list windows, claim a window.
- Safety: agent seat is off by default; user approves each connection; configurable scope (only specific apps/windows, never elevated windows or password fields); rate limits; everything the agent does is shown live with its own cursor; one-key global pause for all agents (separate from the human emergency stop); action log of what the agent clicked/typed (stored locally, user-visible, and clearly separate from the no-keylogging rule for humans).
- Agent pointer never steals the human's drag or hover lease; agents yield to humans in conflict arbitration.

## Other good additions

- **Per-user audio routing**: send each app's audio to the headset of the user who owns it (Windows per-app audio endpoint API).
- **Per-user clipboard UI**: visible clipboard history per user, explicit "pass to Bob" action.
- **Gamepad / controller seats**: XInput/GameInput devices assignable to users, mapped to a virtual pointer or passed to games.
- **Pen and multi-touch screen ownership**: touchscreen regions assigned per user; pen pressure routed to the owner's app.
- **Session recording and replay** of cursor activity (not keystrokes) for teaching/review.
- **Turn-taking mode** for apps that are not multi-user-safe: queue, timer, "request control" button.
- **Per-user virtual desktops / monitors**: pin a user to one monitor or a Windows virtual desktop.
- **Profiles that follow devices**: recognize a person's own mouse/keyboard on any KeyMate machine and load their color and settings.
- **Accessibility seats**: dwell click, sticky keys and pointer acceleration per user, independent of system-wide settings.
- **Plugin API** for app-specific compatibility adapters (e.g., multi-caret in code editors, per-user selection in whiteboards).
- **Code signing and Microsoft Store / winget distribution**.
- **Telemetry-free crash reporter**: local minidumps with a one-click "export diagnostics" bundle.
