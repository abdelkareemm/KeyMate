using System.IO;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Windows.Threading;

namespace KeyMate.Windows;

/// <summary>How keystrokes of a user who does not own the foreground window reach that user's target window.</summary>
public enum KeyboardDelivery
{
    /// <summary>KeyMate decides: posted messages for ordinary keys, coordinated delivery for shortcuts and known classes.</summary>
    Auto,
    /// <summary>Always post WM_CHAR / WM_KEYDOWN to the target (fully independent, no focus change).</summary>
    Posted,
    /// <summary>Always briefly bring the target to the foreground and inject the key (shared control).</summary>
    Coordinated,
    /// <summary>Never route: keys go to whatever window is foreground (monitor-only for this target).</summary>
    Native,
}

public sealed record RouterOptions
{
    public bool RouteMouse { get; init; } = true;
    public bool RouteKeyboard { get; init; } = true;
    public bool HideSystemCursor { get; init; } = true;
    public bool BackgroundClicksDuringDrag { get; init; } = true;
    /// <summary>Milliseconds a moving user keeps the system pointer (hover) before another mover may take it.</summary>
    public int HoverLeaseMilliseconds { get; init; } = 140;
    /// <summary>Window classes that never accept posted keyboard messages; KeyMate uses coordinated foreground delivery instead.</summary>
    /// <summary>Window classes (focused window or its top-level window) whose background keys use coordinated delivery
    /// because they ignore posted WM_CHAR (verified by the compatibility probe, docs/compatibility.md). A trailing '*'
    /// matches a prefix (WPF windows are "HwndWrapper[app;;guid]").</summary>
    public IReadOnlyCollection<string> CoordinatedKeyboardClasses { get; init; } = new[] { "Windows.UI.Core.CoreWindow", "ApplicationFrameWindow", "Microsoft.UI.Content.DesktopChildSiteBridge", "Chrome_WidgetWin_1", "Chrome_RenderWidgetHostHWND", "HwndWrapper[*" };
    /// <summary>Test-only: treats injected input carrying 0x4B4D00nn as physical input from virtual device nn.</summary>
    public bool VirtualTestDevices { get; init; }
    /// <summary>Per-process keyboard delivery override (process name without ".exe", case-insensitive), e.g. { "WindowsTerminal": Coordinated }.</summary>
    public IReadOnlyDictionary<string, KeyboardDelivery>? KeyboardDeliveryByProcess { get; init; }
    /// <summary>Per-window-class keyboard delivery override; checked for the focused window and its top-level window.</summary>
    public IReadOnlyDictionary<string, KeyboardDelivery>? KeyboardDeliveryByClass { get; init; }
    /// <summary>Delay before focus returns after a coordinated keystroke (gives the target time to read the key).</summary>
    public int CoordinatedRestoreDelayMilliseconds { get; init; } = 60;
    /// <summary>Timeout (ms) the keyboard hook waits for KeyMate before delivering a key normally (fail-open). 5..199.</summary>
    public int KeyboardHookTimeoutMilliseconds { get; init; } = 35;
    /// <summary>When another user holds Shift/Ctrl/Alt (global Windows modifier state), text keys of the foreground
    /// user are delivered with that user's own modifier state (posted WM_CHAR) instead of the shared state.</summary>
    public bool IsolateForegroundModifiers { get; init; } = true;
    /// <summary>Users whose mouse is a pointer only (presentation/annotation): their logical pointer moves and their
    /// buttons appear in <see cref="PointerSnapshot.Buttons"/>, but their clicks and wheel never reach applications
    /// and they never get the Windows pointer. Their keyboard routes normally. Default: none.</summary>
    public IReadOnlySet<string>? PointerOnlyUsers { get; init; }
    /// <summary>Optional predicate over a top-level window handle. When it returns true the window belongs to a
    /// KeyMate-aware application that receives per-user input itself (SDK pipe): background users' keys and posted
    /// clicks/wheel aimed at it are swallowed instead of delivered. The foreground user's native input is unaffected.</summary>
    public Func<nint, bool>? ClaimedWindow { get; init; }
    /// <summary>Minimum interval (ms) between system-pointer moves while a user hovers. Raw mouse packets arrive at up
    /// to 1000 Hz per device, but each injected move costs a SendInput round trip through every low-level hook; the
    /// logical pointer (overlay) still follows every packet, and the latest position is always injected within this
    /// interval (and immediately before any click or wheel). 0 = inject every packet. Default 8 ms (125 Hz).</summary>
    public int SystemPointerIntervalMilliseconds { get; init; } = 8;
    /// <summary>Same as <see cref="SystemPointerIntervalMilliseconds"/> while the user holds a button (drag, drawing),
    /// where applications see the stroke. Default 2 ms (500 Hz).</summary>
    public int DragPointerIntervalMilliseconds { get; init; } = 2;
}

public readonly record struct PointerSnapshot(string UserId, double X, double Y, int Buttons, bool HoldsSystemPointer, nint KeyboardTarget, string TargetTitle, long LastActivityTicks);

public sealed record RouterStats(long BlockedMouse, long InjectedMouse, long BackgroundClicks, long KeyQueries, long KeysNative, long KeysPosted, long KeysCoordinated, long HookTimeouts, bool MouseRouting, bool KeyboardRouting, bool Hook32, string LastFailOpen)
{
    /// <summary>Raw Input mouse packets processed by the router.</summary>
    public long MouseEvents { get; init; }
    /// <summary>Router processing time per mouse packet (Raw Input → logical pointer → injection), microseconds.</summary>
    public double MouseAverageMicroseconds { get; init; }
    public double MouseP99Microseconds { get; init; }
    /// <summary>Router time to answer one keyboard-hook query (drain Raw Input, attribute, deliver), microseconds.</summary>
    public double DecideAverageMicroseconds { get; init; }
    public double DecideP99Microseconds { get; init; }
    /// <summary>Hook-side round trip (SendMessageTimeout) of answered queries, 64-bit hook only, microseconds.</summary>
    public double HookRoundTripAverageMicroseconds { get; init; }
    public double HookRoundTripMaxMicroseconds { get; init; }
    /// <summary>Queries KeyMate only received after the hook had already timed out (key was delivered natively).</summary>
    public long StaleQueries { get; init; }
    /// <summary>Posted messages Windows refused (typically UIPI: target runs elevated).</summary>
    public long PostFailures { get; init; }
    /// <summary>Coordinated keystrokes that could not bring the target to the foreground and were posted instead.</summary>
    public long CoordinatedFallbacks { get; init; }
    /// <summary>Foreground text keys delivered with the typing user's own modifier state (another user held a modifier).</summary>
    public long KeysModifierIsolated { get; init; }
    /// <summary>Background keys / posted mouse events swallowed because <see cref="RouterOptions.ClaimedWindow"/> claimed the target.</summary>
    public long KeysClaimed { get; init; }
    public long MouseClaimed { get; init; }
    /// <summary>System-pointer moves skipped because a newer position for the hover user was already queued.</summary>
    public long CoalescedPointerMoves { get; init; }
    /// <summary>Foreground user's keys that Windows had queued to another user's (coordinated) window and KeyMate re-injected into the foreground user's window.</summary>
    public long KeysRedirected { get; init; }
    /// <summary>Coordinated deliveries after which the previous foreground window could not be re-activated.</summary>
    public long ForegroundRestoreFailures { get; init; }
    /// <summary>Coordinated keystrokes completed immediately because the target is an immersive (UWP) app, where the
    /// keyboard hook cannot run.</summary>
    public long KeysCoordinatedImmersive { get; init; }
    /// <summary>System-pointer moves injected with SendInput (absolute). Lower than <see cref="MouseEvents"/>: moves are
    /// rate-limited (<see cref="RouterOptions.SystemPointerIntervalMilliseconds"/>) and non-holders never inject.</summary>
    public long SystemPointerMoves { get; init; }
}

/// <summary>
/// Shared-desktop multi-user router. Physical mouse movement is suppressed with a low-level hook and
/// re-attributed through Raw Input to per-user logical pointers; the single Windows pointer is multiplexed
/// between users for hover, clicks, drags and wheel. Keyboards are attributed through Raw Input and a
/// documented WH_KEYBOARD hook DLL that asks KeyMate whether each keystroke belongs to the foreground
/// user (delivered natively) or to another user's own target window (posted to that window, or delivered
/// by briefly coordinating the foreground for shortcuts and applications that ignore posted keys).
/// Everything fails open: hook timeouts, missing Raw Input, crashes or a stopped router return normal input.
/// Must be created and used on the thread that owns the <see cref="RawInputService"/>.
/// </summary>
public sealed class SharedDesktopRouter : IDisposable
{
    public const uint Mark = 0x4B4D5445;
    const uint TestMarkMask = 0xFFFFFF00, TestMark = 0x4B4D0000;
    const int WM_KM_DECIDE = 0x8000 + 0x4B, WM_KM_FLUSHMOVE = 0x8000 + 0x4D, KmPostedBit = 1 << 25;
    const int RouteNative = 0, RoutePosted = 1, RouteCoordinated = 2, RouteClaimed = 3;

    sealed class UserPointer
    {
        public required string Id;
        public double X, Y;
        public int InjectedButtons, PostedButtons, LogicalButtons; // LogicalButtons: pointer-only users
        public nint PostTarget;
        public nint KeyTarget, KeyTop;
        public string Title = "";
        public long LastMove;
        public readonly byte[] Keys = new byte[256];
        public bool Caps;
        public readonly Dictionary<int, int> DownRoute = new(); // scan|ext<<8 -> route
        public int DeadVk, DeadScan; public byte[]? DeadState; // pending dead key (posted delivery)
        public int Queued; // keyboard actions waiting in the ordered delivery queue
        public System.Windows.Rect? Bounds; // optional confinement (physical pixels)
    }
    readonly record struct PendingKey(string? User, int Scan, bool Ext, bool Up, int Vk, long Stamp);
    enum ActionKind { Coordinated, Posted, Injected }
    readonly record struct KeyAction(UserPointer User, ActionKind Kind, int Vk, int Scan, bool Ext, bool Up, bool Repeat);

