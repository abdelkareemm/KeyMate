// Router performance measurement: keyboard decision latency + hook round trip, and mouse processing
// latency + router-thread CPU at 1000 Hz synthetic movement per user for 1, 2 and 4 simultaneous users.
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using KeyMate.Windows;

static partial class E2E
{
    static long perfRawMouse, perfRawDx;

    static int Perf(string jsonPath)
    {
        var exe = Environment.ProcessPath!;
        var procs = new List<Process> { Process.Start(exe, "target KM-E2E-Alice 100 100"), Process.Start(exe, "target KM-E2E-Bob 700 100") };
        var host = new Host(d => d.StartsWith("virtual-") ? "u" + d[8..] : null, new RouterOptions { VirtualTestDevices = true, HideSystemCursor = true });
        var mouse = new List<object>(); object keyboard = null, coalescing = null;
        Native.timeBeginPeriod(1);
        try
        {
            nint wa = WaitWindow("KM-E2E-Alice"), wb = WaitWindow("KM-E2E-Bob");
            nint ea = Native.FindWindowExW(wa, 0, null, null), eb = Native.FindWindowExW(wb, 0, null, null);
            host.Do(r => r.Start());
            host.Do(r => host.Raw.Input += p => { if (p.Kind == RawInputKind.Mouse && (p.Extra & 0xFFFFFF00) == 0x4B4D0000) { perfRawMouse++; perfRawDx += p.DeltaX; } });
            Native.GetWindowRect(wa, out var ra); Native.GetWindowRect(wb, out var rb);
            MoveTo(1, (ra.L + ra.R) / 2, (ra.T + ra.B) / 2); Click(1); Thread.Sleep(200);
            MoveTo(2, (rb.L + rb.R) / 2, (rb.T + rb.B) / 2); Click(2); Thread.Sleep(300);

            // Keyboard: 150 keystrokes per user, interleaved (u2 foreground → native, u1 background → posted).
            host.Do(r => r.ResetLatencyStats());
            var text = "the quick brown fox jumps over the lazy dog ";
            var sw = Stopwatch.StartNew();
            for (int i = 0; i < 150; i++) { Type(1, text[i % text.Length]); Type(2, text[i % text.Length]); }
            Thread.Sleep(400);
            var ks = host.Do(r => r.Stats);
            bool textOk = Text(ea).Length == 150 && Text(eb).Length == 150;
            keyboard = new { Keystrokes = 600, ks.KeyQueries, ks.DecideAverageMicroseconds, ks.DecideP99Microseconds, ks.HookRoundTripAverageMicroseconds, ks.HookRoundTripMaxMicroseconds, ks.HookTimeouts, DeliveredCorrectly = textOk };
            Check("keyboard: 300 keystrokes delivered to correct windows", textOk, $"alice={Text(ea).Length} bob={Text(eb).Length}");
            Check("keyboard: decision p99 below hook timeout", ks.DecideP99Microseconds < 35000, $"avg {ks.DecideAverageMicroseconds:F0} µs p99 {ks.DecideP99Microseconds:F0} µs hook rtt avg {ks.HookRoundTripAverageMicroseconds:F0} µs max {ks.HookRoundTripMaxMicroseconds:F0} µs");

            // Mouse: each user moves at 1000 Hz in small circles for 3 s.
            nint th = Native.OpenThread(0x0800, false, host.ThreadId);
            // Raw input delivery: are dropped WM_INPUT packets lost or coalesced (deltas summed)? 1000 moves of dx=+1.
            {
                host.Do(r => r.Configure(r.Options with { PointerOnlyUsers = new HashSet<string> { "u1" } }));
                host.Do(r => r.PlaceUser("u1", 600, 500)); Thread.Sleep(100);
                long c0 = Interlocked.Read(ref perfRawMouse), d0 = Interlocked.Read(ref perfRawDx);
                var one = new[] { new Native.INPUT { type = 0, mi = new Native.MOUSEINPUT { dx = 1, dwFlags = 1, dwExtraInfo = (nint)0x4B4D0001 } } };
                var cl = Stopwatch.StartNew();
                for (int i = 0; i < 1000; i++) { Native.SendInput(1, one, Marshal.SizeOf<Native.INPUT>()); while (cl.Elapsed.TotalMilliseconds < i + 1) Thread.SpinWait(50); }
                Thread.Sleep(300);
                long packets = Interlocked.Read(ref perfRawMouse) - c0, dxSum = Interlocked.Read(ref perfRawDx) - d0;
                coalescing = new { SentMoves = 1000, SentDeltaX = 1000, RawPackets = packets, RawDeltaXSum = dxSum };
                Check("raw input: movement deltas preserved (packets may be coalesced by Windows)", dxSum == 1000, $"packets {packets}, ΣdX {dxSum} of 1000");
            }

            foreach (var (users, pointerOnly) in new[] { (1, false), (2, false), (4, false), (1, true) })
            {
                host.Do(r => r.Configure(r.Options with { PointerOnlyUsers = pointerOnly ? new HashSet<string> { "u1" } : null }));
                for (int u = 1; u <= users; u++) host.Do(r => r.PlaceUser("u" + u, 600 + u * 150, 500));
                Thread.Sleep(200);
                host.Do(r => r.ResetLatencyStats()); host.Do(r => Prof.Reset());
                long ev0 = host.Do(r => r.Stats.MouseEvents); long raw0 = Interlocked.Read(ref perfRawMouse);
                Native.GetThreadTimes(th, out _, out _, out long k0, out long us0);
                var proc = Process.GetCurrentProcess(); var cpu0 = proc.TotalProcessorTime;
                var inputs = new Native.INPUT[users]; int size = Marshal.SizeOf<Native.INPUT>();
                var clock = Stopwatch.StartNew(); long sent = 0; int tick = 0;
                while (clock.ElapsedMilliseconds < 3000)
                {
                    double a = tick * 0.2; tick++;
                    for (int u = 0; u < users; u++)
                        inputs[u] = new Native.INPUT { type = 0, mi = new Native.MOUSEINPUT { dx = (int)Math.Round(3 * Math.Cos(a + u)), dy = (int)Math.Round(3 * Math.Sin(a + u)), dwFlags = 1, dwExtraInfo = (nint)(0x4B4D0000 | (u + 1)) } };
                    sent += Native.SendInput((uint)users, inputs, size);
                    long next = tick; // 1 ms cadence
                    while (clock.Elapsed.TotalMilliseconds < next) Thread.SpinWait(50);
                }
                double wall = clock.Elapsed.TotalSeconds;
                Thread.Sleep(300);
                Native.GetThreadTimes(th, out _, out _, out long k1, out long us1);
                proc.Refresh(); var cpu1 = proc.TotalProcessorTime;
                var ms = host.Do(r => r.Stats);
                Console.WriteLine($"  PROF users={users} po={pointerOnly}: " + host.Do(r => Prof.Report()));
                double routerCpuPct = (k1 - k0 + us1 - us0) / 1e7 / wall * 100; // % of one core
                long processed = ms.MouseEvents - ev0, rawSeen = Interlocked.Read(ref perfRawMouse) - raw0;
                mouse.Add(new { Users = users, PointerOnly = pointerOnly, RateHzPerUser = Math.Round(sent / (double)users / wall), Sent = sent, RawInputReceived = rawSeen, Processed = processed, ms.MouseAverageMicroseconds, ms.MouseP99Microseconds, RouterThreadCpuPercentOfOneCore = Math.Round(routerCpuPct, 2), ProcessCpuPercentOfOneCoreInclSyntheticSender = Math.Round((cpu1 - cpu0).TotalSeconds / wall * 100, 2) });
                Check($"mouse {users} user(s){(pointerOnly ? " pointer-only" : "")} @1000 Hz: router processes every delivered packet", processed == rawSeen, $"sent {sent} raw received {rawSeen} processed {processed} avg {ms.MouseAverageMicroseconds:F1} µs p99 {ms.MouseP99Microseconds:F1} µs router CPU {routerCpuPct:F1}% of one core");
            }
            Native.CloseHandle(th);
        }
        catch (Exception e) { Check("exception", false, e.ToString()); }
        finally
        {
            Native.timeEndPeriod(1);
            host.Do(r => r.Stop());
            Check("cursor restored after stop", !SystemCursors.Hidden);
            host.Dispose();
            foreach (var p in procs) try { p.Kill(); } catch { }
        }
        return Report(jsonPath, new { RawInputCoalescing = coalescing, Keyboard = keyboard, Mouse = mouse, Cores = Environment.ProcessorCount });
    }
}
