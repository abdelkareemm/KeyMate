# Unsafe audit — RELEASE crates

Scope: `keymate-recovery`, `keymate-uia`, `keymate-sample-whiteboard` (owner RELEASE). Every crate sets `unsafe_op_in_unsafe_fn = "deny"`. Every `unsafe` block or `unsafe fn` has a `// SAFETY:` comment directly above it or inside it; a grep check (any `unsafe` without `SAFETY` in the 4 lines before) finds none. No `static mut`, no `transmute`, no raw allocation, no `unsafe impl Send/Sync`.

| Crate | File | `unsafe` uses | What they are |
|---|---|---:|---|
| keymate-recovery | src/procs.rs | 23 | Toolhelp snapshot enumeration, `OpenProcess`/`QueryFullProcessImageNameW`/`GetProcessTimes`/`WaitForSingleObject`/`GetExitCodeProcess`/`TerminateProcess` on an owned handle (closed in `Drop`), `ProcessIdToSessionId`, `EnumWindows` + `PostMessageW(WM_CLOSE)` callback |
| | src/restore.rs | 13 | `LoadCursorW`/`GetIconInfo`/`GetObjectW`/`GetBitmapBits`/`DeleteObject` (cursor classification), `SystemParametersInfoW(SPI_SETCURSORS)`, `GetAsyncKeyState`, `GetSystemMetrics(SM_SWAPBUTTON)`, `SendInput` with a stack `INPUT` slice |
| | src/uninstall.rs | 4 | `RegOpenKeyExW`/`RegQueryValueExW`/`RegDeleteValueW`/`RegCloseKey` on HKCU Run, buffers sized from the queried length |
| | examples/recovery_fixture.rs | 2 | test fixture: `SetSystemCursor`/`CreateCursor` (hide) and `keybd_event` (hold RShift) |
| keymate-uia | src/worker.rs | 19 | `CoInitializeEx` (MTA), `CoCreateInstance(CUIAutomation)`, `ElementFromPoint`, `TreeWalker`, `GetCurrentPropertyValue`/`GetCurrentPattern`, pattern methods (`Invoke`, `Toggle`, `Select`, `Scroll`, `SetValue`, read-only getters), `MonitorFromPoint`; all on live COM references obtained in the same call (ref-counted by the `windows` crate) |
| | tests/worker_e2e.rs | 12 | test: native popup + child controls, `SendMessageW(BM_GETCHECK/WM_GETTEXT)`, z-order walk, DPI context |
| keymate-sample-whiteboard | src/main.rs | 24 | Win32/GDI shell: window class + `wndproc` (UI thread only, state in a `thread_local` `RefCell`, borrow failures ignored instead of panicking), double-buffered GDI painting with every GDI object selected out and deleted, `TrackMouseEvent`, `PostMessageW` wake from the SDK thread (HWND passed as an integer and only posted to, never dereferenced) |
| | tests/sdk_pipe.rs | 6 | test: fake SDK server via `CreateNamedPipeW`/`ConnectNamedPipe`/`ReadFile`/`WriteFile` |

The whiteboard's former private pipe client (`src/sdk.rs`, 17 unsafe uses) has been removed. The sample now uses `keymate_ipc::KeyMateClient`, which is audited by CORE.

## Review notes
- **Handles:** every kernel/GDI/registry handle is wrapped or closed on all paths (`Proc` closes in `Drop`; GDI objects are deleted after `SelectObject` restores the previous object; registry keys are closed by a `Drop` guard).
- **Buffers:** every out-buffer length passed to Win32 is the Rust buffer length (`u32::try_from` or fixed arrays). UTF-16 strings passed in are NUL-terminated `Vec<u16>` that live past the call.
- **Callbacks:** `post_close` (EnumWindows) and `wndproc` are `unsafe extern "system"`. Only Windows invokes them, with the documented argument contract. `post_close` dereferences `lparam` only as the `&mut EnumState` that `close_top_level_windows` passes and keeps alive for the whole synchronous enumeration.
- **Panics:** `KeyMate.AutomationHost.exe` wraps request handling in `catch_unwind` and reports a failure (exit 2) rather than aborting mid-COM call. The whiteboard window procedure never unwraps window state. Recovery's input-path code returns errors instead of panicking. On any error, `main` restores cursors before it exits.
- **COM:** the worker initializes the MTA once per process and never calls `SetFocus`. Objects are released by `windows` crate `Drop`. The process is disposable by design: the client kills it after the 4 s timeout.
- **SendInput:** only key-up/button-up events are synthesized (plus the neutral `0xE8` tap before releasing Alt/Win), each tagged with `dwExtraInfo = 0x4B4D5445`. `INPUT` size is asserted (40 bytes x64 / 28 bytes x86) in unit tests and the `--self-test` command.
