using System;
using System.Buffers.Binary;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Linq;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;
using KeyMate.App;
using KeyMate.Sdk;
using KeyMate.Windows;

// KeyMate SDK tests: protocol framing/serialization units + in-process loopback against the real app-side SdkServer.
// Usage: KeyMate.Sdk.Tests [report.json]
var results = new List<(string Name, bool Passed, string? Error, double Ms)>();
void Check(bool condition, string message) { if (!condition) throw new Exception(message); }
async Task Test(string name, Func<Task> body)
{
    var sw = Stopwatch.StartNew();
    try { await body().WaitAsync(TimeSpan.FromSeconds(30)); results.Add((name, true, null, sw.Elapsed.TotalMilliseconds)); Console.WriteLine($"PASS {name}"); }
    catch (Exception e) { results.Add((name, false, e.GetType().Name + ": " + e.Message, sw.Elapsed.TotalMilliseconds)); Console.WriteLine($"FAIL {name}: {e.Message}"); }
}
Task Sync(Action a) { a(); return Task.CompletedTask; }
static async Task Expect<TEx>(Func<Task> f, string what) where TEx : Exception
{
    try { await f(); } catch (TEx) { return; }
    throw new Exception("Expected " + typeof(TEx).Name + ": " + what);
}

// ============================================================ protocol units

await Test("Frame header is 4-byte little-endian length", () => Sync(() =>
{
    var f = KeyMateProtocol.EncodeFrame(new PingMessage(7));
    Check(BinaryPrimitives.ReadUInt32LittleEndian(f) == f.Length - 4, "Length prefix wrong");
    Check(Encoding.UTF8.GetString(f, 4, f.Length - 4) == "{\"t\":\"ping\",\"id\":7}", "Unexpected JSON " + Encoding.UTF8.GetString(f, 4, f.Length - 4));
}));

await Test("Frames round-trip through a stream (sizes 1..64KiB)", async () =>
{
    var ms = new MemoryStream();
    var sizes = new[] { 1, 2, 3, 4, 5, 255, 4096, 65535, KeyMateProtocol.MaxFrameBytes };
    foreach (var n in sizes) { var payload = Enumerable.Range(0, n).Select(i => (byte)(i * 31)).ToArray(); await ms.WriteAsync(KeyMateProtocol.Frame(payload)); }
    ms.Position = 0;
    foreach (var n in sizes) { var p = await KeyMateProtocol.ReadFrameAsync(ms); Check(p is not null && p.Length == n && p.Select((b, i) => b == (byte)(i * 31)).All(x => x), "Payload " + n + " corrupted"); }
    Check(await KeyMateProtocol.ReadFrameAsync(ms) is null, "Clean EOF not null");
});

await Test("Invalid frames rejected (zero, oversized, truncated)", async () =>
{
    await Expect<InvalidDataException>(() => KeyMateProtocol.ReadFrameAsync(new MemoryStream(new byte[] { 0, 0, 0, 0 })).AsTask(), "zero length");
    var big = new byte[4]; BinaryPrimitives.WriteUInt32LittleEndian(big, KeyMateProtocol.MaxFrameBytes + 1);
    await Expect<InvalidDataException>(() => KeyMateProtocol.ReadFrameAsync(new MemoryStream(big)).AsTask(), "oversized");
    await Expect<EndOfStreamException>(() => KeyMateProtocol.ReadFrameAsync(new MemoryStream(new byte[] { 5, 0 })).AsTask(), "truncated header");
    await Expect<EndOfStreamException>(() => KeyMateProtocol.ReadFrameAsync(new MemoryStream(new byte[] { 5, 0, 0, 0, 1, 2 })).AsTask(), "truncated payload");
    await Expect<InvalidDataException>(() => Task.FromResult(KeyMateProtocol.Frame(new byte[KeyMateProtocol.MaxFrameBytes + 1])), "oversized encode");
    await Expect<InvalidDataException>(() => Task.FromResult(KeyMateProtocol.Frame(Array.Empty<byte>())), "empty encode");
});

