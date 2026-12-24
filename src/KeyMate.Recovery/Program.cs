using System.Diagnostics;
using System.Globalization;
using System.Text.Json;
using System.Xml.Linq;

internal static class Program
{
    private static readonly string DataRoot = InputRestore.DataRoot;
    private static readonly string AppPath = Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, "KeyMate.App.exe"));
    private const string Usage =
        "KeyMate.Recovery\n" +
        "  --recover [--keep-app] [--json]   stop KeyMate (unless --keep-app), kill KeyMate.Hook32Host, restore system cursors,\n" +
        "                                    release stuck modifiers/mouse buttons, clear stale marker/heartbeat files\n" +
        "  --restore-input [--json]          restore cursors + release stuck input only (no processes stopped)\n" +
        "  --status [--json]                 report cursor state, marker files, KeyMate/Hook32Host processes, keys held down\n" +
        "  --watch PID [HEARTBEAT START_TICKS]  watchdog: when KeyMate PID exits unexpectedly (or its heartbeat is stale\n" +
        "                                    for 15 s), restore cursors, release stuck input and stop KeyMate.Hook32Host\n" +
        "  --reset | --isolation-status | --sandbox OUTPUT.wsb [--clipboard] | --self-test";

    private static int Main(string[] args)
    {
        try
        {
            bool json = args.Contains("--json");
            var a = args.Where(x => x != "--json").ToArray();
            if (a.Length == 1 && a[0] == "--self-test") return SelfTest();
            if (a.Length >= 2 && a[0] == "--watch" && int.TryParse(a[1], out var pid))
            {
                if (a.Length == 2) return Watch(pid, null, null);
                if (a.Length == 4 && long.TryParse(a[3], out var start)) return Watch(pid, a[2], start);
            }
            if (a.Length >= 1 && a[0] == "--recover" && a.Skip(1).All(x => x == "--keep-app"))
                return Emit(Recover("manual --recover", stopApp: !a.Contains("--keep-app"), releaseInput: true, killHook32: !a.Contains("--keep-app")), json);
            if (a.Length == 1 && a[0] == "--restore-input")
                return Emit(Recover("manual --restore-input", stopApp: false, releaseInput: true, killHook32: false), json);
            if (a.Length == 1 && a[0] == "--status") return Status(json);
            if (a.Length == 1 && a[0] == "--reset")
            {
                Directory.CreateDirectory(DataRoot);
                var config = Path.Combine(DataRoot, "config.json");
                if (File.Exists(config)) File.Move(config, config + ".reset-" + DateTime.UtcNow.ToString("yyyyMMddHHmmssfff", CultureInfo.InvariantCulture));
                Console.WriteLine("Settings preserved as a dated backup; next launch uses defaults."); return 0;
            }
            if (a.Length >= 2 && a[0] == "--sandbox")
            {
                var output = Path.GetFullPath(a[1]);
                if (!string.Equals(Path.GetExtension(output), ".wsb", StringComparison.OrdinalIgnoreCase)) throw new ArgumentException("Output must be a .wsb file.");
                SandboxConfiguration(a.Contains("--clipboard")).Save(output);
                Console.WriteLine("Sandbox configuration written. Guest is ephemeral; no exclusive physical HID routing is provided."); return 0;
            }
            if (a.Length == 1 && a[0] == "--isolation-status")
            {
                Console.WriteLine("Windows Sandbox executable: " + File.Exists(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "System32", "WindowsSandbox.exe")));
                Console.WriteLine("Hyper-V VMConnect executable: " + File.Exists(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "System32", "vmconnect.exe")));
                Console.WriteLine("Executable detection is not proof of enabled virtualization, licensing, guest readiness, or physical-device isolation."); return 0;
            }
            Console.WriteLine(Usage);
            return a.Length == 0 ? 0 : 2;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or ArgumentException or InvalidOperationException or System.ComponentModel.Win32Exception)
        {
            // Whatever failed, still try the one repair that matters most for usability.
            try { InputRestore.RestoreCursors(); } catch (Exception) { }
            Console.Error.WriteLine("Recovery could not complete: " + e.Message); return 1;
        }
    }

    private static int SelfTest()
    {
        int pass = 0, total = 0;
        void Check(bool ok, string name) { total++; if (ok) pass++; else Console.Error.WriteLine("FAIL " + name); }
        Check(IsHeartbeatPath(Path.Combine(DataRoot, "heartbeat-123.txt"), 123), "heartbeat path accepted");
        Check(!IsHeartbeatPath(Path.Combine(DataRoot, "..", "heartbeat-123.txt"), 123), "heartbeat traversal rejected");
        Check(!IsHeartbeatPath(Path.Combine(DataRoot, "heartbeat-456.txt"), 123), "heartbeat pid mismatch rejected");
        Check(SandboxConfiguration(false).Root!.Element("ClipboardRedirection")!.Value == "Disable", "sandbox clipboard default");
        Check(InputRestore.ArrowCursorState() is "normal" or "hidden", "arrow cursor readable");
        Check(System.Runtime.InteropServices.Marshal.SizeOf(typeof(InputRestore).Assembly.GetType("InputRestore+INPUT")!) == 40, "INPUT struct is 40 bytes on x64");
        Console.WriteLine($"{(pass == total ? "PASS" : "FAIL")} recovery self-test ({pass}/{total} checks)");
        return pass == total ? 0 : 1;
    }

    /// <summary>One recovery pass. Every step is independent and best-effort; cursor restore always runs.</summary>
    private static RecoveryReport Recover(string trigger, bool stopApp, bool releaseInput, bool killHook32, int deadPid = 0)
    {
        var r = new RecoveryReport { Trigger = trigger };
        if (stopApp)
            foreach (var p in Process.GetProcessesByName("KeyMate.App"))
                using (p) if (IsOwnedApp(p) || IsSameSessionApp(p)) { Stop(p); r.StoppedAppProcesses++; }
        if (stopApp) StopOtherWatchdogs(r); // lets an uninstaller remove KeyMate.Recovery.exe without files-in-use
        bool otherLive = InputRestore.AnyLiveApp(deadPid);
        if (killHook32)
        {
            if (otherLive && !stopApp) r.Notes.Add("Another KeyMate instance is running; KeyMate.Hook32Host left alone.");
            else InputRestore.KillHook32Hosts(r);
        }
        try { InputRestore.RestoreCursorsInto(r, respectLiveOwner: !stopApp); }
        catch (Exception e) { r.Notes.Add("Cursor restore failed: " + e.Message); }
        if (releaseInput)
        {
            try { InputRestore.ReleaseStuckInput(r); }
            catch (Exception e) { r.Notes.Add("Stuck-input release failed: " + e.Message); }
        }
        try { InputRestore.ClearStaleHeartbeats(r); } catch (Exception e) { r.Notes.Add("Heartbeat cleanup failed: " + e.Message); }
        InputRestore.Log(r);
        return r;
    }

    /// <summary>Watchdogs exit on their own once their app is gone (after their own recovery pass);
    /// give them 5 s, then stop any that remain.</summary>
    private static void StopOtherWatchdogs(RecoveryReport r)
    {
        int session = Process.GetCurrentProcess().SessionId;
        foreach (var p in Process.GetProcessesByName("KeyMate.Recovery"))
            using (p)
            {
                try
                {
                    if (p.Id == Environment.ProcessId || p.SessionId != session) continue;
                    if (!p.WaitForExit(5000)) { p.Kill(); p.WaitForExit(3000); r.Notes.Add($"Stopped lingering KeyMate.Recovery watchdog {p.Id}."); }
                }
                catch (Exception e) when (e is InvalidOperationException or System.ComponentModel.Win32Exception) { }
            }
    }

    private static int Emit(RecoveryReport r, bool json)
    {
        if (json) Console.WriteLine(JsonSerializer.Serialize(r, new JsonSerializerOptions { WriteIndented = true }));
        else
        {
            Console.WriteLine($"Cursor marker present: {(r.CursorMarkerExisted ? "yes (KeyMate had hidden the cursors)" : "no")}");
            Console.WriteLine($"System cursors: {r.CursorStateBefore} -> {r.CursorStateAfter}{(r.CursorRestoreCalled ? " (scheme reloaded)" : "")}");
            Console.WriteLine($"Stuck input released: {(r.ReleasedInputs.Count == 0 ? "none" : string.Join(", ", r.ReleasedInputs))}");
            Console.WriteLine($"KeyMate processes stopped: {r.StoppedAppProcesses}; KeyMate.Hook32Host stopped: {r.KilledHook32Hosts}");
            Console.WriteLine($"Files cleared: {r.ClearedFiles.Count}");
            foreach (var n in r.Notes) Console.WriteLine("Note: " + n);
            Console.WriteLine(r.Healthy ? "Normal Windows input is restored." : "Cursors still appear hidden; sign out and back in to reset them.");
        }
        return r.Healthy ? 0 : 1;
    }

    private static int Status(bool json)
    {
        int session = Process.GetCurrentProcess().SessionId;
        int Count(string name) { int n = 0; foreach (var p in Process.GetProcessesByName(name)) using (p) { try { if (p.SessionId == session) n++; } catch (InvalidOperationException) { } } return n; }
        var status = new
        {
            CursorState = InputRestore.ArrowCursorState(),
            CursorMarker = File.Exists(InputRestore.CursorMarker),
            KeyMateAppProcesses = Count("KeyMate.App"),
            Hook32HostProcesses = Count("KeyMate.Hook32Host"),
            InputsDown = InputRestore.DownInputs(),
            Heartbeats = Directory.Exists(DataRoot) ? Directory.GetFiles(DataRoot, "heartbeat-*.txt").Select(Path.GetFileName).ToArray() : Array.Empty<string?>()
        };
        if (json) Console.WriteLine(JsonSerializer.Serialize(status, new JsonSerializerOptions { WriteIndented = true }));
        else
        {
            Console.WriteLine($"System cursors: {status.CursorState}; hidden-cursor marker: {status.CursorMarker}");
            Console.WriteLine($"KeyMate.App processes: {status.KeyMateAppProcesses}; KeyMate.Hook32Host processes: {status.Hook32HostProcesses}");
            Console.WriteLine($"Modifiers/buttons reported down: {(status.InputsDown.Count == 0 ? "none" : string.Join(", ", status.InputsDown))}");
            Console.WriteLine($"Heartbeat files: {status.Heartbeats.Length}");
        }
        return 0;
    }

    private static bool IsHeartbeatPath(string path, int pid) => string.Equals(Path.GetFullPath(path), Path.Combine(DataRoot, $"heartbeat-{pid}.txt"), StringComparison.OrdinalIgnoreCase);
    private static bool IsOwnedApp(Process p)
    {
        try { return p.Id != Environment.ProcessId && p.SessionId == Process.GetCurrentProcess().SessionId && string.Equals(p.MainModule?.FileName, AppPath, StringComparison.OrdinalIgnoreCase); }
        catch (Exception e) when (e is InvalidOperationException or System.ComponentModel.Win32Exception) { return false; }
    }
    // --recover is the user's "make it stop" button: stop any KeyMate.App in this session, including a portable copy.
    private static bool IsSameSessionApp(Process p)
    {
        try { return p.Id != Environment.ProcessId && p.SessionId == Process.GetCurrentProcess().SessionId; }
        catch (InvalidOperationException) { return false; }
    }

    /// <summary>Watchdog. Waits for the KeyMate process; on unexpected exit (heartbeat file still present,
    /// non-zero exit code, or hidden-cursor marker left behind) or a stale heartbeat, runs recovery.</summary>
    private static int Watch(int pid, string? heartbeat, long? start)
    {
        if (heartbeat is not null && !IsHeartbeatPath(heartbeat, pid)) throw new ArgumentException("Heartbeat is outside the expected per-user location.");
        using var p = Process.GetProcessById(pid);
        _ = p.Handle; // keep a real handle open so the exit code stays readable after the process is gone
        if (!IsOwnedApp(p) || (start is long s && p.StartTime.ToUniversalTime().Ticks != s)) throw new ArgumentException("Watch target identity does not match this KeyMate installation.");
        var started = DateTime.UtcNow;
        bool hung = false;
        while (!p.WaitForExit(1000))
        {
            if (heartbeat is null) continue;
            var age = DateTime.UtcNow - (File.Exists(heartbeat) ? File.GetLastWriteTimeUtc(heartbeat) : started);
            if (age > TimeSpan.FromSeconds(15)) { hung = true; Stop(p); break; }
        }
        p.WaitForExit(5000);
        int exitCode; try { exitCode = p.ExitCode; } catch (InvalidOperationException) { exitCode = -1; }
        bool heartbeatLeft = heartbeat is not null && File.Exists(heartbeat);
        bool markerLeft = File.Exists(InputRestore.CursorMarker);
        bool unexpected = hung || heartbeatLeft || markerLeft || exitCode != 0;
        if (!unexpected) return 0; // clean shutdown: the app already restored everything it changed
        Thread.Sleep(500); // give KeyMate.Hook32Host its own chance to notice the parent exit and unhook
        var r = Recover($"watchdog pid={pid} exit={exitCode} hung={hung} heartbeatLeft={heartbeatLeft} markerLeft={markerLeft}",
            stopApp: false, releaseInput: true, killHook32: true, deadPid: pid);
        if (heartbeatLeft && File.Exists(heartbeat!)) { try { File.Delete(heartbeat!); r.ClearedFiles.Add(heartbeat!); } catch (IOException) { } }
        Console.WriteLine(hung ? "Unresponsive KeyMate stopped; normal input restored." : "KeyMate exited unexpectedly; normal input restored.");
        return 0;
    }

    private static void Stop(Process p)
    {
        if (p.HasExited) return;
        p.CloseMainWindow();
        if (!p.WaitForExit(2000)) { try { p.Kill(); } catch (InvalidOperationException) { } p.WaitForExit(5000); }
    }
    private static XDocument SandboxConfiguration(bool clipboard) => new(new XElement("Configuration",
        new XElement("Networking", "Disable"), new XElement("ClipboardRedirection", clipboard ? "Enable" : "Disable"),
        new XElement("AudioInput", "Disable"), new XElement("VideoInput", "Disable"),
        new XElement("PrinterRedirection", "Disable"), new XElement("MemoryInMB", "4096")));
}
