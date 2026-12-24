using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using KeyMate.Core;
using KeyMate.Windows;
using MessageBox = System.Windows.MessageBox;
using Orientation = System.Windows.Controls.Orientation;
using HorizontalAlignment = System.Windows.HorizontalAlignment;
using CoreMonitor = KeyMate.Core.MonitorInfo;

namespace KeyMate.App;

/// <summary>Maps routed key state to <see cref="ShortcutChord"/> values (per-user shortcuts, §19).</summary>
public static class ShortcutNames
{
    public static string? KeyName(int vk) => vk switch
    {
        >= 'A' and <= 'Z' or >= '0' and <= '9' => ((char)vk).ToString(),
        >= 112 and <= 135 => "F" + (vk - 111),
        8 => "Backspace", 9 => "Tab", 13 => "Enter", 19 => "Pause", 27 => "Esc", 32 => "Space", 33 => "PageUp", 34 => "PageDown",
        35 => "End", 36 => "Home", 37 => "Left", 38 => "Up", 39 => "Right", 40 => "Down", 44 => "PrintScreen", 45 => "Insert", 46 => "Delete",
        187 => "Plus", 189 => "Minus",
        _ => null,
    };

    /// <summary>The chord formed by <paramref name="vk"/> going down while <paramref name="held"/> keys are down; null for modifier keys.</summary>
    public static ShortcutChord? Chord(int vk, IReadOnlyCollection<int> held)
    {
        if (KeyName(vk) is not { } key) return null;
        bool Any(params int[] keys) => keys.Any(held.Contains);
        var mods = ShortcutModifiers.None;
        if (Any(17, 162, 163)) mods |= ShortcutModifiers.Ctrl;
        if (Any(18, 164, 165)) mods |= ShortcutModifiers.Alt;
        if (Any(16, 160, 161)) mods |= ShortcutModifiers.Shift;
        if (Any(91, 92)) mods |= ShortcutModifiers.Win;
        return new ShortcutChord(mods, key);
    }

    public static readonly string[] Actions = { "Toggle cursor", "Toggle label", "Toggle boundaries", "Collaboration", "Clear annotations", "Next presentation tool" };
}

public sealed partial class MainWindow
{
    // A property, not a field: static field initialisation order across partial-class files is unspecified.
    static (string Name, IReadOnlyList<string> Colors)[] ColorSets => new (string, IReadOnlyList<string>)[]
    {
        ("Standard", Swatches), ("High contrast", ColorPalettes.HighContrast), ("Colour-blind safe", ColorPalettes.ColorBlindSafe),
    };

    static string ConflictPolicyName(ConflictPolicy p) => p switch
    {
        ConflictPolicy.FirstInteraction => "First interaction gets temporary control",
        ConflictPolicy.OwnerPriority => "Owner has priority",
        ConflictPolicy.ExplicitHandoff => "Explicit hand-off (request control)",
        ConflictPolicy.Shared => "Shared (compatible apps)",
        _ => p.ToString(),
    };

    static string ClipboardModeName(ClipboardMode m) => m switch
    {
        ClipboardMode.SharedSystem => "Shared Windows clipboard",
        ClipboardMode.PerUserLogical => "Per-person KeyMate clipboard",
        ClipboardMode.ExplicitCommands => "Explicit KeyMate copy/paste commands",
        ClipboardMode.Disabled => "Disabled",
        _ => m.ToString(),
    };

    static string PresetName(WorkspacePreset p) => p switch
    {
        WorkspacePreset.Shared => "Whole desktop",
        WorkspacePreset.SideBySide => "Side by side",
        WorkspacePreset.TopBottom => "Top and bottom",
        WorkspacePreset.OnePerMonitor => "One monitor each",
        WorkspacePreset.SharedPrimary => "Everyone on the main display",
        WorkspacePreset.PresenterAudience => "Presenter and audience",
        _ => p.ToString(),
    };

    void ApplyCollaborationPolicy()
    {
        conflicts.Policy = config.ConflictPolicy;
        conflicts.Timeout = TimeSpan.FromMilliseconds(Math.Clamp(config.ConflictTimeoutMilliseconds, 100, 60000));
        if (clipboard.Mode != config.ClipboardMode) { clipboard.Clear(); clipboard.Mode = config.ClipboardMode; }
    }