await Test("Every message type round-trips with t first and camelCase", () => Sync(() =>
{
    SdkMessage[] all =
    {
        new HelloMessage(1, "App", 42, true), new ClaimMessage(false), new PingMessage(9), new PongMessage(9), new ByeMessage(),
        new WelcomeMessage(1, 10, 2, true, 3, 42), new DeniedMessage("no"), new StateMessage(true),
        new UsersMessage(new[] { new KeyMateUser("u1", "Ana", "#FF0000"), new KeyMateUser("u2", "Bo", "#00FF00") }),
        new PointerMessage("u1", -1920.5, 33, 5, true), new ButtonMessage("u1", KeyMateButton.X1, true, 1, 2), new WheelMessage("u2", -240, true, 3, 4),
        new KeyMessage("u1", 0x41, 0x1E, true, false, false, 1, "A"), new KeyMessage("u1", 0x0D, 0x1C, false, false, true, 0, null), new FocusMessage("u2", true),
    };
    foreach (var m in all)
    {
        var json = KeyMateProtocol.Serialize(m);
        var text = Encoding.UTF8.GetString(json);
        Check(text.StartsWith("{\"t\":\"", StringComparison.Ordinal), "t not first: " + text);
        Check(!text.Contains("\"User\"") && !text.Contains("\"Down\""), "Not camelCase: " + text);
        var back = KeyMateProtocol.Parse(json);
        Check(back.GetType() == m.GetType(), "Type changed for " + text);
        Check(Encoding.UTF8.GetString(KeyMateProtocol.Serialize(back)) == text, "Round trip differs: " + text);
    }
    Check(Encoding.UTF8.GetString(KeyMateProtocol.Serialize(new ButtonMessage("u", KeyMateButton.X1, true, 0, 0))).Contains("\"button\":\"x1\""), "Button enum not camelCase string");
    Check(((KeyMessage)KeyMateProtocol.Parse(KeyMateProtocol.Serialize(new KeyMessage("u", 65, 30, true, false, false, 17, "a")))).Modifiers == (KeyMateModifiers.Shift | KeyMateModifiers.CapsLock), "Modifier flags lost");
    Check(!Encoding.UTF8.GetString(KeyMateProtocol.Serialize(new KeyMessage("u", 13, 28, true, false, false, 0, null))).Contains("text"), "Null text serialized");
}));

await Test("Unknown types tolerated, malformed messages rejected", () => Sync(() =>
{
    var unknown = KeyMateProtocol.Parse(Encoding.UTF8.GetBytes("{\"t\":\"future\",\"x\":1}"));
    Check(unknown is UnknownMessage { Type: "future" }, "Unknown type not tolerated");
    foreach (var bad in new[] { "[1]", "{\"x\":1,\"t\":\"ping\"}", "{\"t\":5}", "{\"t\":\"ping\",\"id\":\"x\"}", "{\"t\":\"ping\"", "not json", "{\"t\":\"future\",", "{\"t\":\"button\",\"user\":\"u\",\"button\":\"nope\",\"down\":true,\"x\":0,\"y\":0}" })
    {
        try { KeyMateProtocol.Parse(Encoding.UTF8.GetBytes(bad)); throw new Exception("Accepted malformed: " + bad); }
        catch (InvalidDataException) { }
    }
}));

await Test("Pipe name is per Windows session", () => Sync(() =>
{
    Check(KeyMateProtocol.PipeNameForSession(3) == "KeyMate.Sdk.3", "Bad pipe name");
    Check(KeyMateProtocol.CurrentSessionPipeName() == SdkServer.PipeNameForSession(Process.GetCurrentProcess().SessionId), "Client and server disagree on pipe name");
}));

await Test("Side-specific modifier normalization", () => Sync(() =>
{
    Check(SdkServer.NormalizeVirtualKey(0x10, 0x2A, false) == 0xA0 && SdkServer.NormalizeVirtualKey(0x10, 0x36, false) == 0xA1, "Shift sides");
    Check(SdkServer.NormalizeVirtualKey(0x11, 0x1D, false) == 0xA2 && SdkServer.NormalizeVirtualKey(0x11, 0x1D, true) == 0xA3, "Ctrl sides");
    Check(SdkServer.NormalizeVirtualKey(0x12, 0x38, false) == 0xA4 && SdkServer.NormalizeVirtualKey(0x12, 0x38, true) == 0xA5, "Alt sides");
    Check(SdkServer.NormalizeVirtualKey(0x41, 0x1E, false) == 0x41, "Letter changed");
}));

