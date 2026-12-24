using System.Diagnostics;
using System.IO;
using System.Text.Json;
using System.Windows;
using Point = System.Windows.Point;
using Application = System.Windows.Application;
using KeyMate.App;
using KeyMate.Core;

// Headless console tests for KeyMate.App logic: routing settings persistence, router option mapping,
// shortcut chords, presentation annotations and a page-construction smoke test on an STA thread.
// Usage: KeyMate.App.Tests.exe [report.json]
var results = new List<(string Name, bool Passed, string Detail)>();
void Check(string name, bool ok, string detail = "") { results.Add((name, ok, detail)); Console.WriteLine((ok ? "PASS " : "FAIL ") + name + (detail.Length > 0 ? " - " + detail : "")); }
void Run(string name, Func<string> body)
{
    try { Check(name, true, body()); }
    catch (Exception ex) { Check(name, false, ex.GetType().Name + ": " + ex.Message); }
}
static void Assert(bool condition, string message) { if (!condition) throw new InvalidOperationException(message); }

var temp = Path.Combine(Path.GetTempPath(), "keymate-app-tests-" + Environment.ProcessId);
Directory.CreateDirectory(temp);
var sw = Stopwatch.StartNew();

// ---------------------------------------------------------------- RoutingSettings persistence
Run("routing settings: missing file gives defaults", () =>
{
    var s = RoutingSettings.Load(Path.Combine(temp, "none.json"), out var problem);
    Assert(problem is null && s.RouteMouse && s.RouteKeyboard && s.HoverLeaseMilliseconds == 140 && s.PresentationPointerOnly && s.PresentationTool == "Pen" && !s.SdkEnabled, "unexpected defaults");
    return "defaults (SDK off)";
});
Run("routing settings: round trip", () =>
{
    var path = Path.Combine(temp, "rt", "routing.json");
    var s = new RoutingSettings { RouteKeyboard = false, HoverLeaseMilliseconds = 300, PresentationTool = "Laser", PresentationPointerOnly = false };
    s.PresentationClickThrough.Add("user-1");
    s.Save(path);
    var l = RoutingSettings.Load(path, out var problem);
    Assert(problem is null && !l.RouteKeyboard && l.HoverLeaseMilliseconds == 300 && l.PresentationTool == "Laser" && !l.PresentationPointerOnly && l.PresentationClickThrough.SequenceEqual(new[] { "user-1" }), "values lost");
    return "ok";
});
Run("routing settings: atomic write leaves no temp file and overwrites", () =>
{
    var path = Path.Combine(temp, "atomic", "routing.json");
    new RoutingSettings { HoverLeaseMilliseconds = 200 }.Save(path);
    new RoutingSettings { HoverLeaseMilliseconds = 500 }.Save(path);
    var leftovers = Directory.GetFiles(Path.GetDirectoryName(path)!).Where(f => f != path).ToArray();
    Assert(leftovers.Length == 0, "temp files left: " + string.Join(",", leftovers));
    Assert(RoutingSettings.Load(path, out _).HoverLeaseMilliseconds == 500, "not overwritten");
    using var doc = JsonDocument.Parse(File.ReadAllText(path)); // complete, valid JSON
    return "1 file, valid JSON";
});
Run("routing settings: corrupt file reports problem and uses defaults", () =>
{
    var path = Path.Combine(temp, "corrupt.json"); File.WriteAllText(path, "{ not json");
    var s = RoutingSettings.Load(path, out var problem);
    Assert(problem is not null && s.HoverLeaseMilliseconds == 140, "corruption not reported");
    return problem!;
});
Run("routing settings: out-of-range values normalized", () =>
{
    var path = Path.Combine(temp, "range.json");
    File.WriteAllText(path, "{\"HoverLeaseMilliseconds\": 5, \"PresentationTool\": \"Flamethrower\", \"PresentationClickThrough\": null}");
    var s = RoutingSettings.Load(path, out var problem);
    Assert(problem is null && s.HoverLeaseMilliseconds == 40 && s.PresentationTool == "Pen" && s.PresentationClickThrough is not null, $"hover={s.HoverLeaseMilliseconds} tool={s.PresentationTool}");
    return "hover 5 -> 40, tool -> Pen";
});

