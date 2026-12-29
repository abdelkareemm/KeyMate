# Compatibility matrix (Shared Desktop router)

**How this was verified.** Every result below comes from `keymate-e2e --compat` (source: `crates/keymate-e2e/src/compat.rs`, raw results: `artifacts/rust-router-compat.json`), run on one Windows 11 Pro 10.0.26200 machine on 2026-12-24. The Notepad row is from the same probe; the latest saved run skipped Notepad because it was already open (the probe never touches a Notepad the user has open). It used **virtual test devices**: input injected with `dwExtraInfo = 0x4B4D00nn`, which `RouterOptions::virtual_test_devices` treats as physical device `virtual-nn`. Real keyboards and mice take the same router code path from the hooks onward. The only difference is where the device identity comes from (a Raw Input device handle instead of the marker). **No result here was obtained with two physical keyboards/mice.** The hardware wizard (docs/hardware-verification.md) still has to confirm it.

## Probe procedure

Two users are set up. "bob" owns the foreground: a plain Win32 `EDIT` test window (`crates/keymate-e2e/src/target.rs`). "alice" clicks into the target app and becomes its keyboard owner, then bob clicks back into his own window. Then they type in this order:
1. Interleaved: alice types a 4-character marker plus one extra character, bob types `bob`.
2. alice presses Backspace.

This sequence runs three times per app, once for each keyboard delivery mode: `Auto` (the default), forced `Posted` and forced `Coordinated` (set through `RouterOptions::keyboard_delivery_by_process`). Each run checks four things:
- alice's text, read back through UI Automation (or the saved file for VS Code), contains the marker.
- The Backspace removed the extra character.
- bob's window contains exactly `bob`.
- The foreground returned to bob.

Separately, a native baseline checks that alice can type into the app when she owns the foreground. The probe closes every app it opens and never touches an already-running Notepad or Calculator.

## Classifications

- **FullyIndependent** — a background user's typing goes to their own window (posted messages). The foreground user is never interrupted and the foreground never moves.
- **TargetableWithLimitations** — independent for some input types only.
- **CoordinatedSharedControl** — the app ignores posted keyboard messages. Background users' keys are delivered by briefly making their window the foreground, injecting the key with that user's own modifier state, and restoring the previous foreground (60 ms after the last key). Delivery is correct, but the window activation is visible: brief focus or caret flicker in both windows. While it lasts, the foreground user's keys are re-routed by KeyMate: posted, or queued behind the coordinated switch.
- **MonitorOnly** — KeyMate cannot route keyboard input for this app. Pointers and clicks still work.
- **Unsupported** — KeyMate does not act on it.

## Results

| Application (version) | Focus window class | Keyboard (background user) | Auto | Posted | Coordinated | Notes |
|---|---|---|---|---|---|---|
| Win32 EDIT, x64 KeyMate test target | `Edit` | **FullyIndependent** | ✔ | ✔ | ✔ | Also covered by the 64 E2E checks. |
| Classic Win32 EDIT, **32-bit process** (`KeyMate.TestTarget32.exe`) | `Edit` | **FullyIndependent** | ✔ | ✔ | ✔ | Routed by the 32-bit hook (`KeyMate.Hook32Host.exe`). The probe's "hook loaded = no" is a measurement artefact: a 64-bit process cannot list a 32-bit process's modules. |
| Windows 11 Notepad 11.2609.11.0 | `RichEditD2DPT` | **FullyIndependent** | ✔ | ✔ | ✔ | Posted WM_CHAR works for typed keys. Notepad handles characters re-entrantly, so a fast stream of posted characters can arrive out of order; AI agent / remote seats therefore send their text one character at a time (`KeyMate.exe --selftest-seats` with `KEYMATE_SELFTEST_NOTEPAD=1` checks this while a person types elsewhere). |
| Windows Terminal 1.25.3551.0 (cmd) | `Windows.UI.Input.InputSite.WindowClass` | **FullyIndependent** | ✔ | ✔ | ✔ | Posted keys reach the shell. |
| File Explorer (search box) | `InputSiteWindowClass` | **FullyIndependent** | ✔ | ✔ | ✘ | Posting works. Forced coordinated mode loses keys; Auto uses posting. |
| WPF TextBox (test window hosted by Windows PowerShell 5.1) | `HwndWrapper[…]` | **CoordinatedSharedControl** | ✔ | ✘ | ✔ | WPF ignores posted WM_CHAR/WM_KEYDOWN. The default `coordinated_keyboard_classes` contains `HwndWrapper[*`. |
| Microsoft Edge 159.0.4402.78 (textarea) | `Chrome_WidgetWin_1` | **CoordinatedSharedControl** | ✔ | ✘ | ✔ | Chromium ignores posted keys; it reads keyboard state from the real input queue. |
| Google Chrome 159.0.8154.113 (textarea) | `Chrome_WidgetWin_1` | **CoordinatedSharedControl** | ✔ | ✘ | ✔ | As Edge. Took fixes to work reliably (see "Fixes driven by this probe"). |
| VS Code 1.151.1 (Electron) | `Chrome_WidgetWin_1` | **CoordinatedSharedControl** | ✔ | ✘ | ✔ | As Chromium. |
| Calculator 11.2607.0.0 (UWP) | `Windows.UI.Core.CoreWindow` | **MonitorOnly** | ✘ | ✘ | ✘ (sometimes ✔) | Windows does not load global hook DLLs into this immersive process (verified: module not present). So while Calculator is the foreground, *every* keyboard types into it and KeyMate cannot re-route those keys. As a background target, coordinated delivery sometimes worked but was not reliable. Pointer and clicks work. |

