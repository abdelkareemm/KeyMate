// Test-only stand-in for KeyMate.App (assembly name KeyMate.App so the watchdog's identity check accepts it).
// Modes:
//   (none)          deliberately unresponsive for 60 s (stale-heartbeat test)
//   --hide-cursor   hides system cursors with the real KeyMate SystemCursors.Hide(), then waits to be killed
//   --hold-shift    additionally injects a Right-Shift key-down (never released) to simulate a stuck modifier
//   --clean         hides, restores via SystemCursors.Restore(), exits 0 (watchdog must do nothing)
// Safety: every mode restores the cursors itself if it is not killed within 90 s.
using System.Runtime.InteropServices;
using KeyMate.Windows;

internal static class Program
{
    [DllImport("user32.dll")] static extern void keybd_event(byte vk, byte scan, uint flags, nuint extra);
    private static int Main(string[] args)
    {
        if (args.Length == 0) { Thread.Sleep(TimeSpan.FromSeconds(60)); return 0; }
        SystemCursors.Hide();
        if (args.Contains("--clean")) { Thread.Sleep(1500); SystemCursors.Restore(); return 0; }
        if (args.Contains("--hold-shift")) keybd_event(0xA1, 0x36, 0, 0);
        Thread.Sleep(TimeSpan.FromSeconds(90));
        if (args.Contains("--hold-shift")) keybd_event(0xA1, 0x36, 2, 0);
        SystemCursors.Restore(); // safety net: the test should have killed us long before this
        return 3;
    }
}