await Test("Per-user text translation uses the user's own Shift state (real ToUnicodeEx)", () => Sync(() =>
{
    var state = new byte[256];
    var lower = SdkServer.DefaultTranslate(new SdkKeyTranslation(0x41, 0x1E, state, 0));
    Check(lower is { Length: 1 } && char.IsLetter(lower[0]) && char.IsLower(lower[0]), "VK_A did not produce a lowercase letter: " + lower);
    state[0x10] = state[0xA0] = 0x80;
    var upper = SdkServer.DefaultTranslate(new SdkKeyTranslation(0x41, 0x1E, state, 0));
    Check(upper == lower!.ToUpperInvariant(), "Shift not applied: " + upper);
    var caps = new byte[256]; caps[0x14] = 1;
    Check(SdkServer.DefaultTranslate(new SdkKeyTranslation(0x41, 0x1E, caps, 0)) == upper, "Caps Lock not applied");
    Check(SdkServer.DefaultTranslate(new SdkKeyTranslation(0x41, 0x1E, new byte[256], 0)) == lower, "Translation changed keyboard state");
}));

// ============================================================ loopback (real server + real client in-process)

const nint OwnWindow = 100, OtherWindow = 200;
const int OtherPid = 999_999;
int ownPid = Environment.ProcessId;
string NewPipe() => "KeyMate.Sdk.test-" + Guid.NewGuid().ToString("N");
SdkServer NewServer(string pipe, List<string>? status = null)
{
    var s = new SdkServer(pipe)
    {
        WindowAt = (x, y) => x < 500 ? OwnWindow : OtherWindow,
        ProcessOfWindow = h => h == OwnWindow ? ownPid : h == OtherWindow ? OtherPid : 0,
        ForegroundWindow = () => OtherWindow,
        TranslateKey = k => k.VirtualKey is >= 0x41 and <= 0x5A ? ((char)((k.KeyState[0x10] & 0x80) != 0 ^ (k.KeyState[0x14] & 1) != 0 ? k.VirtualKey : k.VirtualKey + 32)).ToString() : null,
    };
    if (status is not null) s.Status += line => { lock (status) status.Add(line); };
    return s;
}
static PointerSnapshot Snap(string user, double x, double y, nint target = 0) => new(user, x, y, 0, false, target, "", 0);
static RawInputPacket Mouse(string dev, ushort flags, short wheel = 0) => new(dev, 0, 0, RawInputKind.Mouse, ButtonFlags: flags, WheelDelta: wheel);
static RawInputPacket Key(string dev, ushort vk, ushort scan, bool up, bool e0 = false) => new(dev, 0, 0, RawInputKind.Keyboard, VirtualKey: vk, ScanCode: scan, KeyFlags: (ushort)((up ? 1 : 0) | (e0 ? 2 : 0)));
string? Owner(string device) => device switch { "mouse-a" or "kbd-a" => "u1", "mouse-b" or "kbd-b" => "u2", _ => null };

static async Task Until(Func<bool> condition, string what, int ms = 5000)
{
    var sw = Stopwatch.StartNew();
    while (!condition()) { if (sw.ElapsedMilliseconds > ms) throw new TimeoutException(what); await Task.Delay(5); }
}

await Test("Loopback: client started before KeyMate connects when the server appears; users, routing, claim, pid", async () =>
{
    var pipe = NewPipe();
    await using var client = new KeyMateClient(new KeyMateClientOptions { PipeName = pipe, AppName = "Loopback\u0007Test", ReconnectDelay = TimeSpan.FromMilliseconds(50) });
    var rec = new Recorder(client);
    client.Start();
    await Task.Delay(200);
    Check(!client.IsConnected, "Connected without a server");
    using var server = NewServer(pipe);
    server.SetUsers(new[] { new SdkUser("u1", "Ana", "#E81123"), new SdkUser("u2", "Bo", "#0078D4") });
    server.SetRouting(true);
    server.Start();
    var welcome = await rec.WaitFor<WelcomeMessage>();
    Check(welcome.Protocol == 1 && welcome.ServerPid == ownPid && welcome.ClientPid == ownPid && welcome.Routing, "Welcome wrong: " + welcome);
    var users = await rec.WaitFor<UsersMessage>();
    Check(users.Users.Count == 2 && users.Users[0] == new KeyMateUser("u1", "Ana", "#E81123"), "Users wrong");
    await Until(() => client.IsConnected && client.RoutingActive && client.Users.Count == 2, "Client state not updated");
    var info = server.Clients.Single();
    Check(info.ProcessId == ownPid && info.AppName == "LoopbackTest" && info.Claimed, "Client info wrong: " + info);
    Check(server.IsClaimed(OwnWindow) && !server.IsClaimed(OtherWindow), "Claim scoping wrong");
    await client.SetClaimAsync(false);
    await Until(() => !server.IsClaimed(OwnWindow), "Claim release not applied");
    server.SetRouting(false);
    await rec.WaitFor<StateMessage>(s => !s.Routing);
    server.SetUsers(new[] { new SdkUser("u1", "Ana 2", "#E81123") });
    await rec.WaitFor<UsersMessage>(u => u.Users.Count == 1 && u.Users[0].Name == "Ana 2");
    Check(await client.SendAsync(new PingMessage(77)), "Ping not sent");
    await rec.WaitFor<PongMessage>(p => p.Id == 77);
});

