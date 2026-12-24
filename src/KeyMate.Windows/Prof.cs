namespace KeyMate.Windows;
public static class Prof
{
    public static long SendTicks, SendCount, PublishTicks, HookTicks, HookCount, ReadTicks, MouseTicks, MouseCount, PendingTicks, SendCyc, MouseCyc, HookCyc, Start;
    [System.Runtime.InteropServices.DllImport("kernel32.dll")] static extern bool QueryThreadCycleTime(nint h, out ulong c);
    [System.Runtime.InteropServices.DllImport("kernel32.dll")] static extern nint GetCurrentThread();
    public static long Cyc() { QueryThreadCycleTime(GetCurrentThread(), out var c); return (long)c; }
    public static readonly Dictionary<int,int> Msgs = new();
    static bool hooked;
    public static void Reset() { if (!hooked) { hooked = true; System.Windows.Interop.ComponentDispatcher.ThreadFilterMessage += (ref System.Windows.Interop.MSG m, ref bool h) => { Msgs[m.message] = Msgs.GetValueOrDefault(m.message) + 1; }; } Msgs.Clear(); SendTicks = SendCount = PublishTicks = HookTicks = HookCount = ReadTicks = MouseTicks = MouseCount = PendingTicks = SendCyc = MouseCyc = HookCyc = 0; Start = Cyc(); }
    public static string Report()
    {
        double s = 1e6 / System.Diagnostics.Stopwatch.Frequency;
        return $"send n={SendCount} avg={SendTicks * s / Math.Max(1, SendCount):F1}us tot={SendTicks * s / 1000:F0}ms | publish tot={PublishTicks * s / 1000:F0}ms | wm_input n={HookCount} tot={HookTicks * s / 1000:F0}ms read={ReadTicks * s / 1000:F0}ms | mouse n={MouseCount} tot={MouseTicks * s / 1000:F0}ms pending={PendingTicks * s / 1000:F0}ms gc0={GC.CollectionCount(0)} | Mcyc send={SendCyc/1e6:F0} mouse={MouseCyc/1e6:F0} hook={HookCyc/1e6:F0} thread={(Cyc()-Start)/1e6:F0} msgs=" + string.Join(",", Msgs.OrderByDescending(k=>k.Value).Take(6).Select(k=>$"{k.Key:X}:{k.Value}"));
    }
}
