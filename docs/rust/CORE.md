# keymate-core and keymate-ipc: API overview

Owner: CORE. Audience: APP, ROUTER and RELEASE agents coding against these crates. Status: keymate-core compiles and
its modules are complete; keymate-ipc is in progress (API below is the target and will be kept accurate).

```toml
keymate-core = { path = "../keymate-core" }
keymate-ipc  = { path = "../keymate-ipc" }
```

`keymate-core` has no Windows dependencies and no `unsafe` (`#![forbid(unsafe_code)]`). Nothing panics on input
data; fallible calls return `keymate_core::Result<T>` with `keymate_core::Error { InvalidData(msg), Argument(msg), Io(io::Error) }`
(`err.message()` / `Display` give the same user-facing text as the C# exception messages).

## Model (`keymate_core::*`, re-exported from `model`)

- Enums (serialize as PascalCase names, parse case-insensitively or from the C# integer value; `X::ALL`, `x.as_str()`,
  `X::parse(&str)`): `OperatingMode`, `DeviceKind`, `CursorShape`, `CompatibilityLevel`, `MouseButton` (Left=1..X2=5),
  `InputKind`, `ConflictPolicy`, `ClipboardMode`, `WorkspacePreset`.
- `RectD { x, y, width, height }`: `new`, `is_valid`, `clamp(x, y)`, `contains`, `right`, `bottom`.
- `UserProfile` (every C# field, JSON names identical: `Id`, `Name`, `DisplayName`, `Initials`, `Color`, `CursorShape`,
  `CursorSize`, `Sensitivity`, `ScrollSpeed`, `DoubleClickMilliseconds`, `Workspace`, `MonitorId`, `RestrictToWorkspace`,
  `Shortcuts`, `PreferredApplications`, …). `UserProfile::with_id(id)`.
- `KeyMateConfig { schema_version, profiles, assignments, mode, ownership_enabled, theme, start_with_windows,
  setup_verified, conflict_timeout_milliseconds, application_rules, compatibility_overrides, conflict_policy,
  clipboard_mode, saved_layouts, active_layout }`.
  - `assignments: StrMap<String>` = device id → user id, insertion-ordered and **case-insensitive** like the C#
    `OrdinalIgnoreCase` dictionary (`get`, `insert`, `remove`, `iter`, `keys`, `len`).
  - `KeyMateConfig::create_default()` (two users), `CURRENT_SCHEMA_VERSION` (= 3, as in C#), `DEFAULT_COLORS`,
    `profile(id)`, `profile_mut(id)`, `validate() -> Result<()>`, `to_json()` (byte-identical to C# `WriteIndented`).
- `ApplicationRule`, `SavedLayout`, `WorkspaceAssignment`.
- `UserId(String)`, `DeviceId(String)` newtypes; `DeviceInfo` + `DeviceInfo::stable_id(path, serial, container)`
  (same SHA-256 id as C#; verified against C# fixtures).
- `DeviceHandle(u32)`: engine-interned device handle (no strings on the hot path).
- `InputEvent { device: DeviceHandle, kind: InputKind, x, y, code, value, timestamp_us, synthetic, contact_id }`
  with constructors `InputEvent::moved(dev, dx, dy)`, `absolute`, `key(dev, vk, down)`, `button(dev, b, down)`,
  `scroll(dev, delta, horizontal)`, `touch(...)`, plus `.at(timestamp_us)` / `.synthetic()`.

## `config`

- `config::default_path()` = `%LOCALAPPDATA%\KeyMate\config.json`; `config::data_dir()`.
- `ConfigStore::new(path)` / `ConfigStore::open_default()`; `load() -> LoadResult { config, recovery_message, original_version }`
  (never fails: v1/v2 → v3 migration with `<file>.v{N}.bak`, invalid → `.bak`, else defaults; original preserved);
  `save(&cfg) -> Result<()>` (validate, temp + flush, re-validate, `.bak` of the previous valid file, `.corrupt-<ts>` of
  an invalid one, atomic rename); `import(src)`, `export(&cfg, dest)`, `reset()`. Free `config::load(path)`.
- Limits: 4 MiB, JSON depth 32, property names case-insensitive on read, written PascalCase.

## `engine::InputEngine` (hot path, allocation-free)

```rust
let mut engine = InputEngine::new(config)?;           // validates
let mouse = engine.device(r"HID\VID_046D&PID_C52B");   // intern once per device (case-insensitive)
engine.assign(r"HID\VID_046D&PID_C52B", "user-1")?;    // returns Released for the previous owner
engine.desktop_bounds = Some(RectD::new(0.0, 0.0, 3840.0, 2160.0));
let handled = engine.process(&InputEvent::moved(mouse, 3.0, -1.0).at(ts_us));
let st = engine.state("user-1").unwrap();              // x, y, keys: KeySet, buttons: ButtonSet, touches, click_count…
let released = engine.disconnect(r"HID\VID_046D&PID_C52B"); // keys/buttons/touches to release (fail-safe)
```

- `process` returns false (and counts `ignored_events()`) for synthetic, unassigned, non-finite, disallowed or
  out-of-range input — same rules as C#. Keys are reference-counted across a user's devices (`KeySet` 256-bit,
  `ButtonSet` 5-bit). Double-click counting uses `timestamp_us`.
- `config()`, `config_mut()` (re-synchronises lazily), `set_config`, `synchronize_profiles`, `release_user`,
  `unassign`, `set_position`, `reset`, `states()`, `owner_of(handle)`, `sequence()`.

## Policy modules

- `ownership`: `WindowIdentity { handle, process_id, process_start_ticks }`, `WindowOwnership`, `WindowOwnershipManager
  { enabled }` with `get`, `can_interact`, `claim`, `update`, `unlock`, `release`, `prune`, `reset`.
- `conflict`: `ConflictManager` (leases: `try_acquire(res, user, now_ms, duration_ms)`, `owner`, `release`,
  `release_user`), `ActionScope`, `ConflictArbiter::new(policy, timeout)` with `request(res, user, now_ms, scope,
  owner)` → `ArbitrationDecision { granted, holder_id, requires_confirmation, reason }`, `handoff`, `release`,
  `release_user`, `pending_requests()`, `drain_control_requested()` (replaces the C# `ControlRequested` event).
  Times are `i64` milliseconds supplied by the caller (deterministic).
- `clipboard`: `LogicalClipboard`, `ClipboardBroker { mode }` (`copy`, `copy_explicit`, `paste`, `request_transfer`,
  `approve`, `deny`). Clipboard text is never in `Debug` output.
- `layouts`: `MonitorInfo { id, bounds, primary }`, `vertical_split`, `horizontal_split`, `ordered`, `virtual_bounds`,
  `build(preset, users, monitors, restrict, name)`, `reconcile(&layout, monitors)`, `apply(&mut cfg, &layout)`.
- `presets`: `PRESETS`, `preset_name`, `conflict_policy_name`, `clipboard_mode_name`, `apply_preset(&mut cfg, preset,
  restrict, monitors) -> Result<Option<status>>`, `reconcile_active_layout(&mut cfg, monitors) -> Result<ReconcileOutcome>`.
- `rules::ApplicationRuleResolver::{find, owner_for_new_window, can_interact, compatibility}`,
  `rules::normalize_executable`, `rules::file_name`.
- `shortcuts`: `ShortcutChord::parse("Ctrl+Alt+F6")`, `ShortcutModifiers`, `ShortcutPolicy::{EMERGENCY_RESTORE,
  classify, validate(&profiles) -> Vec<ShortcutIssue>, is_windows_global, is_common_application}`,
  `key_name(vk)`, `chord_for(vk, held)`, `ACTIONS`.
- `palettes`: `STANDARD`, `HIGH_CONTRAST`, `COLOR_BLIND_SAFE`, `SWATCHES`, `COLOR_SETS`, `relative_luminance`,
  `contrast_ratio`, `next_color`, `contrast_note`.
- `portability`: `export(&profile) -> String`, `import(&mut cfg, json, replace_existing) -> Result<UserProfile>`
  (`keymate-profile` v1 format, rollback on failure).
- `routing`: `RoutingSettings` (`routing.json`, PascalCase, defaults as C#), `RoutingOptions`, `to_options`,
  `to_options_for(mode, user_ids)` (presentation pointer-only users), `load(path) -> (settings, problem)`, `save`.
- `diagnostics`: `DiagnosticsReport` (+ `RouterCounters`) with `compute_latency`, `to_text()` (C# layout, CRLF),
  `to_json()`. Holds counters only — never typed text, key codes or clipboard content.
- `json`: `to_net_pretty` / `to_net_compact` (System.Text.Json-identical output), `parse_strict`.
- `time`: `UtcDateTime::now()`, `new_guid_n()`.

## keymate-ipc (SDK protocol, `keymate_ipc::*`)

Wire format is byte-identical to the C# SDK (verified against `crates/keymate-core/tests/fixtures/sdk-messages.jsonl`).

- `protocol` (portable): `PROTOCOL_VERSION = 1`, `MAX_FRAME_BYTES = 65536`, `PIPE_PREFIX = "KeyMate.Sdk."`,
  `pipe_name_for_session(session) -> String` (pipe name without `\\.\pipe\`).
  `Message` enum: `Hello{protocol,app,pid,claim}`, `Claim{enabled}`, `Ping{id}`, `Pong{id}`, `Bye`, `Welcome(Welcome)`,
  `Denied{reason}`, `State{routing}`, `Users{users: Vec<SdkUser>}`, `Pointer(Pointer)`, `Button(ButtonEvent)`,
  `Wheel(WheelEvent)`, `Key(KeyEvent)`, `Focus{user,has}`, `Unknown{kind}` (unknown types are tolerated); `kind()`.
  `Button{Left,Right,Middle,X1,X2}`, `Modifiers(i32)` (`SHIFT=1 CTRL=2 ALT=4 WIN=8 CAPS_LOCK=16`), `KeyEvent::modifiers()`.
  `serialize(&Message) -> Vec<u8>` (compact JSON, `"t"` first, camelCase, nulls omitted), `parse(&[u8]) -> Result<Message, ProtocolError>`,
  `frame(payload)`, `encode_frame(&Message)` (u32 LE length + JSON), `write_frame`, `read_frame(&mut impl Read) -> Result<Option<Vec<u8>>>`
  (`None` = clean EOF), `read_message`, `normalize_virtual_key(vk, scan, e0)` (side-specific Shift/Ctrl/Alt).
  `ProtocolError{InvalidData(String), EndOfStream(&str), Io(io::Error)}`.
- `client::KeyMateClient` (Windows; for KeyMate-aware apps such as the whiteboard sample):
  ```rust
  let (client, events) = KeyMateClient::with_channel(KeyMateClientOptions { app_name: "Whiteboard".into(), ..Default::default() })?;
  client.start();                       // background thread: connect, hello, auto-reconnect (1 s; 10 s after a denial)
  for e in events { match e { ClientEvent::PointerMoved(p) => {}, ClientEvent::Key(k) => {}, _ => {} } }
  client.close();                       // sends bye, stops (Drop also stops)
  ```
  Or `KeyMateClient::new(options, |e: &ClientEvent| ...)` for a callback on the reader thread.
  Options: `app_name`, `claim_input` (true), `pipe_name` (current session), `reconnect_delay`, `denied_retry_delay`, `connect_timeout`.
  Events: `ConnectionChanged(bool)`, `Denied(String)`, `RoutingChanged(bool)`, `UsersChanged(Vec<SdkUser>)`, `PointerMoved(Pointer)`,
  `PointerLeft(user)`, `Button(ButtonEvent)`, `Wheel(WheelEvent)`, `Key(KeyEvent)`, `FocusChanged{user,has}`, `Message(Message)` (every message).
  State snapshot: `is_connected`, `session() -> Option<Welcome>`, `routing_active`, `users`, `find_user`, `pointers() -> BTreeMap<user, Pointer>`,
  `focused_users()`, `last_denial`; commands `set_claim(bool) -> bool`, `send(&Message) -> bool`.
  `RawConnection` = one bare connection (`connect`, `send`, `send_bytes`, `read_message(timeout)`, `dacl_sddl`) for tests/tools.
- `server::SdkServer` (Windows; APP hosts it): `SdkServer::new(SdkServerOptions { pipe_name, windows: Arc<dyn WindowSystem>,
  authorize: Option<Box<dyn Fn(&SdkClientInfo) -> bool>>, on_event: Option<Box<dyn Fn(&ServerEvent)>> })`
  (`SdkServerOptions::default()` = current session pipe + `NativeWindows`), then `start()`, `stop()` (also on Drop),
  `clients() -> Vec<SdkClientInfo>`, `is_claimed(hwnd)` (router should not inject into claimed windows), `set_users(&[SdkUser])`,
  `set_routing(bool)`, `publish_pointers(&[PointerUpdate::new(user, x, y, keyboard_target_hwnd)])`,
  `publish_packets(&[InputPacket::mouse(dev, RI_MOUSE flags, wheel) | InputPacket::key(dev, vk, scan, up, e0)], |device| owner_user_id)`.
  `ServerEvent::{Status(String), ClientsChanged}` — status strings never contain key content.
  Security identical to C#: DACL `D:P(D;;GA;;;NU)(A;;0x0012019f;;;<current user SID>)`, remote clients rejected, client PID from
  `GetNamedPipeClientProcessId` (never the hello pid), same Windows session required, hello within 5 s, protocol must be 1,
  authorize hook, max 16 clients, 4096-frame per-client queue (slow readers disconnected), injected packets (`dwExtraInfo == 0x4B4D5445`) ignored.
  `WindowSystem` trait (`window_at`, `process_of_window`, `foreground_window`, `translate_key`) is the test seam; `NativeWindows` uses
  WindowFromPoint/GetAncestor/GetWindowThreadProcessId/GetForegroundWindow/ToUnicodeEx (flag 4, no keyboard-state side effects).