await Test("Loopback: pointers, buttons, capture and wheel are scoped to the app's own windows", async () =>
{
    var pipe = NewPipe();
    using var server = NewServer(pipe);
    server.SetUsers(new[] { new SdkUser("u1", "Ana", "#E81123"), new SdkUser("u2", "Bo", "#0078D4") });
    server.SetRouting(true);
    server.Start();
    await using var client = new KeyMateClient(new KeyMateClientOptions { PipeName = pipe, ReconnectDelay = TimeSpan.FromMilliseconds(50) });
    var rec = new Recorder(client);
    client.Start();
    await rec.WaitFor<WelcomeMessage>();

    server.PublishPointers(new[] { Snap("u1", 10, 20), Snap("u2", 600, 20) });
    var p1 = await rec.WaitFor<PointerMessage>(p => p.User == "u1");
    Check(p1.Inside && p1.X == 10 && p1.Y == 20, "u1 pointer wrong");
    server.PublishPointers(new[] { Snap("u1", 11, 21), Snap("u2", 601, 20) });
    await rec.WaitFor<PointerMessage>(p => p.User == "u1" && p.X == 11);
    await rec.Quiet();
    Check(!rec.Snapshot().OfType<PointerMessage>().Any(p => p.User == "u2"), "u2 pointer over another app leaked");
    Check(client.Pointers.ContainsKey("u1") && !client.Pointers.ContainsKey("u2"), "Client pointer state wrong");

    // u1 leaves to the other app's window.
    server.PublishPointers(new[] { Snap("u1", 700, 21) });
    await rec.WaitFor<PointerMessage>(p => p.User == "u1" && !p.Inside);
    await Until(() => !client.Pointers.ContainsKey("u1"), "PointerLeft not applied");

    // Press inside, drag outside (capture keeps events), release outside -> button up, then leave.
    server.PublishPointers(new[] { Snap("u1", 50, 50) });
    await rec.WaitFor<PointerMessage>(p => p.User == "u1" && p.Inside && p.X == 50);
    rec.Clear();
    server.PublishPackets(new[] { Mouse("mouse-a", 0x0001) }, Owner);
    var down = await rec.WaitFor<ButtonMessage>(b => b.Down);
    Check(down.User == "u1" && down.Button == KeyMateButton.Left && down.X == 50, "Button down wrong");
    server.PublishPointers(new[] { Snap("u1", 800, 60) });
    var dragged = await rec.WaitFor<PointerMessage>(p => p.X == 800);
    Check(dragged.Inside && dragged.Buttons == 1, "Capture lost during drag");
    server.PublishPackets(new[] { Mouse("mouse-a", 0x0002) }, Owner);
    var up = await rec.WaitFor<ButtonMessage>(b => !b.Down);
    Check(up.X == 800, "Button up wrong");
    await rec.WaitFor<PointerMessage>(p => !p.Inside);

    // Another user's clicks and wheel over the other app are never delivered; own wheel is.
    rec.Clear();
    server.PublishPointers(new[] { Snap("u1", 40, 40), Snap("u2", 650, 40) });
    server.PublishPackets(new[] { Mouse("mouse-b", 0x0001), Mouse("mouse-b", 0x0002), Mouse("mouse-b", 0x0400, 120), Mouse("mouse-a", 0x0400, -120), Mouse("mouse-a", 0x0800, 240), Mouse("mouse-x", 0x0001) }, Owner);
    var wheel = await rec.WaitFor<WheelMessage>(w => !w.Horizontal);
    Check(wheel.User == "u1" && wheel.Delta == -120, "Wheel wrong");
    var hw = await rec.WaitFor<WheelMessage>(w => w.Horizontal);
    Check(hw.Delta == 240, "Horizontal wheel wrong");
    await rec.Quiet();
    Check(!rec.Snapshot().Any(m => m is ButtonMessage or WheelMessage { User: "u2" }), "Other app's input leaked");

    // Several buttons, then the user is removed: the app gets releases and a leave.
    rec.Clear();
    server.PublishPackets(new[] { Mouse("mouse-a", 0x0001 | 0x0004) }, Owner);
    await Until(() => rec.Snapshot().OfType<ButtonMessage>().Count(b => b.Down) == 2, "Two downs not delivered");
    server.SetUsers(new[] { new SdkUser("u2", "Bo", "#0078D4") });
    await Until(() => rec.Snapshot().OfType<ButtonMessage>().Count(b => !b.Down) == 2, "Removed user's buttons not released");
    await rec.WaitFor<PointerMessage>(p => p.User == "u1" && !p.Inside);
});

