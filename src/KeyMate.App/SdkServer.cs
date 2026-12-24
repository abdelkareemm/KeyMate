using System;
using System.Buffers;
using System.Buffers.Binary;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text;
using System.Text.Json;
using System.Threading;
using System.Threading.Channels;
using System.Threading.Tasks;
using KeyMate.Windows;

namespace KeyMate.App;

/// <summary>A KeyMate user as exposed to SDK clients (profile id, display name, #RRGGBB colour).</summary>
public sealed record SdkUser(string Id, string Name, string Color);

/// <summary>A connected KeyMate-aware application. <see cref="ProcessId"/> is the OS-reported pipe client PID.</summary>
public sealed record SdkClientInfo(int ClientId, string AppName, int ProcessId, string ProcessName, bool Claimed, DateTimeOffset ConnectedUtc);

/// <summary>Inputs for translating one key press to text (see <see cref="SdkServer.TranslateKey"/>).</summary>
public readonly record struct SdkKeyTranslation(int VirtualKey, int ScanCode, byte[] KeyState, nint TargetWindow);

/// <summary>
/// App-side server of the KeyMate SDK (protocol v1, see docs/SDK.md and src/KeyMate.Sdk/Protocol.cs).
/// <para>Privacy/permission model:</para>
/// <list type="bullet">
/// <item>Local only: named pipe <c>KeyMate.Sdk.&lt;session&gt;</c>, ACL = current user only, NETWORK logons denied; clients in
/// another Windows session are refused. Opt-in: nothing listens until <see cref="Start"/> is called (setting off by default).</item>
/// <item>The client's identity is the OS-reported pipe client PID (the PID in "hello" is ignored), so an app can only
/// receive input for its own windows.</item>
/// <item>Pointer/button/wheel events of a user go only to the process that owns the window under that user's pointer
/// (or that captured the pointer by a press in its window). Key events go only to the process owning that user's
/// keyboard target. Other apps see nothing but the user list (id, name, colour) and the routing state.</item>
/// <item>Nothing typed is logged, stored or reported in <see cref="Status"/>; text is produced per key, per user and
/// written only to the owning process's pipe.</item>
/// </list>
/// Threading: Publish*/SetUsers/SetRouting may be called from any single thread (KeyMate calls them on the UI thread);
/// they only enqueue frames. Each client has its own reader and writer; a client that stops reading is disconnected.
/// </summary>
public sealed class SdkServer : IDisposable
{
    public const int ProtocolVersion = 1;
    public const int MaxFrameBytes = 64 * 1024;
    const int QueueLimit = 4096;
    const int MaxClients = 16;
    static readonly TimeSpan HelloTimeout = TimeSpan.FromSeconds(5);
    static readonly string[] ButtonNames = { "left", "right", "middle", "x1", "x2" };

    readonly string pipeName;
    readonly int sessionId = Process.GetCurrentProcess().SessionId;
    readonly object gate = new();
    readonly List<Session> sessions = new();
    readonly Dictionary<string, UserState> users = new(StringComparer.Ordinal);
    IReadOnlyList<SdkUser> userList = Array.Empty<SdkUser>();
    CancellationTokenSource? cts;
    Task? acceptLoop;
    bool routing;
    int nextClientId;

    public SdkServer(string? pipeName = null) => this.pipeName = pipeName ?? PipeNameForSession(Process.GetCurrentProcess().SessionId);

    public static string PipeNameForSession(int session) => "KeyMate.Sdk." + session.ToString(System.Globalization.CultureInfo.InvariantCulture);

    public string PipeName => pipeName;
    public bool IsRunning => cts is not null;

    /// <summary>Connection-level status lines (never contains input content). Raised on a worker thread.</summary>
    public event Action<string>? Status;
    /// <summary>A client connected or disconnected. Raised on a worker thread.</summary>
    public event Action? ClientsChanged;

    /// <summary>Optional per-app consent hook (called on a worker thread). Return false to refuse the app.</summary>
    public Func<SdkClientInfo, bool>? Authorize { get; set; }