    readonly RawInputService raw;
    readonly Func<string, string?> ownerOf;
    readonly Func<string, double> sensitivityOf;
    readonly Dispatcher dispatcher;
    readonly Dictionary<string, UserPointer> users = new();
    readonly Dictionary<string, string> deviceOwners = new();
    readonly List<PendingKey> pending = new();
    readonly Queue<KeyAction> actions = new();
    readonly object snapshotLock = new();
    PointerSnapshot[] snapshot = Array.Empty<PointerSnapshot>();
    readonly R.LowLevelProc mouseProc;
    nint mouseHook;
    Process? hook32;
    long hook32LastStart; int hook32Restarts;
    readonly DispatcherTimer watchdog;
    UserPointer? dragUser, hoverUser;
    long blocked, blockedWindow, rawMouseWindow, injected, backgroundClicks, keyQueries, keysNative, keysPosted, keysCoordinated, lastPhysicalHookTick, keysClaimed, claimedMouse, hooklessCoordinated;
    long mouseEvents, staleQueries, postFailures, coordinatedFallbacks, keysIsolated, restoreFailures;
    int silentWindows, watchdogTicks;
    bool active, cursorHidden, keyboardInstalled, disposed, pumpScheduled;
    string lastFailOpen = "";
    // coordinated foreground session
    nint coordRestoreTo; UserPointer? coordUser; long coordGeneration;
    // caches (hot path: no per-event system queries or allocations)
    double speedGain = 1.0; bool enhancePrecision = true;
    R.RECT[] monitors = Array.Empty<R.RECT>();
    (int X, int Y, int W, int H) virtualScreen = (0, 0, 1, 1);
    readonly Dictionary<nint, (string Class, string Process)> windowInfo = new();
    readonly byte[] scratchState = new byte[256];
    readonly char[] scratchChars = new char[16];
    readonly char[] classBuffer = new char[256];
    readonly R.INPUT[] oneInput = new R.INPUT[1];
    readonly LatencyRecorder mouseLatency = new(), decideLatency = new();
    static readonly int InputSize = Marshal.SizeOf<R.INPUT>();

    public RouterOptions Options { get; private set; }
    public event Action<string>? Status;
    public event Action<string>? FailedOpen;
    public bool Active => active;
    public bool MouseRoutingActive => active && mouseHook != 0;
    public bool KeyboardRoutingActive => active && keyboardInstalled;

    public SharedDesktopRouter(RawInputService raw, Func<string, string?> ownerOf, Func<string, double> sensitivityOf, RouterOptions? options = null)
    {
        this.raw = raw; this.ownerOf = ownerOf; this.sensitivityOf = sensitivityOf; Options = options ?? new();
        dispatcher = Dispatcher.CurrentDispatcher;
        mouseProc = MouseHook;
        raw.AddHook(WndProc);
        raw.Input += OnRaw;
        watchdog = new DispatcherTimer(DispatcherPriority.Send, dispatcher) { Interval = TimeSpan.FromMilliseconds(300) };
        watchdog.Tick += (_, _) => Watchdog();
        RefreshSystemCaches();
    }

    public void Configure(RouterOptions options)
    {
        Options = options;
        if (!active) return;
        if (options.PointerOnlyUsers is { Count: > 0 } pointerOnly)
            foreach (var u in users.Values)
                if (pointerOnly.Contains(u.Id) && (u.InjectedButtons | u.PostedButtons) != 0) ReleaseUserButtons(u);
        if (options.RouteMouse && mouseHook == 0) InstallMouse(); else if (!options.RouteMouse) RemoveMouse();
        if (options.RouteKeyboard && !keyboardInstalled) InstallKeyboard(); else if (!options.RouteKeyboard) RemoveKeyboard();
        SetCursorHidden(options.HideSystemCursor && mouseHook != 0);
    }

    public void Start()
    {
        ObjectDisposedException.ThrowIf(disposed, this);
        if (active) return;
        active = true; lastFailOpen = "";
        RefreshSystemCaches();
        R.GetCursorPos(out var p);
        foreach (var u in users.Values) { if (u.X == 0 && u.Y == 0) { u.X = p.X; u.Y = p.Y; } }
        if (Options.RouteMouse) InstallMouse();
        if (Options.RouteKeyboard) InstallKeyboard();
        SetCursorHidden(Options.HideSystemCursor && mouseHook != 0);
        watchdog.Start();
        Status?.Invoke($"Shared desktop routing active (mouse {(mouseHook != 0 ? "independent" : "native")}, keyboard {(keyboardInstalled ? "independent" : "native")}).");
    }

    /// <summary>Stops routing and restores normal input: releases every button and key KeyMate pressed, unhooks, restores cursors.</summary>
    public void Stop()
    {
        if (!active) return;
        active = false; watchdog.Stop();
        actions.Clear();
        ReleaseAll();
        RemoveMouse(); RemoveKeyboard(); SetCursorHidden(false);
        dragUser = hoverUser = pendingMove = null; pending.Clear();
        coordUser = null; coordRestoreTo = 0; coordGeneration++;
        Publish();
        Status?.Invoke("Shared desktop routing stopped; normal Windows input restored.");
    }

    public RouterStats Stats
    {
        get
        {
            int q = 0, t = 0, answered = 0; long total = 0, max = 0, freq = 1;
            if (keyboardInstalled)
            {
                try { R.KmStats(out q, out t); } catch { }
                try { R.KmTiming(out answered, out total, out max, out freq); } catch { }
            }
            var (ma, mp) = mouseLatency.Summary(); var (da, dp) = decideLatency.Summary();
            return new(blocked, injected, backgroundClicks, keyQueries, keysNative, keysPosted, keysCoordinated, t, MouseRoutingActive, KeyboardRoutingActive, hook32 is { HasExited: false }, lastFailOpen)
            {
                MouseEvents = mouseEvents, MouseAverageMicroseconds = ma, MouseP99Microseconds = mp, DecideAverageMicroseconds = da, DecideP99Microseconds = dp,
                HookRoundTripAverageMicroseconds = answered > 0 && freq > 0 ? total * 1e6 / freq / answered : 0,
                HookRoundTripMaxMicroseconds = freq > 0 ? max * 1e6 / freq : 0,
                StaleQueries = staleQueries, PostFailures = postFailures, CoordinatedFallbacks = coordinatedFallbacks, KeysModifierIsolated = keysIsolated, KeysClaimed = keysClaimed, MouseClaimed = claimedMouse, CoalescedPointerMoves = coalescedMoves, KeysRedirected = keysRedirected, ForegroundRestoreFailures = restoreFailures, KeysCoordinatedImmersive = hooklessCoordinated, SystemPointerMoves = systemMoves,
            };
        }
    }

    /// <summary>Clears the latency samples (router and 64-bit hook) — used by performance measurements.</summary>
    public void ResetLatencyStats()
    {
        mouseLatency.Reset(); decideLatency.Reset();
        if (keyboardInstalled) try { R.KmResetStats(); } catch { }
    }

    public PointerSnapshot[] Snapshot() { lock (snapshotLock) return snapshot; }

    /// <summary>Releases any per-user state for a user (device disconnect, user removed): every mouse button and
    /// key that is down on that user's behalf is released (posted key-ups for posted keys, injected key-ups for
    /// native/coordinated keys that Windows still reports as down).</summary>
    public void ReleaseUser(string userId)
    {
        if (!users.TryGetValue(userId, out var u)) return;
        ReleaseUserButtons(u);
        ReleaseUserKeys(u);
        if (hoverUser == u) hoverUser = null;
        Publish();
    }

    /// <summary>Sets a user's logical pointer position (e.g. workspace placement); does not move the Windows pointer.</summary>
    public void PlaceUser(string userId, double x, double y) { var u = User(userId); (u.X, u.Y) = ClampFor(u, x, y); Publish(); }

    /// <summary>Confines a user's logical pointer to a rectangle in physical (virtual-desktop) pixels, e.g. a workspace
    /// region. Null removes the confinement (the default: users roam the whole desktop). The pointer is moved inside
    /// immediately if it is outside.</summary>
    public void SetUserBounds(string userId, System.Windows.Rect? physicalPixelBounds)
    {
        var u = User(userId);
        u.Bounds = physicalPixelBounds is { IsEmpty: false, Width: > 0, Height: > 0 } b ? b : null;
        (u.X, u.Y) = ClampFor(u, u.X, u.Y);
        Publish();
    }

    /// <summary>The ownerOf delegate is evaluated for every input packet, so reassigning a device takes effect on its
    /// next packet. Call this after changing assignments: for every device whose owner changed, the previous owner's
    /// held keys and buttons are released (so nothing stays stuck when a device moves mid-press).</summary>
    public void RefreshOwners()
    {
        if (deviceOwners.Count == 0) return;
        foreach (var (device, old) in deviceOwners.ToArray())
        {
            string now = UserFor(device);
            if (now != old) OwnerChanged(device, old, now);
        }
    }

    void OwnerChanged(string device, string old, string now)
    {
        deviceOwners[device] = now;
        if (users.ContainsKey(old)) ReleaseUser(old);
        Status?.Invoke($"Input device reassigned from {old} to {now}; {old}'s held keys and buttons were released.");
    }

    UserPointer User(string id)
    {
        if (users.TryGetValue(id, out var u)) return u;
        R.GetCursorPos(out var p);
        u = new UserPointer { Id = id, X = p.X, Y = p.Y };
        users[id] = u; return u;
    }

    // ---------------------------------------------------------------- system caches

    void RefreshSystemCaches()
    {
        R.SystemParametersInfoW(0x0070, 0, out int ws, 0); // SPI_GETMOUSESPEED 1..20
        speedGain = SpeedTable[Math.Clamp(ws, 1, 20) - 1];
        var accel = new int[3];
        enhancePrecision = !R.SystemParametersInfoW(0x0003, 0, accel, 0) || accel[2] != 0; // SPI_GETMOUSE
        virtualScreen = (R.GetSystemMetrics(76), R.GetSystemMetrics(77), Math.Max(1, R.GetSystemMetrics(78)), Math.Max(1, R.GetSystemMetrics(79)));
        var list = new List<R.RECT>(4);
        R.EnumDisplayMonitors(0, 0, (nint h, nint dc, ref R.RECT r, nint data) => { list.Add(r); return true; }, 0);
        if (list.Count > 0) monitors = list.ToArray();
    }

    // Windows pointer-speed slider (1..20) → multiplier (Microsoft "mouse pointer speed" table).
    static readonly double[] SpeedTable = { 0.03125, 0.0625, 0.125, 0.25, 0.375, 0.5, 0.625, 0.75, 0.875, 1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 2.75, 3.0, 3.25, 3.5 };

    // ---------------------------------------------------------------- mouse

    // The low-level mouse hook lives on its own thread with its own message loop. The router thread calls
    // SendInput (system pointer multiplexing); if the hook were on the same thread, every injected event would
    // wait for the router thread to return from SendInput before the hook could run (observed: ~120 ms average,
    // ~300 ms p99 per routed mouse event, i.e. the LowLevelHooksTimeout). The hook itself only classifies events.
    Thread? mouseThread;
    uint mouseThreadId;

    void InstallMouse()
    {
        if (mouseHook != 0) return;
        using var ready = new ManualResetEventSlim();
        nint hook = 0; uint tid = 0;
        var thread = new Thread(() =>
        {
            tid = R.GetCurrentThreadId();
            R.PeekMessageW(out _, 0, 0, 0, 0); // create the message queue before anyone posts WM_QUIT
            hook = R.SetWindowsHookExW(14, mouseProc, R.GetModuleHandleW(null), 0);
            ready.Set();
            if (hook == 0) return;
            while (R.GetMessageW(out var msg, 0, 0, 0) > 0) { }
            R.UnhookWindowsHookEx(hook);
        }) { IsBackground = true, Name = "KeyMate Mouse Hook", Priority = ThreadPriority.Highest };
        thread.Start();
        ready.Wait(5000);
        if (hook == 0) { FailOpen("Low-level mouse hook could not be installed; mouse input stays native."); return; }
        mouseThread = thread; mouseThreadId = tid; mouseHook = hook;
        Interlocked.Exchange(ref blockedWindow, 0); rawMouseWindow = 0; Volatile.Write(ref lastPhysicalHookTick, Environment.TickCount64);
    }

