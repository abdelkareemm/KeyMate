using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Windows.Threading;
using KeyMate.Windows;

namespace KeyMate.App;

/// <summary>
/// `KeyMate.App.exe --selftest-routing [report.json]`: drives the app's real <see cref="InputHost"/> (input thread,
/// Raw Input, router, UI forwarding) with virtual test devices (injected input tagged 0x4B4D00nn) and verifies
/// independent pointers, UI packet forwarding, stop/restore and the emergency restore path. Injects real input on
/// the live desktop, so it takes the artifacts\.live-input.lock style lock passed by the caller.
/// </summary>
static class SelfTest
{
    sealed record Check(string Name, bool Passed, string Detail);

    public static int Run(string? reportPath)
    {
        var ui = Dispatcher.CurrentDispatcher;
        var checks = new List<Check>();
        int exit = 1;
        long uiPackets = 0;
        var host = new InputHost(ui);
        host.Packets += list => Interlocked.Add(ref uiPackets, list.Count);
        var timer = new DispatcherTimer(TimeSpan.FromMilliseconds(16), DispatcherPriority.Background, (_, _) => host.Drain(), ui);
        timer.Start();
        host.Start();

        void Add(string name, bool ok, string detail) { checks.Add(new Check(name, ok, detail)); Console.WriteLine((ok ? "PASS " : "FAIL ") + name + " - " + detail); }

        var worker = new Thread(() =>
        {
            try
            {
                Add("input host started", host.IsRunning && host.RouterAvailable, host.StartError ?? "router available=" + host.RouterAvailable);
                host.UpdateMaps(new Dictionary<string, string> { ["virtual-1"] = "alice", ["virtual-2"] = "bob" }, new Dictionary<string, double> { ["alice"] = 1, ["bob"] = 1 });
                Native.GetCursorPos(out var start);
                bool started = host.StartRouting(new RouterOptions { VirtualTestDevices = true, HideSystemCursor = false });
                Add("routing starts", started && host.Routing, "mouse=" + host.MouseRoutingActive + " keyboard=" + host.KeyboardRoutingActive);

                int cx = Native.GetSystemMetrics(0) / 2, cy = Native.GetSystemMetrics(1) / 2;
                for (int i = 0; i < 3; i++) { MoveTo(1, cx - 250 + i, cy); MoveTo(2, cx + 250 - i, cy + 40); }
                Thread.Sleep(150);
                var snap = host.Snapshot();
                PointerSnapshot? a = snap.Where(s => s.UserId == "alice").Select(s => (PointerSnapshot?)s).FirstOrDefault(); PointerSnapshot? b = snap.Where(s => s.UserId == "bob").Select(s => (PointerSnapshot?)s).FirstOrDefault();
                bool independent = a is not null && b is not null && Math.Abs(a.Value.X - (cx - 248)) < 6 && Math.Abs(b.Value.X - (cx + 248)) < 6 && Math.Abs(b.Value.Y - (cy + 40)) < 6;
                Add("independent pointers via app host", independent, a is null || b is null ? "snapshot missing users (" + snap.Length + ")" : $"alice=({a.Value.X:0},{a.Value.Y:0}) bob=({b.Value.X:0},{b.Value.Y:0})");

                Thread.Sleep(100);
                Add("packets forwarded to UI thread", Interlocked.Read(ref uiPackets) > 0 && host.ForwardedPackets > 0, $"ui={Interlocked.Read(ref uiPackets)} forwarded={host.ForwardedPackets} coalesced={host.CoalescedMoves} dropped={host.DroppedPackets}");

                var stats = host.Stats();
                Add("router stats available", stats is not null, stats is null ? "null" : "ok");

                // Live device reassignment (Devices page while sharing): swap owners, RefreshOwners, routing keeps running.
                host.UpdateMaps(new Dictionary<string, string> { ["virtual-1"] = "bob", ["virtual-2"] = "alice" }, new Dictionary<string, double> { ["alice"] = 1, ["bob"] = 1 });
                host.RefreshOwners();
                MoveTo(1, cx - 120, cy - 60); MoveTo(2, cx + 120, cy + 60);
                Thread.Sleep(120);
                var swapped = host.Snapshot();
                var sa = swapped.FirstOrDefault(s => s.UserId == "alice"); var sb = swapped.FirstOrDefault(s => s.UserId == "bob");
                Add("live device reassignment", host.Routing && Math.Abs(sb.X - (cx - 120)) < 6 && Math.Abs(sa.X - (cx + 120)) < 6, $"routing={host.Routing} alice=({sa.X:0},{sa.Y:0}) bob=({sb.X:0},{sb.Y:0})");
                host.UpdateMaps(new Dictionary<string, string> { ["virtual-1"] = "alice", ["virtual-2"] = "bob" }, new Dictionary<string, double> { ["alice"] = 1, ["bob"] = 1 });
                host.RefreshOwners();

                // Workspace confinement (RestrictToWorkspace): alice's pointer cannot leave her region; clearing it frees her.
                host.SetUserBounds("alice", new System.Windows.Rect(cx - 400, cy - 150, 300, 300));
                MoveTo(1, cx + 300, cy + 400);
                Thread.Sleep(100);
                var conf = host.Snapshot().FirstOrDefault(s => s.UserId == "alice");
                bool inside = conf.X >= cx - 401 && conf.X <= cx - 99 && conf.Y >= cy - 151 && conf.Y <= cy + 151;
                host.SetUserBounds("alice", null);
                MoveTo(1, cx + 300, cy + 100);
                Thread.Sleep(100);
                var free = host.Snapshot().FirstOrDefault(s => s.UserId == "alice");
                Add("workspace confinement", inside && Math.Abs(free.X - (cx + 300)) < 6, $"confined=({conf.X:0},{conf.Y:0}) released=({free.X:0},{free.Y:0})");

                // Presentation pointer-only: alice's button is visible to KeyMate (annotations) but nothing reaches applications.
                host.Configure(new RouterOptions { VirtualTestDevices = true, HideSystemCursor = false, PointerOnlyUsers = new HashSet<string> { "alice" } });
                MoveTo(1, cx - 200, cy - 200);
                Thread.Sleep(80);
                var s0 = host.Stats();
                Button(1, 0x0002);
                Thread.Sleep(80);
                var held = host.Snapshot().FirstOrDefault(s => s.UserId == "alice").Buttons;
                Button(1, 0x0004);
                Thread.Sleep(80);
                var s1 = host.Stats();
                var released = host.Snapshot().FirstOrDefault(s => s.UserId == "alice").Buttons;
                bool noClick = s0 is not null && s1 is not null && s1.BackgroundClicks == s0.BackgroundClicks && s1.InjectedMouse == s0.InjectedMouse;
                Add("presentation pointer-only", (held & 1) != 0 && released == 0 && noClick, $"buttons down={held} up={released} injected {s0?.InjectedMouse}->{s1?.InjectedMouse} background {s0?.BackgroundClicks}->{s1?.BackgroundClicks}");
                host.Configure(new RouterOptions { VirtualTestDevices = true, HideSystemCursor = false });

                host.StopRouting();
                Thread.Sleep(100);
                Add("stop restores", !host.Routing && !host.MouseRoutingActive && !host.KeyboardRoutingActive, "routing=" + host.Routing);

                // Physical-style mouse input must reach the real cursor again once routing has stopped.
                Native.GetCursorPos(out var before);
                MoveTo(0, cx - 100, cy - 100); // device 0 without VirtualTestDevices is ordinary injected input
                Native.GetCursorPos(out var after);
                Add("normal input after stop", Math.Abs(after.X - (cx - 100)) <= 2 && Math.Abs(after.Y - (cy - 100)) <= 2, $"cursor {before.X},{before.Y} -> {after.X},{after.Y}");

                // Restart and stop through the same path the emergency shortcut and crash handlers use.
                bool restarted = host.StartRouting(new RouterOptions { VirtualTestDevices = true, HideSystemCursor = true });
                Thread.Sleep(100);
                host.StopRouting();
                SystemCursors.Restore();
                var marker = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "KeyMate", "cursor-hidden.marker");
                Add("restart + hidden cursor restore", restarted && !host.Routing && !File.Exists(marker), "marker exists=" + File.Exists(marker));

                bool stuck = Enumerable.Range(1, 254).Any(vk => vk is not (0x01 or 0x02 or 0x04) && (Native.GetAsyncKeyState(vk) & 0x8000) != 0);
                Add("no stuck keys", !stuck, stuck ? "a key reports down" : "none");
                Native.SetCursorPos(start.X, start.Y);
                exit = checks.All(c => c.Passed) ? 0 : 1;
            }
            catch (Exception ex) { Add("self-test exception", false, ex.GetType().Name + ": " + ex.Message); }
            finally
            {
                try { host.StopRouting(); } catch { }
                ui.BeginInvoke(() => { timer.Stop(); host.Dispose(); ui.InvokeShutdown(); });
            }
        }) { IsBackground = true };
        worker.Start();
        Dispatcher.Run();
        SystemCursors.Restore();

