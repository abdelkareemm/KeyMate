# Windows architecture and feasibility

The final correction in masterprompt.md governs: Shared Desktop is the default; ownership and cursor workspace restrictions are opt-in. This document describes the architecture **as implemented** in the Rust crates `crates/keymate-win32` (`src/rawinput.rs`, `src/llmouse.rs`, `src/cursors.rs`, `src/router/`), `crates/keymate-hook` and `crates/keymate-hook32host` (it replaces an earlier "observation only" design). The router API is documented in docs/rust/ROUTER.md. Measured results are from `keymate-e2e` with virtual test devices (see "Verification"), not from physical multi-device hardware.

## Approaches considered

| Approach | Device identity | Independent pointers | Native stream suppressed | Background targeting | Used |
|---|---|---|---|---|---|
| Raw Input INPUTSINK | Yes (nonzero handle) | Computed logically | No | No | **Yes** – attribution of every mouse/keyboard event |
| WH_MOUSE_LL suppression + SendInput multiplexing | Via Raw Input (LL-blocked mouse input still produces WM_INPUT — verified) | Yes, logical per user; one system pointer time-shared | Yes (mouse) | Hover lease / posted clicks | **Yes** |
| Global WH_KEYBOARD hook DLL (x64 in-process + x86 host) | Via Raw Input match by scan code (LL-blocked keys produce *no* WM_INPUT, so an LL keyboard hook cannot be used) | n/a | Per key, decided by router | Yes | **Yes** |
| Posted WM_CHAR / WM_KEYDOWN | Synthetic | n/a | n/a | Win32, Notepad, Terminal, Explorer | **Yes** ("posted") |
| Brief foreground switch + SendInput | Synthetic | n/a | n/a | Chromium/Electron, WPF, UWP | **Yes** ("coordinated") |
| Local NOLEGACY KeyMate-aware surface / SDK | Yes | Yes | Inside KeyMate only | Yes | Yes (claimed windows) |
| UI Automation commands | No | — | No | Pattern dependent | Optional adapter |
| Signed kernel filter driver | Device stack | — | Yes | Still needs app routing | No (signing/recovery testing unavailable) |
| VM / remote guest | Backend | Separate | Backend | Guest | No |

## Implemented architecture

Native Rust (`windows-sys`, std threads, no async runtime). The keyboard hook is a Rust `cdylib` (`crates/keymate-hook` → `KeyMate.Hook64.dll` and `KeyMate.Hook32.dll`, staged by `crates/keymate-hook/stage.ps1`) with a shared data section, plus a 32-bit host process (`crates/keymate-hook32host` → `KeyMate.Hook32Host.exe`).

### Device identity (`rawinput.rs`)

The Raw Input service (thread "KeyMate Raw Input") uses a message-only HWND, RIDEV_INPUTSINK and RIDEV_DEVNOTIFY. Temporary handles map to a SHA-256 identifier of the full Windows interface path; SetupAPI supplies friendly name, manufacturer, hardware ID and enumerator. Two identical products are not merged by model. Paths can change between ports when hardware exposes no serial, and a receiver may combine indistinguishable sources. Zero source handles (documented for Precision Touchpads) are unattributable, never auto-assigned, and their input is left native.

### Mouse