    static IReadOnlyList<CoreMonitor> CurrentMonitors() =>
        DesktopWindows.Monitors().Select(m => new CoreMonitor(m.Id, new RectD(m.Left, m.Top, m.Width, m.Height), m.Primary)).ToArray();

    /// <summary>Sends each person's workspace confinement to the router (only people with "keep pointer inside" on; off by default).</summary>
    void ApplyWorkspaceBounds()
    {
        if (!active) return;
        foreach (var p in config.Profiles)
            host.SetUserBounds(p.Id, p.RestrictToWorkspace && p.Workspace is { IsValid: true } w ? new Rect(w.X, w.Y, w.Width, w.Height) : null);
    }

    /// <summary>Display change: maps the active saved layout onto the monitors that are connected now (§17).</summary>
    void ReconcileLayout()
    {
        if (config.ActiveLayout is not { } name || config.SavedLayouts.FirstOrDefault(l => l.Name == name) is not { } saved) return;
        try
        {
            var monitors = CurrentMonitors(); if (monitors.Count == 0) return;
            var current = WorkspacePresets.Reconcile(saved, monitors);
            WorkspacePresets.Apply(config, current);
            Save(quiet: true);
            if (current.Assignments.Any(a => a.Fallback)) SetStatus($"A display used by the \"{name}\" layout is gone; those regions moved to the main display until it returns.");
        }
        catch (Exception ex) when (ex is ArgumentException or InvalidDataException) { SetStatus("Saved layout could not be mapped to the current displays: " + ex.Message); }
    }

    void ApplyPreset(WorkspacePreset preset, bool restrict)
    {
        var monitors = CurrentMonitors();
        var users = config.Profiles.Select(p => p.Id).ToArray();
        if (monitors.Count == 0 || users.Length == 0) return;
        var layout = WorkspacePresets.Build(preset, users, monitors, restrict);
        WorkspacePresets.Apply(config, layout);
        if (preset == WorkspacePreset.Shared) foreach (var p in config.Profiles) { p.Workspace = null; p.MonitorId = null; p.RestrictToWorkspace = false; }
        config.SavedLayouts.RemoveAll(l => l.Name == layout.Name);
        config.SavedLayouts.Add(layout); config.ActiveLayout = layout.Name;
        Save(quiet: true);
        SetStatus($"Layout \"{PresetName(preset)}\" applied{(restrict ? "; pointers stay inside their regions" : "")}{(active ? " (live)" : "")}.");
        if (currentPage == "Workspaces") ShowPage("Workspaces");
    }

    // ------------------------------------------------------------ Users: colors and profile files