    // Window system seams (overridable for tests).
    public Func<double, double, nint> WindowAt { get; set; } = (x, y) => N.WindowFromPoint(new N.POINT { X = (int)Math.Floor(x), Y = (int)Math.Floor(y) });
    public Func<nint, int> ProcessOfWindow { get; set; } = h => { if (h == 0) return 0; N.GetWindowThreadProcessId(h, out uint pid); return (int)pid; };
    public Func<nint> ForegroundWindow { get; set; } = N.GetForegroundWindow;
    public Func<SdkKeyTranslation, string?> TranslateKey { get; set; } = DefaultTranslate;

    public IReadOnlyList<SdkClientInfo> Clients { get { lock (gate) return sessions.Where(s => s.Ready).Select(s => s.Info).ToArray(); } }

    /// <summary>
    /// True when the window belongs to a connected app that claimed per-user input (it handles KeyMate users itself).
    /// Thread-safe; intended for the router to avoid double delivery (see docs/SDK.md).
    /// </summary>
    public bool IsClaimed(nint hwnd)
    {
        int pid = ProcessOfWindow(hwnd);
        if (pid == 0) return false;
        lock (gate) return sessions.Any(s => s.Ready && s.Claimed && s.Pid == pid);
    }

    // ================================================================== lifecycle

    public void Start()
    {
        lock (gate)
        {
            if (cts is not null) return;
            cts = new CancellationTokenSource();
            var token = cts.Token;
            acceptLoop = Task.Run(() => AcceptLoop(token));
        }
        Status?.Invoke("SDK server listening (local pipe, current user only).");
    }

    public void Stop()
    {
        CancellationTokenSource? c; Task? loop; Session[] open;
        lock (gate)
        {
            c = cts; loop = acceptLoop; cts = null; acceptLoop = null;
            open = sessions.ToArray();
        }
        if (c is null) return;
        c.Cancel();
        foreach (var s in open) s.Close();
        try { loop?.Wait(TimeSpan.FromSeconds(2)); } catch (Exception) { }
        Status?.Invoke("SDK server stopped.");
    }

    public void Dispose() => Stop();