### Mouse

Pointer movement, hover and clicks work in every app above. The hovering user's logical pointer drives the real system pointer, and clicks are real (injected) clicks. During another user's drag, a background user's clicks and wheel are posted as `WM_*BUTTON*` / `WM_MOUSEWHEEL` to the window under their pointer. That path was verified only on the Win32/WinForms test targets (E2E: `posted click`, `wheel posted during drag`). Chromium, WPF and UWP apps generally ignore posted mouse messages, so a background click into them *during someone else's drag* is unlikely to work.

### Not probed

Word, Excel and PowerPoint were not probed (not installed). Settings, games, full-screen apps and the elevated windows below were not probed either.

### Expected behaviour of untested cases (from the APIs, not measured)

- **Elevated windows, when KeyMate is not elevated.** Windows does not load the hook DLL into elevated processes, and `PostMessage` to them fails with UIPI error 5. KeyMate counts such failures in `RouterStats.PostFailures` and reports them once via `Status`. While an elevated window is the foreground, all keyboards type into it.
- **UAC and the secure desktop.** These remain fully under Windows control.
- **Games and anti-cheat software.** Not targeted.

## Per-app overrides

`RouterOptions::keyboard_delivery_by_process` (process name without `.exe`) and `keyboard_delivery_by_class` (focused window class or top-level class) override `Auto` with `Posted`, `Coordinated` or `Native`.

The default `coordinated_keyboard_classes` are:
- `Windows.UI.Core.CoreWindow`
- `ApplicationFrameWindow`
- `Microsoft.UI.Content.DesktopChildSiteBridge`
- `Chrome_WidgetWin_1`
- `Chrome_RenderWidgetHostHWND`
- `HwndWrapper[*` (a trailing `*` means a prefix match)

In `Auto` mode, some keys from a background user always use coordinated delivery: Ctrl/Alt shortcuts (but not AltGr characters) and Shift+navigation. Those need real modifier state. They were verified in E2E on the Win32 target: Ctrl+A/C/V, and Shift+Left selection followed by replacement.

## Keyboard layout behaviour

- **Dead keys and AltGr.** Posted characters are translated with `ToUnicodeEx`, using the background user's own modifier and CapsLock state and their dead-key state. AltGr (Ctrl+Alt from right Alt) is treated as character input, not as a shortcut.
- **Auto-repeat.** Works: repeated key-downs are routed like the first one (E2E `auto-repeat`).
- **IME.** Composition is not supported for background users. Posted WM_CHAR bypasses the IME, so a background user typing into an IME-enabled window gets raw characters. The foreground user's IME works normally because their keys pass natively.

## Per-person clipboard

Windows has one clipboard per session. With a per-person clipboard mode KeyMate snapshots each copy (all memory-based formats, up to 32 MB per format and 64 MB per person) and, when a person presses Ctrl (prefetch) or a paste shortcut, writes their snapshot back to the system clipboard before the paste key reaches the application (the key waits at most 250 ms). Verified in the end-to-end test (alice and bob each paste their own copy into background and foreground windows). Limits:

- Paste from a context menu, toolbar or Edit menu uses the clipboard as it is at that moment (usually the last person who pasted or copied).
- Copies attributed by click (menu Copy) rely on the copying person having clicked within the last 10 s; a copy made by a program on its own becomes the shared baseline.
- GDI-handle formats (CF_BITMAP, metafiles, palettes) are not kept; Windows re-creates CF_BITMAP from CF_DIB. Delayed-rendered formats are rendered when snapshotted.
- Applications that watch the clipboard (clipboard managers) see each swap as a change.

## Device limitations

- **Distinct devices.** Multiple same-model devices stay distinct when their Windows interface paths differ. Devices combined by one receiver cannot be split.
- **Zero device handles.** Precision touchpads and some Boot Camp trackpads may deliver a zero device handle. Their packets are unattributable and stay native: the LL hook does not block them.
- **Touch and pen.** Promoted mouse messages (`dwExtraInfo` 0xFF5157xx) pass through natively. Touch is not routed per user.
- **Unassigned devices.** A mouse with no assigned owner drives a shared `"unassigned"` logical pointer, so the machine stays usable.
