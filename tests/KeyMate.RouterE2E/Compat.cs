// Real-application compatibility probe. For every application: Alice clicks into the app's text input, Bob
// clicks into his own window (so Bob owns the foreground) and both type at the same time. Alice's keys are
// delivered by the router in three ways in turn — Auto (the router's default strategy), forced Posted
// (fully independent: WM_CHAR/WM_KEYDOWN to the target, no focus change) and forced Coordinated (target
// briefly foreground, injected key, focus restored) — and the app's text is read back through UI Automation
// (or by saving the file for editors that do not expose text). Finally Alice types natively while the app
// is foreground (MonitorOnly baseline). Results → JSON. Apps the user already has open are not touched.
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Windows.Automation;
using KeyMate.Windows;

static partial class E2E
{
    sealed class App
    {
        public string Name, Kind;
        public Func<nint> Launch;                 // returns the app's top-level window (0 = unavailable)
        public Func<nint, string> Read;           // current text of the app's input
        public Action<nint> Close;
        public Action<nint> Clear;                // optional: empty the input before each mode
        public Func<nint, (int X, int Y)?> InputPoint; // where Alice clicks
        public string Alphabet = "letters";       // "letters" or "digits"
        public string Skip;
    }

    static int WpfTarget(string title, int x, int y)
    {
        var app = new System.Windows.Application();
        var box = new System.Windows.Controls.TextBox { AcceptsReturn = true, FontSize = 18, TextWrapping = System.Windows.TextWrapping.Wrap };
        var w = new System.Windows.Window { Title = title, Left = x, Top = y, Width = 520, Height = 360, Content = box, WindowStartupLocation = System.Windows.WindowStartupLocation.Manual };
        return app.Run(w);
    }

    static readonly string Scratch = Path.Combine(Path.GetTempPath(), "KeyMateCompatProbe");