await Test("Loopback: keys go only to the process owning the user's keyboard target, with per-user text", async () =>
{
    var pipe = NewPipe();
    var status = new List<string>();
    using var server = NewServer(pipe, status);
    server.SetUsers(new[] { new SdkUser("u1", "Ana", "#E81123"), new SdkUser("u2", "Bo", "#0078D4") });
    server.SetRouting(true);
    server.Start();
    await using var client = new KeyMateClient(new KeyMateClientOptions { PipeName = pipe, ReconnectDelay = TimeSpan.FromMilliseconds(50) });
    var rec = new Recorder(client);
    client.Start();
    await rec.WaitFor<WelcomeMessage>();

    // u1 targets our window; u2 has no own target -> foreground (another app).
    server.PublishPointers(new[] { Snap("u1", 10, 10, OwnWindow), Snap("u2", 10, 10, 0) });
    await rec.WaitFor<FocusMessage>(f => f.User == "u1" && f.Has);
    await Until(() => client.FocusedUsers.Contains("u1"), "Focus state not applied");

    server.PublishPackets(new[] { Key("kbd-a", 0x41, 0x1E, false), Key("kbd-a", 0x41, 0x1E, false), Key("kbd-a", 0x41, 0x1E, true) }, Owner);
    var a = await rec.WaitFor<KeyMessage>(k => k.Down && !k.Repeat);
    Check(a.User == "u1" && a.Vk == 0x41 && a.Text == "a" && a.Mods == 0, "Plain key wrong: " + a);
    var rep = await rec.WaitFor<KeyMessage>(k => k.Repeat);
    Check(rep.Text == "a", "Repeat text wrong");
    await rec.WaitFor<KeyMessage>(k => !k.Down && k.Vk == 0x41);

    // u2 holds Shift (on another app): must not affect u1's text, and u2's keys must not arrive.
    rec.Clear();
    server.PublishPackets(new[] { Key("kbd-b", 0x10, 0x2A, false), Key("kbd-b", 0x42, 0x30, false), Key("kbd-a", 0x43, 0x2E, false), Key("kbd-a", 0x43, 0x2E, true) }, Owner);
    var c = await rec.WaitFor<KeyMessage>(k => k.Down && k.Vk == 0x43);
    Check(c.Text == "c" && c.Mods == 0, "Other user's Shift leaked: " + c);
    await rec.Quiet();
    Check(!rec.Snapshot().OfType<KeyMessage>().Any(k => k.User == "u2"), "u2 keys leaked to an app that is not u2's target");

    // u1's own Shift (right shift, scan 0x36) applies to u1; Caps toggles per user; Alt+key is not text; AltGr is.
    rec.Clear();
    server.PublishPackets(new[] { Key("kbd-a", 0x10, 0x36, false), Key("kbd-a", 0x44, 0x20, false), Key("kbd-a", 0x44, 0x20, true), Key("kbd-a", 0x10, 0x36, true) }, Owner);
    var shiftDown = await rec.WaitFor<KeyMessage>(k => k.Down && k.Vk == 0xA1);
    Check(shiftDown.Mods == 1 && shiftDown.Text is null, "Right shift wrong: " + shiftDown);
    var d = await rec.WaitFor<KeyMessage>(k => k.Down && k.Vk == 0x44);
    Check(d.Text == "D" && d.Modifiers.HasFlag(KeyMateModifiers.Shift), "Own shift not applied: " + d);
    server.PublishPackets(new[] { Key("kbd-a", 0x14, 0x3A, false), Key("kbd-a", 0x14, 0x3A, true), Key("kbd-a", 0x45, 0x12, false), Key("kbd-a", 0x45, 0x12, true) }, Owner);
    var e = await rec.WaitFor<KeyMessage>(k => k.Down && k.Vk == 0x45);
    Check(e.Text == "E" && e.Modifiers.HasFlag(KeyMateModifiers.CapsLock), "Caps not per user: " + e);
    server.PublishPackets(new[] { Key("kbd-a", 0x14, 0x3A, false), Key("kbd-a", 0x14, 0x3A, true), Key("kbd-a", 0x12, 0x38, false), Key("kbd-a", 0x46, 0x21, false), Key("kbd-a", 0x46, 0x21, true) }, Owner);
    var altF = await rec.WaitFor<KeyMessage>(k => k.Down && k.Vk == 0x46);
    Check(altF.Text is null && altF.Mods == 4, "Alt+F produced text: " + altF);
    server.PublishPackets(new[] { Key("kbd-a", 0x11, 0x1D, false), Key("kbd-a", 0x47, 0x22, false), Key("kbd-a", 0x47, 0x22, true), Key("kbd-a", 0x11, 0x1D, true), Key("kbd-a", 0x12, 0x38, true) }, Owner);
    var altGr = await rec.WaitFor<KeyMessage>(k => k.Down && k.Vk == 0x47);
    Check(altGr.Text == "g" && altGr.Mods == 6, "AltGr text missing: " + altGr);

    // u1 holds B, then clicks into another app: our app gets B up + focus loss; later keys are not delivered.
    rec.Clear();
    server.PublishPackets(new[] { Key("kbd-a", 0x42, 0x30, false) }, Owner);
    await rec.WaitFor<KeyMessage>(k => k.Down && k.Vk == 0x42);
    server.PublishPointers(new[] { Snap("u1", 10, 10, OtherWindow) });
    var released = await rec.WaitFor<KeyMessage>(k => !k.Down && k.Vk == 0x42);
    Check(released.User == "u1", "Release wrong");
    await rec.WaitFor<FocusMessage>(f => f.User == "u1" && !f.Has);
    rec.Clear();
    server.PublishPackets(new[] { Key("kbd-a", 0x42, 0x30, true), Key("kbd-a", 0x48, 0x23, false), Key("kbd-a", 0x48, 0x23, true) }, Owner);
    await rec.Quiet();
    Check(!rec.Snapshot().OfType<KeyMessage>().Any(), "Keys delivered after focus left the app");

    // Focus comes back via the foreground fallback (no own target, our window foreground).
    server.ForegroundWindow = () => OwnWindow;
    server.PublishPointers(new[] { Snap("u2", 10, 10, 0) });
    await rec.WaitFor<FocusMessage>(f => f.User == "u2" && f.Has);
    lock (status) Check(status.All(s => !s.Contains("\"text\"") && !s.Contains("vk", StringComparison.OrdinalIgnoreCase) && !s.Contains("0x4")), "Status mentions keys: " + string.Join(";", status));
});