    void RemoveMouse()
    {
        if (mouseHook == 0) return;
        StopMouseThread();
        SetCursorHidden(false);
    }

    void StopMouseThread()
    {
        mouseHook = 0;
        if (mouseThread is null) return;
        R.PostThreadMessageW(mouseThreadId, 0x0012, 0, 0);
        mouseThread.Join(2000);
        mouseThread = null; mouseThreadId = 0;
    }

    unsafe nint MouseHook(int code, nint wParam, nint lParam)
    {
        if (code >= 0 && active)
        {
            var info = (R.MSLLHOOKSTRUCT*)lParam;
            uint extra = (uint)info->dwExtraInfo;
            bool injectedFlag = (info->flags & 1) != 0;
            bool testDevice = Options.VirtualTestDevices && (extra & TestMarkMask) == TestMark;
            bool touch = (extra & 0xFFFFFF00) == 0xFF515700; // pen/touch promoted mouse messages stay native
            if ((!injectedFlag || testDevice) && !touch && extra != Mark)
            {
                Interlocked.Increment(ref blocked); Interlocked.Increment(ref blockedWindow);
                Volatile.Write(ref lastPhysicalHookTick, Environment.TickCount64);
                return 1;
            }
        }
        return R.CallNextHookEx(0, code, wParam, lParam);
    }

    void OnRaw(RawInputPacket p)
    {
        if (!active) return;
        string? device = p.DeviceId;
        if (p.Extra == Mark) return; // our own injection
        if (Options.VirtualTestDevices && (p.Extra & TestMarkMask) == TestMark) device = VirtualDevice(p.Extra & 0xFF);
        else if (!p.Attributable) return;
        if (p.Kind == RawInputKind.Mouse)
        {
            rawMouseWindow++;
            if (mouseHook != 0)
            {
                long t0 = Stopwatch.GetTimestamp(); long c0 = Prof.Cyc();
                Mouse(device, p); Prof.MouseCyc += Prof.Cyc() - c0;
                mouseLatency.Add(Stopwatch.GetTimestamp() - t0); Prof.MouseTicks += Stopwatch.GetTimestamp() - t0; Prof.MouseCount++;
                mouseEvents++;
            }
        }
        else if (p.Kind == RawInputKind.Keyboard && keyboardInstalled) { FlushPendingMove(); KeyboardRaw(device, p); }
    }

    static readonly string[] virtualNames = Enumerable.Range(0, 256).Select(i => "virtual-" + i).ToArray();
    static string VirtualDevice(uint n) => virtualNames[n & 0xFF];

    string UserFor(string device) => ownerOf(device) ?? "unassigned";

    /// <summary>Owner of a device for this packet; detects reassignment (releases the previous owner's held input).</summary>
    string TrackOwner(string device)
    {
        string now = UserFor(device);
        if (!deviceOwners.TryGetValue(device, out var old)) deviceOwners[device] = now;
        else if (!ReferenceEquals(old, now) && old != now) OwnerChanged(device, old, now);
        return now;
    }

    void Mouse(string device, RawInputPacket p)
    {
        var u = User(TrackOwner(device));
        if (p.Absolute)
        {
            // Tablets, remote-desktop and VM pointers report absolute coordinates (0..65535).
            var (vx, vy, vw, vh) = p.VirtualDesktop ? virtualScreen : (0, 0, R.GetSystemMetrics(0), R.GetSystemMetrics(1));
            (u.X, u.Y) = ClampFor(u, vx + p.DeltaX * (vw - 1) / 65535.0, vy + p.DeltaY * (vh - 1) / 65535.0);
        }
        else if (p.DeltaX != 0 || p.DeltaY != 0)
        {
            double sens = Math.Clamp(sensitivityOf(u.Id), 0.1, 5);
            double speed = Math.Sqrt(p.DeltaX * (double)p.DeltaX + p.DeltaY * (double)p.DeltaY);
            double gain = sens * Ballistics(speed);
            (u.X, u.Y) = ClampFor(u, u.X + p.DeltaX * gain, u.Y + p.DeltaY * gain);
        }
        long now = Environment.TickCount64;
        bool moved = p.DeltaX != 0 || p.DeltaY != 0 || p.Absolute;
        if (Options.PointerOnlyUsers is { Count: > 0 } pointerOnly && pointerOnly.Contains(u.Id))
        {
            // Presentation/annotation pointer: logical position and buttons only; nothing reaches applications.
            if (moved) u.LastMove = now;
            if (hoverUser == u) hoverUser = null;
            ushort pf = p.ButtonFlags;
            for (int i = 0; i < 5; i++)
            {
                if ((pf & (1 << (i * 2))) != 0) u.LogicalButtons |= 1 << i;
                if ((pf & (2 << (i * 2))) != 0) u.LogicalButtons &= ~(1 << i);
            }
            Publish();
            return;
        }
        u.LogicalButtons = 0;
        ushort f0 = p.ButtonFlags;
        if (moved)
        {
            u.LastMove = now;
            bool mayHover = dragUser is null ? hoverUser is null || hoverUser == u || now - hoverUser.LastMove > Options.HoverLeaseMilliseconds : dragUser == u;
            if (mayHover)
            {
                hoverUser = u;
                RequestSystemMove(u, now);
            }
            else if (u.PostedButtons != 0 && u.PostTarget != 0) PostMouse(u, 0x0200, ButtonsToMk(u.PostedButtons));
        }
        ushort f = p.ButtonFlags;
        if (f != 0)
        {
            for (int i = 0; i < 5; i++)
            {
                if ((f & (1 << (i * 2))) != 0) Button(u, i, true);
                if ((f & (2 << (i * 2))) != 0) Button(u, i, false);
            }
            if ((f & 0x0400) != 0) Wheel(u, p.WheelDelta, false);
            if ((f & 0x0800) != 0) Wheel(u, p.WheelDelta, true);
        }
        Publish();
    }

    UserPointer? pendingMove;
    long coalescedMoves, systemMoves, lastSystemMove;
    MoveFlushTimer? flushTimer;
    void FlushPendingMove() { if (pendingMove is not null) MoveSystem(pendingMove); }

    /// <summary>Moves the system pointer to the hover user's logical position, at most once per interval. A move that
    /// arrives early is deferred (newest position wins) and injected by the flush timer when the interval expires,
    /// or earlier by a click, wheel, key or the next packet after the interval.</summary>
    void RequestSystemMove(UserPointer u, long nowMs)
    {
        int interval = Math.Max(0, dragUser == u ? Options.DragPointerIntervalMilliseconds : Options.SystemPointerIntervalMilliseconds);
        long t = Stopwatch.GetTimestamp(), due = lastSystemMove + interval * Stopwatch.Frequency / 1000;
        if (interval == 0 || t >= due) { MoveSystem(u); return; }
        if (pendingMove is not null) coalescedMoves++;
        pendingMove = u;
        (flushTimer ??= new MoveFlushTimer(raw.Handle, WM_KM_FLUSHMOVE)).Arm(due);
    }

    double Ballistics(double speed)
    {
        // Pointer speed from the cached Control Panel setting; "Enhance pointer precision" approximated by a
        // stepped acceleration curve close to the Windows default at typical mouse report rates.
        if (!enhancePrecision) return speedGain;
        return speedGain * (speed < 1.5 ? 1.0 : speed < 4 ? 1.35 : speed < 10 ? 1.8 : speed < 25 ? 2.3 : 2.7);
    }

    void Button(UserPointer u, int index, bool down)
    {
        int bit = 1 << index;
        if (down)
        {
            if ((u.InjectedButtons & bit) != 0 || (u.PostedButtons & bit) != 0) return;
            if (dragUser is null || dragUser == u)
            {
                MoveSystem(u); hoverUser = u;
                SendButton(index, true); u.InjectedButtons |= bit; dragUser = u;
            }
            else if (Options.BackgroundClicksDuringDrag)
            {
                // Concurrent drag/click while another user owns the system pointer: the press, moves and release
                // are posted to the window under this user's pointer (fixed for the duration, like capture).
                var target = DeepWindowFromPoint(u.X, u.Y);
                if (target == 0) return;
                if (u.PostedButtons == 0 && IsClaimed(R.GetAncestor(target, 2))) { claimedMouse++; return; }
                if (u.PostedButtons == 0) u.PostTarget = target;
                u.PostedButtons |= bit; backgroundClicks++;
                PostMouse(u, index switch { 0 => 0x0201, 1 => 0x0204, 2 => 0x0207, _ => 0x020B }, ButtonsToMk(u.PostedButtons), index >= 3 ? index - 2 : 0);
                SetKeyTarget(u, u.PostTarget);
            }
        }
        else
        {
            if ((u.InjectedButtons & bit) != 0)
            {
                if (dragUser == u) MoveSystem(u);
                SendButton(index, false); u.InjectedButtons &= ~bit;
                if (u.InjectedButtons == 0 && dragUser == u) dragUser = null;
                CaptureFocusSoon(u);
            }
            else if ((u.PostedButtons & bit) != 0)
            {
                u.PostedButtons &= ~bit;
                PostMouse(u, index switch { 0 => 0x0202, 1 => 0x0205, 2 => 0x0208, _ => 0x020C }, ButtonsToMk(u.PostedButtons), index >= 3 ? index - 2 : 0);
            }
        }
    }

    void Wheel(UserPointer u, short delta, bool horizontal)
    {
        if (dragUser is null || dragUser == u)
        {
            MoveSystem(u); hoverUser = u;
            Send(new R.INPUT { type = 0, mi = new R.MOUSEINPUT { mouseData = (uint)(int)delta, dwFlags = horizontal ? 0x1000u : 0x0800u, dwExtraInfo = (nint)Mark } });
        }
        else
        {
            // Someone else is dragging with the system pointer: post the wheel to the window under this user's pointer
            // (screen coordinates, as Windows does for WM_MOUSEWHEEL).
            var target = DeepWindowFromPoint(u.X, u.Y);
            if (target == 0) return;
            if (IsClaimed(R.GetAncestor(target, 2))) { claimedMouse++; return; }
            nint w = (nint)(((int)delta << 16) & unchecked((int)0xFFFF0000));
            Post(target, horizontal ? 0x020Eu : 0x020Au, w, MakeLParam((int)u.X, (int)u.Y));
        }
    }