// ---------------------------------------------------------------- Router option mapping
var users = new[] { "user-1", "user-2", "user-3" };
Run("options: settings map onto RouterOptions", () =>
{
    var o = new RoutingSettings { RouteMouse = false, RouteKeyboard = true, HideSystemCursor = false, BackgroundClicksDuringDrag = false, HoverLeaseMilliseconds = 5000 }.ToOptions();
    Assert(!o.RouteMouse && o.RouteKeyboard && !o.HideSystemCursor && !o.BackgroundClicksDuringDrag && o.HoverLeaseMilliseconds == 1000, "mapping wrong");
    return "hover clamped to 1000";
});
Run("options: shared desktop has no pointer-only users", () =>
{
    Assert(new RoutingSettings().ToOptions(OperatingMode.SharedDesktop, users).PointerOnlyUsers is null, "pointer-only outside presentation");
    return "ok";
});
Run("options: presentation makes everyone except click-through pointer-only", () =>
{
    var s = new RoutingSettings(); s.PresentationClickThrough.Add("user-1");
    var set = s.ToOptions(OperatingMode.Presentation, users).PointerOnlyUsers;
    Assert(set is not null && set.SetEquals(new[] { "user-2", "user-3" }), "set=" + (set is null ? "null" : string.Join(",", set)));
    return string.Join(",", set!);
});
Run("options: presentation pointer-only off or all click-through gives none", () =>
{
    Assert(new RoutingSettings { PresentationPointerOnly = false }.ToOptions(OperatingMode.Presentation, users).PointerOnlyUsers is null, "off still set");
    var all = new RoutingSettings(); all.PresentationClickThrough.AddRange(users);
    Assert(all.ToOptions(OperatingMode.Presentation, users).PointerOnlyUsers is null, "empty set not null");
    return "ok";
});

// ---------------------------------------------------------------- Shortcuts
Run("shortcuts: routed key state forms the stored chord", () =>
{
    var chord = ShortcutNames.Chord(117, new[] { 162, 164 }); // F6 with LCtrl+LAlt
    Assert(chord is not null && ShortcutChord.TryParse("Ctrl+Alt+F6", out var parsed) && chord.Value == parsed, "chord=" + chord);
    Assert(ShortcutNames.Chord(162, new[] { 164 }) is null, "modifier alone produced a chord");
    var shiftP = ShortcutNames.Chord('P', new[] { 17, 16 });
    Assert(shiftP is not null && ShortcutChord.TryParse("Ctrl+Shift+P", out var p2) && shiftP.Value == p2, "Ctrl+Shift+P=" + shiftP);
    return chord!.Value.ToString();
});
Run("shortcuts: emergency chord is reported as an error by policy", () =>
{
    var config = KeyMateConfig.CreateDefault();
    config.Profiles[0].Shortcuts["Ctrl+Alt+F11"] = "Toggle cursor";
    var issues = ShortcutPolicy.Validate(config.Profiles);
    Assert(issues.Any(i => i.UserId == "user-1" && i.Severity == ShortcutIssueSeverity.Error), "no error for Ctrl+Alt+F11");
    return issues.Count + " issue(s)";
});

// ---------------------------------------------------------------- Applications
Run("applications: executable names normalized", () =>
{
    Assert(MainWindow.NormalizeExecutable(" notepad ") == "notepad.exe", "notepad");
    Assert(MainWindow.NormalizeExecutable("\"C:\\Tools\\x.exe\"") == "C:\\Tools\\x.exe", "path");
    Assert(MainWindow.NormalizeExecutable("Code.EXE") == "Code.EXE", "ext");
    var rule = ApplicationRuleResolver.Match(new[] { new ApplicationRule { Executable = MainWindow.NormalizeExecutable("notepad") } }, "C:\\Windows\\notepad.exe");
    Assert(rule is not null, "resolver does not match normalized rule");
    return "ok";
});