    /// <summary>Palette picker, swatches and a WCAG contrast note for one person's color.</summary>
    void ColorPicker(UserProfile p, Panel parent, Action<string> setColor, out Action<string> onColorChanged)
    {
        var sets = ColorSets;
        var set = sets.FirstOrDefault(s => s.Colors.Contains(p.Color, StringComparer.OrdinalIgnoreCase));
        if (set.Colors is null) set = sets[0];
        var swatches = new WrapPanel { Margin = new Thickness(0, 0, 0, 6) };
        var contrast = new TextBlock { FontSize = 12, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 0, 0, 8) };
        var paletteBox = Choice(ColorSets.Select(s => s.Name), set.Name, name => { set = sets.First(s => s.Name == name); Fill(); }, parent, "Palette");
        parent.Children.Add(swatches); parent.Children.Add(contrast);
        void Fill()
        {
            swatches.Children.Clear();
            foreach (var c in set.Colors)
            {
                var sw = new Button
                {
                    Tag = c, Width = 28, Height = 28, Margin = new Thickness(0, 0, 6, 6), Background = Brush(c), BorderThickness = new Thickness(2),
                    BorderBrush = Brush(c.Equals(p.Color, StringComparison.OrdinalIgnoreCase) ? P.Text : Colors.Transparent), Cursor = System.Windows.Input.Cursors.Hand,
                    Template = SwatchTemplate(), ToolTip = c,
                };
                System.Windows.Automation.AutomationProperties.SetName(sw, "Color " + c);
                sw.Click += (_, _) => setColor(c);
                swatches.Children.Add(sw);
            }
        }
        void Update(string color)
        {
            foreach (var child in swatches.Children.OfType<Button>()) child.BorderBrush = Brush(((string)child.Tag).Equals(color, StringComparison.OrdinalIgnoreCase) ? P.Text : Colors.Transparent);
            contrast.Text = ContrastNote(color, p.Id);
            contrast.Foreground = Brush(contrast.Text.StartsWith("Low", StringComparison.Ordinal) || contrast.Text.StartsWith("Very", StringComparison.Ordinal) ? P.Warning : P.Muted);
        }
        Fill(); Update(p.Color);
        onColorChanged = Update;
    }

    /// <summary>WCAG 2.x non-text contrast (3:1) against light and dark desktops, plus similarity to other people's colors.</summary>
    string ContrastNote(string color, string userId)
    {
        double onLight, onDark;
        try { onLight = ColorPalettes.ContrastRatio(color, "#FFFFFF"); onDark = ColorPalettes.ContrastRatio(color, "#1B1C20"); }
        catch (Exception ex) when (ex is FormatException or ArgumentException) { return "Not a valid color."; }
        var similar = config.Profiles.Where(o => o.Id != userId).FirstOrDefault(o => { try { return ColorPalettes.ContrastRatio(o.Color, color) < 1.15 && Distance(o.Color, color) < 60; } catch (Exception e) when (e is FormatException or ArgumentException) { return false; } });
        var text = onLight < 3 ? $"Low contrast on light windows ({onLight:F1}:1; WCAG asks for 3:1). Pick a darker color for visibility."
            : onDark < 3 ? $"Low contrast on dark windows ({onDark:F1}:1; WCAG asks for 3:1). Pick a lighter color for visibility."
            : $"Contrast {onLight:F1}:1 on light and {onDark:F1}:1 on dark windows (WCAG 3:1 met).";
        if (similar is not null) text = $"Very similar to {similar.DisplayName}'s color. " + text;
        return text;
        static double Distance(string a, string b)
        {
            var x = (Color)ColorConverter.ConvertFromString(a); var y = (Color)ColorConverter.ConvertFromString(b);
            return Math.Sqrt(Math.Pow(x.R - y.R, 2) + Math.Pow(x.G - y.G, 2) + Math.Pow(x.B - y.B, 2));
        }
    }

    void ExportProfile(UserProfile p)
    {
        var d = new Microsoft.Win32.SaveFileDialog { Filter = "KeyMate person|*.keymate-profile.json|JSON|*.json", FileName = string.Concat(p.DisplayName.Split(Path.GetInvalidFileNameChars())) + ".keymate-profile.json" };
        if (d.ShowDialog(this) != true) return;
        try { File.WriteAllText(d.FileName, ProfilePortability.Export(p)); SetStatus($"{p.DisplayName}'s profile exported. Device assignments and typed content are not included."); }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { SetStatus("Profile not exported: " + ex.Message); }
    }

    void ImportProfile()
    {
        var d = new Microsoft.Win32.OpenFileDialog { Filter = "KeyMate person|*.keymate-profile.json;*.json" };
        if (d.ShowDialog(this) != true) return;
        try
        {
            var json = File.ReadAllText(d.FileName);
            var replace = false;
            var probe = new KeyMateConfig { Profiles = new() };
            var incoming = ProfilePortability.Import(probe, json); // parse + validate without touching the live config
            if (config.Profiles.FirstOrDefault(p => p.Id == incoming.Id) is { } existing)
                replace = MessageBox.Show(this, $"Replace {existing.DisplayName} with the imported profile \"{incoming.DisplayName}\"?\n\nChoose No to add it as a new person.", "Import person", MessageBoxButton.YesNo, MessageBoxImage.Question) == MessageBoxResult.Yes;
            var imported = ProfilePortability.Import(config, json, replace);
            RebuildEngine(); ShowPage("Users");
            SetStatus($"{imported.DisplayName} imported. Assign their devices on the Devices page.");
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or InvalidDataException or ArgumentException) { SetStatus("Profile not imported: " + ex.Message); }
    }

    // ------------------------------------------------------------ Settings: per-user shortcuts

    void ShortcutsCard()
    {
        var card = Card(title: "Personal shortcuts", subtitle: "Each person's shortcuts work only on their own keyboard. KeyMate checks for clashes with Windows, common app shortcuts and typing. Ctrl+Alt+F11 is reserved for the emergency stop.");
        var issues = ShortcutPolicy.Validate(config.Profiles);
        foreach (var info in issues.Where(i => i.UserId is null)) Muted($"{info.Shortcut}: {info.Message.Replace("Also used by: ", "used by more than one person (")}{(info.Message.StartsWith("Also", StringComparison.Ordinal) ? ") — fine, each keyboard is separate." : "")}", card, 12);
        foreach (var p in config.Profiles)
        {
            var head = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 10, 0, 4) }; card.Children.Add(head);
            var dot = Dot(ColorOf(p), 10); dot.Margin = new Thickness(0, 0, 8, 0); head.Children.Add(dot);
            head.Children.Add(new TextBlock { Text = p.DisplayName, FontWeight = FontWeights.SemiBold });
            foreach (var (chord, action) in p.Shortcuts.OrderBy(e => e.Key).ToArray())
            {
                var line = new DockPanel { Margin = new Thickness(18, 2, 0, 2) }; card.Children.Add(line);
                var remove = Action("Remove", () => { p.Shortcuts.Remove(chord); Save(); ShowPage("Settings"); }, null, ButtonKind.Subtle);
                ((Panel)remove.Parent).Children.Remove(remove); DockPanel.SetDock(remove, Dock.Right); line.Children.Add(remove);
                var problem = issues.FirstOrDefault(i => i.UserId == p.Id && ShortcutChord.TryParse(chord, out var c) && i.Shortcut == c.ToString() && i.Severity != ShortcutIssueSeverity.Info)
                    ?? issues.FirstOrDefault(i => i.UserId == p.Id && i.Shortcut == chord);
                var text = new TextBlock { Text = $"{chord}  →  {action}", VerticalAlignment = VerticalAlignment.Center };
                line.Children.Add(new StackPanel { Children = { text } });
                if (problem is not null)
                    ((StackPanel)line.Children[^1]).Children.Add(new TextBlock { Text = (problem.Severity == ShortcutIssueSeverity.Error ? "Conflict: " : "Note: ") + problem.Message, FontSize = 12, Foreground = Brush(problem.Severity == ShortcutIssueSeverity.Error ? P.Danger : P.Warning) });
            }
            var add = new WrapPanel { Margin = new Thickness(18, 4, 0, 4) }; card.Children.Add(add);
            var keys = new TextBox { Text = "Ctrl+Alt+F6", MinWidth = 150, Height = 34, Padding = new Thickness(6, 0, 6, 0), Margin = new Thickness(0, 0, 8, 0), VerticalContentAlignment = VerticalAlignment.Center };
            System.Windows.Automation.AutomationProperties.SetName(keys, "Key combination for " + p.DisplayName);
            add.Children.Add(keys);
            var action2 = ShortcutNames.Actions[0];
            Choice(ShortcutNames.Actions, action2, a => action2 = a, add).MinWidth = 190;
            var feedback = new TextBlock { FontSize = 12, Foreground = Brush(P.Danger), TextWrapping = TextWrapping.Wrap, Margin = new Thickness(18, 0, 0, 4) };
            Action("Add shortcut", () =>
            {
                if (!ShortcutChord.TryParse(keys.Text, out var chord)) { feedback.Text = "Type a combination such as Ctrl+Alt+F6 or Ctrl+Shift+P."; return; }
                var name = chord.ToString();
                var previous = p.Shortcuts.GetValueOrDefault(name);
                foreach (var k in p.Shortcuts.Keys.Where(k => ShortcutChord.TryParse(k, out var c) && c == chord && k != name).ToArray()) p.Shortcuts.Remove(k);
                p.Shortcuts[name] = action2;
                var error = ShortcutPolicy.Validate(new[] { p }).FirstOrDefault(i => i.Shortcut == name && i.Severity == ShortcutIssueSeverity.Error);
                if (error is not null)
                {
                    if (previous is null) p.Shortcuts.Remove(name); else p.Shortcuts[name] = previous;
                    feedback.Text = $"{name} was not added: {error.Message}"; return;
                }
                Save(); ShowPage("Settings");
            }, add);
            card.Children.Add(feedback);
        }
    }

    // ------------------------------------------------------------ Collaboration: conflict and clipboard policy

    void CollaborationPolicyCards()
    {
        var policy = Card(title: "When two people want the same thing", subtitle: "Only the contested item is arbitrated (the same field, object or drag). Everything else stays usable by everyone at once.");
        Choice(Enum.GetValues<ConflictPolicy>().Select(ConflictPolicyName), ConflictPolicyName(config.ConflictPolicy), v =>
        {
            config.ConflictPolicy = Enum.GetValues<ConflictPolicy>().First(x => ConflictPolicyName(x) == v); ApplyCollaborationPolicy(); Save(quiet: true);
        }, policy, "Conflict policy");
        SliderRow("Control timeout", 250, 10000, Math.Clamp(config.ConflictTimeoutMilliseconds, 250, 10000), 250, v => $"{v / 1000:F2} s", v =>
        {
            config.ConflictTimeoutMilliseconds = (int)v; ApplyCollaborationPolicy(); ScheduleSave();
        }, policy);
        Muted("Temporary control ends after this idle time (not used by explicit hand-off, where control stays until handed over). Destructive and system-wide actions are never shared.", policy, 12.5);
        var requests = new StackPanel(); policy.Children.Add(requests);
        var shown = -1;
        void Requests()
        {
            var pending = conflicts.PendingRequests.ToArray();
            if (pending.Length == shown) return; shown = pending.Length;
            requests.Children.Clear();
            if (pending.Length == 0) { requests.Children.Add(new TextBlock { Text = "No control requests.", Foreground = Brush(P.Muted), FontSize = 12.5, Margin = new Thickness(0, 6, 0, 0) }); return; }
            foreach (var r in pending)
            {
                var row = Row(requests);
                string Name(string id) => config.Profiles.FirstOrDefault(p => p.Id == id)?.DisplayName ?? id;
                row.Children.Add(new TextBlock { Text = $"{Name(r.RequesterId)} asks {Name(r.HolderId)} for {r.Resource}", VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 10, 0) });
                Action("Hand over", () => { conflicts.Handoff(r.Resource, r.HolderId, r.RequesterId, DateTimeOffset.UtcNow); shown = -1; SetStatus($"{Name(r.HolderId)} handed {r.Resource} to {Name(r.RequesterId)}."); }, row, ButtonKind.Primary);
                Action("Decline", () => { conflicts.Release(r.Resource, r.RequesterId); shown = -1; }, row, ButtonKind.Subtle);
            }
        }
        Requests(); live.Add(Requests);

        var clip = Card(title: "Clipboard", subtitle: "Windows has one clipboard for the whole session. KeyMate cannot give each person a private Windows clipboard; the per-person modes apply to KeyMate surfaces and commands. Nothing is ever written to disk.");
        Choice(Enum.GetValues<ClipboardMode>().Select(ClipboardModeName), ClipboardModeName(config.ClipboardMode), v =>
        {
            config.ClipboardMode = Enum.GetValues<ClipboardMode>().First(x => ClipboardModeName(x) == v); ApplyCollaborationPolicy(); Save(quiet: true);
            SetStatus("Clipboard mode: " + v + ". KeyMate clipboards were cleared."); ShowPage("Collaboration");
        }, clip, "Mode");
        Muted(config.ClipboardMode switch
        {
            ClipboardMode.SharedSystem => "Ctrl+C and Ctrl+V use the normal Windows clipboard, shared by everyone.",
            ClipboardMode.PerUserLogical => "On KeyMate surfaces Ctrl+C and Ctrl+V use the person's own in-memory clipboard. In other apps Windows' shared clipboard still applies.",
            ClipboardMode.ExplicitCommands => "Ctrl+Shift+C and Ctrl+Shift+V copy and paste with the person's own in-memory clipboard; plain Ctrl+C/Ctrl+V are not used by KeyMate.",
            _ => "KeyMate surfaces do not copy or paste. Other apps still use the Windows clipboard.",
        }, clip, 12.5);
        if (config.ClipboardMode is ClipboardMode.PerUserLogical or ClipboardMode.ExplicitCommands && config.Profiles.Count > 1)
        {
            var row = Row(clip);
            var from = config.Profiles[0].Id; var to = config.Profiles[1].Id;
            Choice(config.Profiles.Select(p => p.DisplayName), config.Profiles[0].DisplayName, n => from = config.Profiles.First(p => p.DisplayName == n).Id, row, "From");
            Choice(config.Profiles.Select(p => p.DisplayName), config.Profiles[1].DisplayName, n => to = config.Profiles.First(p => p.DisplayName == n).Id, row, "To");
            Action("Offer clipboard", () => SetStatus(clipboard.RequestTransfer(from, to) is null ? "Nothing to offer: the sender has not copied anything in KeyMate yet (or sender and receiver are the same)." : "Clipboard offered. The receiver approves it below."), row);
            var transfers = new StackPanel(); clip.Children.Add(transfers);
            var count = -1;
            void Transfers()
            {
                var pending = clipboard.PendingTransfers.ToArray();
                if (pending.Length == count) return; count = pending.Length; transfers.Children.Clear();
                foreach (var t in pending)
                {
                    var line = Row(transfers);
                    string Name(string id) => config.Profiles.FirstOrDefault(p => p.Id == id)?.DisplayName ?? id;
                    line.Children.Add(new TextBlock { Text = $"{Name(t.FromUserId)} offers their clipboard to {Name(t.ToUserId)}", VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 10, 0) });
                    Action($"Accept as {Name(t.ToUserId)}", () => { SetStatus(clipboard.Approve(t.Id, t.ToUserId) ? "Clipboard transferred." : "Transfer no longer available."); count = -1; }, line, ButtonKind.Primary);
                    Action("Decline", () => { clipboard.Deny(t.Id); count = -1; }, line, ButtonKind.Subtle);
                }
            }
            Transfers(); live.Add(Transfers);
        }
    }

    // ------------------------------------------------------------ Applications: per-app rules

    internal static string NormalizeExecutable(string text)
    {
        var t = text.Trim().Trim('"');
        return t.Length == 0 || t.Contains('\\') || t.Contains('/') || t.EndsWith(".exe", StringComparison.OrdinalIgnoreCase) ? t : t + ".exe";
    }

    void ApplicationRulesCard()
    {
        var card = Card(title: "Application rules", subtitle: "Per-app preferences: who owns new windows of an app, whether it is shared, locked to its owner, and how compatible it is with simultaneous input. Rules are saved and used by KeyMate's ownership and automation commands. Shared-desktop routing treats every app the same today; the compatibility level is recorded for diagnostics.");
        var owners = new[] { "Anyone" }.Concat(config.Profiles.Select(p => p.DisplayName)).ToArray();
        string OwnerName(string? id) => config.Profiles.FirstOrDefault(p => p.Id == id)?.DisplayName ?? "Anyone";
        string? OwnerId(string name) => config.Profiles.FirstOrDefault(p => p.DisplayName == name)?.Id;
        if (config.ApplicationRules.Count == 0) Muted("No rules yet. Add one below or use \"Save rule\" on an open window.", card, 12.5);
        foreach (var rule in config.ApplicationRules.ToArray())
        {
            var box = new Border { BorderBrush = Brush(P.Stroke), BorderThickness = new Thickness(0, 0, 0, 1), Padding = new Thickness(0, 6, 0, 8) };
            var body = new StackPanel(); box.Child = body; card.Children.Add(box);
            var head = new DockPanel();
            var remove = Action("Remove", () => { config.ApplicationRules.Remove(rule); Save(); ShowPage("Applications"); }, null, ButtonKind.Subtle);
            ((Panel)remove.Parent).Children.Remove(remove); DockPanel.SetDock(remove, Dock.Right); head.Children.Add(remove);
            head.Children.Add(new TextBlock { Text = rule.Executable, FontWeight = FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center, TextTrimming = TextTrimming.CharacterEllipsis });
            body.Children.Add(head);
            var row = Row(body);
            Choice(owners, OwnerName(rule.OwnerId), n => { rule.OwnerId = OwnerId(n); Save(quiet: true); }, row, "Owner").MinWidth = 140;
            Choice(Enum.GetNames<CompatibilityLevel>(), Enum.TryParse<CompatibilityLevel>(rule.Backend, out var level) ? level.ToString() : CompatibilityLevel.MonitorOnly.ToString(), n => { rule.Backend = n; Save(quiet: true); }, row, "Compatibility").MinWidth = 200;
            var toggles = Row(body);
            Toggle("Shared", rule.Shared, v => { rule.Shared = v; Save(quiet: true); }, toggles).Margin = new Thickness(0, 0, 18, 0);
            Toggle("Locked to owner", rule.Locked, v => { rule.Locked = v; Save(quiet: true); }, toggles).Margin = new Thickness(0, 0, 18, 0);
            Toggle("Restricted", rule.Restricted, v => { rule.Restricted = v; Save(quiet: true); }, toggles);
        }
        var add = Row(card); add.Margin = new Thickness(0, 10, 0, 0);
        var exe = new TextBox { MinWidth = 260, Height = 34, Padding = new Thickness(6, 0, 6, 0), Margin = new Thickness(0, 0, 8, 0), VerticalContentAlignment = VerticalAlignment.Center };
        System.Windows.Automation.AutomationProperties.SetName(exe, "Executable name or full path");
        add.Children.Add(exe);
        Action("Add rule", () =>
        {
            var name = NormalizeExecutable(exe.Text);
            if (name.Length == 0 || name.Length > 32767 || name.IndexOfAny(Path.GetInvalidPathChars()) >= 0) { SetStatus("Enter an app such as notepad.exe or a full path to an .exe."); return; }
            if (config.ApplicationRules.Any(r => r.Executable.Equals(name, StringComparison.OrdinalIgnoreCase))) { SetStatus("A rule for " + name + " already exists."); return; }
            config.ApplicationRules.Add(new ApplicationRule { Executable = name, Shared = true, Backend = CompatibilityLevel.CoordinatedSharedControl.ToString() });
            Save(); ShowPage("Applications");
        }, add, ButtonKind.Primary);
        Action("Browse...", () =>
        {
            var d = new Microsoft.Win32.OpenFileDialog { Filter = "Applications|*.exe" };
            if (d.ShowDialog(this) == true) exe.Text = d.FileName;
        }, add, ButtonKind.Subtle);
    }

    // ------------------------------------------------------------ Overview: presentation

    void PresentationCard()
    {
        var card = Card(title: "Presentation", subtitle: "Pointers for pointing, drawing and highlighting. Right button: laser pointer. Middle button: clear. Works with the shared desktop's pointers; no exclusive device capture.");
        Choice(RoutingSettings.PresentationTools, routing.PresentationTool, v => { routing.PresentationTool = v; SaveRouting(); }, card, "Primary button tool");
        Toggle("Pointers only: audience clicks never reach applications", routing.PresentationPointerOnly, v => { routing.PresentationPointerOnly = v; SaveRouting(); ShowPage(currentPage); }, card,
            "People below who are not allowed to click can still point, draw and use the laser. Their keyboards keep working.");
        if (routing.PresentationPointerOnly)
            foreach (var p in config.Profiles)
            {
                var id = p.Id;
                Toggle($"{p.DisplayName} can click applications", routing.PresentationClickThrough.Contains(id), v =>
                {
                    routing.PresentationClickThrough.Remove(id); if (v) routing.PresentationClickThrough.Add(id); SaveRouting();
                }, card).Margin = new Thickness(18, 2, 0, 2);
            }
        var row = Row(card); row.Margin = new Thickness(0, 8, 0, 0);
        Action("Clear annotations", ClearAnnotations, row);
    }

    // ------------------------------------------------------------ SDK (opt-in)

    void PublishSdkUsers() => sdk.SetUsers(config.Profiles.Select(p => new SdkUser(p.Id, p.DisplayName, p.Color)));

    void StartSdk()
    {
        try { sdk.Start(); }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or InvalidOperationException) { SetStatus("KeyMate-aware app connections could not start: " + ex.Message); }
    }

    void SdkCard(Panel parent)
    {
        Toggle("Allow KeyMate-aware apps to receive per-user input (local only)", routing.SdkEnabled, v =>
        {
            routing.SdkEnabled = v; SaveRouting();
            if (v) StartSdk(); else sdk.Stop();
            if (active) host.Configure(CurrentOptions());
            SetStatus(v ? "KeyMate-aware apps on this PC can now connect." : "KeyMate-aware app connections closed.");
            ShowPage(currentPage);
        }, parent, "Off by default. Apps that use the KeyMate SDK get each person's pointer and typed text separately, through a pipe only this Windows session can open. Nothing is sent over the network.");
        if (!routing.SdkEnabled) return;
        var clients = sdk.Clients;
        Muted(clients.Count == 0 ? "No KeyMate-aware apps connected." : "Connected: " + string.Join(", ", clients.Select(c => $"{c.AppName} ({c.ProcessName}, pid {c.ProcessId}{(c.Claimed ? ", own input" : "")})")), parent, 12.5);
    }
}