    static int Compat(string jsonPath)
    {
        Directory.CreateDirectory(Scratch);
        var exe = Environment.ProcessPath!;
        var procs = new List<Process> { Process.Start(exe, "target KM-E2E-Bob 700 100") };
        var host = new Host(Owner, new RouterOptions { VirtualTestDevices = true, HideSystemCursor = true });
        var rows = new List<object>();
        try
        {
            nint wb = WaitWindow("KM-E2E-Bob"); nint eb = Native.FindWindowExW(wb, 0, null, null);
            host.Do(r => r.Start());
            foreach (var app in Apps(exe))
            {
                Console.WriteLine($"== {app.Name}");
                var only = Environment.GetEnvironmentVariable("KM_COMPAT_ONLY");
                if (!string.IsNullOrEmpty(only) && !app.Name.Contains(only, StringComparison.OrdinalIgnoreCase)) continue;
                if (app.Skip != null) { rows.Add(new { App = app.Name, app.Kind, Classification = "NotProbed", Note = app.Skip }); Console.WriteLine("   skipped: " + app.Skip); continue; }
                nint hw = 0;
                try
                {
                    hw = app.Launch();
                    if (hw == 0) { rows.Add(new { App = app.Name, app.Kind, Classification = "NotProbed", Note = "not installed or window not found" }); continue; }
                    Native.SetWindowPos(hw, 0, 1250, 80, 1100, 720, 0x0040);
                    Thread.Sleep(1500);
                    var (cls, proc) = WindowInfo(hw);
                    var focusCls = "";
                    var modes = new List<object>();
                    var outcome = new Dictionary<string, bool>();
                    foreach (var mode in new[] { KeyboardDelivery.Auto, KeyboardDelivery.Posted, KeyboardDelivery.Coordinated })
                    {
                        host.Do(r => r.Configure(r.Options with { KeyboardDeliveryByProcess = mode == KeyboardDelivery.Auto ? null : new Dictionary<string, KeyboardDelivery>(StringComparer.OrdinalIgnoreCase) { [proc] = mode } }));
                        var pt = app.InputPoint(hw);
                        if (pt is null) { modes.Add(new { Mode = mode.ToString(), Error = "input element not found" }); continue; }
                        try { app.Clear?.Invoke(hw); } catch { }
                        MoveTo(1, pt.Value.X, pt.Value.Y); Click(1); Thread.Sleep(500);
                        var aliceTarget = host.Snap("alice").KeyboardTarget;
                        focusCls = ClassOf(aliceTarget);
                        Native.GetWindowRect(wb, out var rb);
                        MoveTo(2, (rb.L + rb.R) / 2, (rb.T + rb.B) / 2); Click(2); Thread.Sleep(400);
                        SetText(eb, "");
                        string marker = Marker(app.Alphabet, mode);
                        var st0 = host.Do(r => r.Stats);
                        string bobText = "bob";
                        for (int i = 0; i < marker.Length + 1; i++)
                        {
                            if (i < marker.Length) Type(1, marker[i]); else Type(1, app.Alphabet == "digits" ? '9' : 'x');
                            if (i < bobText.Length) Type(2, bobText[i]);
                        }
                        Key(1, 0x08); // Backspace removes the extra character
                        bool fgBack = WaitUntil(() => Native.GetForegroundWindow() == wb, 2500);
                        Thread.Sleep(700);
                        var st1 = host.Do(r => r.Stats);
                        string text = SafeRead(app, hw);
                        bool textOk = text.Contains(marker);
                        bool backspaceOk = textOk && !text.Contains(marker + (app.Alphabet == "digits" ? "9" : "x"));
                        string bobGot = Text(eb); bool bobOk = bobGot == bobText;
                        outcome[mode.ToString()] = textOk && backspaceOk && bobOk && fgBack;
                        modes.Add(new { Mode = mode.ToString(), Marker = marker, TextDelivered = textOk, BackspaceDelivered = backspaceOk, ForegroundUserUnaffected = bobOk, ForegroundUserText = bobGot, ForegroundRestored = fgBack, Posted = st1.KeysPosted - st0.KeysPosted, Coordinated = st1.KeysCoordinated - st0.KeysCoordinated, PostFailures = st1.PostFailures - st0.PostFailures, Fallbacks = st1.CoordinatedFallbacks - st0.CoordinatedFallbacks, HookTimeouts = st1.HookTimeouts - st0.HookTimeouts, Redirected = st1.KeysRedirected - st0.KeysRedirected, Native = st1.KeysNative - st0.KeysNative, ReadBack = Trim(text) });
                        Console.WriteLine($"   {mode}: text={textOk} backspace={backspaceOk} bob={bobOk} fgRestored={fgBack} posted={st1.KeysPosted - st0.KeysPosted} coord={st1.KeysCoordinated - st0.KeysCoordinated} read='{Trim(text)}'");
                    }
                    // Native baseline: Alice owns the foreground (she clicked last) and types.
                    host.Do(r => r.Configure(r.Options with { KeyboardDeliveryByProcess = null }));
                    bool nativeOk = false;
                    var np = app.InputPoint(hw);
                    if (np is not null)
                    {
                        MoveTo(1, np.Value.X, np.Value.Y); Click(1); Thread.Sleep(400);
                        string m = app.Alphabet == "digits" ? "147" : "qjzn";
                        foreach (var c in m) Type(1, c);
                        Thread.Sleep(600);
                        nativeOk = SafeRead(app, hw).Contains(m);
                        Console.WriteLine($"   native foreground typing: {nativeOk}");
                    }
                    bool posted = outcome.GetValueOrDefault("Posted"), coord = outcome.GetValueOrDefault("Coordinated"), auto = outcome.GetValueOrDefault("Auto");
                    string classification = posted ? "FullyIndependent" : coord ? "CoordinatedSharedControl" : nativeOk ? "MonitorOnly" : "Unsupported";
                    string hookLoaded = HookLoaded(hw);
                    rows.Add(new { App = app.Name, app.Kind, Process = proc, TopClass = cls, FocusClass = focusCls, KeyboardHookLoadedInApp = hookLoaded, Classification = classification, AutoWorks = auto, NativeForegroundTyping = nativeOk, Modes = modes });
                    Check($"compat {app.Name}: {classification}", auto || !nativeOk || hookLoaded == "no", $"auto={auto} posted={posted} coordinated={coord} native={nativeOk} hookLoaded={hookLoaded}");
                }
                catch (Exception e) { rows.Add(new { App = app.Name, app.Kind, Classification = "Error", Note = e.Message }); Console.WriteLine("   error: " + e); }
                finally
                {
                    if (hw != 0) try { app.Close(hw); } catch { }
                    Thread.Sleep(800);
                }
            }
        }
        catch (Exception e) { Check("exception", false, e.ToString()); }
        finally
        {
            host.Do(r => r.Stop());
            Check("cursor restored after stop", !SystemCursors.Hidden);
            host.Dispose();
            foreach (var p in procs) try { p.Kill(true); } catch { }
        }
        return Report(jsonPath, new { Note = "Virtual test devices (injected, tagged input) on one live Windows 11 session; not physical hardware.", Apps = rows });
    }