    void MoveSystem(UserPointer u)
    {
        pendingMove = null; // the newest injected position supersedes any deferred one
        systemMoves++; lastSystemMove = Stopwatch.GetTimestamp();
        if (u.InjectedButtons == 0)
        {
            // Hover moves: SetCursorPos repositions the cursor and Windows synthesizes WM_MOUSEMOVE for the window
            // under it, without a low-level-hook round trip or an echoed WM_INPUT; ~5x cheaper than SendInput.
            long c0 = Prof.Cyc(); long t0 = Stopwatch.GetTimestamp();
            if (R.SetCursorPos((int)Math.Round(u.X), (int)Math.Round(u.Y))) injected++;
            Prof.SendCyc += Prof.Cyc() - c0; Prof.SendTicks += Stopwatch.GetTimestamp() - t0; Prof.SendCount++;
            return;
        }
        var (vx, vy, vw, vh) = virtualScreen;
        int nx = (int)Math.Round((u.X - vx) * 65535.0 / Math.Max(1, vw - 1));
        int ny = (int)Math.Round((u.Y - vy) * 65535.0 / Math.Max(1, vh - 1));
        Send(new R.INPUT { type = 0, mi = new R.MOUSEINPUT { dx = nx, dy = ny, dwFlags = 0x0001 | 0x8000 | 0x4000, dwExtraInfo = (nint)Mark } });
    }

    void SendButton(int index, bool down)
    {
        uint flags = index switch { 0 => down ? 0x02u : 0x04u, 1 => down ? 0x08u : 0x10u, 2 => down ? 0x20u : 0x40u, _ => down ? 0x80u : 0x100u };
        Send(new R.INPUT { type = 0, mi = new R.MOUSEINPUT { dwFlags = flags, mouseData = index >= 3 ? (uint)(index - 2) : 0, dwExtraInfo = (nint)Mark } });
    }

    void Send(R.INPUT input)
    {
        oneInput[0] = input;
        if (input.type == 1) injectedKeys.Add(new InjectedKey(input.ki.wScan & 0xFF, (input.ki.dwFlags & 1) != 0, (input.ki.dwFlags & 2) != 0, Environment.TickCount64));
        long t0 = Stopwatch.GetTimestamp(); long c0 = Prof.Cyc();
        if (R.SendInput(1, oneInput, InputSize) == 1) injected++;
        Prof.SendCyc += Prof.Cyc() - c0;
        Prof.SendTicks += Stopwatch.GetTimestamp() - t0; Prof.SendCount++;
    }

    bool Post(nint hwnd, uint message, nint w, nint l)
    {
        if (R.PostMessageW(hwnd, message, w, l)) return true;
        postFailures++;
        int error = Marshal.GetLastWin32Error();
        if (error == 5 && postFailures < 4) Status?.Invoke("A target window runs elevated (administrator); Windows blocks KeyMate from delivering background input to it (UIPI).");
        return false;
    }

    void PostMouse(UserPointer u, uint message, int mk, int xbutton = 0)
    {
        var pt = new R.POINT { X = (int)u.X, Y = (int)u.Y };
        R.ScreenToClient(u.PostTarget, ref pt);
        Post(u.PostTarget, message, (nint)(mk | (xbutton << 16)), MakeLParam(pt.X, pt.Y));
    }

    static int ButtonsToMk(int b) => ((b & 1) != 0 ? 1 : 0) | ((b & 2) != 0 ? 2 : 0) | ((b & 4) != 0 ? 0x10 : 0) | ((b & 8) != 0 ? 0x20 : 0) | ((b & 16) != 0 ? 0x40 : 0);
    static nint MakeLParam(int lo, int hi) => (nint)((hi << 16) | (lo & 0xFFFF));

    void ReleaseUserButtons(UserPointer u)
    {
        for (int i = 0; i < 5; i++)
        {
            if ((u.InjectedButtons & (1 << i)) != 0) SendButton(i, false);
            if ((u.PostedButtons & (1 << i)) != 0 && u.PostTarget != 0) PostMouse(u, i switch { 0 => 0x0202u, 1 => 0x0205u, 2 => 0x0208u, _ => 0x020Cu }, 0, i >= 3 ? i - 2 : 0);
        }
        u.InjectedButtons = u.PostedButtons = 0;
        if (dragUser == u) dragUser = null;
    }

    void ReleaseUserKeys(UserPointer u)
    {
        foreach (var (key, route) in u.DownRoute)
        {
            int scan = key & 0xFF; bool ext = (key & 0x100) != 0;
            int vk = (int)R.MapVirtualKeyW((uint)scan | (ext ? 0xE000u : 0), 3);
            if (route == RoutePosted)
            {
                if (u.KeyTarget != 0 && !IsModifier(vk)) Post(u.KeyTarget, 0x0101, (nint)vk, (nint)(1 | (scan << 16) | (ext ? 1 << 24 : 0) | KmPostedBit | (3 << 30)));
            }
            if (vk != 0 && (R.GetAsyncKeyState(vk) & 0x8000) != 0)
            {
                // Windows' shared key state still holds the key down (native/coordinated key, or a physically held key
                // of a background user whose device went away): inject the release.
                Send(new R.INPUT { type = 1, ki = new R.KEYBDINPUT { wVk = (ushort)vk, wScan = (ushort)scan, dwFlags = 2u | (ext ? 1u : 0u), dwExtraInfo = (nint)Mark } });
            }
        }
        u.DownRoute.Clear(); Array.Clear(u.Keys); u.DeadState = null;
    }

    void ReleaseAll()
    {
        foreach (var u in users.Values) { ReleaseUserButtons(u); ReleaseUserKeys(u); u.Queued = 0; }
    }

    void CaptureFocusSoon(UserPointer u)
    {
        dispatcher.BeginInvoke(DispatcherPriority.Background, async () =>
        {
            await Task.Delay(60);
            var fg = R.GetForegroundWindow();
            if (fg == 0) return;
            uint tid = R.GetWindowThreadProcessId(fg, out _);
            var gti = new R.GUITHREADINFO { cbSize = Marshal.SizeOf<R.GUITHREADINFO>() };
            nint focus = R.GetGUIThreadInfo(tid, ref gti) && gti.hwndFocus != 0 ? gti.hwndFocus : fg;
            // Only adopt when the click landed in the foreground window (not a KeyMate overlay).
            var under = R.GetAncestor(DeepWindowFromPoint(u.X, u.Y), 2);
            if (under == 0 || R.GetAncestor(fg, 2) == under || R.GetAncestor(R.GetWindow(under, 4), 2) == R.GetAncestor(fg, 2)) SetKeyTarget(u, focus);
            else SetKeyTarget(u, DeepWindowFromPoint(u.X, u.Y));
            Publish();
        });
    }

    void SetKeyTarget(UserPointer u, nint hwnd)
    {
        if (hwnd == 0) return;
        R.GetWindowThreadProcessId(hwnd, out uint pid);
        if (pid == Environment.ProcessId) return; // never route into KeyMate's own overlay windows
        u.KeyTarget = hwnd; u.KeyTop = R.GetAncestor(hwnd, 2);
        u.Title = WindowTitle(u.KeyTop);
    }

    static string WindowTitle(nint hwnd)
    {
        if (hwnd == 0) return "";
        var sb = new StringBuilder(128); R.GetWindowTextW(hwnd, sb, sb.Capacity); return sb.ToString();
    }

    static nint DeepWindowFromPoint(double x, double y) => R.WindowFromPoint(new R.POINT { X = (int)x, Y = (int)y });

    /// <summary>Clamps to the union of monitor rectangles (physical pixels): a pointer can never sit in a gap between
    /// monitors of different sizes or offsets; it is placed on the nearest monitor edge instead.</summary>
    (double, double) Clamp(double x, double y)
    {
        var mons = monitors;
        if (mons.Length == 0)
        {
            var (vx, vy, vw, vh) = virtualScreen;
            return (Math.Clamp(x, vx, vx + vw - 1), Math.Clamp(y, vy, vy + vh - 1));
        }
        double bestX = x, bestY = y, best = double.MaxValue;
        foreach (var m in mons)
        {
            double cx = Math.Clamp(x, m.L, m.Rr - 1), cy = Math.Clamp(y, m.T, m.B - 1);
            double d = (cx - x) * (cx - x) + (cy - y) * (cy - y);
            if (d == 0) return (x, y);
            if (d < best) { best = d; bestX = cx; bestY = cy; }
        }
        return (bestX, bestY);
    }

    /// <summary>Test hook: the clamping used for logical pointers.</summary>
    public (double X, double Y) ClampToMonitors(double x, double y) => Clamp(x, y);

    (double, double) ClampFor(UserPointer u, double x, double y)
    {
        if (u.Bounds is { } b)
        {
            x = Math.Clamp(x, b.Left, Math.Max(b.Left, b.Right - 1));
            y = Math.Clamp(y, b.Top, Math.Max(b.Top, b.Bottom - 1));
        }
        return Clamp(x, y);
    }

    void SetCursorHidden(bool hide)
    {
        if (hide == cursorHidden) return;
        if (hide) { SystemCursors.Hide(); cursorHidden = true; }
        else { SystemCursors.Restore(); cursorHidden = false; }
    }

    void Watchdog()
    {
        if (active) FlushPendingMove();
        if (!active) return;
        watchdogTicks++;
        // Fail open if the hook is suppressing physical movement but Raw Input is not reporting it.
        long blockedNow = Interlocked.Exchange(ref blockedWindow, 0);
        silentWindows = mouseHook != 0 && blockedNow >= 4 && rawMouseWindow == 0 ? silentWindows + 1 : 0;
        if (silentWindows >= 3)
        {
            silentWindows = 0;
            RemoveMouse();
            FailOpen("Mouse routing disabled: Raw Input stopped reporting suppressed mouse input. The normal Windows pointer is restored.");
        }
        // Windows silently removes hooks that time out; detect and reinstall.
        if (mouseHook != 0 && rawMouseWindow > 20 && blockedNow == 0 && Environment.TickCount64 - Volatile.Read(ref lastPhysicalHookTick) > 1500)
        {
            StopMouseThread(); InstallMouse();
            Status?.Invoke("Mouse hook was removed by Windows (timeout); reinstalled.");
        }
        rawMouseWindow = 0;
        if (keyboardInstalled && Options.RouteKeyboard && Environment.Is64BitProcess && (hook32 is null || hook32.HasExited)
            && hook32Restarts < 5 && Environment.TickCount64 - hook32LastStart > 5000) StartHook32();
        long cutoff = Stopwatch.GetTimestamp() - Stopwatch.Frequency;
        for (int i = pending.Count - 1; i >= 0; i--) if (pending[i].Stamp < cutoff) pending.RemoveAt(i);
        if (watchdogTicks % 4 == 0)
        {
            // Settings, monitor layout and window titles change rarely; refresh about once a second.
            RefreshSystemCaches();
            windowInfo.Clear();
            foreach (var u in users.Values) if (u.KeyTop != 0) u.Title = R.IsWindow(u.KeyTop) ? WindowTitle(u.KeyTop) : "";
            Publish();
        }
    }

    void FailOpen(string message)
    {
        lastFailOpen = message;
        SetCursorHidden(false);
        FailedOpen?.Invoke(message);
        Status?.Invoke(message);
    }

    // ---------------------------------------------------------------- keyboard