// ---------------------------------------------------------------- Presentation annotations
Run("annotations: stroke, erase, clear", () =>
{
    var m = new AnnotationModel();
    m.Stroke(new Point(0, 0), new Point(10, 0), "#FF0000", 4, false);
    m.Stroke(new Point(100, 100), new Point(110, 100), "#00FF00", 22, true);
    Assert(m.Segments.Count == 2, "strokes");
    var removed = m.Erase(new Point(5, 0), 8);
    Assert(removed == 1 && m.Segments.Count == 1 && m.Segments[0].Highlighter, "erase removed " + removed);
    m.Clear(); Assert(m.IsEmpty, "clear");
    return "ok";
});
Run("annotations: laser trail expires", () =>
{
    var m = new AnnotationModel(); var t = DateTime.UtcNow;
    m.Laser("user-1", new Point(1, 1), "#FF0000", 12, t);
    m.Laser("user-1", new Point(5, 5), "#FF0000", 12, t.AddMilliseconds(50));
    Assert(m.LaserCount == 1 && m.Lasers(t.AddMilliseconds(60)).Single().Trail.Count >= 2, "trail");
    m.Expire(t + AnnotationModel.LaserLifetime + TimeSpan.FromSeconds(1));
    Assert(m.LaserCount == 0 && m.IsEmpty, "laser not expired");
    return "ok";
});
Run("annotations: segment cap", () =>
{
    var m = new AnnotationModel();
    for (int i = 0; i < AnnotationModel.MaxSegments + 50; i++) m.Stroke(new Point(i, 0), new Point(i + 1, 0), "#000000", 4, false);
    Assert(m.Segments.Count <= AnnotationModel.MaxSegments, "count=" + m.Segments.Count);
    return "count=" + m.Segments.Count;
});

// ---------------------------------------------------------------- Page smoke test (STA)
var pageResults = new List<(string, bool, string)>();
var sta = new Thread(() =>
{
    MainWindow.DataDirectoryOverride = Path.Combine(temp, "data");
    var app = new Application { ShutdownMode = ShutdownMode.OnExplicitShutdown };
    MainWindow? window = null;
    try
    {
        window = new MainWindow(safe: true);
        void Build(string label, string page)
        {
            var error = window.BuildPageForTest(page);
            pageResults.Add(("page builds: " + label, error is null, error is null ? "" : error.GetType().Name + ": " + error.Message + " @ " + error.StackTrace?.Split('\n').FirstOrDefault()?.Trim()));
        }
        foreach (var page in MainWindow.PageNames) Build(page, page);
        var cfg = window.ConfigForTest;
        cfg.Mode = OperatingMode.Presentation;
        cfg.ApplicationRules.Add(new ApplicationRule { Executable = "notepad.exe", OwnerId = "user-1", Shared = false });
        cfg.Profiles[0].Shortcuts["Ctrl+Alt+F6"] = "Toggle cursor";
        cfg.Profiles[1].Shortcuts["Ctrl+Alt+F11"] = "Toggle label"; // conflict shown, page must still build
        cfg.ClipboardMode = ClipboardMode.PerUserLogical;
        cfg.Profiles[0].Workspace = new RectD(0, 0, 800, 600); cfg.Profiles[0].RestrictToWorkspace = true;
        foreach (var page in new[] { "Overview", "Users", "Workspaces", "Applications", "Collaboration", "Settings" }) Build(page + " (presentation, rules, conflicts)", page);
    }
    catch (Exception ex) { pageResults.Add(("main window constructs", false, ex.ToString().Split('\n')[0])); }
    finally { try { window?.Close(); } catch (Exception ex) { pageResults.Add(("main window closes", false, ex.GetType().Name + ": " + ex.Message)); } app.Shutdown(); }
});
sta.SetApartmentState(ApartmentState.STA);
sta.Start();
if (!sta.Join(TimeSpan.FromMinutes(2))) pageResults.Add(("page smoke test finished", false, "timed out"));
foreach (var r in pageResults) Check(r.Item1, r.Item2, r.Item3);

try { Directory.Delete(temp, true); } catch (IOException) { } catch (UnauthorizedAccessException) { }

var passed = results.Count(r => r.Passed);
Console.WriteLine($"{passed}/{results.Count} passed in {sw.ElapsedMilliseconds} ms");
var report = args.Length > 0 ? args[0] : null;
if (report is not null)
{
    Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(report))!);
    File.WriteAllText(report, JsonSerializer.Serialize(new
    {
        suite = "KeyMate.App.Tests",
        generatedAt = DateTimeOffset.Now,
        note = "Headless console runner: routing settings persistence, router option mapping, shortcuts, rules, annotations, STA page construction (isolated data directory, no input started).",
        passed,
        failed = results.Count - passed,
        checks = results.Select(r => new { name = r.Name, passed = r.Passed, detail = r.Detail }),
    }, new JsonSerializerOptions { WriteIndented = true }));
}
return passed == results.Count ? 0 : 1;