- A `WH_MOUSE_LL` hook (own thread "KeyMate Mouse Hook") blocks physical, non-injected, non-touch mouse input. Touch/pen-promoted messages (`dwExtraInfo` 0xFF5157xx) and KeyMate's own injections (`dwExtraInfo` 0x4B4D5445) pass.
- The blocked input still arrives as `WM_INPUT`; the router applies the Windows pointer ballistics (cached `SPI_GETMOUSESPEED`/enhance-precision, refreshed every ~1.2 s) and the user's sensitivity to that device's owner's logical pointer, clamped to the union of monitor rectangles (nearest monitor edge across gaps; physical pixels, per-monitor DPI independent) or to an opt-in per-user rectangle (`set_user_bounds`). Absolute devices (0..65535, optional virtual-desktop flag) are mapped directly. Unassigned devices drive a shared `"unassigned"` pointer.
- The single system pointer is multiplexed with marked `SendInput`: the user who moved last holds a hover lease (140 ms) and the real pointer is warped to their position; a button press takes a drag lease until all that user's buttons are up. While one user drags, other users' clicks are posted as `WM_*BUTTON*` to the window under their logical pointer and their wheel is posted as `WM_MOUSEWHEEL` (Win32-verified only). Two users dragging at once: the first drag owns the system pointer; the second user's press/move/release are posted to their window (E2E `simultaneous drags` verifies both selections in two Win32 edits). `pointer_only_users` get a logical pointer without ever injecting.
- The system cursor is hidden (SPI cursor replacement, crash marker file + `cursors::restore_system_cursor()` / `restore_if_marker_present()`) and per-user cursors are drawn by the overlay (`crates/keymate-overlay`).
- Hover-only moves are coalesced when more raw input is already queued (`GetQueueStatus`).

### Keyboard

