# Unsafe audit — ROUTER crates

Scope: `crates/keymate-win32`, `crates/keymate-hook`, `crates/keymate-hook32host`, `crates/keymate-e2e`.

Rule: every `unsafe { }` block and `unsafe impl` has a `// SAFETY:` comment within the six lines above it. I checked this with a script that scans every `.rs` file in these crates and reports any unsafe block with no SAFETY comment in that window. It reported 0 on 2026-12-24.

Rough count of the `unsafe` keyword per crate: keymate-win32 137, keymate-hook 17, keymate-hook32host 12, keymate-e2e 47. Nearly all of these are single Win32 calls with plain-value arguments ("plain call / plain query").

The rest of this document lists the FFI boundaries where something more than a value-in/value-out call happens, with the invariant each one relies on.

## keymate-hook (cdylib injected into other processes)

| Boundary | Invariant |
|---|---|
| `.kmshr` shared section (`#[link_section = ".kmshr"]` statics, linker `/SECTION:.kmshr,RWS`) | Every shared value is an atomic (`AtomicIsize`/`AtomicI32`/`AtomicU64`) or a plain integer written only by the installing (router) process. Each process maps this one page. No pointers are stored in it, because addresses differ per process. HWND values are valid across processes. |
| `keyboard_proc` (WH_KEYBOARD hook proc, runs inside foreign processes) | Never panics: no allocation and no `unwrap`. Static CRT, so it does not depend on the host process's vcruntime. It returns `CallNextHookEx` unless the router answers "swallow". |
| `SendMessageTimeoutW(router, WM_KM_KEY_QUERY, …, SMTO_ABORTIFHUNG \| SMTO_BLOCK, 35 ms)` | The router HWND comes from the shared section. If it is stale or hung, the call returns 0 within 35 ms and the key passes through natively (fail-open). |
| Exports `KmInstall`/`KmSetEnabled`/`KmUninstall`/`KmStats`/`KmTiming`/`KmResetStats` (`#[no_mangle] extern "system"`; Hook32Host looks up both `_Km…@n` and the undecorated names) | Only the router process calls them. Out-pointers may be null and are checked. `KmInstall` stores the hook handle in the shared section, so `KmUninstall` from the same process can remove it. |
| `DllMain` | Records the module handle only (it is the `hmod` passed to `SetWindowsHookExW`). Nothing runs that could violate the loader lock. |

## keymate-hook32host (32-bit helper process)

| Boundary | Invariant |
|---|---|
| `LoadLibraryW("KeyMate.Hook32.dll")` + `GetProcAddress` + `transmute` to `InstallFn`/`UninstallFn` | The transmuted signatures match the `extern "system"` exports of keymate-hook built for i686. A null proc address aborts startup with an exit code; it is never called. |
| Parent-death wait (`OpenProcess(PROCESS_SYNCHRONIZE, parent)` + `MsgWaitForMultipleObjects`, plus a check that the router window still exists) | Handles are closed on exit. The hook is uninstalled before the process exits, so 32-bit processes are never left with a hook whose router has gone. |

## keymate-win32

| Module | Boundary | Invariant |
|---|---|---|
| `llmouse.rs` | `SetWindowsHookExW(WH_MOUSE_LL)` on the dedicated thread; `proc` reads `*(lparam as *const MSLLHOOKSTRUCT)` | For `HC_ACTION`, lParam points to a system-owned struct that is valid for the duration of the call. The proc only touches atomics, never blocks and never allocates. Unhooking happens on the owning thread after WM_QUIT. |
| `rawinput.rs` | `GetRawInputBuffer` / `GetRawInputData` into an 8-byte-aligned `Vec<u64>` buffer; walks `RAWINPUT` headers with `NEXTRAWINPUTBLOCK` | Buffer alignment is ≥ 8 (required on x64; misalignment returned garbage during development). Each header's `dwSize` is checked against the remaining buffer before the payload is read. Device-info strings use the returned length, never trust NUL. |
| `rawinput.rs` | Window procedure reaching `Service` through the thread-local `SERVICE: Cell<*mut Service>` | The pointer refers to a `Box<Service>` owned by the input thread. It is set before the message loop starts and nulled before the box is dropped. Only the owning thread can see it, because it is thread-local. Re-entrancy (SendMessage from the hook during a timer callback) is detected with the thread-local `BUSY` flag, so `&mut Service` is never aliased. |
| `rawinput.rs` | High-resolution waitable timer + `MsgWaitForMultipleObjectsEx` | The timer handle is owned by the service thread and closed on exit. |
| `router/hookdll.rs` | `LoadLibraryW` + `GetProcAddress` + `transmute` to `InstallFn`/`SetEnabledFn`/`StatsFn`/`TimingFn`/`VoidFn` | The signatures mirror keymate-hook's exports exactly (same crate, same build). A missing export returns `Error::Missing` instead of calling a null pointer. The DLL stays loaded for the lifetime of `HookDll`. |
| `router/hookdll.rs` | `CreateProcessW` for Hook32Host, `CreateEventW` quit event | The command line is a mutable, NUL-terminated wide buffer, as CreateProcessW requires. The process and thread handles are closed in `Drop`, and the child is terminated if it does not exit after the quit event is signalled. |
| `router/win.rs` | `SendInput` (marked), `PostMessageW`, `SendMessageCallbackW(WM_NULL)` idle probe, `AttachThreadInput` pairs, `ToUnicodeEx` with per-user 256-byte state | `INPUT` structs are fully initialised. Every AttachThreadInput attach has a matching detach on all paths. ToUnicodeEx gets a 256-byte state array and a 16-unit buffer whose length is passed. The idle callback only posts back to the router HWND. |
| `router/mover.rs` | (no unsafe) `SetCursorPos` / absolute `SendInput` on a helper thread | Ordering, not memory, is the risk here. Sequence numbers under the `exec` mutex guarantee that a queued move never lands after a later synchronous one. |
| `cursors.rs` | `SetSystemCursor` with a transparent `CreateCursor` (32x32, 128-byte AND/XOR masks), `SystemParametersInfoW(SPI_SETCURSORS)` restore | The masks are exactly the size the call requires. SetSystemCursor takes ownership of the cursor, so it is never destroyed afterwards. Restore is idempotent and also runs from the marker file after a crash. |
| `desktop.rs` | `EnumDisplayMonitors` / `EnumWindows` callbacks with `&mut Vec` passed through LPARAM | The Vec outlives the synchronous enumeration call. Callbacks never panic. |
| `device.rs` | `GetRawInputDeviceList` / `GetRawInputDeviceInfoW` (size query, then fill) and `SetupDi*` registry-property queries | Lengths come from the API's required-size result, and buffers are sized from that. Every device-info list is destroyed with `SetupDiDestroyDeviceInfoList`. |

## keymate-e2e (test harness only)

| Boundary | Invariant |
|---|---|
| `SendInput` with `dwExtraInfo = 0x4B4D00nn` (virtual devices) | The router accepts these as virtual test devices only when `virtual_test_devices` is set. |
| `target.rs` window procedure + EDIT subclass (`SetWindowSubclass` / `DefSubclassProc`) | The comctl32 subclass chain forwards every unhandled message with `DefSubclassProc`. |
| `compat.rs` Toolhelp module snapshot, `EnumWindows`/`EnumChildWindows` with `&mut` through LPARAM | Same pattern as desktop.rs. The snapshot handle is closed. |
| `uia.rs` (`windows` crate COM) | Each call runs on a fresh MTA thread with `CoInitializeEx`/`CoUninitialize`. The `windows` crate's RAII drops every interface, and BSTR/VARIANT are owned. |
