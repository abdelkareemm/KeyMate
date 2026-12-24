using System.IO;
// End-to-end router test on the live desktop using virtual test devices: injected input carrying
// 0x4B4D00nn is treated by the router (VirtualTestDevices) exactly like physical input from device nn.
// It exercises the real low-level mouse hook, Raw Input attribution, system-pointer multiplexing,
// the native WH_KEYBOARD routing DLLs (64-bit in-process, 32-bit via KeyMate.Hook32Host), posted and
// coordinated background keyboard delivery, release on disconnect/stop and fail-open behaviour.
// Modes:  (default) [--json report.json]      functional E2E
//         --perf perf.json                    latency/CPU measurement (1/2/4 users at 1000 Hz)
//         --compat compat.json                real-application compatibility probe (see Compat.cs)
//         target <title> <x> <y>              WinForms test target window (internal)
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Windows.Threading;
using KeyMate.Windows;
using Forms = System.Windows.Forms;

static partial class E2E
{
    [STAThread]
    static int Main(string[] args)
    {
        Native.SetProcessDpiAwarenessContext(-4);
        if (args.Length >= 4 && args[0] == "target") return Target(args[1], int.Parse(args[2]), int.Parse(args[3]));
        if (args.Length >= 4 && args[0] == "wpftarget") return WpfTarget(args[1], int.Parse(args[2]), int.Parse(args[3]));
        Native.AttachConsole(-1);
        string Arg(string name) => args.Contains(name) ? args[Array.IndexOf(args, name) + 1] : null;
        if (args.Contains("--perf")) return Perf(Arg("--perf"));
        if (args.Contains("--compat")) return Compat(Arg("--compat"));
        if (args.Contains("--stallprobe")) return StallProbe();
        return Run(Arg("--json"));
    }

    static int Target(string name, int x, int y)
    {
        Forms.Application.EnableVisualStyles();
        var form = new Forms.Form { Text = name, StartPosition = Forms.FormStartPosition.Manual, Left = x, Top = y, Width = 420, Height = 300, TopMost = true };
        var box = new Forms.TextBox { Multiline = true, Dock = Forms.DockStyle.Fill, Name = "box", Font = new System.Drawing.Font("Consolas", 14), ScrollBars = Forms.ScrollBars.Vertical, AcceptsReturn = true };
        form.Controls.Add(box);
        Forms.Application.Run(form);
        return 0;
    }

    static readonly List<(string Name, bool Ok, string Detail)> results = new();
    static void Check(string name, bool ok, string detail = "") { results.Add((name, ok, detail)); Console.WriteLine($"{(ok ? "PASS" : "FAIL")} {name} {detail}"); }

    // ------------------------------------------------------------------ router host

    sealed class Host : IDisposable
    {
        public SharedDesktopRouter Router; public RawInputService Raw; public Dispatcher Disp; public uint ThreadId;
        public Host(Func<string, string> owner, RouterOptions options)
        {
            var ready = new ManualResetEventSlim();
            var thread = new Thread(() =>
            {
                ThreadId = Native.GetCurrentThreadId();
                Raw = new RawInputService(); Raw.Start();
                Router = new SharedDesktopRouter(Raw, owner, _ => 1.0, options);
                Router.Status += s => Console.WriteLine("  router: " + s);
                Disp = Dispatcher.CurrentDispatcher; ready.Set(); Dispatcher.Run();
            }) { IsBackground = true, Name = "KeyMate Input" };
            thread.SetApartmentState(ApartmentState.STA); thread.Start(); ready.Wait();
        }
        public T Do<T>(Func<SharedDesktopRouter, T> f) => Disp.Invoke(() => f(Router));
        public void Do(Action<SharedDesktopRouter> f) => Disp.Invoke(() => f(Router));
        public PointerSnapshot Snap(string user) => Do(r => r.Snapshot()).FirstOrDefault(s => s.UserId == user);
        public (double X, double Y) Pos(string user) { var s = Snap(user); return (s.X, s.Y); }
        public void Dispose() { try { Disp.Invoke(() => { Router.Dispose(); Raw.Dispose(); }); Disp.InvokeShutdown(); } catch { } }
    }

    static readonly System.Collections.Concurrent.ConcurrentDictionary<string, string> owners = new() { ["virtual-1"] = "alice", ["virtual-2"] = "bob" };
    static string Owner(string d) => owners.TryGetValue(d, out var o) ? o : null;

    // ------------------------------------------------------------------ functional E2E

