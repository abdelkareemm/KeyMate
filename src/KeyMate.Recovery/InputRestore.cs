using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.Json.Serialization;

/// <summary>Result of one recovery pass. Serialised by --json so scripts and the app can read it.</summary>
internal sealed class RecoveryReport
{
    public string TimestampUtc { get; set; } = DateTime.UtcNow.ToString("o");
    public string Trigger { get; set; } = "";
    public bool CursorMarkerExisted { get; set; }
    public int? CursorMarkerPid { get; set; }
    public string CursorStateBefore { get; set; } = "";
    public bool CursorRestoreCalled { get; set; }
    public bool CursorRestoreSucceeded { get; set; }
    public string CursorStateAfter { get; set; } = "";
    public List<string> ReleasedInputs { get; set; } = new();
    public int StoppedAppProcesses { get; set; }
    public int KilledHook32Hosts { get; set; }
    public List<string> ClearedFiles { get; set; } = new();
    public List<string> Notes { get; set; } = new();
    [JsonIgnore] public bool Healthy => CursorStateAfter != "hidden";
}

/// <summary>Native session repairs: system cursor scheme, stuck modifiers/buttons, stray hook host.</summary>
internal static class InputRestore
{
    public const uint KmMark = 0x4B4D5445; // same dwExtraInfo marker the KeyMate hook passes through untouched
    public static readonly string DataRoot = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "KeyMate");
    public static string CursorMarker => Path.Combine(DataRoot, "cursor-hidden.marker");

    // ---- cursors -------------------------------------------------------------------------
    [DllImport("user32.dll", SetLastError = true)] static extern bool SystemParametersInfoW(uint action, uint param, nint value, uint ini);
    [DllImport("user32.dll")] static extern nint LoadCursorW(nint instance, nint id);
    [DllImport("user32.dll")] static extern bool GetIconInfo(nint icon, out ICONINFO info);
    [DllImport("gdi32.dll")] static extern int GetObjectW(nint obj, int size, out BITMAP bmp);
    [DllImport("gdi32.dll")] static extern int GetBitmapBits(nint bmp, int count, byte[] bits);
    [DllImport("gdi32.dll")] static extern bool DeleteObject(nint obj);
    [StructLayout(LayoutKind.Sequential)] struct ICONINFO { public bool fIcon; public int xHotspot, yHotspot; public nint hbmMask, hbmColor; }
    [StructLayout(LayoutKind.Sequential)] struct BITMAP { public int bmType, bmWidth, bmHeight, bmWidthBytes; public ushort bmPlanes, bmBitsPixel; public nint bmBits; }

    /// <summary>"hidden" when the system arrow is KeyMate's fully transparent monochrome cursor
    /// (AND mask all 1s, XOR mask all 0s), "normal" otherwise, "unknown" if it cannot be read.</summary>
    public static string ArrowCursorState()
    {
        var cursor = LoadCursorW(0, 32512); // IDC_ARROW, shared system cursor
        if (cursor == 0 || !GetIconInfo(cursor, out var info)) return "unknown";
        try
        {
            if (info.hbmColor != 0) return "normal"; // colour cursors are never KeyMate's blank cursor
            if (info.hbmMask == 0 || GetObjectW(info.hbmMask, Marshal.SizeOf<BITMAP>(), out var bmp) == 0) return "unknown";
            var bits = new byte[bmp.bmWidthBytes * bmp.bmHeight];
            if (GetBitmapBits(info.hbmMask, bits.Length, bits) != bits.Length) return "unknown";
            int half = bits.Length / 2; // monochrome cursor: AND mask on top, XOR mask below
            for (int i = 0; i < half; i++) if (bits[i] != 0xFF) return "normal";
            for (int i = half; i < bits.Length; i++) if (bits[i] != 0x00) return "normal";
            return "hidden";
        }
        finally { if (info.hbmMask != 0) DeleteObject(info.hbmMask); if (info.hbmColor != 0) DeleteObject(info.hbmColor); }
    }

    /// <summary>Reloads the user's cursor scheme from the registry (SPI_SETCURSORS). Always safe.</summary>
    public static bool RestoreCursors() => SystemParametersInfoW(0x0057, 0, 0, 0);

    public static void RestoreCursorsInto(RecoveryReport r, bool respectLiveOwner)
    {
        r.CursorMarkerExisted = File.Exists(CursorMarker);
        if (r.CursorMarkerExisted && int.TryParse(SafeRead(CursorMarker), out var owner)) r.CursorMarkerPid = owner;
        r.CursorStateBefore = ArrowCursorState();
        if (respectLiveOwner && r.CursorMarkerPid is int live && live != Environment.ProcessId && IsKeyMateAppAlive(live))
        {
            r.Notes.Add($"Cursor marker belongs to live KeyMate process {live}; cursors left as that instance set them.");
            r.CursorStateAfter = r.CursorStateBefore; return;
        }
        r.CursorRestoreCalled = true;
        r.CursorRestoreSucceeded = RestoreCursors();
        r.CursorStateAfter = ArrowCursorState();
        if (r.CursorMarkerExisted && TryDelete(CursorMarker)) r.ClearedFiles.Add(CursorMarker);
    }

    // ---- stuck keys / buttons ----------------------------------------------------------------
    [DllImport("user32.dll")] static extern short GetAsyncKeyState(int vk);
    [DllImport("user32.dll")] static extern int GetSystemMetrics(int index);
    [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint count, INPUT[] inputs, int size);
    [StructLayout(LayoutKind.Explicit, Size = 40)]
    struct INPUT
    {
        [FieldOffset(0)] public uint type;
        [FieldOffset(8)] public ushort kVk; [FieldOffset(10)] public ushort kScan; [FieldOffset(12)] public uint kFlags; [FieldOffset(16)] public uint kTime; [FieldOffset(24)] public nint kExtra;
        [FieldOffset(8)] public int mDx; [FieldOffset(12)] public int mDy; [FieldOffset(16)] public uint mData; [FieldOffset(20)] public uint mFlags; [FieldOffset(24)] public uint mTime; [FieldOffset(32)] public nint mExtra;
    }
    const uint KEYEVENTF_EXTENDEDKEY = 1, KEYEVENTF_KEYUP = 2;
    static readonly (int Vk, string Name, bool Extended)[] Modifiers =
    {
        (0xA0, "LShift", false), (0xA1, "RShift", false), (0xA2, "LCtrl", false), (0xA3, "RCtrl", true),
        (0xA4, "LAlt", false), (0xA5, "RAlt", true), (0x5B, "LWin", true), (0x5C, "RWin", true)
    };
    static readonly (int Vk, string Name, uint Up, uint Data)[] Buttons =
    {
        (0x01, "LeftButton", 0x0004, 0), (0x02, "RightButton", 0x0010, 0), (0x04, "MiddleButton", 0x0040, 0),
        (0x05, "XButton1", 0x0100, 1), (0x06, "XButton2", 0x0100, 2)
    };

    public static List<string> DownInputs()
    {
        var down = new List<string>();
        foreach (var m in Modifiers) if ((GetAsyncKeyState(m.Vk) & 0x8000) != 0) down.Add(m.Name);
        foreach (var b in Buttons) if ((GetAsyncKeyState(b.Vk) & 0x8000) != 0) down.Add(b.Name);
        return down;
    }

    /// <summary>Injects a key-up / button-up for every modifier or mouse button Windows reports down.
    /// Injected input carries the KeyMate marker so a running KeyMate hook passes it straight through.</summary>
    public static void ReleaseStuckInput(RecoveryReport r)
    {
        var inputs = new List<INPUT>();
        bool menuSensitive = false;
        foreach (var m in Modifiers)
        {
            if ((GetAsyncKeyState(m.Vk) & 0x8000) == 0) continue;
            if (m.Vk is 0xA4 or 0xA5 or 0x5B or 0x5C) menuSensitive = true;
            inputs.Add(new INPUT { type = 1, kVk = (ushort)m.Vk, kFlags = KEYEVENTF_KEYUP | (m.Extended ? KEYEVENTF_EXTENDEDKEY : 0), kExtra = (nint)KmMark });
            r.ReleasedInputs.Add(m.Name);
        }
        if (menuSensitive) // an unassigned key between Win/Alt down and up stops Start menu / menu-bar activation
        {
            inputs.Insert(0, new INPUT { type = 1, kVk = 0xE8, kExtra = (nint)KmMark });
            inputs.Insert(1, new INPUT { type = 1, kVk = 0xE8, kFlags = KEYEVENTF_KEYUP, kExtra = (nint)KmMark });
        }
        bool swapped = GetSystemMetrics(23) != 0; // SM_SWAPBUTTON: async state is physical, SendInput is logical
        foreach (var b in Buttons)
        {
            if ((GetAsyncKeyState(b.Vk) & 0x8000) == 0) continue;
            uint up = b.Up;
            if (swapped && b.Vk == 0x01) up = 0x0010; else if (swapped && b.Vk == 0x02) up = 0x0004;
            inputs.Add(new INPUT { type = 0, mFlags = up, mData = b.Data, mExtra = (nint)KmMark });
            r.ReleasedInputs.Add(b.Name);
        }
        if (inputs.Count == 0) return;
        var sent = SendInput((uint)inputs.Count, inputs.ToArray(), Marshal.SizeOf<INPUT>());
        if (sent != inputs.Count) r.Notes.Add($"SendInput delivered {sent}/{inputs.Count} release events (UIPI may block injection into elevated foreground windows).");
    }

    // ---- processes / files ---------------------------------------------------------------------
    public static bool IsKeyMateAppAlive(int pid)
    {
        try { using var p = Process.GetProcessById(pid); return !p.HasExited && p.ProcessName.Equals("KeyMate.App", StringComparison.OrdinalIgnoreCase); }
        catch (Exception e) when (e is ArgumentException or InvalidOperationException or System.ComponentModel.Win32Exception) { return false; }
    }

    public static bool AnyLiveApp(int excludePid)
    {
        int session = Process.GetCurrentProcess().SessionId;
        foreach (var p in Process.GetProcessesByName("KeyMate.App"))
            using (p) { try { if (p.Id != excludePid && p.SessionId == session && !p.HasExited) return true; } catch (Exception e) when (e is InvalidOperationException or System.ComponentModel.Win32Exception) { } }
        return false;
    }

    /// <summary>Kills KeyMate.Hook32Host.exe processes in this session. The host normally exits on its own
    /// when its parent dies; this covers a wedged host.</summary>
    public static void KillHook32Hosts(RecoveryReport r)
    {
        int session = Process.GetCurrentProcess().SessionId;
        foreach (var p in Process.GetProcessesByName("KeyMate.Hook32Host"))
            using (p)
            {
                try
                {
                    if (p.SessionId != session || p.HasExited) continue;
                    p.Kill(); p.WaitForExit(3000); r.KilledHook32Hosts++;
                }
                catch (Exception e) when (e is InvalidOperationException or System.ComponentModel.Win32Exception) { r.Notes.Add("Could not stop KeyMate.Hook32Host " + p.Id + ": " + e.Message); }
            }
    }

    /// <summary>Deletes heartbeat files whose owning process is gone.</summary>
    public static void ClearStaleHeartbeats(RecoveryReport r)
    {
        if (!Directory.Exists(DataRoot)) return;
        foreach (var file in Directory.EnumerateFiles(DataRoot, "heartbeat-*.txt"))
        {
            var id = Path.GetFileNameWithoutExtension(file)["heartbeat-".Length..];
            if (int.TryParse(id, out var pid) && IsKeyMateAppAlive(pid)) continue;
            if (TryDelete(file)) r.ClearedFiles.Add(file);
        }
    }

    public static void Log(RecoveryReport r)
    {
        try
        {
            Directory.CreateDirectory(DataRoot);
            var line = $"{r.TimestampUtc} trigger={r.Trigger} marker={r.CursorMarkerExisted} cursor={r.CursorStateBefore}->{r.CursorStateAfter} released=[{string.Join(',', r.ReleasedInputs)}] app={r.StoppedAppProcesses} hook32={r.KilledHook32Hosts} cleared={r.ClearedFiles.Count}";
            var log = Path.Combine(DataRoot, "recovery.log");
            if (File.Exists(log) && new FileInfo(log).Length > 256 * 1024) File.Move(log, log + ".old", true);
            File.AppendAllText(log, line + Environment.NewLine);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { }
    }

    static string SafeRead(string path) { try { return File.ReadAllText(path).Trim(); } catch (Exception e) when (e is IOException or UnauthorizedAccessException) { return ""; } }
    static bool TryDelete(string path) { try { File.Delete(path); return true; } catch (Exception e) when (e is IOException or UnauthorizedAccessException) { return false; } }
}
