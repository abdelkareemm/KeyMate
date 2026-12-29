# AI agent seats and remote seats

KeyMate can give an **AI agent** (Claude Code, Codex or any program) its own seat on the shared desktop: its own
coloured cursor, its own keyboard target, and its own clicks and typing — while the people at the PC keep using
their own mice and keyboards at the same time. The same mechanism ("external seats") carries **remote
participants** (see the Remote Desktop page).

Seats are **off by default**.

## How a seat works

* A program connects to the seat pipe `\\.\pipe\KeyMate.Seats.<session id>`. The pipe is ACL'd to the current
  Windows user (same protection as the SDK pipe); other users and other sessions cannot connect.
* Its first message registers a seat with a display name and a kind (`agent` or `remote`). Unless that name was
  remembered, KeyMate shows an **Approve / Deny** prompt. Nothing happens until the person at the PC approves.
* KeyMate creates a person for the seat (`seat-<n>`, its own colour and cursor) and a virtual device
  (`seat-<n>`). Every pointer move, button, wheel and key from the seat is injected with a seat marker in the
  input's extra information (`0x4B53_00nn`). The router treats that input **exactly like a physical device owned
  by the seat's person**: it blocks it in the low-level mouse hook, attributes it through raw input, and routes it
  with the same hover/drag leases and posted / coordinated keyboard delivery as everyone else. The real cursor is
  only borrowed for an instant when a click must be delivered, like for any other person.
* Seats only work while sharing is on. When sharing is off, seat input is refused (it would otherwise go to the
  real cursor and the foreground window).
* When the connection drops, the seat is removed: its held keys and buttons are released and its cursor
  disappears.

## Safety

| Control | Behaviour |
|---|---|
| Collaboration → **Allow AI agents and remote seats** | Off by default. Off closes the pipe and drops every seat. |
| Approval prompt | Every new seat name needs Approve; "Remember this name" skips the prompt next time. Forget names on the Collaboration page. Unanswered prompts expire after 2 minutes (denied). |
| **Pause agents** (tray and Collaboration page) | Refuses all seat input until resumed; in-progress typing stops between characters. |
| **Ctrl+Alt+F11** (emergency stop) | Stops sharing *and* pauses seats. |
| Yield to people | Before an agent clicks or presses a button, KeyMate checks whether a person's pointer was active within 500 ms in the same window; if so the click waits (up to 2 s) until they are idle. |
| Rate limit | 120 actions per second per seat (burst 240); typing costs 1 + characters/10. |
| Limits | At most 6 seats; 4096 characters per type request; KeyMate's own windows cannot be claimed. |
| Action log | `%LOCALAPPDATA%\KeyMate\logs\seat-actions.log` (rotates at 1 MB) and the Collaboration page list actions — clicks with coordinates, keys by virtual-key code, "typed N chars" — **never the typed text**. |
| Screenshots | Only on request of an approved seat, of the user's own desktop, never stored by KeyMate. |

## Connecting Claude Code or Codex (MCP)

`KeyMate.exe --mcp` (the same KeyMate program, started by your agent client) is a stdio [Model Context Protocol](https://modelcontextprotocol.io)
server. It connects to the running KeyMate as an agent seat when its first tool is called.

1. Start KeyMate, turn on sharing, and on **Collaboration** turn on **Allow AI agents and remote seats**.
2. Add the server:

   **Claude Code**

   ```
   claude mcp add keymate -- "%LOCALAPPDATA%\KeyMate\Application\KeyMate.exe" --mcp --name "Claude"
   ```

   **Codex** (`%USERPROFILE%\.codex\config.toml`)

   ```toml
   [mcp_servers.keymate]
   command = 'C:\Users\<you>\AppData\Local\KeyMate\Application\KeyMate.exe'
   args = ["--mcp", "--name", "Codex"]
   ```

   (Use the folder you installed to; the portable build works the same way. On macOS the command is `/Applications/KeyMate.app/Contents/MacOS/KeyMate --mcp`. Older releases shipped a separate `KeyMate.Mcp.exe`; replace it with `KeyMate.exe --mcp`.)
3. When the agent first acts, approve it in KeyMate.

Arguments after `--mcp`: `--name <display name>` (or `KEYMATE_SEAT_NAME`), `--help`, `--version`.

### Tools

| Tool | Arguments | Notes |
|---|---|---|
| `screenshot` | `x, y, width, height` (optional; default whole virtual screen), `max_width` (default 1600) | PNG image plus the pixel mapping (scale) for coordinates. |
| `move` | `x, y` | Moves the agent's own cursor (physical virtual-screen pixels). |
| `click` | `x?, y?, button` (`left`/`right`/`middle`), `count` (1–3) | Clicking a window also makes it the agent's keyboard target. |
| `drag` | `from_x, from_y, to_x, to_y, button?` | 12 steps; the button is always released. |
| `scroll` | `x?, y?, amount` (notches, negative = down), `horizontal?` | |
| `type_text` | `text` | Types into the agent's keyboard target (sent in chunks). |
| `key` | `keys` (e.g. `ctrl+s`, `enter`, `alt+tab`), `repeat?` | Modifiers are always released. |
| `list_windows` | — | Visible top-level windows with handle, title, process and rectangle. |
| `claim_window` | `hwnd` (number or `"0x…"`) | Makes the window the agent's keyboard target without clicking. |
| `status` | — | Agent cursor, keyboard target, whether sharing/paused. |

## Seat API (Rust)

For programs other than the MCP server, use `keymate_ipc::SeatClient` (`crates/keymate-ipc/src/seat_client.rs`):

```rust
let mut c = SeatClient::connect(Duration::from_secs(3))?;           // SeatError::Unavailable when seats are off
let info = c.register("My agent", SeatKind::Agent, Duration::from_secs(120))?; // waits for Approve
c.move_to(800, 400)?;
c.click(SeatButton::Left, 1)?;
c.type_text("hello")?;
c.key(0x0D, true)?; c.key(0x0D, false)?;
let (png, rect, w, h) = c.screenshot(None, Some(1280))?;
c.unregister()?;
```

The wire format is length-prefixed JSON (4-byte little-endian length, then a UTF-8 JSON object
`{"id":n,"op":"move","x":..,"y":..}`); see `crates/keymate-ipc/src/seat.rs` for every request and reply.

## Limits (honest)

* Seats go through the same router as people, so the compatibility matrix applies: Win32 apps get fully
  independent background typing; Chromium / Electron / WPF typing is coordinated (brief foreground switch);
  UWP / elevated windows are monitor-only. Elevated windows never receive seat input (UIPI).
* A seat's clicks briefly borrow the real cursor (as for every person). Hover-only effects in apps follow the
  most recently active person.
* `screenshot` uses GDI; protected content (DRM video, some secure UI) appears black.
* The secure desktop (UAC, Ctrl+Alt+Del, lock screen) is out of reach by design.

## Verification

* `cargo test -p keymate-ipc seat` — protocol, rate limiter, base64 and a real-pipe round trip.
* `cargo test -p keymate-mcp` — MCP handshake, tool list, tool dispatch with a fake seat.
* `KeyMate.exe --selftest-seats <report.json> [keymate-e2e.exe]` — live: real router and seat pipe; the agent
  types into one window while a virtual person types into another; agent yields; pause; rate limit; log has no
  text; disconnect removes the seat; emergency stop pauses seats; seats off refuses connections; no stuck keys.
  Hold `artifacts/.live-input.lock`. Report: `artifacts/seat-selftest.json`.