    static int Run(string jsonPath)
    {
        var exe = Environment.ProcessPath!;
        var procs = new List<Process> { Process.Start(exe, "target KM-E2E-Alice 100 100"), Process.Start(exe, "target KM-E2E-Bob 700 100") };
        var host = new Host(Owner, new RouterOptions { VirtualTestDevices = true, HideSystemCursor = true });
        string savedClipboard = null;
        try { if (Forms.Clipboard.ContainsText()) savedClipboard = Forms.Clipboard.GetText(); } catch { }
        try
        {
            nint wa = WaitWindow("KM-E2E-Alice"), wb = WaitWindow("KM-E2E-Bob");
            Check("target windows started", wa != 0 && wb != 0);
            nint ea = Native.FindWindowExW(wa, 0, null, null), eb = Native.FindWindowExW(wb, 0, null, null);
            host.Do(r => r.Start());
            Check("router active with mouse+keyboard routing", host.Do(r => r.MouseRoutingActive && r.KeyboardRoutingActive), host.Do(r => r.Stats.LastFailOpen));
            Check("system cursor hidden while routing", SystemCursors.Hidden);
            Native.GetCursorPos(out var start);
            Native.GetWindowRect(wa, out var ra); Native.GetWindowRect(wb, out var rb);
            double ax = (ra.L + ra.R) / 2, ay = (ra.T + ra.B) / 2, bx = (rb.L + rb.R) / 2, by = (rb.T + rb.B) / 2;
            MoveTo(1, ax, ay); Click(1);
            Thread.Sleep(250);
            MoveTo(2, bx, by); Click(2);
            Thread.Sleep(300);
            var alice = host.Snap("alice"); var bob = host.Snap("bob");
            Check("independent pointer positions", Math.Abs(alice.X - ax) < 3 && Math.Abs(bob.X - bx) < 3, $"alice=({alice.X:F0},{alice.Y:F0}) bob=({bob.X:F0},{bob.Y:F0})");
            Check("alice keyboard target is her window", Native.GetAncestor(alice.KeyboardTarget, 2) == wa, alice.TargetTitle);
            Check("bob keyboard target is his window", Native.GetAncestor(bob.KeyboardTarget, 2) == wb, bob.TargetTitle);
            Check("bob's click made his window foreground", Native.GetForegroundWindow() == wb);
            if (Environment.GetEnvironmentVariable("KM_STALL_PROBE") == "1")
            {
                long p0 = 0; var started = new ManualResetEventSlim(); Native.KmStats(out int q0, out _);
                host.Disp.BeginInvoke(() => { p0 = Environment.TickCount64; started.Set(); Native.Sleep(1500); });
                started.Wait(); Type(2, 'z'); Thread.Sleep(300); Native.KmStats(out int q1, out int t1);
                Console.WriteLine($"  early stall probe t={Environment.TickCount64 - p0}: queries +{q1 - q0} timeouts {t1} bob='{Text(eb)}'");
                Thread.Sleep(1500); SetText(eb, "");
            }
            // Simultaneous typing: interleave keystrokes from both keyboards.
            string ta = "hello alice", tb = "hi bob";
            for (int i = 0; i < Math.Max(ta.Length, tb.Length); i++)
            {
                if (i < ta.Length) Type(1, ta[i]);
                if (i < tb.Length) Type(2, tb[i]);
            }
            Type(1, 'X', shift: true);
            Thread.Sleep(500);
            Check("alice typed into background window", Text(ea) == ta + "X", $"'{Text(ea)}'");
            Check("bob typed natively into foreground window", Text(eb) == tb, $"'{Text(eb)}'");
            Check("foreground unchanged by background typing", Native.GetForegroundWindow() == wb);
            // Bob drags (button held) while Alice clicks: Alice's click must not break Bob's drag.
            Down(2); MoveTo(2, bx + 40, by + 10); Click(1); Thread.Sleep(150);
            var s2 = host.Snap("bob");
            Check("bob holds system pointer during his drag", s2.HoldsSystemPointer && s2.Buttons == 1);
            Up(2); Thread.Sleep(150);
            var st = host.Do(r => r.Stats);
            Check("background click delivered during drag", st.BackgroundClicks >= 1, $"bg={st.BackgroundClicks}");

            // ---- background editing keys (posted WM_KEYDOWN): End, Backspace, arrows, Enter
            Key(1, 0x23); Key(1, 0x08);
            for (int i = 0; i < 5; i++) Key(1, 0x25);
            Type(1, '_'); Key(1, 0x23); Key(1, 0x0D); Type(1, 'z');
            Thread.Sleep(400);
            string expectA = "hello _alice\r\nz";
            Check("background Backspace/arrows/End/Enter", Text(ea) == expectA, $"'{Esc(Text(ea))}'");
            Check("foreground unchanged by background editing keys", Native.GetForegroundWindow() == wb);

            // ---- key auto-repeat in background
            Key(1, 0x52, false); Key(1, 0x52, false); Key(1, 0x52, false); Key(1, 0x52, true);
            Thread.Sleep(300);
            expectA += "rrr";
            Check("background key auto-repeat", Text(ea) == expectA, $"'{Esc(Text(ea))}'");

            // ---- background Ctrl+A / Ctrl+C / Ctrl+V (coordinated shared control)
            long coord0 = host.Do(r => r.Stats.KeysCoordinated);
            Chord(1, 0xA2, 0x41); Chord(1, 0xA2, 0x43); Key(1, 0x23); Chord(1, 0xA2, 0x56);
            bool fgBack = WaitUntil(() => Native.GetForegroundWindow() == wb, 2000);
            Thread.Sleep(200);
            string clip = null; try { clip = Forms.Clipboard.GetText(); } catch { }
            Check("background Ctrl+A/Ctrl+C/Ctrl+V edits only alice's window", Text(ea) == expectA + expectA && Text(eb) == tb, $"'{Esc(Text(ea))}' bob='{Text(eb)}'");
            Check("background Ctrl+C copied alice's selection", clip == expectA, $"'{Esc(clip)}'");
            Check("foreground returned to bob after coordinated shortcuts", fgBack);
            Check("shortcuts used coordinated delivery", host.Do(r => r.Stats.KeysCoordinated) - coord0 >= 6, $"coordinated={host.Do(r => r.Stats.KeysCoordinated) - coord0}");
            expectA += expectA;

            // ---- background Shift+Left selection (coordinated) then typed replacement (posted, ordered)
            Key(1, 0xA0, false); Key(1, 0x25); Key(1, 0x25); Key(1, 0xA0, true); Type(1, 'Q', shift: true);
            fgBack = WaitUntil(() => Native.GetForegroundWindow() == wb, 2000); Thread.Sleep(200);
            expectA = expectA[..^2] + "Q";
            Check("background Shift+arrow selection + replacement in order", Text(ea) == expectA, $"'{Esc(Text(ea)[^Math.Min(12, Text(ea).Length)..])}'");
            Check("foreground returned to bob after shift-selection", fgBack);

            // ---- foreground user's text keys while a background user holds Shift (modifier isolation)
            var selBeforeIso = GetSel(eb); string textBeforeIso = Text(eb);
            Key(1, 0xA0, false); Type(2, 'k'); Key(1, 0xA0, true); Thread.Sleep(200);
            Check("foreground typing unaffected by background user's held Shift", Text(eb) == tb + "k", $"'{Text(eb)}' (before '{textBeforeIso}' sel {selBeforeIso.Item1}-{selBeforeIso.Item2}, fg bob={Native.GetForegroundWindow() == wb})");
            tb += "k";

            // ---- wheel by a background user (system pointer hover lease, injected wheel)
            SetText(ea, string.Join("\r\n", Enumerable.Range(1, 80).Select(i => "line " + i)));
            Native.SendMessageW(ea, 0xB1, 0, 0); Native.SendMessageW(ea, 0xB7, 0, 0); // EM_SETSEL 0,0; EM_SCROLLCARET
            Thread.Sleep(100);
            int top0 = (int)Native.SendMessageW(ea, 0xCE, 0, 0);
            MoveTo(1, ax, ay + 20); Wheel(1, -120); Wheel(1, -120); Wheel(1, -120); Thread.Sleep(300);
            int top1 = (int)Native.SendMessageW(ea, 0xCE, 0, 0);
            Check("background user's wheel scrolls her window", top1 > top0, $"first visible line {top0}->{top1}");
            Check("foreground unchanged by background wheel", Native.GetForegroundWindow() == wb);
            // ---- wheel while another user drags (posted WM_MOUSEWHEEL to the window under her pointer)
            MoveTo(2, bx, by); Down(2); MoveTo(2, bx + 10, by + 5);
            Wheel(1, -120); Wheel(1, -120); Thread.Sleep(300);
            int top2 = (int)Native.SendMessageW(ea, 0xCE, 0, 0);
            var bobDrag = host.Snap("bob");
            Up(2); Thread.Sleep(150);
            Check("background wheel during another user's drag (posted)", top2 > top1 && bobDrag.HoldsSystemPointer, $"first visible line {top1}->{top2}");

            // ---- simultaneous drags: Bob drags with the system pointer (real capture/drag), Alice's concurrent drag is
            // posted to the window under her pointer (press, moves, release) — both select text independently.
            SetText(eb, string.Join("\r\n", Enumerable.Range(1, 8).Select(i => "bob text line " + i)));
            Native.SendMessageW(ea, 0xB1, 0, 0); Native.SendMessageW(ea, 0xB7, 0, 0);
            Native.GetWindowRect(ea, out var rea); Native.GetWindowRect(eb, out var reb);
            long bg0 = host.Do(r => r.Stats.BackgroundClicks);
            MoveTo(2, reb.L + 12, reb.T + 12); Down(2);
            MoveTo(1, rea.L + 12, rea.T + 12); Down(1);
            for (int i = 1; i <= 6; i++) { MoveTo(2, reb.L + 12 + i * 30, reb.T + 12 + i * 12); MoveTo(1, rea.L + 12 + i * 30, rea.T + 12 + i * 12); }
            var dragSnapA = host.Snap("alice"); var dragSnapB = host.Snap("bob");
            Up(1); Up(2); Thread.Sleep(250);
            var (sa0, sa1) = GetSel(ea); var (sb0, sb1) = GetSel(eb);
            Check("simultaneous drags: both users hold a button", dragSnapA.Buttons == 1 && dragSnapB.Buttons == 1 && dragSnapB.HoldsSystemPointer && !dragSnapA.HoldsSystemPointer);
            Check("simultaneous drags: bob selected text (system pointer)", sb1 > sb0, $"sel {sb0}-{sb1}");
            Check("simultaneous drags: alice selected text (posted drag)", sa1 > sa0 && host.Do(r => r.Stats.BackgroundClicks) > bg0, $"sel {sa0}-{sa1}");
            Check("no buttons held after simultaneous drags", (Native.GetAsyncKeyState(1) & 0x8000) == 0 && host.Snap("alice").Buttons == 0 && host.Snap("bob").Buttons == 0);

            // ---- device disconnect: ReleaseUser releases keys and buttons held on the user's behalf
            MoveTo(2, bx, by); Click(2); Thread.Sleep(150);
            SetText(ea, ""); SetText(eb, ""); tb = "";
            Key(2, 0xA0, false);   // bob (foreground) holds Shift natively
            Down(2);               // ... and the left button (system pointer)
            MoveTo(1, ax, ay); Click(1); // alice clicks during bob's drag (posted): her keyboard target
            Key(1, 0x4B, false);   // alice holds K (posted, typed with her own modifier state: 'k')
            Down(1);               // ... and holds her button (posted; an Edit ignores WM_CHAR while its button is down)
            Thread.Sleep(200);
            bool heldBefore = (Native.GetAsyncKeyState(0xA0) & 0x8000) != 0 && (Native.GetAsyncKeyState(1) & 0x8000) != 0;
            host.Do(r => { r.ReleaseUser("bob"); r.ReleaseUser("alice"); });
            Thread.Sleep(150);
            Check("background key typed with own modifier state while other user holds Shift", Text(ea) == "k", $"'{Text(ea)}'");
            Check("disconnect release: Shift and button released", heldBefore && (Native.GetAsyncKeyState(0xA0) & 0x8000) == 0 && (Native.GetAsyncKeyState(0x10) & 0x8000) == 0 && (Native.GetAsyncKeyState(1) & 0x8000) == 0, $"heldBefore={heldBefore}");
            Check("disconnect release: router holds no buttons", host.Snap("alice").Buttons == 0 && host.Snap("bob").Buttons == 0);
            // the devices come back: their stale key-ups must not disturb anything
            Key(1, 0x4B, true); Key(2, 0xA0, true); Up(1); Up(2); Thread.Sleep(100);

            // ---- stop while keys/buttons are held leaves nothing stuck; restart works
            MoveTo(2, bx, by); Key(2, 0xA2, false); Down(2); MoveTo(1, ax, ay); Key(1, 0x4D, false); Thread.Sleep(150);
            bool held2 = (Native.GetAsyncKeyState(0xA2) & 0x8000) != 0 && (Native.GetAsyncKeyState(1) & 0x8000) != 0;
            host.Do(r => r.Stop());
            Thread.Sleep(100);
            Check("stop while held: no keys/buttons stuck, cursor restored", held2 && (Native.GetAsyncKeyState(0x11) & 0x8000) == 0 && (Native.GetAsyncKeyState(1) & 0x8000) == 0 && !SystemCursors.Hidden, $"heldBefore={held2}");
            Key(1, 0x4D, true); Key(2, 0xA2, true); Up(2); // stale ups after stop are ordinary input
            host.Do(r => r.Start());
            Check("router restarts after stop", host.Do(r => r.MouseRoutingActive && r.KeyboardRoutingActive) && SystemCursors.Hidden);

            // ---- hook fail-open: router thread stalls → keys are still delivered (natively) after the hook timeout,
            // exactly once; routing resumes afterwards.
            SetText(ea, ""); SetText(eb, "");
            MoveTo(2, bx, by); Click(2); MoveTo(1, ax, ay); Click(1); MoveTo(2, bx, by); Click(2); Thread.Sleep(300);
            var before = host.Do(r => r.Stats);
            var stallStarted = new ManualResetEventSlim(); long stallT0 = 0, stallT1 = 0;
            Native.KmStats(out int dq0, out int dt0);
            host.Disp.BeginInvoke(() => { stallT0 = Environment.TickCount64; stallStarted.Set(); Native.Sleep(1500); stallT1 = Environment.TickCount64; }); // native Sleep: no message pumping
            stallStarted.Wait(2000); Thread.Sleep(20);
            var sw = Stopwatch.StartNew();
            Type(2, 'o'); Type(2, 'k'); Type(1, 'q');
            long stallTypeMs = sw.ElapsedMilliseconds;
            Thread.Sleep(200); Native.KmStats(out int dqm, out int dtm);
            Console.WriteLine($"  stall diag mid-stall (t={Environment.TickCount64 - stallT0} ms): dll queries +{dqm - dq0} timeouts +{dtm - dt0} bob='{Text(eb)}' alice='{Text(ea)}'");
            Thread.Sleep(1800);
            string stalledText = Text(eb);
            Native.KmStats(out int dq1, out int dt1);
            Console.WriteLine($"  stall diag: stall {stallT0}->{stallT1} dll queries +{dq1 - dq0} timeouts +{dt1 - dt0}");
            Type(1, 'w'); Type(2, 'y'); Thread.Sleep(300);
            var after = host.Do(r => r.Stats);
            Check("fail-open: keys delivered natively while router is unresponsive (exactly once)", stalledText == "okq", $"'{stalledText}' typing took {stallTypeMs} ms");
            // Observed: queries that timed out did not reach the router later (StaleQueries stayed 0); the stamp guard is defensive.
            Check("fail-open: hook timeouts counted", after.HookTimeouts > before.HookTimeouts, $"timeouts +{after.HookTimeouts - before.HookTimeouts} stale +{after.StaleQueries - before.StaleQueries}");
            Check("fail-open: routing resumes after stall", Text(ea) == "w" && Text(eb) == "okqy", $"alice='{Text(ea)}' bob='{Text(eb)}'");

            // ---- 32-bit target: keys arriving while a 32-bit app is foreground go through KeyMate.Hook32Host
            var t32 = Path.Combine(AppContext.BaseDirectory, "KeyMate.TestTarget32.exe");
            if (File.Exists(t32))
            {
                procs.Add(Process.Start(t32, "KM-E2E-Bob32 1250 100"));
                nint w32 = WaitWindow("KM-E2E-Bob32"); nint e32 = Native.FindWindowExW(w32, 0, "Edit", null);
                Native.GetWindowRect(w32, out var r32);
                SetText(ea, "");
                long t0 = host.Do(r => r.Stats.HookTimeouts);
                MoveTo(2, (r32.L + r32.R) / 2, (r32.T + r32.B) / 2); Click(2); Thread.Sleep(300);
                Check("32-bit target is foreground (bob)", Native.GetForegroundWindow() == w32 && host.Do(r => r.Stats.Hook32));
                foreach (var c in "abc") Type(2, c);
                foreach (var c in "def") Type(1, c);
                Thread.Sleep(400);
                Check("32-bit foreground: bob native, alice routed by Hook32Host", Text(e32) == "abc" && Text(ea) == "def", $"bob32='{Text(e32)}' alice='{Text(ea)}'");
                MoveTo(1, ax, ay); Click(1); Thread.Sleep(300);
                string aliceAfterClick = Text(ea); var aliceSel = GetSel(ea); bool aliceFg = Native.GetForegroundWindow() == wa;
                foreach (var c in "gh") Type(2, c);
                foreach (var c in "ij") Type(1, c);
                Thread.Sleep(400);
                Check("background typing into 32-bit window (posted)", Text(e32) == "abcgh" && Text(ea) == "defij", $"bob32='{Text(e32)}' alice='{Text(ea)}' (after click '{aliceAfterClick}' sel {aliceSel.Item1}-{aliceSel.Item2} fg={aliceFg})");
                Check("no hook timeouts with 32-bit hook", host.Do(r => r.Stats.HookTimeouts) == t0);
            }
            else Check("32-bit test target present", false, t32 + " missing (run target32\\build-target32.cmd)");

            // ---- pointer-only (presentation) user: pointer moves and buttons are reported, nothing reaches apps
            MoveTo(2, bx, by); Click(2); Thread.Sleep(150);
            host.Do(r => r.Configure(r.Options with { PointerOnlyUsers = new HashSet<string> { "alice" } }));
            Native.GetCursorPos(out var sysBefore);
            long inj0 = host.Do(r => r.Stats.InjectedMouse), bgc0 = host.Do(r => r.Stats.BackgroundClicks);
            MoveTo(1, ax, ay); Down(1); Thread.Sleep(80);
            var po = host.Snap("alice");
            Up(1); Wheel(1, -120); Thread.Sleep(150);
            Native.GetCursorPos(out var sysAfter);
            Check("pointer-only user: buttons reported, pointer moves", po.Buttons == 1 && !po.HoldsSystemPointer && Math.Abs(po.X - ax) < 3, $"buttons={po.Buttons} at ({po.X:F0},{po.Y:F0})");
            Check("pointer-only user's click/wheel never reach apps", Native.GetForegroundWindow() == wb && host.Do(r => r.Stats.InjectedMouse) == inj0 && host.Do(r => r.Stats.BackgroundClicks) == bgc0 && sysAfter.X == sysBefore.X && sysAfter.Y == sysBefore.Y && host.Snap("alice").Buttons == 0, $"system pointer ({sysBefore.X},{sysBefore.Y})->({sysAfter.X},{sysAfter.Y})");
            host.Do(r => r.Configure(r.Options with { PointerOnlyUsers = null }));

            // ---- claimed windows (KeyMate-aware app takes per-user input via the SDK): background keys/posted clicks
            // aimed at it are swallowed; the foreground user's native input is unaffected.
            SetText(ea, ""); SetText(eb, "");
            nint claimedTop = wa;
            host.Do(r => r.Configure(r.Options with { ClaimedWindow = h => h == claimedTop }));
            var c0 = host.Do(r => r.Stats);
            Type(1, 'm'); Type(1, 'n'); Type(2, 'o');
            MoveTo(2, bx, by); Down(2); MoveTo(1, ax, ay); Click(1); Wheel(1, -120); Up(2); Thread.Sleep(250);
            var c1 = host.Do(r => r.Stats);
            Check("claimed window: background keys and posted clicks are not delivered", Text(ea) == "" && c1.KeysClaimed - c0.KeysClaimed >= 2 && c1.MouseClaimed - c0.MouseClaimed >= 2 && c1.BackgroundClicks == c0.BackgroundClicks, $"alice='{Text(ea)}' keys +{c1.KeysClaimed - c0.KeysClaimed} mouse +{c1.MouseClaimed - c0.MouseClaimed}");
            Check("claimed window: foreground user's native typing unaffected", Text(eb) == "o", $"bob='{Text(eb)}'");
            host.Do(r => r.Configure(r.Options with { ClaimedWindow = h => throw new InvalidOperationException("faulty predicate") }));
            Type(1, 'p'); Thread.Sleep(200);
            Check("claimed window: a throwing predicate fails open (key delivered)", Text(ea) == "p", $"alice='{Text(ea)}'");
            host.Do(r => r.Configure(r.Options with { ClaimedWindow = null }));
            SetText(ea, ""); SetText(eb, "");

            // ---- per-user confinement (workspace mode): off by default, clamps the logical pointer when set
            host.Do(r => r.SetUserBounds("alice", new System.Windows.Rect(ra.L, ra.T, ra.R - ra.L, ra.B - ra.T)));
            MoveTo(1, ra.R + 600, ra.B + 400);
            var conf = host.Snap("alice");
            host.Do(r => r.SetUserBounds("alice", null));
            MoveTo(1, ra.R + 300, ra.B + 200);
            var free = host.Snap("alice");
            Check("SetUserBounds confines the user's pointer; null releases it", conf.X <= ra.R - 1 && conf.Y <= ra.B - 1 && conf.X >= ra.L && free.X > ra.R, $"confined=({conf.X:F0},{conf.Y:F0}) free=({free.X:F0},{free.Y:F0})");

            // ---- live device reassignment: bob's keyboard/mouse device moves to carol while bob holds Shift + button
            MoveTo(2, bx, by); Click(2); Thread.Sleep(100);
            Key(2, 0xA0, false); Down(2); Thread.Sleep(100);
            bool heldR = (Native.GetAsyncKeyState(0xA0) & 0x8000) != 0 && (Native.GetAsyncKeyState(1) & 0x8000) != 0;
            owners["virtual-2"] = "carol";
            host.Do(r => r.RefreshOwners());
            Thread.Sleep(100);
            bool releasedR = (Native.GetAsyncKeyState(0x10) & 0x8000) == 0 && (Native.GetAsyncKeyState(1) & 0x8000) == 0 && host.Snap("bob").Buttons == 0;
            Key(2, 0xA0, true); Up(2);
            MoveTo(2, bx + 30, by + 30);
            var carol = host.Snap("carol");
            Check("RefreshOwners releases previous owner's held keys/buttons", heldR && releasedR, $"heldBefore={heldR}");
            Check("reassigned device drives the new owner's pointer without restart", carol.UserId == "carol" && Math.Abs(carol.X - (bx + 30)) < 3, $"carol=({carol.X:F0},{carol.Y:F0})");
            // reassignment detected per packet even without RefreshOwners
            owners["virtual-2"] = "bob";
            MoveTo(2, bx, by); Down(2); Thread.Sleep(80);
            owners["virtual-2"] = "carol";
            MoveTo(2, bx + 5, by + 5); Thread.Sleep(80);
            Check("per-packet reassignment releases the previous owner's button", (Native.GetAsyncKeyState(1) & 0x8000) == 0 && host.Snap("bob").Buttons == 0);
            Up(2); owners["virtual-2"] = "bob"; MoveTo(2, bx, by);

            // ---- unassigned device and monitor clamping
            Send(3, new Native.INPUT { type = 0, mi = new Native.MOUSEINPUT { dx = 5, dy = 5, dwFlags = 1 } }); Thread.Sleep(100);
            Check("unassigned device gets the shared 'unassigned' pointer", host.Snap("unassigned").UserId == "unassigned");
            var (cx, cy) = host.Do(r => r.ClampToMonitors(-1e6, -1e6));
            Check("pointer clamped onto a monitor", Forms.Screen.AllScreens.Any(s => s.Bounds.Contains((int)cx, (int)cy)), $"({cx},{cy})");

            st = host.Do(r => r.Stats);
            Console.WriteLine($"  stats: {st}");
        }
        catch (Exception e) { Check("exception", false, e.ToString()); }
        finally
        {
            host.Do(r => r.Stop());
            Check("cursor restored after stop", !SystemCursors.Hidden);
            Check("no keys or buttons left pressed", new[] { 1, 2, 4, 0x10, 0x11, 0x12, 0x5B }.All(k => (Native.GetAsyncKeyState(k) & 0x8000) == 0));
            host.Dispose();
            foreach (var p in procs) try { p.Kill(); } catch { }
            try { if (savedClipboard != null) Forms.Clipboard.SetText(savedClipboard); } catch { }
        }
        return Report(jsonPath);
    }

