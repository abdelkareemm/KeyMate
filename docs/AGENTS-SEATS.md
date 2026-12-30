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

### Windows and apps: activate, open_url, launch

| Tool | What it does |
|---|---|
| `activate_window` `{hwnd \| title \| process}` | Restores the window if minimized, brings it to the front and points the seat's keyboard at it. Returns the title and, for browsers, the page URL, so no extra snapshot is needed. |
| `minimize_window`, `restore_window` | Same targeting. Minimizing someone else's window is the last resort; prefer `activate_window` on the window you need. |
| `open_url` `{url, browser?}` | Opens an `http://` or `https://` address (default browser, or chrome, msedge, firefox, brave, opera, vivaldi) and returns the new window's handle. |
| `launch` `{app}` | Starts a Start-menu app by name (or notepad, calc, paint) and returns the new window's handle. |

Safety reasoning. These act on the shared desktop exactly as a person at the PC would (raise a window, click a link, open
an app from the Start menu), so they add no capability beyond what a seat's clicks and keys already have, and they are
bounded further:

- **The person keeps priority.** `activate_window`, `open_url` and `launch` take the foreground, so they answer
  `deferred` (nothing changed, try again shortly) when a person typed or clicked in the current foreground window
  within the last 1.5 s. `minimize_window` also defers when a person used the target window.
- **Only web addresses.** `open_url` accepts absolute `http`/`https` URLs without credentials; `file:`, `javascript:`,
  `data:`, `ms-*:`, UNC paths and everything else are refused by the app (not just by the MCP server), so a remote seat
  cannot bypass the check.
- **No paths or command lines.** `launch` takes a plain app name resolved against the built-in list (notepad, calc,
  paint) and the Start-menu shortcuts. Shells and script hosts (cmd, powershell, pwsh, wscript, cscript, mshta,
  regedit, reg, rundll32, wt, bash, msiexec) are never started.
