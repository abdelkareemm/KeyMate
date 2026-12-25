# KeyMate SDK (protocol v1)

KeyMate makes ordinary Windows apps usable by several people at once, but a normal app still has one focus, one
caret and one mouse capture. A **KeyMate-aware app** goes further: it receives every user's pointer, buttons, wheel and
keys *separately*, so each person gets their own cursor, selection and caret inside the same window.

| Piece | Path |
|---|---|
| Client library (`net8.0`, no dependencies) | `src/KeyMate.Sdk/` (`KeyMateClient`, `KeyMateProtocol`, message records) |
| App-side server | `src/KeyMate.App/SdkServer.cs` |
| Sample app (multi-user whiteboard) | `samples/KeyMate.Sample.Whiteboard/` |
| Tests (framing, serialization, loopback, security) | `tests/KeyMate.Sdk.Tests/` → `artifacts/sdk-test-report.json` |

## Quick start

```csharp
using KeyMate.Sdk;

var keymate = new KeyMateClient(new KeyMateClientOptions { AppName = "My editor" });   // create on the UI thread
keymate.PointerMoved  += p => MoveCursor(p.User, myWindow.PointFromScreen(new Point(p.X, p.Y)));
keymate.PointerLeft   += user => HideCursor(user);
keymate.ButtonChanged += b => { if (b.Button == KeyMateButton.Left && b.Down) PlaceCaret(b.User, b.X, b.Y); };
keymate.Key           += k => { if (k.Down && k.Text is not null) Insert(k.User, k.Text); else if (k.Down) Command(k.User, k.Vk, k.Modifiers); };
keymate.Start();
// ...
keymate.Dispose();
```

Events are raised on the `SynchronizationContext` that created the client (the WPF/WinForms UI thread), so handlers can
touch UI directly. The client connects lazily and reconnects automatically (default every second). Use
`keymate.IsConnected && keymate.RoutingActive` to decide whether to use KeyMate input or ordinary input — when KeyMate
is not running, or shared-desktop routing is off, keep handling normal mouse/keyboard events (the sample does exactly
this). Users: `keymate.Users` (`Id`, `Name`, `Color` "#RRGGBB"), `UsersChanged`. `FocusedUsers` / `FocusChanged`: whose
keyboard currently types into your app.

Build the sample: `dotnet build samples/KeyMate.Sample.Whiteboard -c Release` and run
`samples/KeyMate.Sample.Whiteboard/bin/Release/net8.0-windows/KeyMate.Sample.Whiteboard.exe`. Drag to draw, click and
type to write, Backspace/Enter/Escape edit, Ctrl+Z undoes *your own* last item, right-click removes your item under
the pointer — all independently per user.

## Privacy and permission model

KeyMate's rules (local only, no telemetry, never log typed text, least privilege) apply to the SDK:

* **Opt-in.** Nothing listens until KeyMate's "Allow KeyMate-aware apps" setting starts `SdkServer` (off by default).
  KeyMate can additionally refuse individual apps (`SdkServer.Authorize`) and lists connected apps (`SdkServer.Clients`).
* **Local and per user.** Named pipe `\\.\pipe\KeyMate.Sdk.<WindowsSessionId>`. Its ACL allows only the current user
  and explicitly denies NETWORK logons; clients from another Windows session are refused; the client library opens it
  with `PipeOptions.CurrentUserOnly` (so it never talks to a pipe squatted by another account).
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

Coordinates: convert with `PointFromScreen` (WPF) or `ScreenToClient` (Win32); declare PerMonitorV2 DPI awareness
(the sample's `app.manifest`) so conversion is exact on every monitor.

## Double delivery and router integration

KeyMate's router also delivers each user's input to Windows normally (system pointer for one user, posted messages
or native input for others). A KeyMate-aware app therefore ignores ordinary mouse/keyboard input while
`IsConnected && RoutingActive` and uses SDK events instead — that is what `claim` announces.
`SdkServer.IsClaimed(hwnd)` answers "does this window belong to a connected app that claimed input?". **Not wired
yet:** `SharedDesktopRouter` does not consult it, so claimed windows still receive the router's native/posted input
(the sample ignores it, so there is no visible duplication). Future router integration: skip posting keys/clicks to
claimed windows and leave the system pointer where it is.

## Hosting the server (KeyMate.App)

```csharp
var sdk = new SdkServer();                          // pipe KeyMate.Sdk.<session>
sdk.SetUsers(profiles.Select(p => new SdkUser(p.Id, p.DisplayName, p.Color)));
sdk.Start();                                        // only when the user enabled the SDK
// every UI frame:          sdk.SetRouting(active); if (active) sdk.PublishPointers(host.Snapshot());
// every raw packet batch:  sdk.PublishPointers(host.Snapshot()); sdk.PublishPackets(packets, deviceId => userId-or-null);
sdk.Dispose();
```

All `Set*`/`Publish*` calls only enqueue frames; each app has its own writer task.

## Seats: agents and remote participants

The SDK pipe above is for KeyMate-aware *applications* that want to know which person sent an input. Programs
that want to **be** a participant — an AI agent with its own cursor and keyboard, or a person on another
computer — use the separate seat pipe `\\.\pipe\KeyMate.Seats.<session>` through
`keymate_ipc::SeatClient`, or the ready-made MCP server `KeyMate.Mcp.exe`. Seats are off by default and every
new seat needs approval at the PC. See [AGENTS-SEATS.md](AGENTS-SEATS.md).

## Limitations

* No dead-key/IME composition (text is per key via `ToUnicodeEx` with the user's own key state).
* Router integration for claimed windows (above) is future work.
* Coordinates are the router's pointer positions; with routing off, no per-user input flows (apps fall back to normal input).
