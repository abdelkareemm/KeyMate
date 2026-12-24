# Windows component API
Namespace `KeyMate.Windows`; project `src/KeyMate.Windows`, net8.0-windows x64, UseWPF.

- `RawInputService : IDisposable`: construct on UI dispatcher thread. `Start()` creates hidden input sink, registers keyboards and mice without suppressing native input. `RefreshDevices()`. `Devices` is `IReadOnlyList<InputDevice>` (records, disconnected rows retained). Events `Action<RawInputPacket>? Input`, `Action? DevicesChanged`, `Action? EmergencyStop`, `Action<string>? Status`. `EmergencyShortcutRegistered` property. `Stop()` unregisters. Raw capture never injects, suppresses, or steals focus.
- `InputDevice` record properties: `string Id, string Name, string Kind, string Connection, string Manufacturer, string HardwareId, string DevicePath, bool Connected, DateTimeOffset? LastActivity, string Capabilities`. ID hashes full Windows device interface path; changes across ports possible without hardware serial. No model-only identity merging.
- `RawInputPacket` record: `string DeviceId, long Sequence, long Timestamp` (Stopwatch ticks), `RawInputKind Kind` (`Mouse`, `Keyboard`, `Hid`), `int DeltaX, DeltaY`, `bool Absolute, VirtualDesktop`, `ushort ButtonFlags`, `short WheelDelta`, `ushort VirtualKey, ScanCode, KeyFlags`, `bool Attributable`. Keyboard flags bit 1 (value 1) means key up; bit 2 extended E0. Mouse down/up flags native RI_MOUSE constants 1/2 left,4/8 right,16/32 middle,64/128 button4,256/512 button5; vertical wheel 0x400 horizontal 0x800. Zero hDevice ignored by UI for assignment/routing; still observable as unattributed.
- `CursorOverlay : IDisposable`: one click-through, non-activating small WPF native window per user, no full desktop surface. `SetCursor(string userId,double x,double y,string color,string label,double size=28,bool visible=true,string shape="Pointer",bool click=false,bool trail=false)` physical pixels; `RemoveCursor(string userId)`, `HideAll()`, `ClearAnnotations()`. `AddAnnotation(double x1,double y1,double x2,double y2,string color,double thickness=3)`. Call on UI thread.
- `DesktopWindows.Enumerate()` returns `IReadOnlyList<DesktopWindow>` (`nint Handle,string Title,string ProcessName,int ProcessId,int Left,int Top,int Width,int Height`). `Move(DesktopWindow window,int x,int y,int width,int height)` validates HWND/process id without focusing. `AtPoint(int x,int y)` root HWND; `GetVirtualBounds()` returns `System.Drawing.Rectangle`; `Monitors()` returns list `MonitorInfo(string Id,int Left,int Top,int Width,int Height,bool Primary)`. No automatic global-focus manipulation.
- `AutomationAdapter.InspectAt(int x,int y)` returns `AutomationTarget?` (`string Id,string Name,string ControlType,bool CanInvoke,bool CanToggle,bool CanSelect,bool CanScroll,bool CanSetValue,bool IsPassword,int ProcessId`). Must be called off UI thread. `ActAt(int x,int y,AutomationAction action,string? value=null)` returns `AutomationResult(bool Success,string Message)`. Actions `Invoke,Toggle,Select,ScrollUp,ScrollDown,SetValue`. Explicit opt-in actions only; no raw click mirroring because native physical input remains active. SetValue refuses password controls. Provider calls can block: run in dedicated process for untrusted providers; UI must never wait synchronously.
- `PointerCapabilities.Detect()` returns `PointerCapabilityReport(int TouchContacts,bool TouchAvailable,bool PenAvailable,string Detail)`. No exclusive touch routing advertised; touchpad raw packets can have zero source handles.

`RawInputService.SetLocalLegacySuppression(bool enabled)` changes local NOLEGACY registration only; enabling requires the current foreground process to be KeyMate. Turn off when collaboration surface deactivates. `UserTextTranslator.Translate(ushort virtualKey,ushort scanCode,ushort flags,IReadOnlyCollection<int> pressedKeys)` translates using active layout and only supplied logical modifier state. Call for both key down/up, one instance per user; `Reset()` on disconnect/emergency. CapsLock/NumLock are logical per-user toggles, common Latin dead keys compose locally without changing the OS dead-key buffer. IME composition and complex script input remain adapter limitations. `AutomationAdapter.ActAt` also accepts optional trailing `string? expectedTargetId` to reject a changed control between inspection and execution.




## Automation worker

Build/publish `src/KeyMate.AutomationHost` into the same directory as the shell. `AutomationWorkerClient.RunAsync(AutomationWorkerRequest request, TimeSpan? timeout=null, CancellationToken cancellationToken=default)` starts an anonymous-pipe child, sends one JSON line, waits at most 4 seconds by default and kills only its own worker on timeout. `AutomationWorkerRequest(int X,int Y,string Action,string? Value=null,string? ExpectedTargetId=null)` uses action `Inspect` or an `AutomationAction` name. `AutomationWorkerResponse(bool Success,string Message,AutomationTarget? Target=null)` contains capability metadata. Returned Target.Name is always empty, and no text/value/title/password is included. All IPC is inherited process stdio, no listener/network, and all provider calls run as the invoking user. Validate ExpectedTargetId for actions after inspection. Explicit SetValue carries user-provided text only through transient anonymous pipes and memory; it is not stored or logged.