        if (reportPath is not null)
        {
            Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(reportPath))!);
            File.WriteAllText(reportPath, JsonSerializer.Serialize(new
            {
                suite = "KeyMate.App --selftest-routing",
                generatedAt = DateTimeOffset.Now,
                note = "Virtual test devices (injected input tagged 0x4B4D00nn); not physical hardware.",
                passed = checks.Count(c => c.Passed),
                failed = checks.Count(c => !c.Passed),
                checks
            }, new JsonSerializerOptions { WriteIndented = true }));
        }
        return exit;
    }

    static void MoveTo(int dev, double x, double y)
    {
        int vx = Native.GetSystemMetrics(76), vy = Native.GetSystemMetrics(77), vw = Native.GetSystemMetrics(78), vh = Native.GetSystemMetrics(79);
        var input = new Native.INPUT { type = 0, mi = new Native.MOUSEINPUT { dx = (int)Math.Round((x - vx) * 65535.0 / (vw - 1)), dy = (int)Math.Round((y - vy) * 65535.0 / (vh - 1)), dwFlags = 0x8001 | 0x4000, dwExtraInfo = dev == 0 ? 0 : (nint)(0x4B4D0000 | dev) } };
        Native.SendInput(1, new[] { input }, Marshal.SizeOf<Native.INPUT>());
        Thread.Sleep(40);
    }

    static void Button(int dev, uint flags)
    {
        var input = new Native.INPUT { type = 0, mi = new Native.MOUSEINPUT { dwFlags = flags, dwExtraInfo = (nint)(0x4B4D0000 | dev) } };
        Native.SendInput(1, new[] { input }, Marshal.SizeOf<Native.INPUT>());
        Thread.Sleep(40);
    }

    static class Native
    {
        [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
        [StructLayout(LayoutKind.Sequential)] public struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public nint dwExtraInfo; }
        [StructLayout(LayoutKind.Sequential)] public struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public nint dwExtraInfo; }
        [StructLayout(LayoutKind.Explicit)] public struct INPUT { [FieldOffset(0)] public uint type; [FieldOffset(8)] public MOUSEINPUT mi; [FieldOffset(8)] public KEYBDINPUT ki; }
        [DllImport("user32.dll")] public static extern uint SendInput(uint n, INPUT[] i, int size);
        [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
        [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
        [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
        [DllImport("user32.dll")] public static extern short GetAsyncKeyState(int vk);
    }
}