    NamedPipeServerStream CreatePipe()
    {
        var security = new PipeSecurity();
        var me = WindowsIdentity.GetCurrent().User ?? throw new InvalidOperationException("No user SID.");
        security.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(WellKnownSidType.NetworkSid, null), PipeAccessRights.FullControl, AccessControlType.Deny));
        security.AddAccessRule(new PipeAccessRule(me, PipeAccessRights.ReadWrite | PipeAccessRights.CreateNewInstance | PipeAccessRights.Synchronize, AccessControlType.Allow));
        return NamedPipeServerStreamAcl.Create(pipeName, PipeDirection.InOut, NamedPipeServerStream.MaxAllowedServerInstances, PipeTransmissionMode.Byte,
            PipeOptions.Asynchronous, 4096, 4096, security);
    }

    async Task AcceptLoop(CancellationToken ct)
    {
        while (!ct.IsCancellationRequested)
        {
            NamedPipeServerStream pipe;
            try { pipe = CreatePipe(); }
            catch (Exception e)
            {
                Status?.Invoke("SDK pipe unavailable (" + e.GetType().Name + "); retrying.");
                try { await Task.Delay(2000, ct).ConfigureAwait(false); } catch (OperationCanceledException) { }
                continue;
            }
            try { await pipe.WaitForConnectionAsync(ct).ConfigureAwait(false); }
            catch (Exception) { pipe.Dispose(); continue; }
            _ = Task.Run(() => RunSession(pipe, ct));
        }
    }

    // ================================================================== sessions

    sealed class Session
    {
        public readonly NamedPipeServerStream Pipe;
        public readonly CancellationTokenSource Cts;
        public readonly Channel<byte[]> Out = Channel.CreateBounded<byte[]>(new BoundedChannelOptions(QueueLimit) { SingleReader = true, FullMode = BoundedChannelFullMode.Wait });
        public int Id, Pid;
        public bool Ready, Claimed;
        public SdkClientInfo Info = null!;
        public Session(NamedPipeServerStream pipe, CancellationToken ct) { Pipe = pipe; Cts = CancellationTokenSource.CreateLinkedTokenSource(ct); }
        public void Close() { try { Cts.Cancel(); } catch (ObjectDisposedException) { } Out.Writer.TryComplete(); }
    }

    async Task RunSession(NamedPipeServerStream pipe, CancellationToken serverCt)
    {
        var s = new Session(pipe, serverCt);
        var ct = s.Cts.Token;
        Task? writer = null;
        try
        {
            if (!N.GetNamedPipeClientProcessId(pipe.SafePipeHandle, out uint pid) || pid == 0) { await Deny(pipe, "Client process could not be identified.", ct); return; }
            if (!N.ProcessIdToSessionId(pid, out uint clientSession) || clientSession != (uint)sessionId) { await Deny(pipe, "Client is in another Windows session.", ct); return; }

            byte[]? hello;
            using (var helloCts = CancellationTokenSource.CreateLinkedTokenSource(ct))
            {
                helloCts.CancelAfter(HelloTimeout);
                try { hello = await ReadFrame(pipe, helloCts.Token).ConfigureAwait(false); }
                catch (OperationCanceledException) when (!ct.IsCancellationRequested) { await Deny(pipe, "No hello received.", ct); return; }
            }
            if (hello is null) return;
            string app; bool claim; int protocol;
            using (var doc = JsonDocument.Parse(hello))
            {
                var root = doc.RootElement;
                if (root.ValueKind != JsonValueKind.Object || Str(root, "t") != "hello") { await Deny(pipe, "First message must be hello.", ct); return; }
                protocol = root.TryGetProperty("protocol", out var pv) && pv.TryGetInt32(out var p) ? p : 0;
                app = Clean(Str(root, "app") ?? "app", 128);
                claim = root.TryGetProperty("claim", out var cv) && cv.ValueKind == JsonValueKind.True;
            }
            if (protocol != ProtocolVersion) { await Deny(pipe, $"Unsupported protocol {protocol}; KeyMate speaks {ProtocolVersion}.", ct); return; }

            string processName = "";
            try { using var proc = Process.GetProcessById((int)pid); processName = proc.ProcessName; } catch (Exception) { }
            s.Pid = (int)pid; s.Claimed = claim;
            s.Info = new SdkClientInfo(Interlocked.Increment(ref nextClientId), app, (int)pid, processName, claim, DateTimeOffset.UtcNow);
            s.Id = s.Info.ClientId;
            if (Authorize is { } authorize && !authorize(s.Info)) { await Deny(pipe, "KeyMate did not authorize this app.", ct); return; }

            lock (gate)
            {
                if (sessions.Count(x => x.Ready) < MaxClients)
                {
                    sessions.Add(s);
                    s.Ready = true;
                    Enqueue(s, Frame(w => { w.WriteString("t", "welcome"); w.WriteNumber("protocol", ProtocolVersion); w.WriteNumber("serverPid", Environment.ProcessId); w.WriteNumber("session", sessionId); w.WriteBoolean("routing", routing); w.WriteNumber("clientId", s.Id); w.WriteNumber("clientPid", s.Pid); }));
                    Enqueue(s, UsersFrame());
                    // Make the next publish re-evaluate every user, so the new app learns about pointers/focus already on it.
                    foreach (var u in users.Values) u.Dirty = true;
                }
            }
            if (!s.Ready) { await Deny(pipe, "Too many KeyMate-aware apps connected.", ct); return; }
            Status?.Invoke($"SDK app connected: {app} (pid {pid}).");
            ClientsChanged?.Invoke();

            writer = WriteLoop(s);
            while (!ct.IsCancellationRequested)
            {
                var frame = await ReadFrame(pipe, ct).ConfigureAwait(false);
                if (frame is null) break;
                using var doc = JsonDocument.Parse(frame);
                var root = doc.RootElement;
                if (root.ValueKind != JsonValueKind.Object) throw new InvalidDataException("Message is not an object.");
                switch (Str(root, "t"))
                {
                    case "claim":
                        bool enabled = root.TryGetProperty("enabled", out var ev) && ev.ValueKind == JsonValueKind.True;
                        lock (gate) { s.Claimed = enabled; s.Info = s.Info with { Claimed = enabled }; }
                        ClientsChanged?.Invoke();
                        break;
                    case "ping":
                        long id = root.TryGetProperty("id", out var iv) && iv.TryGetInt64(out var l) ? l : 0;
                        lock (gate) Enqueue(s, Frame(w => { w.WriteString("t", "pong"); w.WriteNumber("id", id); }));
                        break;
                    case "bye":
                        return;
                    // unknown types are ignored (forward compatibility)
                }
            }
        }
        catch (OperationCanceledException) { }
        catch (Exception e) when (e is IOException or InvalidDataException or JsonException or EndOfStreamException or ObjectDisposedException or UnauthorizedAccessException)
        {
            if (s.Ready) Status?.Invoke($"SDK app {s.Info.AppName} disconnected ({e.GetType().Name}).");
        }
        finally
        {
            bool wasReady;
            lock (gate) { wasReady = sessions.Remove(s); s.Ready = false; }
            s.Close();
            if (writer is not null) { try { await writer.ConfigureAwait(false); } catch (Exception) { } }
            try { pipe.Dispose(); } catch (Exception) { }
            s.Cts.Dispose();
            if (wasReady) { Status?.Invoke($"SDK app disconnected: {s.Info.AppName}."); ClientsChanged?.Invoke(); }
        }
    }

    static async Task WriteLoop(Session s)
    {
        try
        {
            await foreach (var frame in s.Out.Reader.ReadAllAsync(s.Cts.Token).ConfigureAwait(false))
                await s.Pipe.WriteAsync(frame, s.Cts.Token).ConfigureAwait(false);
        }
        catch (Exception) { s.Close(); }
    }

    static async Task Deny(NamedPipeServerStream pipe, string reason, CancellationToken ct)
    {
        try
        {
            var frame = Frame(w => { w.WriteString("t", "denied"); w.WriteString("reason", reason); });
            using var t = CancellationTokenSource.CreateLinkedTokenSource(ct);
            t.CancelAfter(1000);
            await pipe.WriteAsync(frame, t.Token).ConfigureAwait(false);
            await Task.Run(pipe.WaitForPipeDrain).WaitAsync(TimeSpan.FromSeconds(1)).ConfigureAwait(false);
        }
        catch (Exception) { }
    }

    static async Task<byte[]?> ReadFrame(Stream stream, CancellationToken ct)
    {
        var header = new byte[4];
        int got = 0;
        while (got < 4)
        {
            int n = await stream.ReadAsync(header.AsMemory(got), ct).ConfigureAwait(false);
            if (n == 0) { if (got == 0) return null; throw new EndOfStreamException("Truncated frame header."); }
            got += n;
        }
        uint length = BinaryPrimitives.ReadUInt32LittleEndian(header);
        if (length == 0 || length > MaxFrameBytes) throw new InvalidDataException("Invalid frame length.");
        var payload = new byte[length];
        await stream.ReadExactlyAsync(payload, ct).ConfigureAwait(false);
        return payload;
    }

    static string? Str(JsonElement e, string name) => e.TryGetProperty(name, out var v) && v.ValueKind == JsonValueKind.String ? v.GetString() : null;

    static string Clean(string s, int max)
    {
        var sb = new StringBuilder(Math.Min(s.Length, max));
        foreach (var c in s) { if (sb.Length >= max) break; if (!char.IsControl(c)) sb.Append(c); }
        return sb.Length == 0 ? "app" : sb.ToString();
    }

    static byte[] Frame(Action<Utf8JsonWriter> body)
    {
        var buffer = new ArrayBufferWriter<byte>(128);
        buffer.GetSpan(4); buffer.Advance(4); // length placeholder
        using (var w = new Utf8JsonWriter(buffer))
        {
            w.WriteStartObject(); body(w); w.WriteEndObject();
        }
        var frame = buffer.WrittenSpan.ToArray();
        BinaryPrimitives.WriteUInt32LittleEndian(frame, (uint)(frame.Length - 4));
        return frame;
    }

    // Must hold gate.
    void Enqueue(Session s, byte[] frame)
    {
        if (!s.Ready) return;
        if (!s.Out.Writer.TryWrite(frame))
        {
            s.Ready = false;
            s.Close();
            Status?.Invoke($"SDK app {s.Info.AppName} is not reading events; disconnected.");
        }
    }

    // Must hold gate.
    bool HasClient(int pid)
    {
        if (pid == 0) return false;
        foreach (var s in sessions) if (s.Ready && s.Pid == pid) return true;
        return false;
    }

    // Must hold gate.
    void SendTo(int pid, Func<byte[]> frame)
    {
        if (!HasClient(pid)) return;
        var bytes = frame();
        foreach (var s in sessions.ToArray()) if (s.Ready && s.Pid == pid) Enqueue(s, bytes);
    }

    // Must hold gate.
    void Broadcast(byte[] frame) { foreach (var s in sessions.ToArray()) Enqueue(s, frame); }

    // ================================================================== state published by KeyMate

    sealed class UserState
    {
        public readonly string Id;
        public double X, Y;
        public bool Known, Dirty = true;
        public int Buttons, InsidePid, CapturePid, FocusPid;
        public nint KeyTarget;
        public bool Caps;
        public readonly byte[] Keys = new byte[256];
        public readonly int[] KeyPid = new int[256]; // which process received the down of each held key
        public UserState(string id) => Id = id;
    }

    UserState GetUser(string id)
    {
        if (!users.TryGetValue(id, out var u)) users[id] = u = new UserState(id);
        return u;
    }

    byte[] UsersFrame() => Frame(w =>
    {
        w.WriteString("t", "users");
        w.WriteStartArray("users");
        foreach (var u in userList) { w.WriteStartObject(); w.WriteString("id", u.Id); w.WriteString("name", u.Name); w.WriteString("color", u.Color); w.WriteEndObject(); }
        w.WriteEndArray();
    });

    /// <summary>Publishes the user list (profiles). Users that disappear leave every app.</summary>
    public void SetUsers(IEnumerable<SdkUser> list)
    {
        var copy = list.Where(u => u is not null && !string.IsNullOrEmpty(u.Id)).GroupBy(u => u.Id, StringComparer.Ordinal).Select(g => g.First()).ToArray();
        lock (gate)
        {
            bool changed = copy.Length != userList.Count || copy.Where((u, i) => u != userList[i]).Any();
            var ids = new HashSet<string>(copy.Select(u => u.Id), StringComparer.Ordinal);
            foreach (var gone in users.Values.Where(u => !ids.Contains(u.Id)).ToArray())
            {
                Leave(gone);
                users.Remove(gone.Id);
            }
            userList = copy;
            if (changed) Broadcast(UsersFrame());
        }
    }

    /// <summary>Publishes whether shared-desktop routing is active.</summary>
    public void SetRouting(bool active)
    {
        lock (gate)
        {
            if (routing == active) return;
            routing = active;
            Broadcast(Frame(w => { w.WriteString("t", "state"); w.WriteBoolean("routing", active); }));
            if (!active) foreach (var u in users.Values) Leave(u);
        }
    }

    // Must hold gate: the user's pointer and keyboard leave every app (buttons and keys are released there).
    void Leave(UserState u)
    {
        SetFocus(u, 0);
        if (u.Buttons != 0)
        {
            int target = u.CapturePid != 0 ? u.CapturePid : u.InsidePid;
            for (int b = 0; b < 5; b++) if ((u.Buttons & (1 << b)) != 0) { int bit = b; u.Buttons &= ~(1 << b); SendTo(target, () => ButtonFrame(u, bit, false)); }
        }
        u.CapturePid = 0;
        if (u.InsidePid != 0) { SendTo(u.InsidePid, () => PointerFrame(u, false)); u.InsidePid = 0; }
        u.Known = false; u.Dirty = true;
    }

    /// <summary>
    /// Publishes the router's per-user pointers (physical pixels) and keyboard targets. Call on every UI frame and
    /// right before <see cref="PublishPackets"/> so button and key events use current positions and targets.
    /// </summary>
    public void PublishPointers(IReadOnlyList<PointerSnapshot> snapshots)
    {
        lock (gate)
        {
            bool any = sessions.Count > 0;
            foreach (var snap in snapshots)
            {
                if (string.IsNullOrEmpty(snap.UserId) || !double.IsFinite(snap.X) || !double.IsFinite(snap.Y)) continue;
                var u = GetUser(snap.UserId);
                bool moved = !u.Known || u.X != snap.X || u.Y != snap.Y || u.Dirty;
                u.X = snap.X; u.Y = snap.Y; u.Known = true; u.KeyTarget = snap.KeyboardTarget;
                if (!any) { u.InsidePid = 0; u.FocusPid = 0; u.CapturePid = 0; u.Dirty = true; continue; }
                u.Dirty = false;
                UpdatePointer(u, moved);
                SetFocus(u, FocusPidOf(u));
            }
        }
    }

    int HitPid(double x, double y)
    {
        nint h = WindowAt(x, y);
        return h == 0 ? 0 : ProcessOfWindow(h);
    }

    nint EffectiveKeyTarget(UserState u) => u.KeyTarget != 0 ? u.KeyTarget : ForegroundWindow();

    int FocusPidOf(UserState u) { nint t = EffectiveKeyTarget(u); return t == 0 ? 0 : ProcessOfWindow(t); }

    // Must hold gate.
    void UpdatePointer(UserState u, bool moved)
    {
        int target = u.CapturePid != 0 ? u.CapturePid : HitPid(u.X, u.Y);
        if (target != u.InsidePid)
        {
            SendTo(u.InsidePid, () => PointerFrame(u, false));
            u.InsidePid = target;
            moved = true;
        }
        if (moved) SendTo(target, () => PointerFrame(u, true));
    }

    // Must hold gate. Moves the user's keyboard focus to another process; the old one gets key-ups for held keys.
    void SetFocus(UserState u, int pid)
    {
        if (pid == u.FocusPid) return;
        int old = u.FocusPid;
        if (old != 0)
        {
            for (int vk = 0; vk < 256; vk++)
            {
                if (u.KeyPid[vk] != old) continue;
                u.KeyPid[vk] = 0;
                int k = vk;
                SendTo(old, () => KeyFrame(u, k, 0, false, false, false, null));
            }
            SendTo(old, () => FocusFrame(u, false));
        }
        u.FocusPid = pid;
        SendTo(pid, () => FocusFrame(u, true));
    }

    /// <summary>
    /// Publishes a batch of raw packets (KeyMate's own injected input already removed) with the device → user map.
    /// Packets of unassigned devices are ignored. Typed content is never stored: only per-user key-down state is kept
    /// (to give each user their own Shift/Ctrl/Alt/Caps state for text translation).
    /// </summary>
    public void PublishPackets(IReadOnlyList<RawInputPacket> packets, Func<string, string?> ownerOfDevice)
    {
        lock (gate)
        {
            foreach (var p in packets)
            {
                if (p.Extra == SharedDesktopRouter.Mark) continue;
                var userId = ownerOfDevice(p.DeviceId);
                if (string.IsNullOrEmpty(userId)) continue;
                if (p.Kind == RawInputKind.Mouse) HandleMouse(GetUser(userId), p);
                else if (p.Kind == RawInputKind.Keyboard) HandleKey(GetUser(userId), p);
            }
        }
    }

    // RI_MOUSE_* down/up bit pairs for left, right, middle, x1, x2.
    static readonly (ushort Down, ushort Up)[] ButtonBits = { (0x0001, 0x0002), (0x0004, 0x0008), (0x0010, 0x0020), (0x0040, 0x0080), (0x0100, 0x0200) };

    // Must hold gate.
    void HandleMouse(UserState u, RawInputPacket p)
    {
        ushort f = p.ButtonFlags;
        if (f == 0) return;
        bool any = sessions.Count > 0;
        for (int b = 0; b < ButtonBits.Length; b++)
        {
            int bit = b;
            if ((f & ButtonBits[b].Down) != 0 && (u.Buttons & (1 << b)) == 0)
            {
                if (u.Buttons == 0) u.CapturePid = any && u.Known ? HitPid(u.X, u.Y) : 0;
                if (u.CapturePid != 0 && u.CapturePid != u.InsidePid) UpdatePointer(u, true);
                u.Buttons |= 1 << b;
                if (u.Known) SendTo(u.CapturePid, () => ButtonFrame(u, bit, true));
            }
            if ((f & ButtonBits[b].Up) != 0 && (u.Buttons & (1 << b)) != 0)
            {
                u.Buttons &= ~(1 << b);
                int target = u.CapturePid != 0 ? u.CapturePid : u.InsidePid;
                SendTo(target, () => ButtonFrame(u, bit, false));
                if (u.Buttons == 0)
                {
                    u.CapturePid = 0;
                    if (any && u.Known) UpdatePointer(u, false); // capture ended: the pointer may now be over another app
                }
            }
        }
        if ((f & 0x0C00) != 0 && any && u.Known)
        {
            bool horizontal = (f & 0x0800) != 0;
            int delta = p.WheelDelta;
            int target = u.CapturePid != 0 ? u.CapturePid : HitPid(u.X, u.Y);
            SendTo(target, () => Frame(w => { w.WriteString("t", "wheel"); w.WriteString("user", u.Id); w.WriteNumber("delta", delta); w.WriteBoolean("horizontal", horizontal); w.WriteNumber("x", u.X); w.WriteNumber("y", u.Y); }));
        }
    }

    /// <summary>Normalizes raw-input generic modifier VKs to their left/right variants.</summary>
    public static int NormalizeVirtualKey(int vk, int scan, bool e0) => vk switch
    {
        0x10 => scan == 0x36 ? 0xA1 : 0xA0,
        0x11 => e0 ? 0xA3 : 0xA2,
        0x12 => e0 ? 0xA5 : 0xA4,
        _ => vk,
    };

    // Must hold gate.
    void HandleKey(UserState u, RawInputPacket p)
    {
        int vk = p.VirtualKey;
        if (vk <= 0 || vk >= 0xFF) return; // 0xFF: fake key of an escape sequence
        bool up = (p.KeyFlags & 1) != 0, e0 = (p.KeyFlags & 2) != 0;
        vk = NormalizeVirtualKey(vk, p.ScanCode, e0);
        bool repeat = !up && (u.Keys[vk] & 0x80) != 0;
        u.Keys[vk] = (byte)(up ? 0 : 0x80);
        if (!up && !repeat && vk == 0x14) u.Caps = !u.Caps;
        u.Keys[0x14] = (byte)((u.Keys[0x14] & 0x80) | (u.Caps ? 1 : 0));
        u.Keys[0x10] = (byte)((u.Keys[0xA0] | u.Keys[0xA1]) & 0x80);
        u.Keys[0x11] = (byte)((u.Keys[0xA2] | u.Keys[0xA3]) & 0x80);
        u.Keys[0x12] = (byte)((u.Keys[0xA4] | u.Keys[0xA5]) & 0x80);
        if (sessions.Count == 0) { u.KeyPid[vk] = 0; return; }

        int scan = p.ScanCode;
        if (up)
        {
            int target = u.KeyPid[vk];
            u.KeyPid[vk] = 0;
            if (target != 0) SendTo(target, () => KeyFrame(u, vk, scan, false, false, e0, null));
            return;
        }
        SetFocus(u, FocusPidOf(u)); // the target may have changed since the last frame
        int pid = u.FocusPid;
        if (!HasClient(pid)) return;
        u.KeyPid[vk] = pid;
        string? text = null;
        if ((u.Keys[0x12] & 0x80) == 0 || (u.Keys[0x11] & 0x80) != 0) // plain Alt+key is a command, never text; AltGr (Ctrl+Alt) is
        {
            try { text = Printable(TranslateKey(new SdkKeyTranslation(vk, scan, (byte[])u.Keys.Clone(), EffectiveKeyTarget(u)))); }
            catch (Exception) { text = null; }
        }
        SendTo(pid, () => KeyFrame(u, vk, scan, true, repeat, e0, text));
    }

    static string? Printable(string? s)
    {
        if (string.IsNullOrEmpty(s)) return null;
        var sb = new StringBuilder(s.Length);
        foreach (var c in s) if (!char.IsControl(c)) sb.Append(c);
        return sb.Length == 0 ? null : sb.ToString();
    }

    static int Mods(UserState u)
    {
        int m = 0;
        if ((u.Keys[0x10] & 0x80) != 0) m |= 1;
        if ((u.Keys[0x11] & 0x80) != 0) m |= 2;
        if ((u.Keys[0x12] & 0x80) != 0) m |= 4;
        if (((u.Keys[0x5B] | u.Keys[0x5C]) & 0x80) != 0) m |= 8;
        if (u.Caps) m |= 16;
        return m;
    }

    static byte[] PointerFrame(UserState u, bool inside) => Frame(w => { w.WriteString("t", "pointer"); w.WriteString("user", u.Id); w.WriteNumber("x", u.X); w.WriteNumber("y", u.Y); w.WriteNumber("buttons", u.Buttons); w.WriteBoolean("inside", inside); });
    static byte[] ButtonFrame(UserState u, int button, bool down) => Frame(w => { w.WriteString("t", "button"); w.WriteString("user", u.Id); w.WriteString("button", ButtonNames[button]); w.WriteBoolean("down", down); w.WriteNumber("x", u.X); w.WriteNumber("y", u.Y); });
    static byte[] FocusFrame(UserState u, bool has) => Frame(w => { w.WriteString("t", "focus"); w.WriteString("user", u.Id); w.WriteBoolean("has", has); });
    static byte[] KeyFrame(UserState u, int vk, int scan, bool down, bool repeat, bool extended, string? text) => Frame(w =>
    {
        w.WriteString("t", "key"); w.WriteString("user", u.Id); w.WriteNumber("vk", vk); w.WriteNumber("scan", scan);
        w.WriteBoolean("down", down); w.WriteBoolean("repeat", repeat); w.WriteBoolean("extended", extended); w.WriteNumber("mods", Mods(u));
        if (text is not null) w.WriteString("text", text);
    });

    /// <summary>ToUnicodeEx with the user's own key state and the target window's keyboard layout, without touching the
    /// system keyboard state (flag 0x4). Dead keys are not composed (they produce no text).</summary>
    public static string? DefaultTranslate(SdkKeyTranslation k)
    {
        uint thread = k.TargetWindow == 0 ? 0 : N.GetWindowThreadProcessId(k.TargetWindow, out _);
        nint layout = N.GetKeyboardLayout(thread);
        var buffer = new char[8];
        int n = N.ToUnicodeEx((uint)k.VirtualKey, (uint)k.ScanCode, k.KeyState, buffer, buffer.Length, 0x4, layout);
        Array.Clear(buffer, Math.Max(n, 0), buffer.Length - Math.Max(n, 0));
        return n > 0 ? new string(buffer, 0, n) : null;
    }

    static class N
    {
        [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
        [DllImport("user32.dll")] public static extern nint WindowFromPoint(POINT p);
        [DllImport("user32.dll")] public static extern nint GetForegroundWindow();
        [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(nint hwnd, out uint pid);
        [DllImport("user32.dll")] public static extern nint GetKeyboardLayout(uint thread);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int ToUnicodeEx(uint vk, uint scan, byte[] state, [Out] char[] buffer, int size, uint flags, nint layout);
        [DllImport("kernel32.dll", SetLastError = true)] public static extern bool GetNamedPipeClientProcessId(Microsoft.Win32.SafeHandles.SafePipeHandle pipe, out uint pid);
        [DllImport("kernel32.dll", SetLastError = true)] public static extern bool ProcessIdToSessionId(uint pid, out uint session);
    }
}