- `KmInstall(routerHwnd, timeoutMs)` installs a global `WH_KEYBOARD` hook from a dedicated thread "KeyMate Keyboard Hook" (x64); `KeyMate.Hook32Host.exe` installs the x86 instance. Each key event in any hooked process calls `SendMessageTimeout(WM_APP+0x4B)` to the router (default 35 ms). Cross-bitness hook calls are marshalled by Windows to the installing thread, so the installer threads never block on the router, and the x86 instance skips its own installer thread.
- The router drains pending `WM_INPUT`, matches the key by scan code/E0/up to a raw keyboard packet, finds the owning user and answers *pass* or *block*:
  - the user whose keyboard target window is the foreground: **native** (IME, shortcuts, everything work normally);
  - a background user: blocked and **posted** to their own target (`WM_CHAR` via `ToUnicodeEx` with that user's own modifiers, CapsLock and dead-key state; non-character keys as `WM_KEYDOWN/UP`; posted messages carry lParam bit 25 so the hook passes them), or **coordinated** — their window is briefly made foreground, the key is injected with their modifier state, and the previous foreground is restored 60 ms after the last key — for Ctrl/Alt shortcuts, Shift+navigation and app classes that ignore posted keys (`coordinated_keyboard_classes`, per-process/per-class overrides). The foreground switch runs on its own short-lived thread so the hook's query never waits on it;
  - Windows/system/locking keys stay native.
- Keys the router itself injects are recognised by the router (not via `GetMessageExtraInfo`, which inside a `WH_KEYBOARD` hook was observed to report the previous message's extra info).
- If the foreground user's key was queued by Windows to another user's temporarily-foreground window, the router redirects it to the right window (`keys_redirected` counter).
- Modifier isolation: when another user holds a modifier, the foreground user's characters are posted with their own modifier state.
- `release_user` releases a user's held keys (posted key-ups plus injected key-ups for keys Windows still reports down) and buttons; `stop_routing()` / `stop()` (and dropping the router) release everything and restores the cursor.

### Failing open

- Keyboard: if the router does not answer within the timeout the hook lets the key through (E2E stall check: keys delivered during a 1.5 s router stall). A missing or invalid hook DLL (`LoadLibraryW`/`GetProcAddress` failure) → keyboard stays native and the fail-open reason is reported. `KeyMate.Hook32Host.exe` is restarted by the watchdog, and the 64-bit hook is reinstalled after a restart.
- Mouse: a 300 ms watchdog fails open (unhooks) when blocked mouse input stops producing raw input, and reinstalls the hook if Windows silently removed it (LowLevelHooksTimeout).
- Processes where Windows does not load hook DLLs (immersive UWP like Calculator, elevated windows when KeyMate is not elevated, protected processes) receive every keyboard's keys natively while they are foreground.

### Performance (`keymate-e2e --perf`, release build, this machine)

- Keyboard decision: avg 23.4 µs, p99 146 µs; hook round trip avg 153 µs, max 1.1 ms (timeout 35 ms).
- Mouse at 1000 Hz per user: per-event processing avg 4.7 / 3.0 / 2.8 µs (1/2/4 users); system-pointer warps run on a dedicated thread ("keymate-cursor-mover"). Router CPU after 1 ms mouse coalescing: 2 users 4.0–5.6 %, 4 users 5.5–7.2 % of one core.
- Full tables, including the comparison with the legacy C# build, are in docs/rust/PERFORMANCE.md.

## Verification

`keymate-e2e` (functional checks, including the router-stall fail-open check), `--perf`, `--compat` and `--stress` drive the real desktop with *virtual test devices*: injected input with `dwExtraInfo = 0x4B4D00nn` is treated as physical device `virtual-nn` when `RouterOptions::virtual_test_devices` is set. Everything after the device-identity step (hooks, ballistics, routing, posting, coordination, fail-open) is the production path. Real-application results are in docs/compatibility.md.

## Official references consulted

- [Raw Input overview](https://learn.microsoft.com/en-us/windows/win32/inputdev/about-raw-input) — multiple source devices, INPUTSINK, buffered read considerations.
- [RAWINPUTDEVICE flags](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-rawinputdevice) — NOLEGACY is scoped to the application, not device-exclusive global capture.
- [RAWINPUTHEADER](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-rawinputheader) — a Precision Touchpad can report a zero device handle.
- [GetRawInputDeviceInfo](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getrawinputdeviceinfow) — interface path and preparsed data.
- [SetupDiGetDeviceInterfaceDetail](https://learn.microsoft.com/en-us/windows/win32/api/setupapi/nf-setupapi-setupdigetdeviceinterfacedetailw) — interface-to-device metadata resolution.
- [SendInput](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput) — sequential shared stream, existing key-state interference, integrity restrictions.
- [SetForegroundWindow](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setforegroundwindow) — foreground eligibility and lock restrictions.
- [UI Automation control patterns](https://learn.microsoft.com/en-us/windows/win32/winauto/uiauto-controlpatternsoverview) — supported semantic interactions vary by provider.
- [UI Automation security](https://learn.microsoft.com/en-us/dotnet/framework/ui-automation/ui-automation-security-overview) — elevated/protected interface restrictions.
- [Precision Touchpad pointer information](https://learn.microsoft.com/en-us/windows/win32/input-precisiontouchpad/getpointertouchpadinfo) — touchpad coordinates and gesture differences.
- [Pointer input API functions](https://learn.microsoft.com/en-us/windows/win32/input_pointerdevice/functions) — source/contact capability APIs.
- [Keyboard and mouse HID drivers](https://learn.microsoft.com/en-us/windows-hardware/drivers/hid/keyboard-and-mouse-hid-client-drivers) — device stack and supported filter strategy.
- [Virtual HID Framework](https://learn.microsoft.com/en-us/windows-hardware/drivers/hid/virtual-hid-framework--vhf-) — virtual devices still feed OS/application input models, not multiple application carets.
- [Desktops](https://learn.microsoft.com/en-us/windows/win32/winstation/desktops) — one input desktop active at a time; secure desktop remains excluded.
- [Hyper-V enhanced session](https://learn.microsoft.com/en-us/windows-server/virtualization/hyper-v/learn-more/Use-local-resources-on-Hyper-V-virtual-machine-with-VMConnect) — guest resource redirection prerequisites.

- [SetWindowsHookEx](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowshookexw) — global hooks, 32/64-bit DLL injection, LL hooks run on the installing thread.
- [LowLevelMouseProc](https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelmouseproc) — LLMHF_INJECTED, timeout removal.

## Explicitly unverified

- Two or more **physical** keyboards/mice (USB/Bluetooth mixed, receivers combining devices, Boot Camp trackpads) — all automated results use virtual test devices.
- Multi-monitor with mixed DPI on real hardware (the test machine has one monitor; only clamping onto that monitor from outside the virtual screen is tested).
- Elevated targets, secure desktop, full-screen exclusive games, IME composition for background users, Office apps.
- A kernel component is not included: legitimate signing and isolated driver recovery testing are unavailable, and a speculative filter is unsafe to ship.