## Shared Desktop router

`SharedDesktopRouter : IDisposable` (src/KeyMate.Windows/SharedDesktopRouter.cs) does the independent per-user mouse and keyboard routing. docs/architecture-feasibility.md describes the mechanism and docs/compatibility.md the app results. All members must be called on the thread that created the router; the router owns a WPF `Dispatcher`.

- **Constructor.** `new SharedDesktopRouter(RawInputService raw, Func<string,string?> ownerOf, Func<string,double> sensitivityOf, RouterOptions? options = null)`.
  - `ownerOf(deviceId)` returns the owning user id, or null (the device then drives the shared `"unassigned"` pointer).
  - `sensitivityOf(userId)` returns that user's pointer speed multiplier.
- **Lifecycle.** `Start()`, `Stop()` (releases every held key and button and restores the system cursor), `Configure(RouterOptions)`, `Dispose()`.
- **State properties.** `Active`, `MouseRoutingActive`, `KeyboardRoutingActive`.
- **Events.**
  - `Status(string)` carries informational messages: UIPI post failures, owner changes, and the trace output when the `KEYMATE_ROUTER_TRACE=1` environment variable is set.
  - `FailedOpen(string)` fires when the router gives up a routing path. Input on that path then stays native.
- **`Snapshot()`** returns `PointerSnapshot[]`, one record `(UserId, X, Y, Buttons, HoldsSystemPointer, KeyboardTarget, TargetTitle, LastActivityTicks)` per user. Coordinates are in physical pixels.
- **Per-user control.**
  - `ReleaseUser(userId)` releases that user's held keys and buttons.
  - `PlaceUser(userId, x, y)` moves that user's logical pointer.
  - `SetUserBounds(userId, Rect? physicalPixelBounds)` sets an opt-in cursor workspace; null removes it.
  - `RefreshOwners()` re-reads `ownerOf`. Ownership changes are also detected on every packet, and the previous owner's held input is released.
- **Utilities.** `ClampToMonitors(x, y)`, `ResetLatencyStats()`.
- **`Stats` → `RouterStats`.**
  - Positional members: BlockedMouse, InjectedMouse, BackgroundClicks, KeyQueries, KeysNative, KeysPosted, KeysCoordinated, HookTimeouts, MouseRouting, KeyboardRouting, Hook32, LastFailOpen.
  - Init members: MouseEvents, Mouse/Decide Average/P99 Microseconds, HookRoundTrip Average/Max Microseconds, StaleQueries, PostFailures, CoordinatedFallbacks, KeysModifierIsolated, KeysClaimed, MouseClaimed, CoalescedPointerMoves, KeysRedirected, ForegroundRestoreFailures, KeysCoordinatedImmersive.
- **`RouterOptions`** (an immutable record; apply changes with `with` and then `Configure`):

| Option | Default | Purpose |
|---|---|---|
| `RouteMouse` | true | Enables mouse routing. |
| `RouteKeyboard` | true | Enables keyboard routing. |
| `HideSystemCursor` | true | Hides the real system cursor while routing. |
| `BackgroundClicksDuringDrag` | true | Lets other users click while one user drags. |
| `HoverLeaseMilliseconds` | 140 | How long the user who moved last holds the system pointer. |
| `CoordinatedKeyboardClasses` | see docs/compatibility.md | Window classes whose background keys use coordinated delivery. A trailing `*` is a prefix match. |
| `KeyboardDeliveryByProcess` | — | Override map: process name → `KeyboardDelivery`. |
| `KeyboardDeliveryByClass` | — | Override map: window class → `KeyboardDelivery`. |
| `CoordinatedRestoreDelayMilliseconds` | 60 | Delay before the previous foreground window is restored. |
| `KeyboardHookTimeoutMilliseconds` | 35 | Hook timeout; when it expires the key passes natively (fail open). |
| `IsolateForegroundModifiers` | true | Keeps other users' held modifiers out of the foreground user's keys. |
| `PointerOnlyUsers` | — | Users who get a logical pointer and never take the system pointer. |
| `ClaimedWindow` | — | Predicate `Func<nint,bool>` for KeyMate-aware windows that take a user's input through the SDK. A predicate that throws counts as not claimed. |
| `VirtualTestDevices` | false | Tests only. Treats injected input marked `0x4B4D00nn` as device `virtual-nn`. |

- **`KeyboardDelivery`** values: `Auto` | `Posted` | `Coordinated` | `Native`.
- **`SharedDesktopRouter.Mark`** = `0x4B4D5445` is the `dwExtraInfo` value on input KeyMate injects.
- **`SystemCursors`**: `Hide()`, `Restore()`, `Hidden`, `MarkerPath`. Call `Restore()` at startup if the marker file exists, to recover the cursor after a crash.
- **Native exports** (KeyMate.Hook.dll / KeyMate.Hook32.dll): `KmInstall(HWND router, int timeoutMs)`, `KmUninstall()`, `KmSetEnabled(int)`, `KmStats(...)`, `KmTiming(...)`, `KmResetStats()`. They are called only by the router and by `KeyMate.Hook32Host.exe <routerHwnd> <parentPid> [readyEvent]`, which exits when the parent process exits.
