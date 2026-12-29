# KeyMate SDK (protocol v1)

KeyMate makes ordinary Windows apps usable by several people at once, but a normal app still has one focus, one
caret and one mouse capture. A **KeyMate-aware app** goes further: it receives every user's pointer, buttons, wheel and
keys *separately*, so each person gets their own cursor, selection and caret inside the same window.

| Piece | Path |
|---|---|
| Client library (Rust crate `keymate-ipc`) | `crates/keymate-ipc/src/client.rs` (`KeyMateClient`, `KeyMateClientOptions`, `ClientEvent`), protocol types in `crates/keymate-ipc/src/protocol.rs` |
| App-side server | `crates/keymate-ipc/src/server.rs` (`SdkServer`), hosted by `crates/keymate-app/src/sdk.rs` |
| Sample app (multi-user whiteboard) | `crates/keymate-sample-whiteboard/` |
| Tests (framing, serialization, loopback, security) | `crates/keymate-ipc/tests/sdk_tests.rs`, `crates/keymate-sample-whiteboard/tests/sdk_pipe.rs` (`cargo test -p keymate-ipc -p keymate-sample-whiteboard`) |

Any language can use the SDK by speaking the protocol below over the named pipe; `keymate-ipc` is the reference client.

## Quick start (Rust)

```rust
use keymate_ipc::{ClientEvent, KeyMateClient, KeyMateClientOptions};

let options = KeyMateClientOptions { app_name: "My editor".into(), ..Default::default() }; // claim_input: true
let client = KeyMateClient::new(options, |ev| match ev {
    ClientEvent::PointerMoved(p) => move_cursor(p.user.as_deref(), p.x, p.y), // physical screen pixels
    ClientEvent::PointerLeft(user) => hide_cursor(user),
    ClientEvent::Button(b) if b.down => place_caret(b.user.as_deref(), b.x, b.y),
    ClientEvent::Key(k) if k.down => match &k.text {
        Some(t) => insert(k.user.as_deref(), t),
        None => command(k.user.as_deref(), k.vk, k.mods),
    },
    _ => {}
})?;
client.start();
// ...
client.stop(); // dropping the client also stops it
```

The handler runs on the client's own thread, so keep it short and forward events to your UI thread (the sample sends
them over a channel and wakes its window), or use `KeyMateClient::with_channel(options)` to get a `Receiver<ClientEvent>`.
The client connects lazily and reconnects automatically (`reconnect_delay`, default 1 s; after a refusal
`denied_retry_delay`, default 10 s). Use `client.is_connected() && client.routing_active()` to decide whether to use
KeyMate input or ordinary input: when KeyMate is not running, or shared-desktop routing is off, keep handling normal
mouse/keyboard events (the sample does exactly this). Users: `client.users()` (`SdkUser { id, name, color }`, colour
"#RRGGBB") and `ClientEvent::UsersChanged`. `client.focused_users()` / `ClientEvent::FocusChanged`: whose keyboard
currently types into your app.

Build and run the sample: `cargo run -p keymate-sample-whiteboard --release`. Drag to draw, click and type to write,
Backspace/Enter/Escape edit, Ctrl+Z undoes *your own* last item, right-click removes your item under the pointer — all
independently per user. Set `KEYMATE_SDK_PIPE` to point it at a different pipe (tests do this).

## Privacy and permission model

KeyMate's rules (local only, no telemetry, never log typed text, least privilege) apply to the SDK:

* **Opt-in.** Nothing listens until KeyMate's "Allow KeyMate-aware apps" setting starts `SdkServer` (off by default).
  KeyMate can additionally refuse individual apps (`SdkServerOptions::authorize`) and lists connected apps (`SdkServer::clients`).
* **Local and per user.** Named pipe `\\.\pipe\KeyMate.Sdk.<WindowsSessionId>`. Its ACL allows only the current user
  and explicitly denies NETWORK logons; clients from another Windows session are refused; the client library checks that the pipe
  is owned by the current user before talking to it (so it never talks to a pipe squatted by another account).
* **Identity from the OS.** The app is identified by the pipe's OS-reported client process ID
  (`GetNamedPipeClientProcessId`); the `pid` in `hello` is ignored.
* **Need to know.**
  * Pointer and wheel events of a user go only to the process owning the window under that user's pointer. After a
    press in your window you keep receiving that user's pointer and the release (implicit capture), like Windows.
  * Key events of a user go only to the process owning that user's keyboard target (the window the user last clicked
    via KeyMate; if they have none, the foreground window). When the target moves to another app you get key-ups for
    the keys still held and `focus has=false`; nothing more.
  * Every app sees the user list (id, display name, colour) and the routing state — nothing else.
