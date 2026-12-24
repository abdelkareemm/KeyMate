using System.Diagnostics;
using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;
using KeyMate.Core;
using KeyMate.Windows;
using Microsoft.Win32;
using MessageBox = System.Windows.MessageBox;
using Orientation = System.Windows.Controls.Orientation;
using HorizontalAlignment = System.Windows.HorizontalAlignment;
using Path = System.IO.Path;
using InputDevice = KeyMate.Windows.InputDevice;

namespace KeyMate.App;

public sealed partial class MainWindow
{
    static readonly string[] Swatches = { "#2563EB", "#DC2626", "#059669", "#D97706", "#7C3AED", "#DB2777", "#0891B2", "#4B5563" };

    PointerSnapshot? SnapshotFor(string userId) { foreach (var s in snapshot) if (s.UserId == userId) return s; return null; }
    int ConnectedDevices(string userId) => host.Devices.Count(d => d.Connected && config.Assignments.TryGetValue(d.Id, out var u) && u == userId);
    int AssignedDevices(string userId) => config.Assignments.Count(a => a.Value == userId);
    static Color ColorOf(UserProfile p) { try { return (Color)ColorConverter.ConvertFromString(p.Color); } catch (FormatException) { return Colors.SlateGray; } }
    bool RecentlyActive(string deviceId) => activity.TryGetValue(deviceId, out var t) && Stopwatch.GetElapsedTime(t).TotalSeconds < 1.5;

    string TypingInto(string userId)
    {
        if (!active) return "Starts when the shared desktop is on";
        if (SnapshotFor(userId) is not { } s) return "Waiting for this person's devices";
        if (s.KeyboardTarget == 0) return "Nothing yet. Click a window to type into it.";
        return string.IsNullOrWhiteSpace(s.TargetTitle) ? "Untitled window" : s.TargetTitle;
    }
    string PointerAt(string userId) => !active ? "Not sharing" : SnapshotFor(userId) is { } s ? $"{s.X:F0}, {s.Y:F0}{(s.HoldsSystemPointer ? "  (controls the Windows pointer)" : "")}" : "No pointer yet";

    // ------------------------------------------------------------ Overview

    void Overview()
    {
        var ready = host.Devices.Any(d => d.Connected && config.Assignments.ContainsKey(d.Id));
        var hero = Card(accent: active ? P.Success : null);
        hero.Children.Add(new TextBlock
        {
            Text = active ? "Your desktop is being shared" : ready ? "Ready to share this desktop" : "Connect people to their devices",
            FontSize = 24, FontWeight = FontWeights.SemiBold, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 0, 0, 6),
        });
        Muted(active
            ? "Every person moves their own pointer and types into the window they last clicked. Windows still sees one pointer, so it follows whoever is acting right now."
            : ready
                ? "Start the shared desktop to give every assigned mouse its own pointer and every assigned keyboard its own typing target. Nothing is installed or changed in Windows; stopping restores normal input."
                : "Assign at least one mouse or keyboard to a person. Open Devices, choose a person, then move or press the device you want them to use.", hero, 14);
        var actions = Row(hero); actions.Margin = new Thickness(0, 6, 0, 2);
        if (active) Action("Stop sharing", () => Pause("Shared desktop stopped. Windows input works normally."), actions, ButtonKind.Danger).Padding = new Thickness(22, 10, 22, 11);
        else
        {
            var start = Action("Start shared desktop", StartSharing, actions, ButtonKind.Primary); start.Padding = new Thickness(22, 10, 22, 11); start.FontWeight = FontWeights.SemiBold;
            start.IsEnabled = ready && host.IsRunning;
        }
        Action(ready ? "Manage devices" : "Assign devices", () => Navigate("Devices"), actions);
        Action("Guided setup", ShowSetup, actions, ButtonKind.Subtle);

