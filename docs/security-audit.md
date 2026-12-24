# Security review

KeyMate runs entirely in user mode with the signed-in user's normal privileges. It installs no kernel driver, filter driver, service, browser extension or certificate, and never requests elevation. Version 0.2 adds **active input routing** for Shared Desktop mode, which uses two documented Windows hook mechanisms described below. No signing, exclusive device capture or arbitrary multi-focus support is claimed.

## Input routing hooks (0.2)

### Low-level mouse hook (in-process)
`SharedDesktopRouter` installs `WH_MOUSE_LL` (`SetWindowsHookExW(14, …, GetModuleHandle(null), 0)`) inside `KeyMate.App.exe`. No DLL is loaded into other processes. While routing is active the hook swallows *physical* (non-injected) mouse events; Raw Input re-attributes each movement to the user who owns the device, and KeyMate re-emits it with `SendInput` (tagged `dwExtraInfo = 0x4B4D5445`) or `PostMessage`. Injected input that is not KeyMate's passes unchanged, so accessibility tools, remote desktop and `KeyMate.Recovery` still work. Windows enforces `LowLevelHooksTimeout`: a hook that stalls is skipped, and repeatedly slow hooks are silently removed by the OS — i.e. a hung KeyMate degrades to native mouse input. The hook is removed automatically when the process exits or crashes.

### Global keyboard hook DLL (loads into other processes)
`native/keymate_hook.c` builds `KeyMate.Hook64.dll` (x64) and `KeyMate.Hook32.dll` (x86). KeyMate calls the documented `SetWindowsHookExW(WH_KEYBOARD, KeyboardProc, hDll, 0)`; Windows then maps the DLL into **every GUI process of the same bitness on the same desktop that receives keyboard messages** (the 32-bit DLL is installed by `KeyMate.Hook32Host.exe`, an x86 helper that exits — and unhooks — when its parent KeyMate process exits or the router window disappears). Scope limits:

- **Same session and desktop only.** The secure desktop (UAC prompt, Ctrl+Alt+Del, lock screen), other users' sessions and services are never reached.
- **UIPI.** Processes at a higher integrity level than KeyMate (elevated apps, Task Manager when elevated, admin consoles) do not load the DLL and are unaffected; their keyboard input is always native. KeyMate does not use `uiAccess` and does not attempt to bypass UIPI. Likewise `SendInput`/`PostMessage` from KeyMate cannot reach elevated windows, so routed input to those windows is not possible (a known limitation, not a bypass).
- **Protected/AppContainer processes** may refuse or restrict hook DLL loading; they receive native input.
- Processes without a message loop for keyboard input (console hosts, services) are not hooked.

