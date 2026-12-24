# ROUTER — `keymate-win32`, `keymate-hook`, `keymate-hook32host`, `keymate-e2e`

Owner: ROUTER agent. Status lines are appended to `artifacts/rust-swarm-status.md`.
This file is the API contract for the APP agent. It is kept up to date as the code lands.

## Crates

| crate | kind | output | replaces |
|---|---|---|---|
| `keymate-win32` | lib | — | `RawInputService.cs`, `SharedDesktopRouter.cs`, `Native.cs` (input parts) |
| `keymate-hook` | cdylib | `KeyMate.Hook64.dll` (x86_64), `KeyMate.Hook32.dll` (i686) | `native/keymate_hook.c` |
| `keymate-hook32host` | bin (i686) | `KeyMate.Hook32Host.exe` | `native/keymate_hook32host.c` |
| `keymate-e2e` | bin | `keymate-e2e.exe` | `tests/KeyMate.RouterE2E` |

`keymate-win32` does not depend on `keymate-core`. Its few shared types are defined locally, and the APP maps them.

### Building the hook binaries

```
cargo build -p keymate-hook --release                                   # -> keymate_hook.dll
cargo build -p keymate-hook --release --target i686-pc-windows-msvc     # -> keymate_hook.dll (32-bit)
cargo build -p keymate-hook32host --release --target i686-pc-windows-msvc
```

Run `powershell -File crates/keymate-hook/stage.ps1 -Profile release [-TargetDir target] [-Dest dir]`. It builds all three and copies them, with the shipped names
`KeyMate.Hook64.dll`, `KeyMate.Hook32.dll` and `KeyMate.Hook32Host.exe`, next to `keymate.exe` (`<target>/<profile>/`).
The router loads `KeyMate.Hook64.dll` from the directory of the current exe. If that fails, it uses the directory in the
`KEYMATE_HOOK_DIR` environment variable. It starts `KeyMate.Hook32Host.exe` from the same directory.
If the 64-bit DLL is missing, mouse routing still works and keyboard routing is reported as unavailable in `RouterStats::keyboard_routing`.

## Threading model

`RawInputService` owns one thread, called **the input thread**. It has a message-only window that is registered for raw input
with `RIDEV_INPUTSINK | RIDEV_DEVNOTIFY` and reads input in batches through `GetRawInputBuffer`.
`SharedDesktopRouter` runs **on the input thread of a service** (it attaches to it). The keyboard hook asks the router for a decision with a
`SendMessageTimeout` to that window, so raw keyboard attribution and the routing decision stay on one thread with no locks.
Every public method of `RawInputService`, `RouterHandle` and `cursors` is thread-safe and can be called from any thread (UI thread included).
Router commands are queued to the input thread. Reads (`snapshot`, `stats`, `devices`) come from published copies and never block the input thread.

## API (`keymate_win32::…`)

```rust
// ---- raw input --------------------------------------------------------------------------
pub const UNATTRIBUTED_POINTER_ID: &str = "BUILTIN-HANDLELESS-POINTER";
pub const ROUTER_MARKER: usize = 0x4B4D_5445;          // dwExtraInfo of router injections
pub const VIRTUAL_DEVICE_MARKER: usize = 0x4B4D_0000;  // | n (1..=255): E2E virtual test devices

pub enum DeviceKind { Mouse, Keyboard, Touchpad, Touchscreen, Stylus, Digitizer, Consumer, Hid }
pub struct InputDevice {
    pub id: Arc<str>,            // uppercase hex SHA-256 of UTF-8(upper(device path)) — identical to the C# ids
    pub name: String, pub kind: DeviceKind, pub connection: String, pub manufacturer: String,
    pub hardware_id: String, pub device_path: String, pub connected: bool,
    pub last_activity_ms: u64,   // GetTickCount64 of last packet
    pub capabilities: String,
}
pub enum RawPayload {
    Mouse { flags: u16, button_flags: u16, button_data: i16, dx: i32, dy: i32, extra: u32 },
    Keyboard { make_code: u16, flags: u16, vkey: u16, message: u32, extra: u32 },
    Hid { size: u32, count: u32 },
}
pub struct RawPacket { pub device_id: Arc<str>, pub kind: DeviceKind, pub payload: RawPayload, pub tick_ms: u64,
                       pub virtual_device: Option<u8> /* E2E tag */, pub qpc: i64 /* read time */ }

pub enum ServiceEvent { Packets(Vec<RawPacket>), DevicesChanged, EmergencyStop /* Ctrl+Alt+F11 */, Status(String) }

impl RawInputService {
    pub fn start(events: std::sync::mpsc::SyncSender<ServiceEvent>) -> Result<Self, Win32Error>;
    pub fn devices(&self) -> Vec<InputDevice>;
    pub fn start_with(events: Option<SyncSender<ServiceEvent>>) -> Result<Self, Win32Error>;
    pub fn refresh_devices(&self);
    pub fn dropped_packets(&self) -> u64; pub fn packets_read(&self) -> u64;
    pub fn set_suppress_local(&self, on: bool);   // RIDEV_NOLEGACY while KeyMate's own window is foreground
    pub fn hwnd(&self) -> isize;                  // the input-thread window, diagnostic only
    pub fn stop(self);                            // also on Drop
}
```