await Test("Loopback: automatic reconnect after KeyMate restarts", async () =>
{
    var pipe = NewPipe();
    var server = NewServer(pipe);
    server.SetUsers(new[] { new SdkUser("u1", "Ana", "#E81123") });
    server.Start();
    await using var client = new KeyMateClient(new KeyMateClientOptions { PipeName = pipe, ReconnectDelay = TimeSpan.FromMilliseconds(50) });
    var changes = new ConcurrentQueue<bool>();
    client.ConnectionChanged += c => changes.Enqueue(c);
    client.Start();
    await Until(() => client.IsConnected && client.Users.Count == 1, "First connect");
    server.Dispose();
    await Until(() => !client.IsConnected && client.Users.Count == 0, "Disconnect not noticed");
    using var server2 = NewServer(pipe);
    server2.SetUsers(new[] { new SdkUser("u9", "Cy", "#107C10") });
    server2.Start();
    await Until(() => client.IsConnected && client.FindUser("u9") is not null, "Did not reconnect");
    Check(changes.SequenceEqual(new[] { true, false, true }), "Connection events: " + string.Join(",", changes));
});

async Task<NamedPipeClientStream> Raw(string pipe)
{
    var c = new NamedPipeClientStream(".", pipe, PipeDirection.InOut, PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
    await c.ConnectAsync(2000);
    return c;
}
async Task SendRaw(Stream s, string json) { await s.WriteAsync(KeyMateProtocol.Frame(Encoding.UTF8.GetBytes(json))); }

await Test("Security: identity is the OS pipe client PID, not the PID claimed in hello", async () =>
{
    var pipe = NewPipe();
    using var server = NewServer(pipe);
    server.Start();
    using var raw = await Raw(pipe);
    await SendRaw(raw, "{\"t\":\"hello\",\"protocol\":1,\"app\":\"spoof\",\"pid\":4,\"claim\":true}");
    var welcome = (WelcomeMessage)(await KeyMateProtocol.ReadMessageAsync(raw))!;
    Check(welcome.ClientPid == ownPid, "Server trusted the claimed PID");
    await Until(() => server.Clients.Any(c => c.ProcessId == ownPid), "Client not listed");
    Check(!server.IsClaimed(OtherWindow), "Spoofed PID gained another process's windows");
});

await Test("Security: wrong protocol, non-hello first message, policy refusal and oversized frames are rejected", async () =>
{
    var pipe = NewPipe();
    using var server = NewServer(pipe);
    server.Authorize = info => info.AppName != "blocked";
    server.Start();
    using (var raw = await Raw(pipe))
    {
        await SendRaw(raw, "{\"t\":\"hello\",\"protocol\":2,\"app\":\"x\",\"pid\":1,\"claim\":false}");
        var m = await KeyMateProtocol.ReadMessageAsync(raw);
        Check(m is DeniedMessage d && d.Reason.Contains("protocol"), "Version mismatch accepted: " + m);
    }
    using (var raw = await Raw(pipe))
    {
        await SendRaw(raw, "{\"t\":\"claim\",\"enabled\":true}");
        Check(await KeyMateProtocol.ReadMessageAsync(raw) is DeniedMessage, "Non-hello accepted");
    }
    await using (var blocked = new KeyMateClient(new KeyMateClientOptions { PipeName = pipe, AppName = "blocked", DeniedRetryDelay = TimeSpan.FromSeconds(30) }))
    {
        var denied = new TaskCompletionSource<string>(TaskCreationOptions.RunContinuationsAsynchronously);
        blocked.Denied += r => denied.TrySetResult(r);
        blocked.Start();
        var reason = await denied.Task.WaitAsync(TimeSpan.FromSeconds(5));
        Check(reason.Contains("authorize") && !blocked.IsConnected, "Policy refusal not reported");
    }
    using (var raw = await Raw(pipe))
    {
        await SendRaw(raw, "{\"t\":\"hello\",\"protocol\":1,\"app\":\"x\",\"pid\":1,\"claim\":false}");
        Check(await KeyMateProtocol.ReadMessageAsync(raw) is WelcomeMessage, "No welcome");
        var header = new byte[4]; BinaryPrimitives.WriteUInt32LittleEndian(header, 10_000_000);
        await raw.WriteAsync(header);
        await Until(() => server.Clients.Count == 0, "Oversized frame did not drop the client");
    }
});

await Test("Security: pipe ACL grants only the current user and denies network logons", async () =>
{
    var pipe = NewPipe();
    using var server = NewServer(pipe);
    server.Start();
    using var raw = await Raw(pipe);
    var acl = raw.GetAccessControl();
    var rules = acl.GetAccessRules(true, true, typeof(SecurityIdentifier)).Cast<PipeAccessRule>().ToList();
    var me = WindowsIdentity.GetCurrent().User!;
    var network = new SecurityIdentifier(WellKnownSidType.NetworkSid, null);
    Check(rules.Where(r => r.AccessControlType == AccessControlType.Allow).All(r => r.IdentityReference.Equals(me)), "Allow rule for someone else: " + string.Join(", ", rules.Select(r => r.IdentityReference + ":" + r.AccessControlType)));
    Check(rules.Any(r => r.AccessControlType == AccessControlType.Deny && r.IdentityReference.Equals(network)), "Network not denied");
});

await Test("Robustness: an app that stops reading is disconnected instead of buffering without bound", async () =>
{
    var pipe = NewPipe();
    using var server = NewServer(pipe);
    server.SetUsers(new[] { new SdkUser("u1", "Ana", "#E81123") });
    server.Start();
    using var raw = await Raw(pipe);
    await SendRaw(raw, "{\"t\":\"hello\",\"protocol\":1,\"app\":\"sleepy\",\"pid\":1,\"claim\":false}");
    await Until(() => server.Clients.Count == 1, "Not connected");
    for (int i = 0; i < 20000 && server.Clients.Count == 1; i++) server.PublishPointers(new[] { Snap("u1", i % 400, 7) });
    await Until(() => server.Clients.Count == 0, "Slow client kept");
});

await Test("Throughput: 4 users x 2000 pointer frames delivered in order", async () =>
{
    var pipe = NewPipe();
    using var server = NewServer(pipe);
    server.SetUsers(Enumerable.Range(1, 4).Select(i => new SdkUser("u" + i, "U" + i, "#112233")));
    server.Start();
    await using var client = new KeyMateClient(new KeyMateClientOptions { PipeName = pipe, ReconnectDelay = TimeSpan.FromMilliseconds(50) });
    var last = new ConcurrentDictionary<string, double>();
    var ordered = true;
    client.PointerMoved += p => { if (last.TryGetValue(p.User, out var prev) && p.X <= prev) ordered = false; last[p.User] = p.X; };
    client.Start();
    await Until(() => client.IsConnected, "connect");
    var sw = Stopwatch.StartNew();
    for (int f = 1; f <= 2000; f++)
    {
        server.PublishPointers(Enumerable.Range(1, 4).Select(i => Snap("u" + i, f * 0.2, i)).ToArray());
        if (f % 10 == 0) await Task.Delay(1); // ~10x faster than the 60 Hz UI frame rate
    }
    await Until(() => last.Count == 4 && last.Values.All(v => v == 400), "Not all frames arrived (connected=" + client.IsConnected + ", clients=" + server.Clients.Count + ")", 15000);
    Console.WriteLine($"     8000 pointer events in {sw.ElapsedMilliseconds} ms");
    Check(ordered, "Out of order");
});

// ============================================================ report

int passed = results.Count(r => r.Passed), failed = results.Count - passed;
Console.WriteLine($"{passed} passed, {failed} failed");
var reportPath = args.Length > 0 ? args[0] : Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, "..", "..", "..", "..", "..", "artifacts", "sdk-test-report.json"));
try
{
    Directory.CreateDirectory(Path.GetDirectoryName(reportPath)!);
    File.WriteAllText(reportPath, JsonSerializer.Serialize(new
    {
        TimestampUtc = DateTimeOffset.UtcNow,
        Runtime = System.Runtime.InteropServices.RuntimeInformation.FrameworkDescription,
        Platform = System.Runtime.InteropServices.RuntimeInformation.OSDescription,
        Passed = passed,
        Failed = failed,
        Scope = "KeyMate SDK protocol v1: framing/serialization units, real ToUnicodeEx per-user translation, and in-process loopback of the real app-side SdkServer (src/KeyMate.App/SdkServer.cs) with the real KeyMateClient over a real ACL-restricted named pipe. Window hit-testing/ownership is faked in loopback tests; no physical devices or live router.",
        Tests = results.Select(r => new { r.Name, r.Passed, r.Error, Milliseconds = Math.Round(r.Ms, 1) }),
    }, new JsonSerializerOptions { WriteIndented = true }));
    Console.WriteLine("Report: " + reportPath);
}
catch (Exception e) { Console.WriteLine("Report not written: " + e.Message); }
return failed == 0 ? 0 : 1;

sealed class Recorder
{
    readonly ConcurrentQueue<SdkMessage> all = new();
    public Recorder(KeyMateClient c) => c.MessageReceived += m => all.Enqueue(m);
    public List<SdkMessage> Snapshot() => all.ToList();
    public void Clear() { while (all.TryDequeue(out _)) { } }
    public async Task<T> WaitFor<T>(Func<T, bool>? match = null, int ms = 5000) where T : SdkMessage
    {
        var sw = Stopwatch.StartNew();
        while (sw.ElapsedMilliseconds < ms)
        {
            var hit = all.OfType<T>().FirstOrDefault(m => match?.Invoke(m) ?? true);
            if (hit is not null) return hit;
            await Task.Delay(5);
        }
        throw new TimeoutException("No " + typeof(T).Name + " matched. Got: " + string.Join(" | ", all.Select(m => m.ToString())));
    }
    public async Task Quiet(int ms = 150) => await Task.Delay(ms);
}
