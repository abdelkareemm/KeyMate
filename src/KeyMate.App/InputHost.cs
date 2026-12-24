using System.Collections.Immutable;
using System.Windows.Threading;
using KeyMate.Windows;

namespace KeyMate.App;

/// <summary>
/// Owns KeyMate's single <see cref="RawInputService"/> and the <see cref="SharedDesktopRouter"/> on a dedicated
/// STA input thread with its own dispatcher loop, so routing never waits on the UI. Raw packets are forwarded to
/// the UI thread in batches: high-rate pure mouse moves are coalesced per device and delivered on the UI frame
/// tick, while buttons, wheel and keys are scheduled immediately. All router calls are marshaled to the input thread.
/// </summary>
public sealed class InputHost : IDisposable
{
    static readonly TimeSpan CallTimeout = TimeSpan.FromSeconds(2);
    const int MaxBatch = 8192;

    readonly Dispatcher ui;
    readonly Thread thread;
    readonly ManualResetEventSlim ready = new();
    Dispatcher? input;
    RawInputService? raw;
    SharedDesktopRouter? router;

    // Device -> user and user -> sensitivity maps read by the router on the input thread; swapped atomically.
    ImmutableDictionary<string, string> owners = ImmutableDictionary.Create<string, string>(StringComparer.OrdinalIgnoreCase);
    ImmutableDictionary<string, double> sensitivity = ImmutableDictionary<string, double>.Empty;

    readonly object gate = new();
    List<RawInputPacket> batch = new(), spare = new();
    readonly Dictionary<string, int> moveIndex = new(StringComparer.Ordinal);
    int scheduled;
    long forwarded, coalesced, dropped;
    volatile IReadOnlyList<InputDevice> devices = Array.Empty<InputDevice>();
    volatile bool routing, disposed;

    /// <summary>Batches of raw packets, raised on the UI thread. Typed content is never retained by KeyMate.</summary>
    public event Action<IReadOnlyList<RawInputPacket>>? Packets;
    public event Action<IReadOnlyList<InputDevice>>? DevicesChanged;
    /// <summary>Ctrl+Alt+F11 pressed. Routing has already been stopped on the input thread when this is raised.</summary>
    public event Action? EmergencyStop;
    public event Action<string>? Status;
    public event Action<string>? FailedOpen;

    public string? StartError { get; private set; }
    public bool IsRunning => raw is not null && StartError is null;
    public bool RouterAvailable => router is not null;
    public bool Routing => routing;
    public IReadOnlyList<InputDevice> Devices => devices;
    public bool EmergencyShortcutRegistered => raw?.EmergencyShortcutRegistered ?? false;
    public long PacketCount => raw?.PacketCount ?? 0;
    public long MalformedPacketCount => raw?.MalformedPacketCount ?? 0;
    public long ForwardedPackets => Interlocked.Read(ref forwarded);
    public long CoalescedMoves => Interlocked.Read(ref coalesced);
    public long DroppedPackets => Interlocked.Read(ref dropped);

    public InputHost(Dispatcher ui)
    {
        this.ui = ui;
        thread = new Thread(Run) { IsBackground = true, Name = "KeyMate Input" };
        thread.SetApartmentState(ApartmentState.STA);
    }

    public void Start()
    {
        thread.Start();
        if (!ready.Wait(TimeSpan.FromSeconds(10))) StartError = "Input thread did not start within 10 seconds.";
    }

    void Run()
    {
        input = Dispatcher.CurrentDispatcher;
        input.UnhandledException += (_, e) =>
        {
            // Fail open: any failure on the input thread stops routing (restores pointer, keys, buttons).
            e.Handled = true;
            try { router?.Stop(); } catch { }
            routing = false;
            Post(() => FailedOpen?.Invoke("Input thread failure (" + e.Exception.GetType().Name + "); routing stopped and normal input restored."));
        };
        try
        {
            raw = new RawInputService();
            raw.Input += Forward;
            raw.DevicesChanged += () => { var list = raw.Devices; devices = list; Post(() => DevicesChanged?.Invoke(list)); };
            raw.Status += s => Post(() => Status?.Invoke(s));
            raw.EmergencyStop += () =>
            {
                try { router?.Stop(); } catch { }
                routing = false;
                Post(() => EmergencyStop?.Invoke());
            };
            raw.Start();
            try
            {
                router = new SharedDesktopRouter(raw, OwnerOf, SensitivityOf);
                router.Status += s => Post(() => Status?.Invoke(s));
                router.FailedOpen += s => Post(() => FailedOpen?.Invoke(s));
            }
            catch (Exception ex) { router = null; Post(() => Status?.Invoke("Shared desktop router unavailable (" + ex.GetType().Name + "). Input observation only.")); }
        }
        catch (Exception ex) { StartError = "Input initialization failed: " + ex.GetType().Name + ". Normal Windows input remains active."; }
        ready.Set();
        if (StartError is not null) return;
        Dispatcher.Run();
    }

    string? OwnerOf(string device) => owners.TryGetValue(device, out var user) ? user : null;
    double SensitivityOf(string user) => sensitivity.TryGetValue(user, out var s) ? s : 1.0;