* **No logging of input.** The server keeps only per-user *held-key* state (to give each user their own
  Shift/Ctrl/Alt/Caps). Text is produced per key and written only to the owning app's pipe; status/diagnostic lines
  contain app names and connection events only.
* **Bounded.** Max 16 apps, 64 KiB frames, 5 s hello timeout; an app that stops reading (4096 queued frames) is
  disconnected instead of growing memory.

## Protocol

Frame = 4-byte little-endian payload length (1..65536) + UTF-8 JSON object whose **first** property is `"t"` (type).
Property names are camelCase; unknown types and unknown properties must be ignored.

Client → KeyMate

| t | Fields | Meaning |
|---|---|---|
| `hello` | `protocol` (1), `app` (≤128 chars), `pid`, `claim` | Must be first, within 5 s. |
| `claim` | `enabled` | The app handles KeyMate per-user input itself (see *Double delivery*). |
| `ping` | `id` | Answered by `pong`. |
| `bye` | | Clean disconnect. |

KeyMate → client

| t | Fields | Meaning |
|---|---|---|
| `welcome` | `protocol`, `serverPid`, `session`, `routing`, `clientId`, `clientPid` | Hello accepted. |
| `denied` | `reason` | Refused (protocol, session, policy, too many apps); pipe closes. Client retries after 10 s. |
| `state` | `routing` | Shared-desktop routing started/stopped. Stopping releases everything the app held. |
| `users` | `users[]` of `{id,name,color}` | Full user list (on connect and on change). |
| `pointer` | `user`, `x`, `y`, `buttons`, `inside` | Physical screen pixels. `inside:false` once when the pointer leaves your windows. `buttons` bits: Left 1, Right 2, Middle 4, X1 8, X2 16. |
| `button` | `user`, `button` (`left`/`right`/`middle`/`x1`/`x2`), `down`, `x`, `y` | |
| `wheel` | `user`, `delta` (120 per notch), `horizontal`, `x`, `y` | |
| `focus` | `user`, `has` | The user's keyboard target entered/left your windows. |
| `key` | `user`, `vk`, `scan`, `down`, `repeat`, `extended`, `mods`, `text?` | `vk` is side-specific for Shift/Ctrl/Alt (0xA0–0xA5). `mods` bits: Shift 1, Ctrl 2, Alt 4, Win 8, CapsLock 16 — the user's *own* state. `text` = character(s) this key produces for this user with the target window's keyboard layout; absent for non-text keys, Ctrl shortcuts and plain Alt+key (present for AltGr). Dead keys are not composed. |

Coordinates: convert with `ScreenToClient` (Win32) or your UI toolkit's equivalent; declare Per-Monitor V2 DPI awareness
(the sample calls `SetProcessDpiAwarenessContext`) so conversion is exact on every monitor.

## Double delivery and router integration

KeyMate's router also delivers each user's input to Windows normally (system pointer for one user, posted messages
or native input for others). A KeyMate-aware app therefore ignores ordinary mouse/keyboard input while it is connected
and routing is active, and uses SDK events instead — that is what `claim` announces. `SdkServer::is_claimed(hwnd)`
answers "does this window belong to a connected app that claimed input?", and the router consults it
(`RouterOptions::claimed_window`, wired in `crates/keymate-app/src/host.rs`): keys and clicks are not posted into
claimed windows.

## Hosting the server (KeyMate.exe)

`crates/keymate-app/src/sdk.rs` owns the `SdkServer`: it is created with `SdkServer::new(SdkServerOptions { .. })`
(default pipe `KeyMate.Sdk.<session>`) and started only when the user enables the SDK. The app calls `set_users(...)`
when profiles change, `set_routing(active)` when routing starts or stops, `publish_pointers(...)` every frame and
`publish_packets(...)` for every raw input batch. All `set_*`/`publish_*` calls only enqueue frames; each app has its own writer thread.

## Seats: agents and remote participants

The SDK pipe above is for KeyMate-aware *applications* that want to know which person sent an input. Programs
that want to **be** a participant — an AI agent with its own cursor and keyboard, or a person on another
computer — use the separate seat pipe `\\.\pipe\KeyMate.Seats.<session>` through
`keymate_ipc::SeatClient`, or the ready-made MCP server `KeyMate.exe --mcp`. Seats are off by default and every
new seat needs approval at the PC. See [AGENTS-SEATS.md](AGENTS-SEATS.md).

## Limitations

* No dead-key/IME composition (text is per key via `ToUnicodeEx` with the user's own key state).
* Coordinates are the router's pointer positions; with routing off, no per-user input flows (apps fall back to normal input).