Packets are sent in batches, one `Packets` per `WM_INPUT` drain. They are sent with `try_send`, so a slow consumer drops packets
(counted in `RawInputService::dropped_packets()`) and never stalls input. A channel capacity of 64 is enough.
Packets that carry `ROUTER_MARKER` are not forwarded to the channel. Handle-less pointer input becomes `UNATTRIBUTED_POINTER_ID`, but
**only** when it is not injected: no KeyMate marker, and not seen by the LL mouse hook with `LLMHF_INJECTED`. This fixes the C#
regression where synthetic input broke the "presentation pointer-only" self-test.

```rust
// ---- router -------------------------------------------------------------------------------
pub enum KeyboardDelivery { Auto, Posted, Coordinated, Native }
pub struct RouterOptions {
    pub route_mouse: bool, pub route_keyboard: bool, pub hide_system_cursor: bool,
    pub background_clicks_during_drag: bool,          // true
    pub hover_lease_ms: u32,                          // 140
    pub coordinated_keyboard_classes: Vec<String>,    // CoreWindow, ApplicationFrameWindow, DesktopChildSiteBridge, Chrome_WidgetWin_1,
                                                      // Chrome_RenderWidgetHostHWND, "HwndWrapper[*" (trailing * = prefix)
    pub virtual_test_devices: bool,                   // false; E2E only
    pub keyboard_delivery_by_process: HashMap<String, KeyboardDelivery>, // lowercase process name without .exe
    pub keyboard_delivery_by_class: HashMap<String, KeyboardDelivery>,
    pub coordinated_restore_delay_ms: u32,            // 60
    pub keyboard_hook_timeout_ms: u32,                // 35 (clamped 6..=199)
    pub isolate_foreground_modifiers: bool,           // true
    pub pointer_only_users: HashSet<Arc<str>>,
    pub claimed_window: Option<Arc<dyn Fn(isize) -> bool + Send + Sync>>, // top-level HWND -> SDK-claimed; panics fail open
    pub system_pointer_interval_ms: u32,              // 8
    pub drag_pointer_interval_ms: u32,                // 2
}
impl Default for RouterOptions { … }

pub type OwnerOf = Arc<dyn Fn(&str /*device id*/) -> Option<Arc<str> /*user id*/> + Send + Sync>;
pub type SensitivityOf = Arc<dyn Fn(&str /*user id*/) -> f64 + Send + Sync>;

impl SharedDesktopRouter {
    pub fn start(service: &RawInputService, opts: RouterOptions, owner_of: OwnerOf, sensitivity_of: SensitivityOf)
        -> Result<RouterHandle, Win32Error>;
}
impl RouterHandle {
    pub fn configure(&self, opts: RouterOptions);
    pub fn options(&self) -> RouterOptions;
    pub fn start_routing(&self) -> bool;  pub fn stop_routing(&self);  // SharedDesktopRouter::start already starts routing
    pub fn is_active(&self) -> bool; pub fn mouse_routing_active(&self) -> bool; pub fn keyboard_routing_active(&self) -> bool;
    pub fn clamp_to_monitors(&self, x: f64, y: f64) -> (f64, f64);
    pub fn run_on_input_thread(&self, f: impl FnOnce() + Send + 'static); // async; diagnostics/E2E (stall test)
    pub fn router_hwnd(&self) -> isize;
    pub fn snapshot(&self) -> Vec<PointerSnapshot>;
    pub fn stats(&self) -> RouterStats;
    pub fn reset_latency_stats(&self);
    pub fn release_user(&self, user: &str);                 // releases keys and buttons held for the user
    pub fn place_user(&self, user: &str, x: f64, y: f64);   // physical pixels
    pub fn set_user_bounds(&self, user: &str, bounds: Option<RectI>);
    pub fn refresh_owners(&self);
    pub fn status(&self) -> Option<String>;                 // latest status line (also sent as ServiceEvent::Status)
    pub fn stop(self);                                      // Drop = stop: restores cursors, releases everything
}
pub struct PointerSnapshot { pub user_id: Arc<str>, pub x: f64, pub y: f64, pub buttons: u32,
    pub holds_system_pointer: bool, pub pointer_only: bool, pub keyboard_target: isize, pub target_title: Arc<str>, pub last_activity_ms: u64 }
pub struct RouterStats { active, blocked_mouse, injected_mouse, background_clicks, key_queries, keys_native, keys_posted,
    keys_coordinated, hook_timeouts, mouse_routing, keyboard_routing, hook32, last_fail_open: Option<String>, mouse_events,
    mouse_avg_us, mouse_p99_us, decide_avg_us, decide_p99_us, hook_rtt_avg_us, hook_rtt_max_us, stale_queries, post_failures,
    coordinated_fallbacks, keys_modifier_isolated, keys_claimed, mouse_claimed, coalesced_pointer_moves, keys_redirected,
    foreground_restore_failures, keys_coordinated_immersive, system_pointer_moves, router_thread_cpu_ms }

// ---- cursors -----------------------------------------------------------------------------
pub mod cursors {
    pub fn hide_system_cursor() -> bool;    // writes %LOCALAPPDATA%\KeyMate\cursor-hidden.marker (pid)
    pub fn restore_system_cursor() -> bool; // SPI_SETCURSORS + deletes marker
    pub fn restore_if_marker_present() -> bool; // crash recovery at startup
}

// ---- desktop helpers (kept from the initial skeleton) --------------------------------------
pub mod desktop { RectI, Monitor, DesktopWindow, virtual_screen(), monitors(), enumerate_windows(), move_window(), window_at(), set_per_monitor_v2() }
pub mod util { wide, from_wide, tick_ms, qpc, qpc_freq, qpc_to_us, root, window_pid, window_tid, class_name, window_title, process_name }
```