    static string Marker(string alphabet, KeyboardDelivery mode) => alphabet == "digits"
        ? mode switch { KeyboardDelivery.Auto => "41", KeyboardDelivery.Posted => "52", _ => "63" }
        : "qjz" + mode switch { KeyboardDelivery.Auto => "a", KeyboardDelivery.Posted => "p", _ => "c" };
    static string Trim(string s) { s = (s ?? "").Replace("\r", " ").Replace("\n", " "); return s.Length > 80 ? "…" + s[^80..] : s; }

    static string SafeRead(App app, nint hw)
    {
        var t = Task.Run(() => { try { return app.Read(hw) ?? ""; } catch (Exception e) { return "<read error: " + e.Message + ">"; } });
        return t.Wait(15000) ? t.Result : "<read timeout>";
    }

    // ------------------------------------------------------------------ app catalogue

    static IEnumerable<App> Apps(string exe)
    {
        string pf = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), pfx = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86), local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        App Own(string name, string kind, string file, string args, string title) => new App
        {
            Name = name, Kind = kind,
            Launch = () => { if (!File.Exists(file)) return 0; Process.Start(file, args); return WaitTop(w => Title(w) == title, 10000); },
            Read = h => UiaText(h), Close = KillTree, InputPoint = h => UiaInputPoint(h),
        };
        yield return Own("WinForms TextBox (Win32 EDIT, x64)", "Win32", exe, "target KM-Probe-WinForms 1250 80", "KM-Probe-WinForms");
        yield return Own("Classic Win32 EDIT (x86 process)", "Win32 x86", Path.Combine(AppContext.BaseDirectory, "KeyMate.TestTarget32.exe"), "KM-Probe-Win32 1250 80", "KM-Probe-Win32");
        yield return Own("WPF TextBox", "WPF", exe, "wpftarget KM-Probe-WPF 1250 80", "KM-Probe-WPF");

        bool running(string p) => Process.GetProcessesByName(p).Length > 0;
        // Win11 Notepad restores the user's previous session tabs on launch. The probe opens its own file in a new
        // tab, only ever touches that tab's RichEdit, and closes that tab (saved, so no prompt) before closing.
        var notepadFile = Path.Combine(Scratch, "kmprobe-notepad.txt");
        yield return new App
        {
            Name = "Notepad (Windows 11)", Kind = "Win32 + RichEditD2DPT (WinUI title bar)",
            Skip = running("Notepad") ? "Notepad is already running with the user's own documents; not touched" : null,
            Launch = () =>
            {
                File.WriteAllText(notepadFile, "");
                Process.Start(new ProcessStartInfo("notepad.exe", "\"" + notepadFile + "\"") { UseShellExecute = true });
                var h = WaitTop(w => ClassOf(w) == "Notepad" && Title(w).Contains("kmprobe-notepad"), 15000);
                Thread.Sleep(1000); return h;
            },
            Read = h => { var e = NotepadEdit(h); return e == 0 ? "<no RichEdit>" : Text(e); },
            InputPoint = h => { var e = NotepadEdit(h); if (e == 0) return null; Native.GetWindowRect(e, out var r); return (r.L + 150, r.T + 40); },
            Clear = h => { var e = NotepadEdit(h); if (e != 0) SetText(e, ""); },
            Close = h =>
            {
                var e = NotepadEdit(h);
                if (e != 0 && Title(h).Contains("kmprobe-notepad"))
                {
                    SetText(e, ""); HarnessKeys(h, 0x53); Thread.Sleep(500); // Ctrl+S: our temp file, now unmodified
                    if (Title(h).Contains("kmprobe-notepad")) HarnessKeys(h, 0x57); // Ctrl+W: close only our tab
                    Thread.Sleep(500);
                }
                Native.PostMessageW(h, 0x0010, 0, 0);
            },
        };
        string html = "data:text/html,<title>KMPROBE</title><body style='margin:0'><textarea style='width:96vw;height:90vh;font-size:20px' autofocus></textarea>";
        App Browser(string name, string file, string extra = "") => new App
        {
            Name = name, Kind = "Chromium (Chrome_RenderWidgetHostHWND)",
            Launch = () =>
            {
                if (!File.Exists(file)) return 0;
                var profile = Path.Combine(Scratch, Path.GetFileNameWithoutExtension(file) + "-profile");
                Process.Start(file, $"--user-data-dir=\"{profile}\" --no-first-run --no-default-browser-check --disable-sync --new-window --force-renderer-accessibility {extra} \"{html}\"");
                return WaitTop(w => ClassOf(w) == "Chrome_WidgetWin_1" && Title(w).Contains("KMPROBE"), 20000);
            },
            Read = h => UiaText(h), Close = KillTree, InputPoint = h => UiaInputPoint(h),
        };
        yield return Browser("Microsoft Edge", Path.Combine(pfx, @"Microsoft\Edge\Application\msedge.exe"));
        yield return Browser("Google Chrome", Path.Combine(pf, @"Google\Chrome\Application\chrome.exe"));
        var codeFile = Path.Combine(Scratch, "kmprobe.txt");
        yield return new App
        {
            Name = "Visual Studio Code (Electron)", Kind = "Electron/Chromium",
            Launch = () =>
            {
                var code = Path.Combine(local, @"Programs\Microsoft VS Code\Code.exe");
                if (!File.Exists(code)) return 0;
                File.WriteAllText(codeFile, "");
                var userDir = Path.Combine(Scratch, "code-profile", "User"); Directory.CreateDirectory(userDir);
                File.WriteAllText(Path.Combine(userDir, "settings.json"), "{ \"files.autoSave\": \"afterDelay\", \"files.autoSaveDelay\": 100, \"workbench.startupEditor\": \"none\", \"window.restoreWindows\": \"none\", \"security.workspace.trust.enabled\": false, \"workbench.tips.enabled\": false, \"update.mode\": \"none\", \"telemetry.telemetryLevel\": \"off\", \"editor.accessibilitySupport\": \"off\" }");
                Process.Start(code, $"--user-data-dir \"{Path.Combine(Scratch, "code-profile")}\" --extensions-dir \"{Path.Combine(Scratch, "code-ext")}\" --disable-extensions --disable-workspace-trust --skip-release-notes --new-window \"{codeFile}\"");
                var h = WaitTop(w => ClassOf(w) == "Chrome_WidgetWin_1" && Title(w).Contains("kmprobe.txt"), 30000);
                Thread.Sleep(3000);
                return h;
            },
            InputPoint = h => { Native.GetWindowRect(h, out var r); return ((r.L + r.R) / 2 + 100, r.T + (r.B - r.T) / 3); },
            Read = h => { Thread.Sleep(600); try { return File.ReadAllText(codeFile); } catch (Exception e) { return "<" + e.Message + ">"; } },
            Clear = h => { },
            Close = KillTree,
        };
        yield return new App
        {
            Name = "Windows Terminal", Kind = "WinUI/XAML island (CASCADIA_HOSTING_WINDOW_CLASS)",
            Launch = () =>
            {
                var before = TopWindows(w => ClassOf(w) == "CASCADIA_HOSTING_WINDOW_CLASS");
                try { Process.Start(new ProcessStartInfo("wt.exe", "-w new --title KMPROBE-WT cmd.exe /k echo ready") { UseShellExecute = true }); } catch { return 0; }
                var h = WaitTop(w => ClassOf(w) == "CASCADIA_HOSTING_WINDOW_CLASS" && !before.Contains(w), 15000);
                Thread.Sleep(2000);
                return h;
            },
            InputPoint = h => { Native.GetWindowRect(h, out var r); return ((r.L + r.R) / 2, (r.T + r.B) / 2); },
            Read = h => UiaText(h), Close = h => Native.PostMessageW(h, 0x0010, 0, 0),
        };
        yield return new App
        {
            Name = "File Explorer (search box)", Kind = "Win32 shell + XAML island",
            Launch = () =>
            {
                var before = TopWindows(w => ClassOf(w) == "CabinetWClass");
                Process.Start(new ProcessStartInfo("explorer.exe", Scratch) { UseShellExecute = true });
                var h = WaitTop(w => ClassOf(w) == "CabinetWClass" && !before.Contains(w), 10000);
                Thread.Sleep(1500);
                return h;
            },
            InputPoint = h => UiaInputPoint(h, preferName: "Search"),
            Read = h => UiaText(h), Close = h => Native.PostMessageW(h, 0x0010, 0, 0),
        };
        yield return new App
        {
            Name = "Calculator", Kind = "UWP (ApplicationFrameWindow/CoreWindow)", Alphabet = "digits",
            Skip = running("CalculatorApp") ? "Calculator is already running; not touched" : null,
            Launch = () => { Process.Start(new ProcessStartInfo("calc.exe") { UseShellExecute = true }); var h = WaitTop(w => ClassOf(w) == "ApplicationFrameWindow" && Title(w).Contains("Calculator"), 10000); Thread.Sleep(1500); return h; },
            InputPoint = h => { Native.GetWindowRect(h, out var r); return ((r.L + r.R) / 2, r.T + (r.B - r.T) / 4); },
            Read = h => UiaText(h, namesToo: true), Close = h => Native.PostMessageW(h, 0x0010, 0, 0),
        };
    }

    // ------------------------------------------------------------------ helpers

    static void KillTree(nint h) { Native.GetWindowThreadProcessId(h, out uint pid); try { using var p = Process.GetProcessById((int)pid); p.Kill(true); } catch { } }

    // Harness (untagged, not a KeyMate user) presses Ctrl+<key> with the window in the foreground.
    static void HarnessKeys(nint h, ushort key)
    {
        Native.SetForegroundWindow(h); Thread.Sleep(300);
        var ctrl = new Native.INPUT { type = 1, ki = new Native.KEYBDINPUT { wVk = 0xA2 } };
        var k = new Native.INPUT { type = 1, ki = new Native.KEYBDINPUT { wVk = key } };
        var size = System.Runtime.InteropServices.Marshal.SizeOf<Native.INPUT>();
        var up = (Native.INPUT i) => { i.ki.dwFlags = 2; return i; };
        Native.SendInput(4, new[] { ctrl, k, up(k), up(ctrl) }, size);
    }

    static nint NotepadEdit(nint h)
    {
        nint found = 0;
        Native.EnumChildWindows(h, (c, _) => { if (ClassOf(c).StartsWith("RichEditD2DPT") && Native.IsWindowVisible(c)) { found = c; return false; } return true; }, 0);
        return found;
    }

    static string UiaText(nint h, bool namesToo = false)
    {
        var sb = new StringBuilder();
        var root = AutomationElement.FromHandle(h);
        var cond = namesToo ? Condition.TrueCondition : new OrCondition(new PropertyCondition(AutomationElement.ControlTypeProperty, ControlType.Edit), new PropertyCondition(AutomationElement.ControlTypeProperty, ControlType.Document), new PropertyCondition(AutomationElement.IsTextPatternAvailableProperty, true));
        foreach (AutomationElement e in root.FindAll(TreeScope.Subtree, cond))
        {
            try
            {
                if (e.TryGetCurrentPattern(ValuePattern.Pattern, out var vp)) sb.Append(((ValuePattern)vp).Current.Value).Append('|');
                if (e.TryGetCurrentPattern(TextPattern.Pattern, out var tp)) sb.Append(((TextPattern)tp).DocumentRange.GetText(20000)).Append('|');
                if (namesToo) sb.Append(e.Current.Name).Append('|');
            }
            catch { }
        }
        return sb.ToString();
    }

    static (int X, int Y)? UiaInputPoint(nint h, string preferName = null)
    {
        var t = Task.Run<(int, int)?>(() =>
        {
            for (int attempt = 0; attempt < 10; attempt++)
            {
                try
                {
                    var root = AutomationElement.FromHandle(h);
                    AutomationElement best = null; double bestArea = 0;
                    foreach (AutomationElement e in root.FindAll(TreeScope.Descendants, new OrCondition(new PropertyCondition(AutomationElement.ControlTypeProperty, ControlType.Edit), new PropertyCondition(AutomationElement.ControlTypeProperty, ControlType.Document))))
                    {
                        var c = e.Current;
                        if (c.IsOffscreen || !c.IsEnabled || c.BoundingRectangle.IsEmpty) continue;
                        double area = c.BoundingRectangle.Width * c.BoundingRectangle.Height;
                        if (preferName != null && (c.Name ?? "").Contains(preferName, StringComparison.OrdinalIgnoreCase)) area += 1e9;
                        if (area > bestArea) { best = e; bestArea = area; }
                    }
                    if (best != null)
                    {
                        var r = best.Current.BoundingRectangle;
                        return ((int)(r.Left + Math.Min(r.Width / 2, 200)), (int)(r.Top + Math.Min(r.Height / 2, 60)));
                    }
                }
                catch { }
                Thread.Sleep(500);
            }
            return null;
        });
        return t.Wait(20000) ? t.Result : null;
    }

    static (string Class, string Process) WindowInfo(nint h)
    {
        Native.GetWindowThreadProcessId(h, out uint pid);
        string proc = ""; try { using var p = Process.GetProcessById((int)pid); proc = p.ProcessName; } catch { }
        return (ClassOf(h), proc);
    }
    // Whether Windows loaded the KeyMate keyboard hook DLL into the app's process (immersive/AppContainer and
    // signature-restricted processes do not load global hook DLLs; then nobody's keys can be routed while it is foreground).
    static string HookLoaded(nint h)
    {
        Native.GetWindowThreadProcessId(h, out uint pid);
        try
        {
            using var p = Process.GetProcessById((int)pid);
            foreach (ProcessModule m in p.Modules) if (m.ModuleName.StartsWith("KeyMate.Hook", StringComparison.OrdinalIgnoreCase)) return "yes";
            return "no";
        }
        catch (Exception e) { return "unknown (" + e.GetType().Name + ")"; }
    }
    static string ClassOf(nint h) { var sb = new StringBuilder(256); Native.GetClassNameW(h, sb, 256); return sb.ToString(); }
    static string Title(nint h) { var sb = new StringBuilder(256); Native.GetWindowTextW(h, sb, 256); return sb.ToString(); }
    static HashSet<nint> TopWindows(Func<nint, bool> pred) { var set = new HashSet<nint>(); Native.EnumWindows((w, _) => { if (Native.IsWindowVisible(w) && pred(w)) set.Add(w); return true; }, 0); return set; }
    static nint WaitTop(Func<nint, bool> pred, int ms)
    {
        var sw = Stopwatch.StartNew();
        while (sw.ElapsedMilliseconds < ms) { var s = TopWindows(pred); if (s.Count > 0) { Thread.Sleep(800); return s.First(); } Thread.Sleep(200); }
        return 0;
    }
}