    void InstallKeyboard()
    {
        if (keyboardInstalled) return;
        try
        {
            hook32Restarts = 0;
            hook32 = null;
            StartHook32(); // first, so the 64-bit hook installed after it is first in the hook chain
            if (!StartKeyboardHookThread(raw.Handle, Math.Clamp(Options.KeyboardHookTimeoutMilliseconds, 6, 199), out var error))
            {
                try { if (hook32 is { HasExited: false }) hook32.Kill(); } catch { }
                hook32 = null;
                if (error is not null) throw error;
                FailOpen("Keyboard routing hook could not be installed; keyboards stay native."); return;
            }
            keyboardInstalled = true;
        }
        catch (Exception e) when (e is DllNotFoundException or EntryPointNotFoundException or BadImageFormatException)
        {
            FailOpen("KeyMate.Hook64.dll is missing; keyboards stay native (" + e.GetType().Name + ").");
        }
    }

    // The global WH_KEYBOARD hook is installed from a dedicated thread that only pumps messages. Windows runs hook
    // calls for processes of the other bitness on the installing thread, and once a call is marshaled the rest of
    // the chain stays marshaled. Installing on the router thread made every key of every app wait for the router
    // thread during stalls. Order matters too: the 64-bit hook is installed after KeyMate.Hook32Host's 32-bit hook
    // (newest hook runs first), so 64-bit apps run it in-process; 32-bit apps' calls are marshaled to this thread.
    Thread? keyboardThread;
    uint keyboardThreadId;
    volatile EventWaitHandle? hook32Ready;
    const uint WM_REINSTALL = 0x8000 + 0x4C;

    void WaitHook32Ready()
    {
        var e = hook32Ready;
        if (e is null) return;
        try { e.WaitOne(2000); } catch (ObjectDisposedException) { }
    }

    bool StartKeyboardHookThread(nint router, int timeout, out Exception? error)
    {
        using var ready = new ManualResetEventSlim();
        int ok = 0; Exception? failure = null; uint tid = 0;
        var thread = new Thread(() =>
        {
            tid = R.GetCurrentThreadId();
            R.PeekMessageW(out _, 0, 0, 0, 0);
            WaitHook32Ready();
            try { ok = R.KmInstall(router, timeout); }
            catch (Exception e) { failure = e; }
            ready.Set();
            if (ok == 0) return;
            while (R.GetMessageW(out var msg, 0, 0, 0) > 0)
            {
                if (msg.message != WM_REINSTALL) continue;
                // KeyMate.Hook32Host restarted: reinstall so the 64-bit hook is first in the chain again.
                WaitHook32Ready();
                try { R.KmUninstall(); R.KmInstall(router, timeout); } catch { }
            }
            try { R.KmUninstall(); } catch { }
        }) { IsBackground = true, Name = "KeyMate Keyboard Hook", Priority = ThreadPriority.AboveNormal };
        thread.Start();
        ready.Wait(5000);
        error = failure;
        if (ok == 0) return false;
        keyboardThread = thread; keyboardThreadId = tid;
        return true;
    }

    void StopKeyboardHookThread()
    {
        if (keyboardThread is null) return;
        R.PostThreadMessageW(keyboardThreadId, 0x0012, 0, 0);
        if (!keyboardThread.Join(2000)) { try { R.KmUninstall(); } catch { } }
        keyboardThread = null; keyboardThreadId = 0;
    }

    void StartHook32()
    {
        try
        {
            var exe = Path.Combine(AppContext.BaseDirectory, "KeyMate.Hook32Host.exe");
            if (!File.Exists(exe)) return;
            hook32LastStart = Environment.TickCount64;
            bool restart = hook32 is not null;
            if (restart) hook32Restarts++;
            string readyName = $"Local\\KeyMate.Hook32Ready.{Environment.ProcessId}.{Environment.TickCount64}";
            var old = hook32Ready;
            hook32Ready = new EventWaitHandle(false, EventResetMode.ManualReset, readyName);
            old?.Dispose();
            hook32 = Process.Start(new ProcessStartInfo(exe, $"{(ulong)raw.Handle} {Environment.ProcessId} {readyName}") { UseShellExecute = false, CreateNoWindow = true, WorkingDirectory = AppContext.BaseDirectory });
            if (restart && keyboardThreadId != 0) R.PostThreadMessageW(keyboardThreadId, WM_REINSTALL, 0, 0);
            if (hook32Restarts >= 5) Status?.Invoke("32-bit keyboard routing host keeps exiting; 32-bit applications receive keys natively.");
        }
        catch (Exception e) { Status?.Invoke("32-bit keyboard routing unavailable: " + e.Message); }
    }

    void RemoveKeyboard()
    {
        if (!keyboardInstalled) return;
        StopKeyboardHookThread();
        keyboardInstalled = false;
        try { if (hook32 is { HasExited: false }) hook32.Kill(); } catch { }
        hook32 = null;
    }

    void KeyboardRaw(string device, RawInputPacket p)
    {
        bool up = (p.KeyFlags & 1) != 0, e0 = (p.KeyFlags & 2) != 0;
        string tracked = TrackOwner(device);
        string? user = tracked == "unassigned" ? null : tracked;
        if (user is not null)
        {
            var u = User(user);
            int vk = p.VirtualKey;
            int side = vk switch
            {
                0x10 => p.ScanCode == 0x36 ? 0xA1 : 0xA0,
                0x11 => e0 ? 0xA3 : 0xA2,
                0x12 => e0 ? 0xA5 : 0xA4,
                _ => 0
            };
            if (vk == 0x14 && !up && (u.Keys[0x14] & 0x80) == 0) u.Caps = !u.Caps;
            byte v = up ? (byte)0 : (byte)0x80;
            u.Keys[vk & 0xFF] = v;
            if (side != 0)
            {
                u.Keys[side] = v;
                // generic modifier is down while either side is down
                int other = side switch { 0xA0 => 0xA1, 0xA1 => 0xA0, 0xA2 => 0xA3, 0xA3 => 0xA2, 0xA4 => 0xA5, _ => 0xA4 };
                if (up && (u.Keys[other] & 0x80) != 0) u.Keys[vk & 0xFF] = 0x80;
            }
        }
        pending.Add(new PendingKey(user, p.ScanCode, e0, up, p.VirtualKey, Stopwatch.GetTimestamp()));
        if (pending.Count > 256) pending.RemoveRange(0, pending.Count - 256);
    }

    nint WndProc(nint hwnd, int msg, nint wParam, nint lParam, ref bool handled)
    {
        if (msg == WM_KM_FLUSHMOVE)
        {
            handled = true;
            flushTimer?.Fired();
            if (active && pendingMove is not null) { long f0 = Stopwatch.GetTimestamp(); MoveSystem(pendingMove); mouseLatency.Add(Stopwatch.GetTimestamp() - f0); }
            return 0;
        }
        if (msg != WM_KM_DECIDE) return 0;
        handled = true;
        if (!active || !keyboardInstalled) return 0;
        long t0 = Stopwatch.GetTimestamp();
        try { return Decide((ulong)wParam, (long)lParam); }
        catch { return 0; } // fail open
        finally { decideLatency.Add(Stopwatch.GetTimestamp() - t0); }
    }

    nint Decide(ulong wParam, long lParam)
    {
        keyQueries++;
        int vk = (int)(wParam & 0xFF);
        queryProcess = (uint)(wParam >> 32); // 64-bit hook: process receiving the key (0 = unknown)
        // WM_INPUT for this keystroke may still be queued behind the sent message: drain it first.
        while (R.PeekMessageW(out var m, raw.Handle, 0x00FF, 0x00FF, 1)) R.DispatchMessageW(ref m);
        int scan = (int)((lParam >> 16) & 0xFF);
        bool ext = ((lParam >> 24) & 1) != 0, up = ((lParam >> 31) & 1) != 0, repeat = !up && ((lParam >> 30) & 1) != 0;
        // KeyMate's own injected keys (coordinated delivery) reach the hook too: they pass natively.
        long now = Environment.TickCount64;
        for (int i = 0; i < injectedKeys.Count; i++)
        {
            var k = injectedKeys[i];
            if (now - k.Tick > 2000) { injectedKeys.RemoveAt(i--); continue; }
            if (k.Scan == scan && k.Ext == ext && k.Up == up) { injectedKeys.RemoveAt(i); ownInjectedQueries++; return 0; }
        }
        int idx = -1;
        for (int i = 0; i < pending.Count; i++) { var k = pending[i]; if (k.Scan == scan && k.Ext == ext && k.Up == up) { idx = i; break; } }
        if ((wParam & 0x80000000) != 0)
        {
            // Stamped query (hook DLL ≥ 2): if the hook already gave up waiting, the key was delivered natively
            // (fail-open) — consume the attribution and do nothing, so it is never delivered twice.
            uint stamp = (uint)(wParam >> 8) & 0x7FFFFF, age = ((uint)Environment.TickCount - stamp) & 0x7FFFFF;
            // GetTickCount advances in ~16 ms steps on both sides, so allow two steps of slack beyond the timeout:
            // treating a query answered just in time as stale would let the key through natively (wrong window).
            if (age > (uint)Math.Clamp(Options.KeyboardHookTimeoutMilliseconds, 6, 199) + 40)
            {
                staleQueries++;
                if (trace) Status?.Invoke($"trace key vk={vk:X2} up={up} stale age={age} proc={queryProcess}");
                if (idx >= 0) pending.RemoveAt(idx);
                return 0;
            }
        }
        if (idx < 0) { keysNative++; if (trace) Status?.Invoke($"trace key vk={vk:X2} up={up} unattributed proc={queryProcess}"); return 0; }
        var key = pending[idx]; pending.RemoveAt(idx);
        if (key.User is null) { keysNative++; return 0; }
        var u = User(key.User);
        int routeKey = scan | (ext ? 0x100 : 0);
        int route;
        if (up)
        {
            if (!u.DownRoute.Remove(routeKey, out route)) route = Route(u, vk);
        }
        else if (!repeat || !u.DownRoute.TryGetValue(routeKey, out route)) { route = Route(u, vk); u.DownRoute[routeKey] = route; }
        if (trace) Status?.Invoke($"trace key vk={vk:X2} up={up} user={u.Id} route={route} fg={R.GetAncestor(R.GetForegroundWindow(), 2):X} own={u.KeyTop:X} proc={queryProcess} queued={u.Queued}");
        return Deliver(u, route, vk, scan, ext, up, repeat);
    }

    // Diagnostics: KEYMATE_ROUTER_TRACE=1 reports every keyboard decision through the Status event.
    static readonly bool trace = Environment.GetEnvironmentVariable("KEYMATE_ROUTER_TRACE") == "1";

