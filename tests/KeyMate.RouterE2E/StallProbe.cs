// Diagnostic: which component makes keyboard delivery wait for a stalled thread?
// Variants: none, raw input only, hook DLL only, raw input + hook DLL. Each stalls the owning thread for 1.5 s and
// measures whether a key typed into a separate target process arrives during the stall.
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Windows.Threading;
using KeyMate.Windows;

static partial class E2E
{
    [DllImport("KeyMate.Hook64.dll", EntryPoint = "KmInstall")] static extern int ProbeKmInstall(nint router, int timeoutMs);
    [DllImport("KeyMate.Hook64.dll", EntryPoint = "KmUninstall")] static extern void ProbeKmUninstall();

    static int StallProbe()
    {
        var exe = Environment.ProcessPath!;
        var p = Process.Start(exe, "target KM-Stall 300 300");
        try
        {
            nint w = WaitWindow("KM-Stall"); nint e = Native.FindWindowExW(w, 0, null, null);
            Native.GetWindowRect(e, out var r);
            foreach (var variant in new[] { "none", "raw+hook", "router-kb", "router-kb-nohook32", "router-full" })
            {
                SetText(e, "");
                Dispatcher disp = null; RawInputService raw = null; SharedDesktopRouter router = null; var ready = new ManualResetEventSlim();
                var t = new Thread(() =>
                {
                    disp = Dispatcher.CurrentDispatcher;
                    raw = new RawInputService(); raw.Start();
                    if (variant == "none") raw.Stop();
                    if (variant == "raw+hook") ProbeKmInstall(raw.Handle, 35);
                    if (variant.StartsWith("router"))
                    {
                        router = new SharedDesktopRouter(raw, d => d == "virtual-9" ? "bob" : null, _ => 1.0,
                            new RouterOptions { VirtualTestDevices = true, RouteMouse = variant == "router-full", RouteKeyboard = true, HideSystemCursor = false });
                        router.Start();
                        if (variant.Contains("nohook32")) foreach (var h in Process.GetProcessesByName("KeyMate.Hook32Host")) try { h.Kill(); } catch { }
                    }
                    ready.Set(); Dispatcher.Run();
                }) { IsBackground = true };
                t.SetApartmentState(ApartmentState.STA); t.Start(); ready.Wait();
                MoveTo(9, (r.L + r.R) / 2, (r.T + r.B) / 2); Click(9); Thread.Sleep(300);
                var started = new ManualResetEventSlim(); long t0 = 0;
                disp.BeginInvoke(() => { t0 = Environment.TickCount64; started.Set(); Native.Sleep(1500); });
                started.Wait(); Type(9, 'a');
                Thread.Sleep(250); string mid = Text(e); long at = Environment.TickCount64 - t0;
                Thread.Sleep(1500); string end = Text(e);
                p.Refresh(); bool loaded = false; try { foreach (ProcessModule m in p.Modules) if (m.ModuleName.StartsWith("KeyMate.Hook", StringComparison.OrdinalIgnoreCase)) loaded = true; } catch { }
                Native.KmStats(out int kq, out int kt);
                Console.WriteLine($"variant {variant,-9}: during stall (t={at} ms) '{mid}', after '{end}' hookDllInTarget={loaded} x64 queries={kq} timeouts={kt}");
                disp.Invoke(() => { if (variant == "raw+hook") ProbeKmUninstall(); router?.Dispose(); raw.Dispose(); });
                disp.InvokeShutdown();
            }
            return 0;
        }
        finally { try { p.Kill(); } catch { } }
    }
}