What the hook does per keystroke: if routing is enabled and the message was not posted/injected by KeyMate itself (marker bit 25 of `lParam` or `dwExtraInfo = 0x4B4D5445`), it asks the KeyMate router window *synchronously* with `SendMessageTimeoutW(…, WM_APP+0x4B, wParam, lParam, SMTO_ABORTIFHUNG | SMTO_BLOCK, 35 ms)`. Only if KeyMate answers `1` within the timeout is the key suppressed in that process (KeyMate then delivers it to the owning user's window). **Fail-open:** on timeout, a hung or dead router, a missing router window, or routing disabled, the key is passed to `CallNextHookEx` unchanged. The timeout is clamped to 5–200 ms (default 35 ms) so a hung KeyMate adds at most one bounded delay per key and never blocks typing.

**No logging, no persistence.** The DLL contains no file, registry, network or clipboard code; it imports only `user32`/`kernel32`. Key codes are passed to the router in-memory for the routing decision and are not stored, written to diagnostics, or sent anywhere. Diagnostics expose only aggregate counters (queries, timeouts). The DLL is not registered anywhere persistent (no AppInit_DLLs, no IFEO, no Run key): it is loaded only while KeyMate holds the hook and Windows unloads it from other processes after `UnhookWindowsHookEx` or process exit.

**Shared memory section.** The DLL has one shared, read/write data section (`.kmshr`, `/SECTION:.kmshr,RWS`) so every process that maps it sees the same routing state. It contains exactly five values: the router window handle (`g_router`), an enabled flag, the timeout in ms, and two statistics counters (queries, timeouts). It contains no key data. Because the section is writable by every process that maps the DLL, a malicious same-desktop, same-integrity process could alter these values — at worst disabling routing or redirecting decision queries to another window it controls, which it could already do by installing its own hook. This is within the same-user trust boundary (see below) and is not a privilege escalation.

### Residual state after a crash
Hooks die with their process, so a crash never leaves input filtered. Two things can outlive a crash and are repaired by `KeyMate.Recovery.exe`:
- **Hidden system cursors** (`SetSystemCursor` with a blank cursor while routing): restored with `SystemParametersInfo(SPI_SETCURSORS)`, which reloads the user's scheme from the registry. A marker file `%LOCALAPPDATA%\KeyMate\cursor-hidden.marker` (contents: the owning PID only) records that cursors are hidden.
- **Stuck modifiers/buttons** that KeyMate injected down: released by injecting key-up/button-up for any modifier or mouse button `GetAsyncKeyState` reports down.
- A wedged `KeyMate.Hook32Host.exe` is terminated.

The app launches `KeyMate.Recovery.exe --watch <pid> <heartbeat> <startTicks>` as an independent process; it performs those repairs automatically when KeyMate exits uncleanly or stops heartbeating for 15 s (tested live: `artifacts/recovery-test-report.json`). Users can run the Start-menu shortcut **Restore normal input** (`--recover`) at any time; it works from any input device because it does not depend on KeyMate. Signing out also resets cursors and hooks.

## Data handling
Sensitive state is transient. Raw keyboard codes are needed for per-user held-key logic but are not diagnostics or configuration. Device identification retains identity/activity, not typed content. Logical clipboards are memory-only and explicit sharing requires approval. The recovery heartbeat contains only a timestamp; `recovery.log` records only what was repaired (cursor state, names of released modifier keys, process counts), never typed content. Configuration uses per-user storage, schema validation, size/depth bounds, atomic replacement and validated backup recovery. Profiles are not a security boundary.

## Recovery tool trust checks
The watchdog validates the exact install-directory executable path, session ID, process start time and fixed per-user heartbeat filename before acting on a process, so PID reuse cannot redirect it. `--recover` (the user's explicit "make it stop" command) stops KeyMate.App processes in the **current session only**, then kills `KeyMate.Hook32Host.exe` in that session. No network listener or unauthenticated local IPC endpoint exists. Same-user modification of application files, heartbeat or marker files is outside this process boundary; do not deploy into a installation directory writable by other Windows users.

## UI Automation helper
UI Automation calls execute external provider code and may hang. Supported operations are dispatched to a separate `KeyMate.AutomationHost` helper with a bounded timeout, keeping provider calls off the UI/input path. Provider metadata and titles may contain private text; logs use counts/status codes only. Cross-integrity and password operations are refused rather than bypassed. A timeout is not successful delivery.

## Distribution
**All binaries are unsigned** (`KeyMate.App.exe`, `KeyMate.Recovery.exe`, `KeyMate.AutomationHost.exe`, the hook DLLs, `KeyMate.Hook32Host.exe`, and the MSI). No code-signing certificate was available; SmartScreen and some endpoint-protection products may warn about, or block, an unsigned global hook DLL. Verify downloads with `SHA256SUMS.txt`. The native code is compiled with `/GS /guard:cf /DYNAMICBASE /NXCOMPAT` (and `/SAFESEH` for x86) and `/W4 /WX`.

The per-user MSI needs no administrator rights. Windows Installer provides transactional rollback. A `util:CloseApplication` entry closes a running KeyMate before files are replaced; a deferred custom action runs `KeyMate.Recovery.exe --recover` before files are removed on uninstall (and `--restore-input` after an upgrade), so uninstalling cannot leave cursors hidden. Startup registration is opt-in and launches in safe (inactive) mode. Uninstall deliberately preserves `%LOCALAPPDATA%\KeyMate\config.json` and profiles. Build/test scripts modify no drivers, optional Windows features or virtualization settings.

Dependency audit command: `dotnet list package --vulnerable --include-transitive`. The projects intentionally avoid third-party application dependencies; bundled .NET runtime security support remains Microsoft's. A clean NuGet audit is not proof of runtime hardening or a substitute for keeping the SDK/runtime patched.