    int Route(UserPointer u, int vk)
    {
        var fg = R.GetForegroundWindow();
        var fgTop = R.GetAncestor(fg, 2);
        if (u.KeyTarget == 0 || !R.IsWindow(u.KeyTarget)) { u.KeyTarget = 0; return RouteNative; } // no own target yet: native
        if (u.KeyTop == fgTop)
        {
            // Foreground only because of this user's own coordinated delivery: keep coordinating, so the foreground
            // is not handed back while the app is still processing this key (Chromium drops keys on blur).
            if (coordUser == u && coordRestoreTo != 0 && R.GetAncestor(coordRestoreTo, 2) != fgTop && !IsLockingOrSystemKey(vk)) return RouteCoordinated;
            return RouteNative; // this user owns the foreground window
        }
        if (IsLockingOrSystemKey(vk)) return RouteNative;
        if (IsClaimed(u.KeyTop)) return RouteClaimed; // the KeyMate-aware app takes this user's keys via its SDK pipe
        bool win = (u.Keys[0x5B] & 0x80) != 0 || (u.Keys[0x5C] & 0x80) != 0;
        if (win) return RouteNative;
        var strategy = DeliveryFor(u.KeyTarget, u.KeyTop);
        if (strategy == KeyboardDelivery.Native) return RouteNative;
        if (strategy == KeyboardDelivery.Coordinated) return RouteCoordinated;
        if (strategy == KeyboardDelivery.Posted) return RoutePosted;
        bool ctrl = (u.Keys[0x11] & 0x80) != 0, alt = (u.Keys[0x12] & 0x80) != 0;
        bool altGr = ctrl && alt && (u.Keys[0xA5] & 0x80) != 0;
        if ((ctrl || alt) && !altGr && !IsModifier(vk)) return RouteCoordinated; // shortcuts need real modifier state
        if ((u.Keys[0x10] & 0x80) != 0 && IsNavigation(vk)) return RouteCoordinated; // shift-selection needs real modifier state
        return RoutePosted;
    }

    KeyboardDelivery DeliveryFor(nint target, nint top)
    {
        var (cls, proc) = Info(target);
        var (topCls, _) = top != target ? Info(top) : (cls, proc);
        var byClass = Options.KeyboardDeliveryByClass;
        if (byClass is not null && (byClass.TryGetValue(cls, out var d) || byClass.TryGetValue(topCls, out d)) && d != KeyboardDelivery.Auto) return d;
        var byProcess = Options.KeyboardDeliveryByProcess;
        if (byProcess is not null && proc.Length > 0 && byProcess.TryGetValue(proc, out d) && d != KeyboardDelivery.Auto) return d;
        foreach (var c in Options.CoordinatedKeyboardClasses) if (ClassMatches(c, cls) || ClassMatches(c, topCls)) return KeyboardDelivery.Coordinated;
        return KeyboardDelivery.Auto;
    }

    static bool ClassMatches(string pattern, string cls) =>
        pattern.EndsWith('*') ? cls.StartsWith(pattern[..^1], StringComparison.Ordinal) : pattern == cls;

    (string Class, string Process) Info(nint hwnd)
    {
        if (hwnd == 0) return ("", "");
        if (windowInfo.TryGetValue(hwnd, out var info)) return info;
        int n = R.GetClassNameW(hwnd, classBuffer, classBuffer.Length);
        string cls = new string(classBuffer, 0, Math.Max(0, n));
        string proc = "";
        try { R.GetWindowThreadProcessId(hwnd, out uint pid); using var p = Process.GetProcessById((int)pid); proc = p.ProcessName; } catch { }
        if (windowInfo.Count > 512) windowInfo.Clear();
        return windowInfo[hwnd] = (cls, proc);
    }

    // Windows does not load global WH_KEYBOARD hook DLLs into immersive (UWP / AppContainer Store) processes. While
    // such a window is foreground, KeyMate is never asked about keys: every keyboard types into it natively.
    readonly Dictionary<uint, bool> immersive = new();
    bool IsHookless(nint hwnd)
    {
        if (hwnd == 0) return false;
        R.GetWindowThreadProcessId(hwnd, out uint pid);
        if (immersive.TryGetValue(pid, out bool v)) return v;
        nint h = R.OpenProcess(0x1000, false, pid); // PROCESS_QUERY_LIMITED_INFORMATION
        if (h != 0) { try { v = R.IsImmersiveProcess(h); } finally { R.CloseHandle(h); } }
        if (immersive.Count > 256) immersive.Clear();
        return immersive[pid] = v;
    }

    bool IsClaimed(nint top)
    {
        var f = Options.ClaimedWindow;
        if (f is null || top == 0) return false;
        try { return f(top); } catch { return false; } // a faulty predicate never blocks input
    }

    static bool IsModifier(int vk) => vk is 0x10 or 0x11 or 0x12 or 0xA0 or 0xA1 or 0xA2 or 0xA3 or 0xA4 or 0xA5 or 0x14;
    static bool IsNavigation(int vk) => vk is >= 0x21 and <= 0x28 or 0x2D or 0x2E;
    static bool IsLockingOrSystemKey(int vk) => vk is 0x5B or 0x5C or 0x2C or 0x90 or 0x91 or 0x13; // Win, PrintScreen, NumLock, ScrollLock, Pause

    nint Deliver(UserPointer u, int route, int vk, int scan, bool ext, bool up, bool repeat)
    {
        if (route == RouteNative) return DeliverNative(u, vk, scan, ext, up, repeat);
        if (route == RouteClaimed) { keysClaimed++; return 1; }
        if (IsModifier(vk)) return 1; // background users' modifiers live in their own logical state only
        if (route == RouteCoordinated || u.Queued > 0)
        {
            // Coordinated keys run after the hook has been answered (never inside it). Later keys of the same
            // user queue behind them so their order is preserved.
            Enqueue(new KeyAction(u, route == RouteCoordinated ? ActionKind.Coordinated : ActionKind.Posted, vk, scan, ext, up, repeat));
            return 1;
        }
        PostKey(u, vk, scan, ext, up, repeat);
        return 1;
    }

    uint queryProcess;
    readonly record struct InjectedKey(int Scan, bool Ext, bool Up, long Tick);
    readonly List<InjectedKey> injectedKeys = new();
    long ownInjectedQueries;
    long keysRedirected;

    nint DeliverNative(UserPointer u, int vk, int scan, bool ext, bool up, bool repeat)
    {
        if (queryProcess != 0 && u.KeyTop != 0 && !IsModifier(vk) && R.GetAncestor(R.GetForegroundWindow(), 2) == u.KeyTop)
        {
            R.GetWindowThreadProcessId(u.KeyTop, out uint ownPid);
            if (ownPid != 0 && ownPid != queryProcess)
            {
                // The key was queued to another process while the foreground briefly belonged to a coordinated
                // background user; this user owns the foreground again, so re-inject it there instead.
                // Posting is preferred where the app accepts it: an injected key could be captured by the next
                // coordinated switch of the foreground before Windows assigns it to a window.
                keysRedirected++;
                if (DeliveryFor(u.KeyTarget, u.KeyTop) == KeyboardDelivery.Auto && !UserHoldsCtrlOrAlt(u)) PostKey(u, vk, scan, ext, up, repeat);
                else Enqueue(new KeyAction(u, ActionKind.Injected, vk, scan, ext, up, repeat));
                return 1;
            }
        }
        if (u.Queued > 0 && !IsModifier(vk))
        {
            // This user's earlier coordinated keys are still queued: inject this one behind them.
            Enqueue(new KeyAction(u, ActionKind.Injected, vk, scan, ext, up, repeat));
            return 1;
        }
        if (Options.IsolateForegroundModifiers && !up && !IsModifier(vk) && OthersHoldModifiers(u) && u.KeyTarget != 0)
        {
            // Another user's Shift/Ctrl/Alt is down in Windows' shared keyboard state. A text key of the
            // foreground user is translated with this user's own modifier state and posted to the focused window.
            uint tid = R.GetWindowThreadProcessId(u.KeyTarget, out _);
            var gti = new R.GUITHREADINFO { cbSize = Marshal.SizeOf<R.GUITHREADINFO>() };
            nint focus = R.GetGUIThreadInfo(tid, ref gti) && gti.hwndFocus != 0 ? gti.hwndFocus : u.KeyTarget;
            if (!UserHoldsCtrlOrAlt(u) && Translate(u, vk, scan, focus, out int n) && n > 0 && IsPrintable(scratchChars[0]))
            {
                for (int i = 0; i < n; i++) Post(focus, 0x0102, scratchChars[i], KeyLParam(scan, ext, false, repeat));
                keysIsolated++; keysPosted++;
                u.DownRoute[scan | (ext ? 0x100 : 0)] = RoutePosted; // its release is swallowed too
                return 1;
            }
        }
        keysNative++;
        return 0;
    }

    bool OthersHoldModifiers(UserPointer u)
    {
        foreach (int m in ModifierVks)
            if ((u.Keys[m] & 0x80) == 0 && (R.GetAsyncKeyState(m) & 0x8000) != 0) return true;
        return false;
    }
    static bool UserHoldsCtrlOrAlt(UserPointer u) => (u.Keys[0x11] & 0x80) != 0 || (u.Keys[0x12] & 0x80) != 0;
    static readonly int[] ModifierVks = { 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5 };
    static bool IsPrintable(char c) => c >= 0x20 && c != 0x7F;
    static nint KeyLParam(int scan, bool ext, bool up, bool repeat) => (nint)(1 | (scan << 16) | (ext ? 1 << 24 : 0) | KmPostedBit | (repeat || up ? 1 << 30 : 0) | (up ? unchecked((int)0x80000000) : 0));

    /// <summary>Translates a key with the user's own modifier/caps state and the target thread's layout. Dead keys are
    /// remembered per user and composed with the next key. Returns false when the key is a pending dead key.</summary>
    bool Translate(UserPointer u, int vk, int scan, nint target, out int count)
    {
        Array.Copy(u.Keys, scratchState, 256);
        scratchState[vk & 0xFF] |= 0x80;
        scratchState[0x14] = (byte)(u.Caps ? 1 : 0);
        uint tid = R.GetWindowThreadProcessId(target, out _);
        nint layout = R.GetKeyboardLayout(tid);
        if (u.DeadState is null)
        {
            count = R.ToUnicodeEx((uint)vk, (uint)scan, scratchState, scratchChars, scratchChars.Length, 4, layout);
            if (count >= 0) return true;
            // Dead key: remember it for the next keystroke of this user.
            u.DeadVk = vk; u.DeadScan = scan; u.DeadState = (byte[])scratchState.Clone();
            count = 0; return false;
        }
        // Compose dead key + this key. ToUnicodeEx keeps dead-key state per calling thread when flag 4 is not set;
        // both calls run back-to-back on the router thread, so users never mix.
        var dead = u.DeadState; u.DeadState = null;
        R.ToUnicodeEx((uint)u.DeadVk, (uint)u.DeadScan, dead, scratchChars, scratchChars.Length, 0, layout);
        count = R.ToUnicodeEx((uint)vk, (uint)scan, scratchState, scratchChars, scratchChars.Length, 0, layout);
        if (count < 0)
        {
            // dead key followed by dead key: flush thread state, emit nothing special
            R.ToUnicodeEx(0x20, 0x39, new byte[256], new char[4], 4, 0, layout);
            count = 0;
        }
        return true;
    }