    static int Report(string jsonPath, object extra = null)
    {
        int failed = results.Count(r => !r.Ok);
        if (jsonPath != null) File.WriteAllText(jsonPath, System.Text.Json.JsonSerializer.Serialize(new { TimestampUtc = DateTimeOffset.UtcNow, Machine = Environment.MachineName.Length > 0 ? "local" : "", Os = Environment.OSVersion.VersionString, Note = "Verified with virtual test devices (injected input tagged 0x4B4D00nn), not physical hardware.", Passed = results.Count - failed, Failed = failed, Results = results.Select(r => new { r.Name, r.Ok, r.Detail }), Extra = extra }, new System.Text.Json.JsonSerializerOptions { WriteIndented = true }));
        Console.WriteLine($"{results.Count - failed} passed, {failed} failed");
        return failed == 0 ? 0 : 1;
    }

    // ------------------------------------------------------------------ input helpers

    static string Esc(string s) => s?.Replace("\r", "\\r").Replace("\n", "\\n");
    static bool WaitUntil(Func<bool> f, int ms) { var sw = Stopwatch.StartNew(); while (sw.ElapsedMilliseconds < ms) { if (f()) return true; Thread.Sleep(20); } return f(); }
    static void MoveTo(int dev, double x, double y)
    {
        // Absolute virtual-desktop moves are deterministic (no ballistics).
        int vx = Native.GetSystemMetrics(76), vy = Native.GetSystemMetrics(77), vw = Native.GetSystemMetrics(78), vh = Native.GetSystemMetrics(79);
        Send(dev, new Native.INPUT { type = 0, mi = new Native.MOUSEINPUT { dx = (int)Math.Round((x - vx) * 65535.0 / (vw - 1)), dy = (int)Math.Round((y - vy) * 65535.0 / (vh - 1)), dwFlags = 0x8001 | 0x4000 } });
        Thread.Sleep(40);
    }
    static void Click(int dev) { Down(dev); Up(dev); Thread.Sleep(60); }
    static void Down(int dev) { Send(dev, new Native.INPUT { type = 0, mi = new Native.MOUSEINPUT { dwFlags = 2 } }); Thread.Sleep(30); }
    static void Up(int dev) { Send(dev, new Native.INPUT { type = 0, mi = new Native.MOUSEINPUT { dwFlags = 4 } }); Thread.Sleep(30); }
    static void Wheel(int dev, int delta) { Send(dev, new Native.INPUT { type = 0, mi = new Native.MOUSEINPUT { mouseData = (uint)delta, dwFlags = 0x0800 } }); Thread.Sleep(40); }
    static void Type(int dev, char c, bool shift = false)
    {
        short vks = Native.VkKeyScanW(c); ushort vk = (ushort)(vks & 0xFF); shift |= (vks & 0x100) != 0;
        if (shift) Key(dev, 0xA0, false);
        Key(dev, vk, false); Key(dev, vk, true);
        if (shift) Key(dev, 0xA0, true);
    }
    static void Key(int dev, ushort vk) { Key(dev, vk, false); Key(dev, vk, true); }
    static void Chord(int dev, ushort mod, ushort vk) { Key(dev, mod, false); Key(dev, vk); Key(dev, mod, true); Thread.Sleep(30); }
    static void Key(int dev, ushort vk, bool up)
    {
        bool ext = vk is >= 0x21 and <= 0x2E or 0xA3 or 0xA5;
        Send(dev, new Native.INPUT { type = 1, ki = new Native.KEYBDINPUT { wVk = vk, wScan = (ushort)Native.MapVirtualKeyW(vk, 0), dwFlags = (up ? 2u : 0u) | (ext ? 1u : 0u) } });
        Thread.Sleep(15);
    }
    static void Send(int dev, Native.INPUT input)
    {
        if (input.type == 0) input.mi.dwExtraInfo = (nint)(0x4B4D0000 | dev); else input.ki.dwExtraInfo = (nint)(0x4B4D0000 | dev);
        Native.SendInput(1, new[] { input }, Marshal.SizeOf<Native.INPUT>());
    }
    static nint WaitWindow(string title) { for (int i = 0; i < 100; i++) { var h = Native.FindWindowW(null, title); if (h != 0) { Thread.Sleep(200); return h; } Thread.Sleep(100); } return 0; }
    static string Text(nint h) { var sb = new StringBuilder(8192); Native.SendMessageW(h, 0x0D, 8192, sb); return sb.ToString(); }
    static void SetText(nint h, string s) => Native.SendMessageW(h, 0x0C, 0, s);
    static (int, int) GetSel(nint h) { Native.SendMessageW(h, 0xB0, out int a, out int b); return (a, b); }

