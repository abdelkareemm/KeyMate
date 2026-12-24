using System.IO;
using System.Windows;
using System.Windows.Threading;
using KeyMate.Windows;
using Application = System.Windows.Application;

namespace KeyMate.App;

public static class Program
{
    /// <summary>Last-resort restore: stop routing (releases keys/buttons, unhooks) and put the system cursors back.</summary>
    static void EmergencyRestore()
    {
        try { MainWindow.CurrentHost?.StopRouting(); } catch (Exception) { }
        try { SystemCursors.Restore(); } catch (Exception) { }
    }

    [STAThread]
    public static int Main(string[] args)
    {
        AppDomain.CurrentDomain.UnhandledException += (_, _) => EmergencyRestore();
        AppDomain.CurrentDomain.ProcessExit += (_, _) => EmergencyRestore();
        TaskScheduler.UnobservedTaskException += (_, e) => e.SetObserved();
        var selfTest = Array.IndexOf(args, "--selftest-routing");
        if (selfTest >= 0) return SelfTest.Run(selfTest + 1 < args.Length ? args[selfTest + 1] : null);
        var app = new Application { ShutdownMode = ShutdownMode.OnMainWindowClose };
        app.DispatcherUnhandledException += (_, e) =>
        {
            // Never serialize the exception or any event payload: providers may include private text.
            if (app.MainWindow is MainWindow main) main.Pause("Unexpected failure (" + e.Exception.GetType().Name + "); shared desktop stopped and normal input restored.");
            else EmergencyRestore();
            e.Handled = true;
        };
        // --theme Light|Dark: display-only override (not saved), used for screenshot review of both themes.
        var theme = Array.IndexOf(args, "--theme");
        if (theme >= 0 && theme + 1 < args.Length && args[theme + 1] is "Light" or "Dark" or "light" or "dark")
            MainWindow.ThemeOverride = char.ToUpperInvariant(args[theme + 1][0]) + args[theme + 1][1..].ToLowerInvariant();
        var window = new MainWindow(args.Contains("--safe") || args.Contains("--capture"));
        var capture = Array.IndexOf(args, "--capture");
        if (capture >= 0 && capture + 1 < args.Length)
        {
            // Layout verification: render every page to PNG and exit. Never starts routing.
            var directory = Path.GetFullPath(args[capture + 1]);
            window.ContentRendered += (_, _) => window.Dispatcher.BeginInvoke(DispatcherPriority.ApplicationIdle, () =>
            {
                try { window.CapturePages(directory); } finally { window.Close(); }
            });
        }
        app.Run(window);
        EmergencyRestore();
        return 0;
    }
}