    void PostKey(UserPointer u, int vk, int scan, bool ext, bool up, bool repeat)
    {
        var target = u.KeyTarget;
        if (target == 0) return;
        nint lp = KeyLParam(scan, ext, up, repeat);
        if (up)
        {
            // Text keys only produced WM_CHAR: no key-up is posted for them (the target never saw a key-down).
            if (!IsTextKey(u, vk, scan, target)) Post(target, 0x0101u, (nint)vk, lp);
            keysPosted++;
            return;
        }
        if (!Translate(u, vk, scan, target, out int n)) { keysPosted++; return; } // dead key pending
        if (n > 0 && IsPrintable(scratchChars[0]))
        {
            for (int i = 0; i < n; i++) Post(target, 0x0102, scratchChars[i], lp);
        }
        else
        {
            // Non-character keys (arrows, Delete, Enter, Backspace, Tab, Esc, F-keys): post the key so the
            // target's own TranslateMessage produces the control character exactly as with native input.
            Post(target, 0x0100u, (nint)vk, lp);
        }
        keysPosted++;
    }

    bool IsTextKey(UserPointer u, int vk, int scan, nint target)
    {
        Array.Copy(u.Keys, scratchState, 256); scratchState[vk & 0xFF] = 0x80; scratchState[0x14] = (byte)(u.Caps ? 1 : 0);
        uint tid = R.GetWindowThreadProcessId(target, out _);
        int n = R.ToUnicodeEx((uint)vk, (uint)scan, scratchState, scratchChars, scratchChars.Length, 4, R.GetKeyboardLayout(tid));
        return n != 0 && (n < 0 || IsPrintable(scratchChars[0]));
    }

    // ---------------------------------------------------------------- ordered (coordinated) delivery

    void Enqueue(KeyAction a)
    {
        a.User.Queued++;
        actions.Enqueue(a);
        if (!pumpScheduled) { pumpScheduled = true; dispatcher.BeginInvoke(DispatcherPriority.Send, Pump); }
    }

    void Pump()
    {
        pumpScheduled = false;
        while (active && actions.Count > 0)
        {
            var a = actions.Dequeue();
            a.User.Queued = Math.Max(0, a.User.Queued - 1);
            try
            {
                switch (a.Kind)
                {
                    case ActionKind.Posted: PostKey(a.User, a.Vk, a.Scan, a.Ext, a.Up, a.Repeat); break;
                    case ActionKind.Injected: InjectKey(a.User, a.Vk, a.Scan, a.Ext, a.Up, false); keysNative++; break;
                    case ActionKind.Coordinated: Coordinated(a); break;
                }
            }
            catch (Exception e) { Status?.Invoke("Keyboard delivery error: " + e.Message); }
        }
    }

    void Coordinated(KeyAction a)
    {
        var u = a.User;
        if (!a.Up)
        {
            var fg = R.GetForegroundWindow();
            if (R.GetAncestor(fg, 2) != u.KeyTop)
            {
                if (coordUser is null || coordRestoreTo == 0) coordRestoreTo = fg;
                if (!ForceForeground(u.KeyTop))
                {
                    coordinatedFallbacks++;
                    PostKey(u, a.Vk, a.Scan, a.Ext, a.Up, a.Repeat);
                    return;
                }
            }
            coordUser = u; coordGeneration++;
            InjectKey(u, a.Vk, a.Scan, a.Ext, false, true);
            if (IsHookless(u.KeyTarget))
            {
                // The physical key-up will not be routed while this (immersive) window is foreground: complete the
                // keystroke now and hand the foreground back right away, so others' keys are not captured by it.
                InjectKey(u, a.Vk, a.Scan, a.Ext, true, false);
                u.DownRoute[a.Scan | (a.Ext ? 0x100 : 0)] = RouteClaimed; // swallow the real release if it is routed later
                keysCoordinated++; hooklessCoordinated++;
                ScheduleRestore(u);
                return;
            }
        }
        else
        {
            InjectKey(u, a.Vk, a.Scan, a.Ext, true, false);
        }
        keysCoordinated++;
        if (a.Up) ScheduleRestore(u);
    }

    /// <summary>Injects one keystroke (marked, so the hook passes it). With <paramref name="withModifiers"/>, the
    /// user's own modifiers are pressed around it and modifiers held only by other users are released around it.</summary>
    void InjectKey(UserPointer u, int vk, int scan, bool ext, bool up, bool withModifiers)
    {
        Span<R.INPUT> list = stackalloc R.INPUT[16];
        int n = 0;
        void K(Span<R.INPUT> l, ref int i, int key, bool keyUp) => l[i++] = new R.INPUT { type = 1, ki = new R.KEYBDINPUT { wVk = (ushort)key, wScan = (ushort)R.MapVirtualKeyW((uint)key, 0), dwFlags = (keyUp ? 2u : 0u) | (key is 0xA3 or 0xA5 ? 1u : 0u), dwExtraInfo = (nint)Mark } };
        Span<int> pressed = stackalloc int[6]; Span<int> lifted = stackalloc int[6]; int np = 0, nl = 0;
        if (withModifiers)
        {
            foreach (int m in ModifierVks)
            {
                bool mine = (u.Keys[m] & 0x80) != 0, down = (R.GetAsyncKeyState(m) & 0x8000) != 0;
                if (mine && !down) { K(list, ref n, m, false); pressed[np++] = m; }
                else if (!mine && down) { K(list, ref n, m, true); lifted[nl++] = m; }
            }
        }
        list[n++] = new R.INPUT { type = 1, ki = new R.KEYBDINPUT { wVk = (ushort)vk, wScan = (ushort)scan, dwFlags = (up ? 2u : 0u) | (ext ? 1u : 0u), dwExtraInfo = (nint)Mark } };
        for (int i = 0; i < np; i++) K(list, ref n, pressed[i], true);
        for (int i = 0; i < nl; i++) K(list, ref n, lifted[i], false);
        var arr = list[..n].ToArray();
        long tick = Environment.TickCount64;
        if (injectedKeys.Count > 64) injectedKeys.RemoveRange(0, injectedKeys.Count - 64);
        foreach (var i in arr) injectedKeys.Add(new InjectedKey((int)i.ki.wScan & 0xFF, (i.ki.dwFlags & 1) != 0, (i.ki.dwFlags & 2) != 0, tick));
        R.SendInput((uint)n, arr, InputSize);
    }

    void ScheduleRestore(UserPointer u)
    {
        long generation = coordGeneration;
        var restore = coordRestoreTo;
        var top = u.KeyTop;
        var target = u.KeyTarget;
        dispatcher.BeginInvoke(DispatcherPriority.Background, async () =>
        {
            // Let the target read the injected input before focus goes back. Never block the router thread here:
            // the target's own hook may be waiting for this thread to answer a key query.
            await TargetIdle(target, 150);
            await Task.Delay(Math.Clamp(Options.CoordinatedRestoreDelayMilliseconds, 0, 1000));
            if (generation != coordGeneration || coordUser != u) return; // another coordinated key arrived meanwhile
            if (u.DownRoute.ContainsValue(RouteCoordinated) && !IsHookless(target)) return;
            coordUser = null; coordRestoreTo = 0;
            if (restore == 0 || !R.IsWindow(restore)) return;
            var restoreTop = R.GetAncestor(restore, 2);
            // Some frameworks (e.g. WPF) re-activate themselves right after focus changes: verify and retry a few times.
            for (int attempt = 0; attempt < 4; attempt++)
            {
                if (generation != coordGeneration) return;
                var fgTop = R.GetAncestor(R.GetForegroundWindow(), 2);
                if (fgTop == restoreTop) return;
                if (fgTop != top && attempt == 0) return; // someone else moved focus meanwhile: leave it
                ForceForeground(restoreTop);
                await Task.Delay(40);
            }
            if (R.GetAncestor(R.GetForegroundWindow(), 2) != restoreTop) { restoreFailures++; Status?.Invoke("Could not return the foreground window after a coordinated shortcut."); }
        });
    }

    // Completes when the window's thread has processed everything queued before a WM_NULL (or after the timeout),
    // without blocking the router thread (SendMessageCallback; the callback runs while this thread pumps messages).
    static readonly R.SendAsyncProc idleCallback = (h, msg, data, result) =>
    {
        var handle = GCHandle.FromIntPtr(data);
        (handle.Target as TaskCompletionSource)?.TrySetResult();
        handle.Free();
    };
    static async Task TargetIdle(nint hwnd, int timeoutMs)
    {
        var tcs = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var handle = GCHandle.Alloc(tcs);
        if (!R.SendMessageCallbackW(hwnd, 0, 0, 0, idleCallback, GCHandle.ToIntPtr(handle))) { handle.Free(); return; }
        await Task.WhenAny(tcs.Task, Task.Delay(timeoutMs));
    }

    bool ForceForeground(nint top)
    {
        if (top == 0 || !R.IsWindow(top)) return false;
        if (R.GetForegroundWindow() == top) return true;
        if (R.IsIconic(top)) R.ShowWindow(top, 9);
        if (R.SetForegroundWindow(top) && R.GetForegroundWindow() == top) return true;
        uint fgThread = R.GetWindowThreadProcessId(R.GetForegroundWindow(), out _), me = R.GetCurrentThreadId();
        bool attached = fgThread != 0 && fgThread != me && R.AttachThreadInput(me, fgThread, true);
        try { R.BringWindowToTop(top); R.SetForegroundWindow(top); }
        finally { if (attached) R.AttachThreadInput(me, fgThread, false); }
        if (R.GetForegroundWindow() == top) return true;
        // Foreground lock: an (inert) marked input event makes KeyMate the last input source, then retry.
        Send(new R.INPUT { type = 1, ki = new R.KEYBDINPUT { wVk = 0xE8, dwExtraInfo = (nint)Mark } });
        Send(new R.INPUT { type = 1, ki = new R.KEYBDINPUT { wVk = 0xE8, dwFlags = 2, dwExtraInfo = (nint)Mark } });
        R.SetForegroundWindow(top);
        return R.GetForegroundWindow() == top;
    }

    // ---------------------------------------------------------------- publication

    void Publish()
    {
        long pt0 = Stopwatch.GetTimestamp();
        try {
        var arr = new PointerSnapshot[users.Count];
        int i = 0;
        foreach (var u in users.Values)
            arr[i++] = new PointerSnapshot(u.Id, u.X, u.Y, u.InjectedButtons | u.PostedButtons | u.LogicalButtons, hoverUser == u || dragUser == u, u.KeyTarget, u.Title, u.LastMove);
        lock (snapshotLock) snapshot = arr;
        } finally { Prof.PublishTicks += Stopwatch.GetTimestamp() - pt0; }
    }

    public void Dispose()
    {
        if (disposed) return;
        try { Stop(); } finally { disposed = true; raw.Input -= OnRaw; flushTimer?.Dispose(); flushTimer = null; }
    }