    internal static class Native
    {
        [DllImport("KeyMate.Hook64.dll")] public static extern void KmStats(out int queries, out int timeouts);
        [DllImport("kernel32.dll")] public static extern void Sleep(uint ms);
        [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
        [StructLayout(LayoutKind.Sequential)] public struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public nint dwExtraInfo; }
        [StructLayout(LayoutKind.Sequential)] public struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public nint dwExtraInfo; }
        [StructLayout(LayoutKind.Explicit)] public struct INPUT { [FieldOffset(0)] public uint type; [FieldOffset(8)] public MOUSEINPUT mi; [FieldOffset(8)] public KEYBDINPUT ki; }
        [DllImport("user32.dll")] public static extern uint SendInput(uint n, INPUT[] i, int size);
        [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
        [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern nint FindWindowW(string c, string t);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern nint FindWindowExW(nint p, nint a, string c, string t);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern nint SendMessageW(nint h, uint m, nint w, StringBuilder l);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern nint SendMessageW(nint h, uint m, nint w, string l);
        [DllImport("user32.dll")] public static extern nint SendMessageW(nint h, uint m, nint w, nint l);
        [DllImport("user32.dll")] public static extern nint SendMessageW(nint h, uint m, out int w, out int l);
        [DllImport("user32.dll")] public static extern bool PostMessageW(nint h, uint m, nint w, nint l);
        [DllImport("user32.dll")] public static extern nint GetForegroundWindow();
        [DllImport("user32.dll")] public static extern bool SetForegroundWindow(nint h);
        [DllImport("user32.dll")] public static extern nint GetAncestor(nint h, uint f);
        [DllImport("user32.dll")] public static extern short GetAsyncKeyState(int vk);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern short VkKeyScanW(char c);
        [DllImport("user32.dll")] public static extern uint MapVirtualKeyW(uint c, uint t);
        [DllImport("kernel32.dll")] public static extern bool AttachConsole(int pid);
        [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
        [DllImport("kernel32.dll")] public static extern nint OpenThread(uint access, bool inherit, uint id);
        [DllImport("kernel32.dll")] public static extern bool GetThreadTimes(nint h, out long create, out long exit, out long kernel, out long user);
        [DllImport("kernel32.dll")] public static extern bool CloseHandle(nint h);
        [DllImport("winmm.dll")] public static extern uint timeBeginPeriod(uint p);
        [DllImport("winmm.dll")] public static extern uint timeEndPeriod(uint p);
        [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(nint v);
        [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
        [DllImport("user32.dll")] public static extern bool GetWindowRect(nint h, out RECT r);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(nint h, StringBuilder sb, int max);
        [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(nint h, out uint pid);
        public delegate bool EnumProc(nint h, nint l);
        [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc p, nint l);
        [DllImport("user32.dll")] public static extern bool EnumChildWindows(nint parent, EnumProc p, nint l);
        [DllImport("user32.dll")] public static extern bool IsWindowVisible(nint h);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(nint h, StringBuilder sb, int max);
        [DllImport("user32.dll")] public static extern bool ShowWindow(nint h, int cmd);
        [DllImport("user32.dll")] public static extern bool SetWindowPos(nint h, nint after, int x, int y, int cx, int cy, uint flags);
        [StructLayout(LayoutKind.Sequential)] public struct GUITHREADINFO { public int cbSize; public uint flags; public nint hwndActive, hwndFocus, hwndCapture, hwndMenuOwner, hwndMoveSize, hwndCaret; public RECT rcCaret; }
        [DllImport("user32.dll")] public static extern bool GetGUIThreadInfo(uint thread, ref GUITHREADINFO info);
    }
}