    /// <summary>Publishes new device ownership and sensitivity maps (thread-safe, atomic swap).</summary>
    public void UpdateMaps(IEnumerable<KeyValuePair<string, string>> deviceOwners, IEnumerable<KeyValuePair<string, double>> userSensitivity)
    {
        Volatile.Write(ref owners, ImmutableDictionary.CreateRange(StringComparer.OrdinalIgnoreCase, deviceOwners));
        Volatile.Write(ref sensitivity, ImmutableDictionary.CreateRange(StringComparer.Ordinal, userSensitivity));
    }

    // ------------------------------------------------------------ forwarding (input thread -> UI thread)

    void Forward(RawInputPacket p)
    {
        if (p.Extra == SharedDesktopRouter.Mark) return; // KeyMate's own injected input
        bool pureMove = p.Kind == RawInputKind.Mouse && p.ButtonFlags == 0;
        lock (gate)
        {
            if (pureMove && moveIndex.TryGetValue(p.DeviceId, out var i) && batch[i].Absolute == p.Absolute)
            {
                var q = batch[i];
                batch[i] = p.Absolute ? p : p with { DeltaX = q.DeltaX + p.DeltaX, DeltaY = q.DeltaY + p.DeltaY };
                coalesced++;
            }
            else
            {
                if (batch.Count >= MaxBatch) { dropped++; return; }
                batch.Add(p);
                if (pureMove) moveIndex[p.DeviceId] = batch.Count - 1;
                else moveIndex.Remove(p.DeviceId); // keep move/button ordering per device
            }
            forwarded++;
        }
        // Moves are drained by the UI frame tick; discrete events are scheduled right away.
        if (!pureMove && Interlocked.Exchange(ref scheduled, 1) == 0) ui.BeginInvoke(DispatcherPriority.Input, Drain);
    }

    /// <summary>Delivers pending packets on the UI thread. Called by the UI frame timer and for discrete events.</summary>
    public void Drain()
    {
        List<RawInputPacket> taken;
        lock (gate)
        {
            Interlocked.Exchange(ref scheduled, 0);
            if (batch.Count == 0) return;
            taken = batch; batch = spare; spare = taken; moveIndex.Clear();
        }
        try { Packets?.Invoke(taken); }
        finally { taken.Clear(); }
    }

    void Post(Action action) { if (!disposed) ui.BeginInvoke(DispatcherPriority.Normal, action); }

    // ------------------------------------------------------------ router control (UI thread -> input thread)

    T? Call<T>(Func<T> f, T? fallback = default)
    {
        if (input is null || StartError is not null || disposed) return fallback;
        if (input.CheckAccess()) return f();
        return input.Invoke(f, DispatcherPriority.Send, CancellationToken.None, CallTimeout);
    }

    /// <summary>Starts shared-desktop routing with the given options; returns false if unavailable.</summary>
    public bool StartRouting(RouterOptions options)
    {
        return Call(() =>
        {
            if (router is null) return false;
            router.Configure(options);
            router.Start();
            routing = router.Active;
            return routing;
        });
    }

    /// <summary>Stops routing and restores normal input. Safe to call repeatedly and from failure paths.</summary>
    public void StopRouting()
    {
        try { Call(() => { router?.Stop(); routing = false; return true; }); }
        catch (Exception) { routing = false; } // timeouts: the input thread restores on its own Stop/Dispose path
    }

    public void Configure(RouterOptions options) => Call(() => { router?.Configure(options); return true; });

    public void PlaceUser(string userId, double x, double y) => Call(() => { if (router is not null) router.PlaceUser(userId, x, y); return true; });

    /// <summary>Confines (or, with null, frees) a user's logical pointer to a physical-pixel rectangle.</summary>
    public void SetUserBounds(string userId, System.Windows.Rect? bounds) => Call(() => { router?.SetUserBounds(userId, bounds); return true; });

    /// <summary>Applies device reassignments made through <see cref="UpdateMaps"/> while routing (releases the previous owner's held input).</summary>
    public void RefreshOwners() => Call(() => { router?.RefreshOwners(); return true; });

    public void ReleaseUser(string userId) => input?.BeginInvoke(() => { try { router?.ReleaseUser(userId); } catch { } });

    public PointerSnapshot[] Snapshot() => router?.Snapshot() ?? Array.Empty<PointerSnapshot>();

    public RouterStats? Stats()
    {
        try { return Call(() => router?.Stats); } catch (Exception) { return null; }
    }

    public bool MouseRoutingActive => Call(() => router?.MouseRoutingActive ?? false);
    public bool KeyboardRoutingActive => Call(() => router?.KeyboardRoutingActive ?? false);

    public void RefreshDevices() => input?.BeginInvoke(() => raw?.RefreshDevices());

    /// <summary>Process-local legacy suppression for KeyMate-aware surfaces (Collaboration). Throws on failure.</summary>
    public void SetLocalLegacySuppression(bool enabled) => Call(() => { raw?.SetLocalLegacySuppression(enabled); return true; });

    public void Dispose()
    {
        if (disposed) return;
        try { Call(() => { try { router?.Dispose(); } finally { raw?.Dispose(); } routing = false; return true; }); }
        catch (Exception) { }
        disposed = true;
        try { input?.InvokeShutdown(); } catch { }
        if (thread.IsAlive) thread.Join(TimeSpan.FromSeconds(2));
        ready.Dispose();
    }
}