        var checks = new WrapPanel { Margin = new Thickness(0, 8, 0, 0) }; hero.Children.Add(checks);
        void Check(string label, bool ok, string? problem = null)
        {
            var row = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 4, 22, 0) };
            row.Children.Add(new TextBlock { Text = ok ? "\uE73E" : "\uE7BA", FontFamily = new FontFamily(IconFont), Foreground = Brush(ok ? P.Success : P.Warning), FontSize = 13, Margin = new Thickness(0, 2, 7, 0) });
            row.Children.Add(new TextBlock { Text = ok ? label : problem ?? label, Foreground = Brush(P.Muted), FontSize = 12.5 });
            checks.Children.Add(row);
        }
        Check("Input service running", host.IsRunning, "Input service unavailable");
        Check("Emergency stop Ctrl+Alt+F11 ready", host.EmergencyShortcutRegistered, "Ctrl+Alt+F11 is taken by another app");
        var connected = host.Devices.Count(d => d.Connected && config.Assignments.ContainsKey(d.Id));
        Check($"{connected} assigned device{(connected == 1 ? "" : "s")} connected", connected > 0, "No assigned device connected");
        Check("Recovery watchdog", heartbeat.IsEnabled, "Recovery heartbeat not running");

        if (lastFailOpen is not null) Banner($"Fail-open at {lastFailOpenTime:t}: {lastFailOpen} Normal input was restored automatically.", P.Warning);
        if (host.StartError is not null) Banner("The input service could not start: " + host.StartError + ". KeyMate cannot share the desktop until it is restarted.", P.Danger);

        var head = new DockPanel { Margin = new Thickness(0, 14, 0, 10) };
        var add = new Button { Content = "Edit people", Style = buttonStyles[ButtonKind.Subtle] }; add.Click += (_, _) => Navigate("Users");
        DockPanel.SetDock(add, Dock.Right); head.Children.Add(add);
        head.Children.Add(new TextBlock { Text = "People", FontSize = 18, FontWeight = FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center });
        content.Children.Add(head);
        var grid = new UniformGrid { Columns = config.Profiles.Count == 1 ? 1 : 2 }; content.Children.Add(grid);
        foreach (var p in config.Profiles)
        {
            var wrap = new Border { Margin = new Thickness(0, 0, grid.Columns == 2 ? 7 : 0, 14) };
            var holder = new StackPanel(); wrap.Child = holder; grid.Children.Add(wrap);
            var card = Card(holder);
            var title = new DockPanel { Margin = new Thickness(0, 0, 0, 10) };
            var state = new TextBlock { FontSize = 12.5, Foreground = Brush(P.Muted), VerticalAlignment = VerticalAlignment.Center }; DockPanel.SetDock(state, Dock.Right);
            title.Children.Add(state);
            var dot = Dot(ColorOf(p), 12); dot.Margin = new Thickness(0, 0, 10, 0); title.Children.Add(dot);
            title.Children.Add(new TextBlock { Text = p.DisplayName, FontSize = 16, FontWeight = FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center, TextTrimming = TextTrimming.CharacterEllipsis });
            card.Children.Add(title);
            var kv = KeyValues(card); kv.ColumnDefinitions[0].Width = new GridLength(110);
            var id = p.Id;
            LiveValue(kv, "Devices", () => { var c = ConnectedDevices(id); var a = AssignedDevices(id); return a == 0 ? "None assigned" : $"{c} of {a} connected"; });
            LiveValue(kv, "Pointer", () => PointerAt(id));
            LiveValue(kv, "Typing into", () => TypingInto(id));
            void UpdateState()
            {
                var s = SnapshotFor(id);
                state.Text = !p.AllowInput ? "Input off" : !active ? (ConnectedDevices(id) > 0 ? "Ready" : "No devices") : s is null ? "Idle" : s.Value.HoldsSystemPointer ? "Acting now" : "Sharing";
            }
            UpdateState(); live.Add(UpdateState);
        }

        Section("Mode");
        var modeCard = Card(subtitle: "Shared desktop is the default: every pointer can reach the whole desktop. Workspaces add optional boundaries; they are not a security barrier.");
        Choice(Enum.GetValues<OperatingMode>().Select(ModeName), ModeName(config.Mode), v => SetMode(Enum.GetValues<OperatingMode>().First(m => ModeName(m) == v)), modeCard, "Operating mode");
        if (config.Mode == OperatingMode.Presentation) PresentationCard();
    }

    // ------------------------------------------------------------ Users

    void Users()
    {
        Muted("Each person gets their own pointer and keyboard target. Profiles are local preferences, not Windows accounts. Changes apply immediately.");
        var top = Row();
        Action("Add person", () =>
        {
            var n = config.Profiles.Count + 1;
            var color = ColorPalettes.NextColor(config.Profiles, Swatches);
            config.Profiles.Add(new UserProfile { Name = $"Person {n}", DisplayName = $"Person {n}", Initials = "P" + n, Color = color });
            RebuildEngine(); ShowPage("Users");
        }, top, ButtonKind.Primary);
        Action("Import person...", ImportProfile, top);
        Action("Guided setup", ShowSetup, top, ButtonKind.Subtle);

        foreach (var p in config.Profiles.ToArray())
        {
            var card = Card(accent: ColorOf(p));
            var layout = new Grid(); layout.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(112) }); layout.ColumnDefinitions.Add(new ColumnDefinition());
            card.Children.Add(layout);
            var previewHost = new StackPanel(); layout.Children.Add(previewHost);
            void RefreshPreview() { previewHost.Children.Clear(); previewHost.Children.Add(PointerPreview(p, 88)); }
            RefreshPreview();
            var body = new StackPanel(); Grid.SetColumn(body, 1); layout.Children.Add(body);

            var head = new DockPanel { Margin = new Thickness(0, 0, 0, 8) };
            var devicesText = new TextBlock { Foreground = Brush(P.Muted), FontSize = 12.5, VerticalAlignment = VerticalAlignment.Center }; DockPanel.SetDock(devicesText, Dock.Right);
            var connected = ConnectedDevices(p.Id); var assigned = AssignedDevices(p.Id);
            devicesText.Text = assigned == 0 ? "No devices assigned" : $"{assigned} device{(assigned == 1 ? "" : "s")} · {connected} connected";
            head.Children.Add(devicesText);
            var nameTitle = new TextBlock { Text = p.DisplayName, FontSize = 18, FontWeight = FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center };
            head.Children.Add(nameTitle);
            body.Children.Add(head);
            var typing = new TextBlock { Foreground = Brush(P.Muted), TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 0, 0, 12) };
            var id = p.Id;
            void Typing() { var t = "Typing into: " + TypingInto(id); if (typing.Text != t) typing.Text = t; }
            Typing(); live.Add(Typing); body.Children.Add(typing);

            var columns = new Grid(); columns.ColumnDefinitions.Add(new ColumnDefinition()); columns.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(28) }); columns.ColumnDefinitions.Add(new ColumnDefinition());
            body.Children.Add(columns);
            var left = new StackPanel(); var right = new StackPanel(); Grid.SetColumn(right, 2); columns.Children.Add(left); columns.Children.Add(right);

            var name = Field("Name", p.DisplayName, left);
            name.TextChanged += (_, _) =>
            {
                var v = name.Text.Trim(); if (v.Length == 0) return;
                p.DisplayName = p.Name = v; nameTitle.Text = v; ScheduleSave();
            };
            var initials = Field("Initials", p.Initials, left); initials.MaxLength = 4;
            initials.TextChanged += (_, _) => { p.Initials = initials.Text.Trim(); ScheduleSave(); };

            left.Children.Add(new TextBlock { Text = "Color", Margin = new Thickness(0, 4, 0, 6) });
            Action<string> colorChanged = _ => { };
            var hex = new System.Windows.Controls.TextBox { Text = p.Color, Width = 96, Padding = new Thickness(6, 4, 6, 4), HorizontalAlignment = HorizontalAlignment.Left, Margin = new Thickness(0, 0, 0, 10), MaxLength = 7 };
            System.Windows.Automation.AutomationProperties.SetName(hex, "Custom color, hex");
            void SetColor(string c)
            {
                p.Color = c.ToUpperInvariant(); ScheduleSave(); RefreshPreview();
                if (hex.Text != p.Color) hex.Text = p.Color;
                ((Border)card.Parent).BorderBrush = Brush(ColorOf(p));
                colorChanged(p.Color);
            }
            ColorPicker(p, left, SetColor, out colorChanged);
            left.Children.Add(hex);
            hex.TextChanged += (_, _) => { if (System.Text.RegularExpressions.Regex.IsMatch(hex.Text, "^#[0-9A-Fa-f]{6}$") && !hex.Text.Equals(p.Color, StringComparison.OrdinalIgnoreCase)) SetColor(hex.Text); };

            SliderRow("Pointer size", 12, 96, p.CursorSize, 2, v => $"{v:F0} px", v => { p.CursorSize = v; ScheduleSave(); RefreshPreview(); }, right);
            SliderRow("Pointer speed", 0.1, 5, Math.Clamp(p.Sensitivity, 0.1, 5), 0.05, v => $"{v:F2}x", v => { p.Sensitivity = Math.Round(v, 2); ScheduleSave(); }, right);
            SliderRow("Scroll speed", 0.25, 5, Math.Clamp(p.ScrollSpeed, 0.25, 5), 0.05, v => $"{v:F2}x", v => { p.ScrollSpeed = Math.Round(v, 2); ScheduleSave(); }, right);
            Choice(Enum.GetValues<CursorShape>(), p.CursorShape, v => { p.CursorShape = v; ScheduleSave(); }, right, "Pointer shape");

            var toggles = new UniformGrid { Columns = 2, Margin = new Thickness(0, 6, 0, 4) }; body.Children.Add(toggles);
            Toggle("Show name label", p.ShowLabel, v => { p.ShowLabel = v; ScheduleSave(); }, toggles).Margin = new Thickness(0, 4, 24, 8);
            Toggle("Show pointer", p.ShowCursor, v => { p.ShowCursor = v; ScheduleSave(); RefreshPreview(); }, toggles).Margin = new Thickness(0, 4, 24, 8);
            Toggle("Pointer trail", p.Trails, v => { p.Trails = v; ScheduleSave(); }, toggles).Margin = new Thickness(0, 4, 24, 8);
            Toggle("Click ripples", p.ClickIndicators, v => { p.ClickIndicators = v; ScheduleSave(); }, toggles).Margin = new Thickness(0, 4, 24, 8);
            Toggle("Input enabled", p.AllowInput, v => { p.AllowInput = v; RebuildEngine(); }, toggles).Margin = new Thickness(0, 4, 24, 8);
            Toggle("Collaboration surface", p.AllowCollaboration, v => { p.AllowCollaboration = v; ScheduleSave(); }, toggles).Margin = new Thickness(0, 4, 24, 8);

            var hardware = host.Devices.Where(d => config.Assignments.TryGetValue(d.Id, out var u) && u == p.Id).ToArray();
            if (hardware.Length > 0)
            {
                body.Children.Add(new TextBlock { Text = "Devices", FontWeight = FontWeights.SemiBold, Margin = new Thickness(0, 8, 0, 4) });
                foreach (var d in hardware)
                    body.Children.Add(new TextBlock { Text = $"{d.Kind} · {d.Name}{(d.Connected ? "" : " (disconnected)")}", Foreground = Brush(d.Connected ? P.Text : P.Muted), TextTrimming = TextTrimming.CharacterEllipsis, Margin = new Thickness(0, 1, 0, 1) });
            }
            var actions = Row(body); actions.Margin = new Thickness(0, 12, 0, 0);
            Action("Identify a device", () => { Identify(p.Id, null); Navigate("Devices"); }, actions);
            Action("Export...", () => ExportProfile(p), actions, ButtonKind.Subtle);
            if (config.Profiles.Count > 1)
                Action("Remove", () =>
                {
                    if (MessageBox.Show(this, $"Remove {p.DisplayName}? Their device assignments are cleared.", "Remove person", MessageBoxButton.YesNo, MessageBoxImage.Question) != MessageBoxResult.Yes) return;
                    Pause($"{p.DisplayName} removed; shared desktop stopped.");
                    config.Assignments = config.Assignments.Where(a => a.Value != p.Id).ToDictionary(a => a.Key, a => a.Value, StringComparer.OrdinalIgnoreCase);
                    config.ApplicationRules.RemoveAll(r => r.OwnerId == p.Id); config.Profiles.Remove(p); overlay.RemoveCursor(p.Id);
                    RebuildEngine(); ShowPage("Users");
                }, actions, ButtonKind.Danger);
            card.AllowDrop = true;
            card.Drop += (_, e) => { if (e.Data.GetData("KeyMateDevice") is string deviceId) AssignDevice(deviceId, p.Id); };
        }
    }

    static ControlTemplate SwatchTemplate()
    {
        var border = new FrameworkElementFactory(typeof(Border));
        border.SetValue(Border.CornerRadiusProperty, new CornerRadius(14));
        border.SetValue(Border.BackgroundProperty, new TemplateBindingExtension(Control.BackgroundProperty));
        border.SetValue(Border.BorderBrushProperty, new TemplateBindingExtension(Control.BorderBrushProperty));
        border.SetValue(Border.BorderThicknessProperty, new TemplateBindingExtension(Control.BorderThicknessProperty));
        return new ControlTemplate(typeof(Button)) { VisualTree = border };
    }

    /// <summary>Reassigns a device. While sharing, it applies live: the new owner map is published and the router
    /// releases whatever the previous owner still held, so nothing gets stuck and sharing keeps running.</summary>
    void AssignDevice(string deviceId, string? userId)
    {
        config.Assignments.TryGetValue(deviceId, out var previousOwner);
        if (userId is null) { engine.Disconnect(deviceId); config.Assignments.Remove(deviceId); }
        else engine.Assign(deviceId, userId);
        config.SetupVerified = false; Save(quiet: true); // Save publishes the maps (PushMaps)
        if (active)
        {
            if (previousOwner is not null && previousOwner != userId) collaboration?.ReleaseUser(previousOwner);
            host.RefreshOwners();
            if (userId is not null) ApplyWorkspaceBounds();
            if (!host.Devices.Any(d => d.Connected && config.Assignments.ContainsKey(d.Id))) Pause("No assigned device is connected any more; shared desktop stopped.");
        }
        var device = host.Devices.FirstOrDefault(d => d.Id == deviceId);
        var user = config.Profiles.FirstOrDefault(u => u.Id == userId);
        SetStatus($"{device?.Name ?? "Device"} {(user is null ? "is now unassigned" : "assigned to " + user.DisplayName)}{(active ? " (applied live)" : "")}.");
        ShowPage(currentPage);
    }

    void Identify(string userId, string? kind)
    {
        if (active) Pause("Identifying a device; shared desktop stopped.");
        identifyUser = userId; identifyKind = kind; identifying = true;
        var name = config.Profiles.FirstOrDefault(p => p.Id == userId)?.DisplayName ?? "this person";
        SetStatus(kind switch
        {
            "Keyboard" => $"Press any key on the keyboard {name} will use. The key itself is not recorded.",
            "Mouse" => $"Move or click the mouse or touchpad {name} will use.",
            _ => $"Move the mouse or press a key on the device {name} will use. Typed keys are not recorded.",
        });
        RefreshChrome();
    }

    // ------------------------------------------------------------ Devices

    void Devices()
    {
        Muted("Windows reports each input collection separately. Some receivers and touchpads combine several devices into one collection; KeyMate shows exactly what Windows exposes.");

        var identify = Card(title: "Identify by using it", subtitle: "Pick a person, then move or press the device they will use. It is assigned the moment it is used.");
        var row = Row(identify);
        var who = config.Profiles[0].Id;
        Choice(config.Profiles.Select(p => p.DisplayName), config.Profiles[0].DisplayName, v => who = config.Profiles.First(p => p.DisplayName == v).Id, row, null).MinWidth = 180;
        var kinds = new[] { "Any device", "Mouse or touchpad", "Keyboard" }; var kind = kinds[0];
        Choice(kinds, kind, v => kind = v, row).MinWidth = 180;
        var identifyButton = Action("Identify", () => { Identify(who, kind == "Keyboard" ? "Keyboard" : kind == "Mouse or touchpad" ? "Mouse" : null); ShowPage("Devices"); }, row, ButtonKind.Primary);
        if (identifying)
        {
            var name = config.Profiles.FirstOrDefault(p => p.Id == identifyUser)?.DisplayName ?? "";
            Banner($"Waiting for a device for {name}. {(identifyKind == "Keyboard" ? "Press any key on their keyboard." : identifyKind == "Mouse" ? "Move or click their mouse." : "Move their mouse or press a key on their keyboard.")}", P.Accent, identify);
            Action("Cancel", () => { identifying = false; identifyUser = null; SetStatus("Identification cancelled."); ShowPage("Devices"); }, identify);
            identifyButton.IsEnabled = false;
        }

        var tools = new DockPanel { Margin = new Thickness(0, 10, 0, 10) };
        var refresh = new Button { Content = "Refresh", Style = buttonStyles[ButtonKind.Secondary] };
        refresh.Click += (_, _) => { host.RefreshDevices(); SetStatus("Refreshing devices..."); };
        DockPanel.SetDock(refresh, Dock.Right); tools.Children.Add(refresh);
        var search = new System.Windows.Controls.TextBox { Padding = new Thickness(8, 6, 8, 6), Width = 360, HorizontalAlignment = HorizontalAlignment.Left, Margin = new Thickness(0, 0, 12, 0) };
        System.Windows.Automation.AutomationProperties.SetName(search, "Search devices");
        var searchHost = new Grid(); searchHost.Children.Add(search);
        var hint = new TextBlock { Text = "Search devices", Foreground = Brush(P.Muted), IsHitTestVisible = false, Margin = new Thickness(11, 7, 0, 0) }; searchHost.Children.Add(hint);
        tools.Children.Add(searchHost);
        content.Children.Add(tools);

        var rows = new StackPanel(); content.Children.Add(rows);
        var options = new[] { "Unassigned" }.Concat(config.Profiles.Select(u => u.DisplayName)).ToArray();
        void Populate()
        {
            rows.Children.Clear(); hint.Visibility = search.Text.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
            var list = host.Devices.Where(d => (d.Name + " " + d.Kind + " " + d.HardwareId + " " + d.Manufacturer).Contains(search.Text, StringComparison.OrdinalIgnoreCase))
                .OrderBy(d => d.Kind is "Mouse" or "Touchpad" ? 0 : d.Kind == "Keyboard" ? 1 : 2).ThenBy(d => d.Connected ? 0 : 1).ThenBy(d => d.Name).ToArray();
            foreach (var group in list.GroupBy(d => d.Kind is "Mouse" or "Touchpad" ? "Pointing devices" : d.Kind == "Keyboard" ? "Keyboards" : "Other input"))
            {
                rows.Children.Add(new TextBlock { Text = group.Key, FontSize = 14, FontWeight = FontWeights.SemiBold, Foreground = Brush(P.Muted), Margin = new Thickness(2, 10, 0, 8) });
                var groupCard = Card(rows); groupCard.Margin = new Thickness(-6, -4, -6, -4);
                var first = true;
                foreach (var d in group)
                {
                    if (!first) groupCard.Children.Add(new Border { Height = 1, Background = Brush(P.Stroke), Margin = new Thickness(6, 2, 6, 2) });
                    first = false;
                    groupCard.Children.Add(DeviceRow(d, options));
                }
            }
            if (list.Length == 0)
                Muted(host.Devices.Count == 0 ? (host.IsRunning ? "No input devices reported yet. Connect a device or select Refresh." : "The input service is not running, so devices cannot be listed.") : "No device matches the search.", rows);
        }
        search.TextChanged += (_, _) => Populate(); Populate();
        Muted("Tip: you can also drag a device onto a person on the Users page. Reassign after moving a device to another USB port if it has no serial number.");
    }

    FrameworkElement DeviceRow(InputDevice d, string[] options)
    {
        var grid = new Grid { Margin = new Thickness(6, 8, 6, 8), Opacity = d.Connected ? 1 : 0.6, Background = Brushes.Transparent };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(22) }); grid.ColumnDefinitions.Add(new ColumnDefinition()); grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var dot = Dot(P.Stroke, 9); dot.VerticalAlignment = VerticalAlignment.Top; dot.Margin = new Thickness(0, 6, 0, 0);
        System.Windows.Automation.AutomationProperties.SetName(dot, "Activity");
        grid.Children.Add(dot);
        var wasActive = false;
        void Activity() { var on = RecentlyActive(d.Id); if (on == wasActive) return; wasActive = on; dot.Fill = Brush(on ? P.Success : P.Stroke); }
        live.Add(Activity);
        var info = new StackPanel(); Grid.SetColumn(info, 1); grid.Children.Add(info);
        info.Children.Add(new TextBlock { Text = d.Name, FontWeight = FontWeights.SemiBold, TextTrimming = TextTrimming.CharacterEllipsis });
        var lastSeen = new TextBlock { Foreground = Brush(P.Muted), FontSize = 12.5, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 2, 0, 0) };
        string Meta() => $"{d.Kind} · {d.Connection} · {(d.Connected ? "Connected" : "Disconnected")} · {(RecentlyActive(d.Id) ? "in use" : activity.TryGetValue(d.Id, out var t) ? "used " + Ago(DateTimeOffset.UtcNow - Stopwatch.GetElapsedTime(t)) : "not used since KeyMate started")}";
        lastSeen.Text = Meta(); live.Add(() => { var m = Meta(); if (lastSeen.Text != m) lastSeen.Text = m; });
        info.Children.Add(lastSeen);
        var details = new Expander { Header = "Hardware details", Margin = new Thickness(-4, 4, 0, 0), FontSize = 12.5, Foreground = Brush(P.Muted) };
        details.Content = new TextBlock { Text = $"Manufacturer: {d.Manufacturer}\nCapabilities: {d.Capabilities}\nHardware ID: {d.HardwareId}\nPath: {d.DevicePath}", TextWrapping = TextWrapping.Wrap, FontSize = 12, Foreground = Brush(P.Muted), Margin = new Thickness(4, 4, 0, 4) };
        info.Children.Add(details);
        var assigned = config.Assignments.TryGetValue(d.Id, out var uid) ? config.Profiles.FirstOrDefault(u => u.Id == uid) : null;
        var right = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Top };
        Grid.SetColumn(right, 2); grid.Children.Add(right);
        if (assigned is not null) { var cdot = Dot(ColorOf(assigned), 10); cdot.Margin = new Thickness(0, 0, 8, 0); right.Children.Add(cdot); }
        var box = new System.Windows.Controls.ComboBox { MinWidth = 170, ItemsSource = options, SelectedItem = assigned?.DisplayName ?? "Unassigned", Padding = new Thickness(8, 5, 8, 5), VerticalAlignment = VerticalAlignment.Top };
        System.Windows.Automation.AutomationProperties.SetName(box, "Assign " + d.Name);
        box.SelectionChanged += (_, _) =>
        {
            if (box.SelectedItem is not string v) return;
            var user = config.Profiles.FirstOrDefault(u => u.DisplayName == v);
            if ((user?.Id) == (assigned?.Id)) return;
            AssignDevice(d.Id, user?.Id);
        };
        right.Children.Add(box);
        grid.MouseMove += (_, e) => { if (e.LeftButton == MouseButtonState.Pressed && e.OriginalSource is not System.Windows.Controls.ComboBox && !box.IsDropDownOpen && !box.IsMouseOver) DragDrop.DoDragDrop(grid, new System.Windows.DataObject("KeyMateDevice", d.Id), System.Windows.DragDropEffects.Move); };
        return grid;
    }

    // ------------------------------------------------------------ Setup wizard

    void ShowSetup()
    {
        if (active) Pause("Setup opened; shared desktop stopped.");
        var window = new Window { Title = "KeyMate setup", Owner = this, Width = 640, Height = 660, MinWidth = 520, MinHeight = 480, Background = Brush(P.Background), Foreground = Brush(P.Text), WindowStartupLocation = WindowStartupLocation.CenterOwner, FontFamily = FontFamily, FontSize = 14, ResizeMode = ResizeMode.CanResize };
        foreach (var key in Resources.Keys) window.Resources[key] = Resources[key];
        window.SourceInitialized += (_, _) => ApplyTitleBar(window);
        var panel = new StackPanel { Margin = new Thickness(28, 24, 28, 24) };
        window.Content = new ScrollViewer { Content = panel, VerticalScrollBarVisibility = ScrollBarVisibility.Auto };
        panel.Children.Add(new TextBlock { Text = "Connect people to their devices", FontSize = 22, FontWeight = FontWeights.SemiBold, Margin = new Thickness(0, 0, 0, 8) });
        Muted("For each person, select a button and then move only their mouse, or press one key on only their keyboard. Windows input keeps working normally during setup.", panel);
        var rows = new StackPanel(); panel.Children.Add(rows);
        void Build()
        {
            rows.Children.Clear();
            foreach (var p in config.Profiles)
            {
                var card = Card(rows, accent: ColorOf(p));
                card.Children.Add(new TextBlock { Text = p.DisplayName, FontSize = 16, FontWeight = FontWeights.SemiBold, Margin = new Thickness(0, 0, 0, 4) });
                var mice = host.Devices.Count(d => d.Connected && d.Kind is "Mouse" or "Touchpad" && config.Assignments.TryGetValue(d.Id, out var u) && u == p.Id);
                var keyboards = host.Devices.Count(d => d.Connected && d.Kind == "Keyboard" && config.Assignments.TryGetValue(d.Id, out var u) && u == p.Id);
                Muted($"{mice} pointing device{(mice == 1 ? "" : "s")}, {keyboards} keyboard{(keyboards == 1 ? "" : "s")} connected and assigned", card);
                var r = Row(card);
                var waitingMouse = identifying && identifyUser == p.Id && identifyKind == "Mouse";
                var waitingKey = identifying && identifyUser == p.Id && identifyKind == "Keyboard";
                Action(waitingMouse ? "Move their mouse now..." : "Identify mouse", () => { Identify(p.Id, "Mouse"); Build(); }, r, waitingMouse ? ButtonKind.Primary : ButtonKind.Secondary);
                Action(waitingKey ? "Press a key now..." : "Identify keyboard", () => { Identify(p.Id, "Keyboard"); Build(); }, r, waitingKey ? ButtonKind.Primary : ButtonKind.Secondary);
            }
        }
        Build();
        var refresher = new System.Windows.Threading.DispatcherTimer { Interval = TimeSpan.FromMilliseconds(400) };
        var lastState = (identifying, config.Assignments.Count);
        refresher.Tick += (_, _) => { var now = (identifying, config.Assignments.Count); if (now != lastState) { lastState = now; Build(); } };
        refresher.Start();
        Muted("Before relying on it: try both pointers at once, type on two keyboards into two different windows, and press Ctrl+Alt+F11 to confirm everything returns to normal.", panel);
        var confirm = new System.Windows.Controls.CheckBox { IsChecked = config.SetupVerified, Style = toggleStyle, Margin = new Thickness(0, 6, 0, 14), Content = new TextBlock { Text = "I checked the assignments above", TextWrapping = TextWrapping.Wrap } };
        panel.Children.Add(confirm);
        var buttons = Row(panel);
        Action("Done", () =>
        {
            if (confirm.IsChecked == true) { config.SetupVerified = true; Save(quiet: true); }
            window.Close();
        }, buttons, ButtonKind.Primary);
        Action("Open Devices", () => { window.Close(); Navigate("Devices"); }, buttons);
        window.Closed += (_, _) => { refresher.Stop(); identifying = false; identifyUser = null; RefreshChrome(); ShowPage(currentPage); };
        window.Show();
    }

    // ------------------------------------------------------------ Workspaces

    void Workspaces()
    {
        Muted("Optional regions for each person. In Shared desktop mode every pointer can go anywhere. Regions organize space; they never change Windows focus and are not a security boundary.");
        var presets = Card(title: "Layout", subtitle: config.ActiveLayout is { } activeLayout ? $"Current layout: {activeLayout}. It is re-mapped automatically when displays are connected, removed or resized." : "Pick a starting layout; adjust each region below.");
        var restrictNew = false;
        var row = Row(presets);
        foreach (var preset in Enum.GetValues<WorkspacePreset>().Where(x => x != WorkspacePreset.Custom)) { var k = preset; Action(PresetName(k), () => ApplyPreset(k, restrictNew), row); }
        Toggle("Keep pointers inside their regions when applying a layout", false, v => restrictNew = v, presets, "Off by default: pointers roam the whole desktop and regions only organize space.");
        var b = DesktopWindows.GetVirtualBounds();
        var map = new Canvas { Height = 220, Background = Brush(P.SurfaceAlt), ClipToBounds = true, Margin = new Thickness(0, 8, 0, 0) };
        presets.Children.Add(new Border { Child = map, CornerRadius = new CornerRadius(6), BorderBrush = Brush(P.Stroke), BorderThickness = new Thickness(1), ClipToBounds = true });
        void DrawMap()
        {
            map.Children.Clear(); var scale = Math.Min(Math.Max(100, map.ActualWidth - 16) / Math.Max(1, b.Width), 200.0 / Math.Max(1, b.Height));
            foreach (var m in DesktopWindows.Monitors())
            {
                var rect = new System.Windows.Shapes.Rectangle { Width = m.Width * scale, Height = m.Height * scale, Stroke = Brush(P.Muted), StrokeThickness = 1, Fill = Brush(P.Surface), RadiusX = 3, RadiusY = 3 };
                Canvas.SetLeft(rect, 8 + (m.Left - b.Left) * scale); Canvas.SetTop(rect, 8 + (m.Top - b.Top) * scale); map.Children.Add(rect);
            }
            foreach (var p in config.Profiles.Where(p => p.Workspace is not null))
            {
                var region = p.Workspace!.Value; var color = ColorOf(p);
                var box = new Border { Width = Math.Max(40, region.Width * scale), Height = Math.Max(30, region.Height * scale), BorderBrush = Brush(color), BorderThickness = new Thickness(2), Background = Brush(WithAlpha(color, 40)), Child = new TextBlock { Text = p.DisplayName, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(6, 4, 6, 4), FontSize = 12.5 }, Cursor = Cursors.SizeAll, CornerRadius = new CornerRadius(3) };
                Canvas.SetLeft(box, 8 + (region.X - b.Left) * scale); Canvas.SetTop(box, 8 + (region.Y - b.Top) * scale); map.Children.Add(box);
                System.Windows.Point? origin = null;
                box.MouseLeftButtonDown += (_, e) => { origin = e.GetPosition(map); box.CaptureMouse(); };
                box.MouseMove += (_, e) => { if (origin is { } o && e.LeftButton == MouseButtonState.Pressed) { var n = e.GetPosition(map); Canvas.SetLeft(box, 8 + (region.X - b.Left) * scale + n.X - o.X); Canvas.SetTop(box, 8 + (region.Y - b.Top) * scale + n.Y - o.Y); } };
                box.MouseLeftButtonUp += (_, _) => { if (origin is null) return; box.ReleaseMouseCapture(); p.Workspace = new(b.Left + (Canvas.GetLeft(box) - 8) / scale, b.Top + (Canvas.GetTop(box) - 8) / scale, region.Width, region.Height); origin = null; config.ActiveLayout = null; Save(); ApplyWorkspaceBounds(); };
            }
        }
        map.SizeChanged += (_, _) => DrawMap();
        foreach (var p in config.Profiles)
        {
            var card = Card(title: p.DisplayName, accent: ColorOf(p));
            var r = p.Workspace ?? new RectD(b.Left, b.Top, b.Width, b.Height);
            var coords = Field("Region: X, Y, width, height (physical pixels)", $"{r.X:F0}, {r.Y:F0}, {r.Width:F0}, {r.Height:F0}", card);
            var actions = Row(card);
            Action("Save region", () =>
            {
                var parts = coords.Text.Split(',', StringSplitOptions.TrimEntries);
                var n = new double[parts.Length];
                if (parts.Length != 4 || parts.Select((s, i) => double.TryParse(s, System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.CurrentCulture, out n[i])).Any(ok => !ok) || !new RectD(n[0], n[1], n[2], n[3]).IsValid) { SetStatus("Enter four numbers: X, Y, width, height."); return; }
                p.Workspace = new(n[0], n[1], n[2], n[3]); config.ActiveLayout = null; Save(); ApplyWorkspaceBounds(); ShowPage("Workspaces");
            }, actions);
            Action("Move a window here", () => Navigate("Applications"), actions, ButtonKind.Subtle);
            Toggle("Keep this person's pointer inside the region", p.RestrictToWorkspace, v => { p.Workspace ??= r; p.RestrictToWorkspace = v; Save(); ApplyWorkspaceBounds(); }, card,
                "Off by default. While sharing, this person's pointer cannot leave the region; it is an organizing aid, not a security boundary.");
        }
        var sandbox = Card(title: "Isolated environment", subtitle: "Windows Sandbox can run a separate desktop with host clipboard and networking disabled. It cannot receive a dedicated USB keyboard or mouse.");
        Action("Create Sandbox configuration...", CreateSandbox, sandbox);
    }

    void CreateSandbox()
    {
        var dialog = new Microsoft.Win32.SaveFileDialog { Filter = "Windows Sandbox|*.wsb", FileName = "KeyMate-Isolated.wsb" };
        if (dialog.ShowDialog(this) != true) return;
        var recovery = Path.Combine(AppContext.BaseDirectory, "KeyMate.Recovery.exe");
        if (!File.Exists(recovery)) { SetStatus("Recovery utility not found. Use the complete portable distribution."); return; }
        var info = new ProcessStartInfo(recovery) { UseShellExecute = false, CreateNoWindow = true };
        info.ArgumentList.Add("--sandbox"); info.ArgumentList.Add(dialog.FileName); Process.Start(info)?.Dispose();
        SetStatus("Sandbox configuration requested. Open the .wsb file once Windows Sandbox is installed. No Windows features were changed.");
    }

    // ------------------------------------------------------------ Applications

    void Applications()
    {
        Muted("With the shared desktop on, each person's clicks go to the window under their own pointer and their keys go to the window they last clicked. Ownership rules below only limit KeyMate's own commands.");
        var settings = Card(title: "Ownership");
        Toggle("Enable optional ownership rules", config.OwnershipEnabled, v => { config.OwnershipEnabled = v; Save(); }, settings, "Off by default. When on, KeyMate automation commands respect the owner you set for a window.");
        var user = config.Profiles[0];
        Choice(config.Profiles.Select(p => p.DisplayName), user.DisplayName, s => user = config.Profiles.First(p => p.DisplayName == s), settings, "Act as");

        var head = new DockPanel { Margin = new Thickness(0, 8, 0, 8) };
        var refresh = new Button { Content = "Refresh", Style = buttonStyles[ButtonKind.Subtle] }; refresh.Click += (_, _) => ShowPage("Applications");
        DockPanel.SetDock(refresh, Dock.Right); head.Children.Add(refresh);
        head.Children.Add(new TextBlock { Text = "Open windows", FontSize = 18, FontWeight = FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center });
        content.Children.Add(head);
        var list = Card();
        var first = true;
        foreach (var w in DesktopWindows.Enumerate().Where(w => w.ProcessId != Environment.ProcessId))
        {
            if (!first) list.Children.Add(new Border { Height = 1, Background = Brush(P.Stroke), Margin = new Thickness(0, 6, 0, 6) });
            first = false;
            var key = w.Handle.ToString() + ":" + w.ProcessId;
            var rowGrid = new DockPanel();
            var buttons = new WrapPanel { HorizontalAlignment = HorizontalAlignment.Right }; DockPanel.SetDock(buttons, Dock.Right); rowGrid.Children.Add(buttons);
            var info = new StackPanel(); rowGrid.Children.Add(info);
            info.Children.Add(new TextBlock { Text = w.Title, FontWeight = FontWeights.SemiBold, TextTrimming = TextTrimming.CharacterEllipsis });
            string Owner() => ownership.TryGetValue(key, out var owner) ? "Owned by " + (config.Profiles.FirstOrDefault(p => p.Id == owner)?.DisplayName ?? "unknown") : "Shared";
            var label = new TextBlock { Text = $"{w.ProcessName} · {Owner()}", Foreground = Brush(P.Muted), FontSize = 12.5, Margin = new Thickness(0, 2, 0, 0) }; info.Children.Add(label);
            Action("Claim", () => { ownership[key] = user.Id; label.Text = $"{w.ProcessName} · {Owner()}"; }, buttons, ButtonKind.Subtle).Margin = new Thickness(0, 0, 4, 0);
            Action("Release", () => { ownership.Remove(key); label.Text = $"{w.ProcessName} · {Owner()}"; }, buttons, ButtonKind.Subtle).Margin = new Thickness(0, 0, 4, 0);
            Action("Move to region", () => { if (user.Workspace is not { } r) { SetStatus("Create a region for " + user.DisplayName + " on the Workspaces page first."); return; } DesktopWindows.Move(w, (int)r.X, (int)r.Y, (int)r.Width, (int)r.Height); }, buttons, ButtonKind.Subtle).Margin = new Thickness(0, 0, 4, 0);
            Action("Save rule", () => { var exeName = NormalizeExecutable(w.ProcessName); config.ApplicationRules.RemoveAll(r => r.Executable.Equals(exeName, StringComparison.OrdinalIgnoreCase)); config.ApplicationRules.Add(new() { Executable = exeName, OwnerId = user.Id, Shared = false, Backend = CompatibilityLevel.CoordinatedSharedControl.ToString() }); Save(); ShowPage("Applications"); }, buttons, ButtonKind.Subtle).Margin = new Thickness(0);
            list.Children.Add(rowGrid);
        }
        if (first) Muted("No other application windows are open.", list);
        ApplicationRulesCard();

        var automation = Card(title: "Accessibility actions at a pointer", subtitle: "Inspect the control under a person's KeyMate pointer and run a supported UI Automation action on it. Password fields are always excluded, and an application may refuse.");
        var targetUser = config.Profiles[0];
        Choice(config.Profiles.Select(p => p.DisplayName), targetUser.DisplayName, s => targetUser = config.Profiles.First(p => p.DisplayName == s), automation, "Person");
        var result = Muted("No control inspected.", automation);
        AutomationTarget? inspectedTarget = null; string? inspectedUser = null; int inspectedX = 0, inspectedY = 0; var busy = false;
        var arow = Row(automation);
        Action("Inspect", async () =>
        {
            if (busy) return; busy = true;
            try
            {
                var s = SnapshotFor(targetUser.Id); var state = engine.States[targetUser.Id];
                var x = (int)(s?.X ?? state.X); var y = (int)(s?.Y ?? state.Y);
                result.Text = "Inspecting...";
                var response = await AutomationWorkerClient.RunAsync(new(x, y, "Inspect"));
                inspectedTarget = response.Target; inspectedUser = targetUser.Id; inspectedX = x; inspectedY = y;
                var t = response.Target; result.Text = t is null ? response.Message : $"{t.ControlType}. Invoke {t.CanInvoke}, toggle {t.CanToggle}, select {t.CanSelect}, scroll {t.CanScroll}. Password field: {t.IsPassword}.";
            }
            finally { busy = false; }
        }, arow);
        var act = AutomationAction.Invoke;
        Choice(new[] { AutomationAction.Invoke, AutomationAction.Toggle, AutomationAction.Select, AutomationAction.ScrollUp, AutomationAction.ScrollDown }, act, a => act = a, arow);
        Action("Run action", async () =>
        {
            if (busy) return;
            if (inspectedTarget is null || inspectedUser != targetUser.Id) { result.Text = "Inspect a control for this person first."; return; }
            var hwnd = DesktopWindows.AtPoint(inspectedX, inspectedY); var window = DesktopWindows.Enumerate().FirstOrDefault(w => w.Handle == hwnd);
            if (window is not null && config.OwnershipEnabled && ownership.TryGetValue(hwnd + ":" + window.ProcessId, out var own) && own != targetUser.Id) { result.Text = "Owned by another person; release or transfer it first."; return; }
            busy = true;
            try { var response = await AutomationWorkerClient.RunAsync(new(inspectedX, inspectedY, act.ToString(), ExpectedTargetId: inspectedTarget.Id)); result.Text = response.Message; }
            finally { busy = false; }
        }, arow);

        var launch = Card(title: "Launch an application");
        var path = Field("Full path to an .exe", "", launch); path.MinWidth = 420;
        Action("Launch", () =>
        {
            if (!Path.IsPathFullyQualified(path.Text) || !File.Exists(path.Text) || !path.Text.EndsWith(".exe", StringComparison.OrdinalIgnoreCase)) { SetStatus("Choose an existing full .exe path."); return; }
            using var process = Process.Start(new ProcessStartInfo(path.Text) { UseShellExecute = true });
            if (process is not null && !user.PreferredApplications.Contains(path.Text)) { user.PreferredApplications.Add(path.Text); Save(quiet: true); }
        }, launch);
    }

    // ------------------------------------------------------------ Collaboration

    void Collaboration()
    {
        Muted("A KeyMate-native canvas where every person has their own caret, pen and selection at the same time. While this page is in front, keys typed here stay here. Content lives in memory only and disappears when you leave the page.");
        var row = Row();
        if (!active) Action("Start shared desktop", StartSharing, row, ButtonKind.Primary);
        Action("Clear canvas", () => collaboration?.Clear(), row);
        collaboration = new CollaborationSurface(config, engine, conflicts, clipboard, SetStatus) { Height = 540, MinWidth = 450, Focusable = false };
        content.Children.Add(new Border { Child = collaboration, CornerRadius = new CornerRadius(8), ClipToBounds = true });
        CollaborationPolicyCards();
    }

    // ------------------------------------------------------------ Diagnostics

    void Diagnostics()
    {
        Muted("Counters and device metadata only. Typed text and key codes are never shown or saved.");
        if (routing.SdkEnabled) { var sdkCard = Card(title: "KeyMate-aware apps", subtitle: "Local SDK connections (pipe " + sdk.PipeName + ")."); var clients = sdk.Clients; Muted(clients.Count == 0 ? "None connected." : string.Join("\n", clients.Select(c => $"{c.AppName}: {c.ProcessName}, pid {c.ProcessId}{(c.Claimed ? ", receives own input" : "")}")), sdkCard, 12.5); }
        if (lastFailOpen is not null) Banner($"Last fail-open ({lastFailOpenTime:T}): {lastFailOpen}", P.Warning);
        else
        {
            var warn = new StackPanel(); content.Children.Add(warn);
            live.Add(() =>
            {
                var msg = stats?.LastFailOpen;
                if (string.IsNullOrEmpty(msg) || warn.Children.Count > 0) return;
                Banner("Router fail-open: " + msg, P.Warning, warn);
            });
        }

        var router = Card(title: "Shared desktop router");
        var g = KeyValues(router);
        LiveValue(g, "State", () => active ? "Sharing" : "Stopped");
        LiveValue(g, "Mouse routing", () => stats is { } s ? (s.MouseRouting ? "Active" : "Off") : "Off");
        LiveValue(g, "Keyboard routing", () => stats is { } s ? (s.KeyboardRouting ? "Active" : "Off") : "Off");
        LiveValue(g, "32-bit app keyboard hook", () => stats is { } s ? (s.Hook32 ? "Loaded" : "Not loaded (keys for 32-bit apps go to the foreground window)") : "Loads when sharing starts");
        LiveValue(g, "Physical mouse events blocked", () => stats?.BlockedMouse.ToString("N0") ?? "0");
        LiveValue(g, "Pointer events injected", () => stats?.InjectedMouse.ToString("N0") ?? "0");
        LiveValue(g, "Background clicks", () => stats?.BackgroundClicks.ToString("N0") ?? "0");
        LiveValue(g, "Keys: queried / native / posted / coordinated", () => stats is { } s ? $"{s.KeyQueries:N0} / {s.KeysNative:N0} / {s.KeysPosted:N0} / {s.KeysCoordinated:N0}" : "0");
        LiveValue(g, "Hook timeouts", () => stats?.HookTimeouts.ToString("N0") ?? "0");

        var people = Card(title: "Pointers");
        var table = new StackPanel(); people.Children.Add(table);
        string lastKey = "";
        void Pointers()
        {
            var key = string.Join("|", snapshot.Select(s => $"{s.UserId}:{s.X:F0}:{s.Y:F0}:{s.Buttons}:{s.HoldsSystemPointer}:{s.TargetTitle}")) + active;
            if (key == lastKey) return; lastKey = key;
            table.Children.Clear();
            if (!active || snapshot.Length == 0) { table.Children.Add(new TextBlock { Text = active ? "No pointer has moved yet." : "Start the shared desktop to see live pointers.", Foreground = Brush(P.Muted) }); return; }
            foreach (var s in snapshot)
            {
                var profile = config.Profiles.FirstOrDefault(p => p.Id == s.UserId);
                var r = new DockPanel { Margin = new Thickness(0, 3, 0, 3) };
                var dot = Dot(profile is null ? P.Muted : ColorOf(profile), 9); dot.Margin = new Thickness(0, 0, 10, 0); r.Children.Add(dot);
                r.Children.Add(new TextBlock { Text = $"{profile?.DisplayName ?? "Unassigned devices"}   ·   {s.X:F0}, {s.Y:F0}   ·   buttons {s.Buttons}{(s.HoldsSystemPointer ? "   ·   holds Windows pointer" : "")}   ·   typing into {(s.KeyboardTarget == 0 ? "nothing" : string.IsNullOrWhiteSpace(s.TargetTitle) ? "untitled window" : s.TargetTitle)}", TextWrapping = TextWrapping.Wrap });
                table.Children.Add(r);
            }
        }
        Pointers(); live.Add(Pointers);

        var input = Card(title: "Input service");
        var ig = KeyValues(input);
        LiveValue(ig, "Raw Input service", () => host.IsRunning ? "Running on dedicated input thread" : "Unavailable: " + (host.StartError ?? "not started"));
        LiveValue(ig, "Emergency shortcut Ctrl+Alt+F11", () => host.EmergencyShortcutRegistered ? "Registered" : "Not registered");
        LiveValue(ig, "Packets received / malformed", () => $"{host.PacketCount:N0} / {host.MalformedPacketCount:N0}");
        LiveValue(ig, "Forwarded to UI / coalesced moves / dropped", () => $"{host.ForwardedPackets:N0} / {host.CoalescedMoves:N0} / {host.DroppedPackets:N0}");
        LiveValue(ig, "Unattributed packets", () => unattributed.ToString("N0"));
        LiveValue(ig, "Devices connected", () => $"{host.Devices.Count(d => d.Connected)} of {host.Devices.Count}");
        LiveValue(ig, "Recovery heartbeat", () => heartbeat.IsEnabled ? "Writing every 2 s" : "Not running");
        LiveValue(ig, "Process", () => { using var proc = Process.GetCurrentProcess(); return $"{proc.WorkingSet64 / 1048576.0:F0} MiB, CPU {proc.TotalProcessorTime.TotalSeconds:F1} s over {uptime.Elapsed.TotalMinutes:F0} min"; });

        var caps = Card(title: "Pointer hardware");
        Muted(Safe(() => PointerCapabilities.Detect().Detail), caps);
        var row = Row(caps);
        Action("Refresh devices", () => host.RefreshDevices(), row);
        Action("Export report...", () =>
        {
            var dialog = new Microsoft.Win32.SaveFileDialog { Filter = "Text report|*.txt", FileName = "KeyMate-diagnostics.txt" };
            if (dialog.ShowDialog(this) == true) { File.WriteAllText(dialog.FileName, DiagnosticText()); SetStatus("Diagnostic report saved."); }
        }, row);
    }

    string DiagnosticText()
    {
        var sorted = latency.Order().ToArray(); double Pct(double p) => sorted.Length == 0 ? 0 : sorted[Math.Min(sorted.Length - 1, (int)(sorted.Length * p))];
        using var proc = Process.GetCurrentProcess();
        var s = host.Stats();
        return string.Join(Environment.NewLine, new[]
        {
            "KeyMate diagnostics " + DateTimeOffset.Now.ToString("u"),
            $"State: {(active ? "Sharing" : "Stopped")}",
            $"Input service: {(host.IsRunning ? "running" : "unavailable " + host.StartError)}; router {(host.RouterAvailable ? "available" : "unavailable")}",
            $"Emergency shortcut registered: {host.EmergencyShortcutRegistered}",
            $"Router: mouse {s?.MouseRouting}, keyboard {s?.KeyboardRouting}, hook32 {s?.Hook32}",
            $"Router counters: blocked {s?.BlockedMouse}, injected {s?.InjectedMouse}, background clicks {s?.BackgroundClicks}, key queries {s?.KeyQueries}, native {s?.KeysNative}, posted {s?.KeysPosted}, coordinated {s?.KeysCoordinated}, hook timeouts {s?.HookTimeouts}",
            $"Last fail-open: {(string.IsNullOrEmpty(s?.LastFailOpen) ? lastFailOpen ?? "none" : s!.LastFailOpen)}",
            $"Routing options: {System.Text.Json.JsonSerializer.Serialize(routing)}",
            $"Packets {host.PacketCount:N0}, malformed {host.MalformedPacketCount:N0}, forwarded {host.ForwardedPackets:N0}, coalesced {host.CoalescedMoves:N0}, dropped {host.DroppedPackets:N0}, unattributed {unattributed:N0}",
            $"Assigned events handled by UI: {routed:N0}; UI dispatch p50 {Pct(.5):F2} us, p95 {Pct(.95):F2} us, p99 {Pct(.99):F2} us ({latency.Count:N0} samples)",
            $"Devices: {host.Devices.Count(d => d.Connected)} connected of {host.Devices.Count}; assignments {config.Assignments.Count}; profiles {config.Profiles.Count}",
            $"Process working set {proc.WorkingSet64 / 1048576.0:F1} MiB; CPU {proc.TotalProcessorTime.TotalSeconds:F2} s over {uptime.Elapsed.TotalSeconds:F0} s",
            $"Watchdog heartbeat: {heartbeat.IsEnabled}",
            "No typed text, key codes or clipboard content are included.",
        });
    }

    // ------------------------------------------------------------ Settings

    void Settings()
    {
        var look = Card(title: "Appearance");
        Choice(new[] { "System", "Light", "Dark" }, config.Theme, value => { config.Theme = value; Save(quiet: true); ApplyTheme(); }, look, "Theme");
        if (SystemParameters.HighContrast) Muted("Windows high contrast is on, so KeyMate uses your contrast theme colors.", look);

        var r = Card(title: "Shared desktop", subtitle: "These take effect immediately, even while sharing.");
        Toggle("Independent pointers", routing.RouteMouse, v => { routing.RouteMouse = v; SaveRouting(); }, r, "Each person's mouse moves their own pointer. Off: all mice move the single Windows pointer.");
        Toggle("Independent keyboards", routing.RouteKeyboard, v => { routing.RouteKeyboard = v; SaveRouting(); }, r, "Each keyboard types into the window its person last clicked. Off: all keyboards type into the foreground window.");
        Toggle("Hide the Windows pointer", routing.HideSystemCursor, v => { routing.HideSystemCursor = v; SaveRouting(); }, r, "Show only the colored KeyMate pointers. The normal pointer is always restored when sharing stops.");
        Toggle("Allow clicks while someone drags", routing.BackgroundClicksDuringDrag, v => { routing.BackgroundClicksDuringDrag = v; SaveRouting(); }, r, "Other people can still click in other windows while one person holds a mouse button.");
        Toggle("Show a pointer for unassigned mice", routing.ShowUnassignedPointer, v => { routing.ShowUnassignedPointer = v; SaveRouting(); }, r, "Mice not assigned to anyone share one gray pointer.");
        SliderRow("Hover hand-off delay", 40, 1000, routing.HoverLeaseMilliseconds, 10, v => $"{v:F0} ms", v => { routing.HoverLeaseMilliseconds = (int)v; SaveRouting(); }, r);
        Muted("How long the Windows pointer stays with the last person who moved before another person's hover takes over. Lower feels snappier; higher reduces flicker in hover menus.", r, 12.5);

        var start = Card(title: "Startup");
        Toggle("Start with Windows", config.StartWithWindows, value =>
        {
            try
            {
                using var key = Registry.CurrentUser.CreateSubKey(@"Software\Microsoft\Windows\CurrentVersion\Run");
                if (value) key.SetValue("KeyMate", "\"" + Environment.ProcessPath + "\" --safe"); else key.DeleteValue("KeyMate", false);
                config.StartWithWindows = value; Save();
            }
            catch (Exception ex) when (ex is UnauthorizedAccessException or System.Security.SecurityException or IOException) { SetStatus("Could not change startup setting: " + ex.Message); }
        }, start, "Opens in safe mode with sharing stopped, so nothing is routed until you choose Start.");

        var backup = Card(title: "Backup and reset");
        var row = Row(backup);
        Action("Export settings...", () => { var d = new Microsoft.Win32.SaveFileDialog { Filter = "JSON configuration|*.json", FileName = "KeyMate-settings.json" }; if (d.ShowDialog(this) == true) { store.Export(config, d.FileName); SetStatus("Settings exported. No typed content is included."); } }, row);
        Action("Import settings...", () => { var d = new Microsoft.Win32.OpenFileDialog { Filter = "JSON configuration|*.json" }; if (d.ShowDialog(this) == true) { var loaded = store.Import(d.FileName); Pause("Settings imported; shared desktop stopped."); config = loaded; engine = new(config); PushMaps(); ApplyTheme(); } }, row);
        Action("Restore defaults", () =>
        {
            if (MessageBox.Show(this, "Reset KeyMate people, colors and device assignments? Windows input settings are not changed.", "Restore defaults", MessageBoxButton.YesNo, MessageBoxImage.Warning) != MessageBoxResult.Yes) return;
            Pause("Defaults restored."); config = store.Reset(); engine = new(config); routing = new RoutingSettings(); SaveRouting(); PushMaps(); ApplyTheme();
        }, row, ButtonKind.Danger);

        ShortcutsCard();

        var privacy = Card(title: "Privacy");
        Muted("Everything stays on this PC: no account, telemetry, cloud service, input logs or clipboard history. Settings are stored in your Windows profile under %LOCALAPPDATA%\\KeyMate. No administrator rights or drivers are needed.", privacy);
        SdkCard(privacy);
    }
}