    /// <summary>One background thread that posts a flush message to the router window when a deferred system-pointer
    /// move falls due (high-resolution waitable timer: sub-millisecond precision without timeBeginPeriod). Armed at
    /// most once per interval; costs nothing while no pointer moves.</summary>
    sealed class MoveFlushTimer : IDisposable
    {
        readonly nint window; readonly uint message;
        readonly AutoResetEvent wake = new(false);
        readonly Thread thread;
        long due; int armed; volatile bool stop;
        public MoveFlushTimer(nint window, uint message)
        {
            this.window = window; this.message = message;
            thread = new Thread(Run) { IsBackground = true, Name = "KeyMate Pointer Flush", Priority = ThreadPriority.AboveNormal };
            thread.Start();
        }
        /// <summary>Router thread: request one flush at <paramref name="dueTimestamp"/> (Stopwatch ticks).</summary>
        public void Arm(long dueTimestamp)
        {
            if (Interlocked.Exchange(ref armed, 1) == 1) return; // already armed: it fires at the earlier due time
            Volatile.Write(ref due, dueTimestamp);
            wake.Set();
        }
        /// <summary>Router thread: the flush message was handled; the next deferred move re-arms.</summary>
        public void Fired() => Volatile.Write(ref armed, 0);
        void Run()
        {
            nint timer = R.CreateWaitableTimerExW(0, null, 0x2 /* HIGH_RESOLUTION */, 0x1F0003);
            try
            {
                while (true)
                {
                    wake.WaitOne();
                    if (stop) return;
                    long wait = Volatile.Read(ref due) - Stopwatch.GetTimestamp();
                    if (wait > 0)
                    {
                        long hundredNs = -Math.Max(1, wait * 10_000_000 / Stopwatch.Frequency); // relative
                        if (timer != 0 && R.SetWaitableTimer(timer, ref hundredNs, 0, 0, 0, false)) R.WaitForSingleObject(timer, 100);
                        else Thread.Sleep(1);
                    }
                    if (stop) return;
                    if (!R.PostMessageW(window, message, 0, 0)) Volatile.Write(ref armed, 0);
                }
            }
            finally { if (timer != 0) R.CloseHandle(timer); }
        }
        public void Dispose() { stop = true; wake.Set(); thread.Join(500); wake.Dispose(); }
    }

    /// <summary>Fixed-size ring of Stopwatch tick samples; summary computes average and p99 in microseconds.</summary>
    sealed class LatencyRecorder
    {
        readonly long[] samples = new long[8192];
        int count, next;
        public void Add(long ticks) { samples[next] = ticks; next = (next + 1) & (samples.Length - 1); if (count < samples.Length) count++; }
        public void Reset() { count = next = 0; }
        public (double Average, double P99) Summary()
        {
            if (count == 0) return (0, 0);
            var copy = new long[count]; Array.Copy(samples, copy, count);
            Array.Sort(copy);
            double scale = 1e6 / Stopwatch.Frequency;
            return (copy.Average() * scale, copy[Math.Min(count - 1, (int)Math.Ceiling(count * 0.99) - 1)] * scale);
        }
    }

    // ---------------------------------------------------------------- interop

    internal static class R
    {
        public delegate nint LowLevelProc(int code, nint wParam, nint lParam);
        public delegate bool MonitorEnumProc(nint monitor, nint dc, ref RECT rect, nint data);
        [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
        [StructLayout(LayoutKind.Sequential)] public struct MSLLHOOKSTRUCT { public POINT pt; public uint mouseData, flags, time; public nint dwExtraInfo; }
        [StructLayout(LayoutKind.Sequential)] public struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public nint dwExtraInfo; }
        [StructLayout(LayoutKind.Sequential)] public struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public nint dwExtraInfo; }
        [StructLayout(LayoutKind.Explicit)] public struct INPUT { [FieldOffset(0)] public uint type; [FieldOffset(8)] public MOUSEINPUT mi; [FieldOffset(8)] public KEYBDINPUT ki; }
        [StructLayout(LayoutKind.Sequential)] public struct MSG { public nint hwnd; public uint message; public nint wParam, lParam; public uint time; public POINT pt; }
        [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, Rr, B; }
        [StructLayout(LayoutKind.Sequential)] public struct GUITHREADINFO { public int cbSize; public uint flags; public nint hwndActive, hwndFocus, hwndCapture, hwndMenuOwner, hwndMoveSize, hwndCaret; public RECT rcCaret; }
        [DllImport("user32.dll", SetLastError = true)] public static extern nint SetWindowsHookExW(int id, LowLevelProc proc, nint module, uint thread);
        [DllImport("user32.dll")] public static extern bool UnhookWindowsHookEx(nint hook);
        [DllImport("user32.dll")] public static extern nint CallNextHookEx(nint hook, int code, nint w, nint l);
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] public static extern nint GetModuleHandleW(string? name);
        [DllImport("user32.dll", SetLastError = true)] public static extern uint SendInput(uint n, INPUT[] inputs, int size);
        [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
        [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
        [DllImport("user32.dll")] public static extern int GetSystemMetrics(int index);
        [DllImport("user32.dll")] public static extern bool SystemParametersInfoW(uint action, uint param, out int value, uint ini);
        [DllImport("user32.dll")] public static extern bool SystemParametersInfoW(uint action, uint param, int[] value, uint ini);
        [DllImport("user32.dll")] public static extern bool EnumDisplayMonitors(nint dc, nint clip, MonitorEnumProc proc, nint data);
        [DllImport("user32.dll")] public static extern nint WindowFromPoint(POINT p);
        [DllImport("user32.dll")] public static extern bool ScreenToClient(nint hwnd, ref POINT p);
        [DllImport("user32.dll", SetLastError = true)] public static extern bool PostMessageW(nint hwnd, uint msg, nint w, nint l);
        [DllImport("user32.dll")] public static extern nint SendMessageTimeoutW(nint hwnd, uint msg, nint w, nint l, uint flags, uint timeout, out nint result);
        [DllImport("user32.dll")] public static extern nint GetForegroundWindow();
        [DllImport("user32.dll")] public static extern bool SetForegroundWindow(nint hwnd);
        [DllImport("user32.dll")] public static extern bool BringWindowToTop(nint hwnd);
        [DllImport("user32.dll")] public static extern bool IsIconic(nint hwnd);
        [DllImport("user32.dll")] public static extern bool ShowWindow(nint hwnd, int cmd);
        [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(nint hwnd, out uint pid);
        [DllImport("user32.dll")] public static extern bool GetGUIThreadInfo(uint thread, ref GUITHREADINFO info);
        [DllImport("user32.dll")] public static extern nint GetAncestor(nint hwnd, uint flags);
        [DllImport("user32.dll")] public static extern nint GetWindow(nint hwnd, uint cmd);
        [DllImport("user32.dll")] public static extern bool IsWindow(nint hwnd);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(nint hwnd, char[] buffer, int max);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(nint hwnd, StringBuilder sb, int max);
        [DllImport("user32.dll")] public static extern bool PeekMessageW(out MSG msg, nint hwnd, uint min, uint max, uint remove);
        [DllImport("user32.dll")] public static extern nint DispatchMessageW(ref MSG msg);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int ToUnicodeEx(uint vk, uint scan, byte[] state, char[] buffer, int size, uint flags, nint layout);
        [DllImport("user32.dll")] public static extern nint GetKeyboardLayout(uint thread);
        [DllImport("user32.dll")] public static extern uint MapVirtualKeyW(uint code, uint type);
        [DllImport("user32.dll")] public static extern short GetAsyncKeyState(int vk);
        [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint a, uint b, bool attach);
        [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
        [DllImport("user32.dll")] public static extern bool PostThreadMessageW(uint thread, uint msg, nint wParam, nint lParam);
        [DllImport("user32.dll")] public static extern uint GetQueueStatus(uint flags);
        public delegate void SendAsyncProc(nint hwnd, uint msg, nint data, nint result);
        [DllImport("user32.dll")] public static extern bool SendMessageCallbackW(nint hwnd, uint msg, nint w, nint l, SendAsyncProc callback, nint data);
        [DllImport("user32.dll")] public static extern bool IsImmersiveProcess(nint process);
        [DllImport("kernel32.dll")] public static extern nint OpenProcess(uint access, bool inherit, uint pid);
        [DllImport("kernel32.dll")] public static extern bool CloseHandle(nint h);
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] public static extern nint CreateWaitableTimerExW(nint attributes, string? name, uint flags, uint access);
        [DllImport("kernel32.dll")] public static extern bool SetWaitableTimer(nint timer, ref long dueTime, int period, nint completion, nint arg, bool resume);
        [DllImport("kernel32.dll")] public static extern uint WaitForSingleObject(nint handle, uint milliseconds);
        [DllImport("user32.dll")] public static extern int GetMessageW(out MSG msg, nint hwnd, uint min, uint max);
        [DllImport("KeyMate.Hook64.dll")] public static extern int KmInstall(nint router, int timeoutMs);
        [DllImport("KeyMate.Hook64.dll")] public static extern void KmUninstall();
        [DllImport("KeyMate.Hook64.dll")] public static extern void KmStats(out int queries, out int timeouts);
        [DllImport("KeyMate.Hook64.dll")] public static extern void KmTiming(out int answered, out long totalTicks, out long maxTicks, out long frequency);
        [DllImport("KeyMate.Hook64.dll")] public static extern void KmResetStats();
    }
}

/// <summary>Hides/restores the Windows system cursors. Restore uses SPI_SETCURSORS, which reloads the user's
/// cursor scheme from the registry, so it also repairs a session after a crash (see KeyMate.Recovery).</summary>
public static class SystemCursors
{
    static readonly uint[] Ids = { 32512, 32513, 32514, 32515, 32516, 32642, 32643, 32644, 32645, 32646, 32648, 32649, 32650, 32651 };
    [DllImport("user32.dll")] static extern nint CreateCursor(nint inst, int x, int y, int w, int h, byte[] and, byte[] xor);
    [DllImport("user32.dll")] static extern bool SetSystemCursor(nint cursor, uint id);
    [DllImport("user32.dll")] static extern bool SystemParametersInfoW(uint action, uint param, nint value, uint ini);
    public static bool Hidden { get; private set; }
    public static string MarkerPath => Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "KeyMate", "cursor-hidden.marker");
    public static void Hide()
    {
        try { Directory.CreateDirectory(Path.GetDirectoryName(MarkerPath)!); File.WriteAllText(MarkerPath, Environment.ProcessId.ToString()); } catch { }
        var and = Enumerable.Repeat((byte)0xFF, 32 * 4).ToArray(); var xor = new byte[32 * 4];
        foreach (var id in Ids) SetSystemCursor(CreateCursor(0, 0, 0, 32, 32, and, xor), id); // SetSystemCursor takes ownership
        Hidden = true;
    }
    public static void Restore()
    {
        SystemParametersInfoW(0x0057, 0, 0, 0); // SPI_SETCURSORS: reload the user's scheme
        Hidden = false;
        try { File.Delete(MarkerPath); } catch { }
    }
}