## Behaviour (parity with C#)

The router keeps every behaviour of `SharedDesktopRouter.cs`: the LL mouse hook on a dedicated thread, raw attribution, hover and drag
leases, background posted clicks during another user's drag, wheel, keyboard routing (native, posted, coordinated, claimed), Chromium
sequence handling and redirect, per-user `ToUnicodeEx` state and dead keys, per-app delivery overrides, user bounds, pointer-only users,
the unassigned shared pointer, watchdog fail-open, hook reinstall, system cursor hide and restore with the marker, and elevated-window
post-failure counting.

Performance changes compared with C#:
- **Wakeups are coalesced (1 ms).** After a wakeup that handled mouse packets, the input thread waits 1 ms on a high-resolution
  waitable timer while dispatching only *sent* messages (`QS_SENDMESSAGE`), so keyboard hook queries are still answered at once, then
  drains all queued raw input in one batch. A 1000 Hz mouse per user otherwise costs one ~40 µs kernel round trip per packet; with
  coalescing 2-user router CPU fell from ~10% to ~5% of a core. `KEYMATE_MOUSE_COALESCE_US` (0–8000, default 1000; 0 disables).
  Without high-resolution timers coalescing is disabled (a 1 ms wait would round up to a 15.6 ms tick).
- **Relative moves are coalesced** per user within one `WM_INPUT` drain. Each user's pointer is computed once per drain, and the system
  pointer moves at most once per drain, rate-limited by `system_pointer_interval_ms` / `drag_pointer_interval_ms` with a timer flush.
- **System-pointer moves leave the router thread.** `SetCursorPos` and absolute `SendInput` wait on win32k's raw input thread and on every LL hook
  in the session, and cost 0.3–2 ms each under load. Hover and drag moves go to a cursor-mover thread through a single-slot, latest-wins
  mailbox (`router/mover.rs`). Button and wheel injection moves inline, with sequence numbers guaranteeing that no queued move lands after it.
  Measured: mouse avg 150–300 µs with inline moves, ~13–20 µs with the mover.
- **Hover uses `SetCursorPos`, never `SendInput`.** Only the drag holder gets injected absolute moves. Pointer-only and non-holder users never
  touch the system pointer.
- **Window-from-point cache with hysteresis.** `WindowFromPoint` and the root, class and process lookups are reused while the pointer stays in the
  cached window rect and the cache is younger than 50 ms.
- **No allocations per event.** Fixed arrays for keys and buttons, `Arc<str>` ids, a preallocated latency ring, and a bounded pending-key ring of 256.

Behaviour fix compared with C#: a key from the coordinating user that arrives while the hand-back of the foreground is in flight is still
delivered as coordinated, with that user's own modifiers, and the hand-back is re-armed. C# routed it natively and picked up the system's
modifier state, which showed up as an intermittent lower-case "Q" in the Shift+arrow E2E check.

Second fix: every queued key carries a snapshot of its user's modifiers, taken when the raw key was seen. Decisions and deliveries that
happen later, from the hook query or the coordinated pump, swap in that snapshot. Without it, a key decided late read the *newest*
modifier state, so a Shift release that had already arrived made "Shift+Right" behave as a plain "Right".

Third fix: the hook's `SendMessageTimeout` drops a query when the router thread is busy, so a key that arrived
during a blocking foreground switch went native. Four changes: the hand-back `force_foreground` runs on a short-lived
thread (`keymate-foreground`); the hand-back waits briefly (at most ~200 ms) while the coordinating user still has keys
in flight or typed within the last 30 ms; raw keys whose query never arrived expire after hook timeout + 250 ms, and an
expired release completes its keystroke where the press was routed (otherwise the key stays "held" and the foreground
is never returned); and `inject_key` injects the user's own modifier when the system shows it down only because the
hook swallowed a posted or claimed press. Result: the functional E2E passes 54/54 in 9 of 9 runs after these fixes
(it was about 4 of 8 before).

Diagnostics: setting `KEYMATE_TRACE=<file>` records keyboard decisions in memory and writes them to the file when routing
stops. Off by default; it allocates nothing when unset.

## Status

See the bottom of `artifacts/rust-swarm-status.md` (ROUTER lines) and `docs/rust/PARITY.md` (ROUTER rows).