- **Logged.** Every request goes to `seat-actions.log` and the Collaboration page (as "window activate", "window open_url
  scheme://host", "window launch name"); URL paths, queries and the like are never logged. The usual pause, emergency stop,
  approval and rate limit apply.
- **Event-driven wait.** `open_url` and `launch` return as soon as the new window (or a changed title in an existing
  browser window) appears, up to 10 s, then error with "no new window"; there are no fixed sleeps.

macOS uses `open` (URLs and `open -a <app>`) and raises windows with `NSRunningApplication` activate and AXRaise;
`minimize_window` is not available there.

### Fast path: read windows as text (no screenshots)

An agent that screenshots, thinks, clicks and screenshots again spends most of its time on model round trips and
image tokens. KeyMate can instead read a window as a compact **accessibility tree** (Windows UI Automation, macOS
Accessibility) and act on elements by short refs. Prefer these tools; keep `screenshot` for canvas apps and games.

| Tool | Arguments | Notes |
|---|---|---|
| `snapshot` | `hwnd?` / `process?` / `title?`, `max_depth` (24), `max_nodes` (400), `include_offscreen?`, `bounds?` (default true; false drops `@x,y wxh`), `fresh?` (skip the tree cache; it is dropped by UI events and after 2.5 s) | Text tree of the window (default: your keyboard target, else the foreground window). Each interactable element is `[e12] button "Save" disabled @x,y wxh` with role, name, value and state (`checked`, `selected`, `focused`, `expanded`, `disabled`, `readonly`). Invisible, offscreen and empty structural nodes are pruned; browsers add `url=`. |
| `find` | `name?`, `role?`, `limit?`, `bounds?`, `fresh?` (+ window selectors) | Only the matching elements, with refs. Searches up to 3000 nodes. |
| `click_element` | `ref`, `mode?` (`pointer`), `button?`, `count?`, `observe?` | Uses Invoke / Toggle / Select / Expand-Collapse when the element has one, else clicks its centre with your own pointer. Your pointer moves there either way. |
| `type_into` | `ref`, `text`, `clear?`, `enter?`, `mode?` (`keyboard`), `wpm?`, `delay_ms?`, `observe?` | Sets the Value pattern, or focuses the field (UIA focus, no click) and types with your keyboard (always the keyboard in Chrome/Edge/Electron, so the page sees real input). The element's window becomes your keyboard target, so no earlier click is needed, even when other windows cover it. `wpm`/`delay_ms` pace the typing; the default is as fast as the target accepts. `clear` replaces the old text; `enter` submits. Password fields are refused. |
| `select_option` | `ref`, `option` | Picks a dropdown/list item by its visible text. Windows only for now. |
| `scroll_to` / `focus` | `ref` | Scroll into view / point your keyboard at the element. |
| `wait_for` | `name?`, `role?`, `gone?`, `title_contains?`, `url_contains?`, `timeout_ms` (5000) | Polls (every look re-reads the window, never the tree cache; 2 ms pauses for the first 400 ms, then 5 ms backing off to 60 ms) and returns the moment the condition holds. Use instead of sleeping. |
| `batch` | `steps` (1-60), `continue_on_error?`, `bounds?`, `fresh?` (defaults for snapshot/find steps), `observe?` | Runs any tools except `screenshot` in one call: `{"tool":"click_element","ref":"e3"}`, `{"tool":"type_into",...}`, `{"tool":"key",...}`, `{"tool":"wait","ms":200}`. Stops at the first error and reports each step with its time. |

Every action tool accepts `observe`: `"diff"` (what changed) or `"snapshot"` (the new tree), taken as soon as the screen
changes (`observe_timeout_ms`, default 300), so no separate read call is needed.

Refs (`e12`) stay valid until the next `snapshot` (or `find`); refs of unchanged elements
keep their number across snapshots. A stale ref returns `ref e12 is not in the latest snapshot; take a new snapshot`.
Chrome, Edge and Electron only build their accessibility tree after a client asks for it, so the first `snapshot`
of such a window can take about a second; after that it is fast. A person always has priority: element actions that
need the pointer or keyboard answer `deferred` / `paused` exactly like `click` and `type_text`.

Example: log in and search, 3 tool calls instead of about 15:

```json
{"tool": "snapshot", "process": "chrome"}
{"tool": "batch", "observe": "diff", "steps": [
  {"tool": "type_into", "ref": "e4", "text": "ada@example.com"},
  {"tool": "type_into", "ref": "e5", "text": "hunter2", "enter": true},
  {"tool": "wait_for", "name": "Search", "role": "edit", "timeout_ms": 8000},
  {"tool": "type_into", "ref": "e9", "text": "keymate", "enter": true}]}
```

#### Pixel tools

| Tool | Arguments | Notes |
|---|---|---|
| `screenshot` | `x, y, width, height` (optional; default whole virtual screen), `max_width` (default 1600) | PNG image plus the pixel mapping (scale) for coordinates. |
| `move` | `x, y` | Moves the agent's own cursor (physical virtual-screen pixels). |
| `click` | `x?, y?, button` (`left`/`right`/`middle`), `count` (1–3) | Clicking a window also makes it the agent's keyboard target. |
| `drag` | `from_x, from_y, to_x, to_y, button?` | 12 steps; the button is always released. |
| `scroll` | `x?, y?, amount` (notches, negative = down), `horizontal?` | |
| `type_text` | `text`, `wpm?`, `delay_ms?` | Types into the agent's keyboard target. Targets that take posted characters get the whole text at once; windows whose keys need focus swaps (Chrome, Edge, Electron) are brought forward once, typed into in order and handed back (deferred while a person works in the foreground). |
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
* `snapshot` only sees what the app exposes through accessibility; custom-drawn canvases, games and some remote-desktop
  windows are empty, so use `screenshot` there. macOS needs the Accessibility permission for KeyMate.
* `screenshot` uses GDI; protected content (DRM video, some secure UI) appears black.
* The secure desktop (UAC, Ctrl+Alt+Del, lock screen) is out of reach by design.

## Verification

* `cargo test -p keymate-ipc seat` — protocol, rate limiter, base64 and a real-pipe round trip.
* `cargo test -p keymate-mcp` — MCP handshake, tool list, tool dispatch with a fake seat.
* `KeyMate.exe --selftest-seats <report.json> [keymate-e2e.exe]` — live: real router and seat pipe; the agent
  types into one window while a virtual person types into another; agent yields; pause; rate limit; log has no
  text; disconnect removes the seat; emergency stop pauses seats; seats off refuses connections; no stuck keys.
  Hold `artifacts/.live-input.lock`. Report: `artifacts/seat-selftest.json`.

## Element actions on covered windows

`click_element`, `focus` and `type_into` always make the element's window your keyboard target. If a pointer click
is needed and another window is on top of the element, KeyMate brings the target window forward first (after people
using the foreground window had their turn) or answers with an error naming the covering window; a click never lands
in the wrong window. Hidden or offscreen inputs are focused through UI Automation instead of clicked.

## Latency

Typical call times (p50): `status` 1-2 ms, `move` 2-3 ms, `click` at a position about 25 ms, `click_element` about
4 ms, a window-region screenshot about 25 ms, a full 3840x2400 screenshot 120-160 ms (screen read bound). Use
`batch` to put many steps in one call. Measure on your own PC with
`KeyMate.exe --selftest-seats report.json --bench`; the numbers and method are in `docs/PERFORMANCE.md`.
