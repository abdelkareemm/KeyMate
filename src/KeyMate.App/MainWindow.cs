using System.Diagnostics;
using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Shapes;
using System.Windows.Threading;
using KeyMate.Core;
using KeyMate.Windows;
using Microsoft.Win32;
using Button = System.Windows.Controls.Button;
using Orientation = System.Windows.Controls.Orientation;
using HorizontalAlignment = System.Windows.HorizontalAlignment;
using Path = System.IO.Path;
using InputDevice = KeyMate.Windows.InputDevice;

namespace KeyMate.App;

public sealed partial class MainWindow : Window
{
    /// <summary>The live input host, so process-level crash handlers can restore input without touching the UI.</summary>
    public static InputHost? CurrentHost { get; private set; }

    /// <summary>Test hook: keeps config.json/routing.json out of the real profile (tests/KeyMate.App.Tests).</summary>
    internal static string? DataDirectoryOverride { get; set; }
    readonly string dataDir = DataDirectoryOverride ?? Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "KeyMate");
    readonly string routingPath;
    readonly ConfigStore store;
    KeyMateConfig config;
    InputEngine engine;
    RoutingSettings routing;
    readonly InputHost host;
    readonly CursorOverlay overlay = new();
    readonly DispatcherTimer frame = new(DispatcherPriority.Render) { Interval = TimeSpan.FromMilliseconds(16) };
    readonly DispatcherTimer uiTick = new() { Interval = TimeSpan.FromMilliseconds(100) };
    readonly DispatcherTimer heartbeat = new() { Interval = TimeSpan.FromSeconds(2) };
    readonly DispatcherTimer saveDebounce = new() { Interval = TimeSpan.FromMilliseconds(450) };
    readonly StackPanel content = new() { Margin = new Thickness(36, 8, 36, 36), MaxWidth = 1040, HorizontalAlignment = HorizontalAlignment.Stretch };
    readonly ScrollViewer scroll = new() { VerticalScrollBarVisibility = ScrollBarVisibility.Auto, HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled, Focusable = false };
    readonly TextBlock pageTitle = new() { FontSize = 26, FontWeight = FontWeights.SemiBold };
    readonly TextBlock statusText = new() { TextWrapping = TextWrapping.Wrap, FontSize = 12.5, VerticalAlignment = VerticalAlignment.Center };
    readonly ListBox navigation = new() { BorderThickness = new Thickness(0), Background = Brushes.Transparent, Padding = new Thickness(8, 0, 8, 0) };
    readonly System.Windows.Forms.NotifyIcon tray;
    readonly System.Windows.Forms.ToolStripMenuItem trayToggle;
    readonly List<Action> live = new();
    readonly Dictionary<string, string> ownership = new();
    readonly Dictionary<string, long> activity = new(StringComparer.OrdinalIgnoreCase);
    readonly Dictionary<string, (double X, double Y, int Buttons, int Version)> drawn = new();
    // Presentation mode: last ink point per user while the primary button is held.
    readonly Dictionary<string, (double X, double Y)> ink = new();
    readonly Stopwatch uptime = Stopwatch.StartNew();
    readonly List<double> latency = new();
    // §15 conflict arbitration and §18 clipboard policy (configured on the Collaboration page, persisted in config.json).
    ConflictArbiter conflicts = new();
    readonly ClipboardBroker clipboard = new();
    readonly PresentationLayer presentation = new();
    /// <summary>Local named-pipe SDK for KeyMate-aware apps (per-user input); opt-in via <see cref="RoutingSettings.SdkEnabled"/>.</summary>
    readonly SdkServer sdk = new();
    /// <summary>Theme forced from the command line (e.g. <c>--capture dir --theme Light</c>); never saved.</summary>
    public static string? ThemeOverride { get; set; }
    readonly bool safeMode;
    CollaborationSurface? collaboration;
    Border? headerPill; TextBlock? headerPillText; Ellipse? headerPillDot; Button? headerAction;
    bool active, closing, identifying, localSuppression, renderPending;
    string? identifyUser, identifyKind;
    long events, routed, unattributed;
    int overlayVersion, statsAge;
    PointerSnapshot[] snapshot = Array.Empty<PointerSnapshot>();
    RouterStats? stats;
    string? lastFailOpen; DateTimeOffset? lastFailOpenTime;
    string lastStatus = "Paused. Windows input works normally.";
    string currentPage = "Overview";
    string heartbeatPath = "";
    static readonly string[] Pages = { "Overview", "Users", "Devices", "Workspaces", "Applications", "Collaboration", "Diagnostics", "Settings" };
    static readonly Dictionary<string, string> PageGlyphs = new() { ["Overview"] = "\uE80F", ["Users"] = "\uE716", ["Devices"] = "\uE765", ["Workspaces"] = "\uE7F4", ["Applications"] = "\uE71D", ["Collaboration"] = "\uEDC6", ["Diagnostics"] = "\uE9D9", ["Settings"] = "\uE713" };

    public MainWindow(bool safe)
    {
        safeMode = safe;
        store = new ConfigStore(Path.Combine(dataDir, "config.json"));
        config = store.Load(); engine = new InputEngine(config);
        routingPath = Path.Combine(dataDir, "routing.json");
        routing = RoutingSettings.Load(routingPath, out var routingProblem);
        ApplyCollaborationPolicy();
        host = new InputHost(Dispatcher); CurrentHost = host;
        sdk.Status += s => Dispatcher.BeginInvoke(() => SetStatus(s)); // connection lines only, never input
        sdk.ClientsChanged += () => Dispatcher.BeginInvoke(() => { if (currentPage == "Diagnostics" && !closing) ShowPage("Diagnostics"); });
        PublishSdkUsers();
        if (routing.SdkEnabled && !safe) StartSdk();

        Title = "KeyMate"; Width = 1180; Height = 820; MinWidth = 880; MinHeight = 620;
        FontFamily = new FontFamily("Segoe UI Variable Text, Segoe UI"); FontSize = 14;
        UseLayoutRounding = true; TextOptions.SetTextFormattingMode(this, TextFormattingMode.Display);
        P = ResolvePalette(); BuildStyles();
        BuildChrome();

        tray = new System.Windows.Forms.NotifyIcon { Icon = System.Drawing.SystemIcons.Application, Text = "KeyMate (paused)", Visible = true };
        var menu = new System.Windows.Forms.ContextMenuStrip();
        menu.Items.Add("Open KeyMate", null, (_, _) => Dispatcher.Invoke(ShowFromTray));
        trayToggle = new System.Windows.Forms.ToolStripMenuItem("Start shared desktop", null, (_, _) => Dispatcher.Invoke(() => { if (active) Pause("Shared desktop stopped from the tray."); else StartSharing(); }));
        menu.Items.Add(trayToggle);
        var modes = new System.Windows.Forms.ToolStripMenuItem("Operating mode");
        foreach (var mode in Enum.GetValues<OperatingMode>()) { var selected = mode; modes.DropDownItems.Add(ModeName(mode), null, (_, _) => Dispatcher.Invoke(() => SetMode(selected))); }
        menu.Items.Add(modes);
        menu.Items.Add("Clear annotations", null, (_, _) => Dispatcher.Invoke(ClearAnnotations));
        menu.Items.Add("Users and devices", null, (_, _) => Dispatcher.Invoke(() => { ShowFromTray(); Navigate("Users"); }));
        menu.Items.Add(new System.Windows.Forms.ToolStripSeparator());
        menu.Items.Add("Emergency restore (Ctrl+Alt+F11)", null, (_, _) => Dispatcher.Invoke(() => Pause("Emergency restore complete. Normal Windows input restored.")));
        menu.Items.Add("Exit KeyMate", null, (_, _) => Dispatcher.Invoke(Close));
        tray.ContextMenuStrip = menu;
        tray.DoubleClick += (_, _) => Dispatcher.Invoke(ShowFromTray);

        host.Packets += OnPackets;
        host.DevicesChanged += OnDevicesChanged;
        host.Status += SetStatus;
        host.FailedOpen += OnFailedOpen;
        host.EmergencyStop += () => Pause("Emergency shortcut pressed. Shared desktop stopped and every held key, button and cursor released.");

        frame.Tick += (_, _) => RenderFrame(); frame.Start();
        uiTick.Tick += (_, _) => LiveTick(); uiTick.Start();
        saveDebounce.Tick += (_, _) => { saveDebounce.Stop(); Save(quiet: true); };
        heartbeat.Tick += (_, _) =>
        {
            try { File.WriteAllText(heartbeatPath, DateTimeOffset.UtcNow.ToUnixTimeMilliseconds().ToString()); }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { Pause("Recovery heartbeat unavailable; shared desktop stopped."); }
        };
        SourceInitialized += (_, _) =>
        {
            ApplyTitleBar(this);
            host.Start();
            if (host.StartError is { } error) SetStatus("Input service could not start (" + error + "). Normal Windows input remains active.");
            PushMaps();
            StartWatchdog();
            SystemEvents.PowerModeChanged += PowerChanged;
            SystemEvents.SessionSwitch += SessionChanged;
            SystemEvents.DisplaySettingsChanged += DisplayChanged;
            SystemEvents.UserPreferenceChanged += PreferenceChanged;
        };
        Deactivated += (_, _) => UpdateLocalSuppression(); Activated += (_, _) => UpdateLocalSuppression();
        StateChanged += (_, _) => { if (WindowState == WindowState.Minimized && active) Hide(); };
        Closing += (_, _) => Cleanup();
        KeyboardShortcut(Key.F5, ModifierKeys.None, () => ShowPage(currentPage));
        for (int i = 0; i < Pages.Length && i < 9; i++) { var page = Pages[i]; KeyboardShortcut(Key.D1 + i, ModifierKeys.Control, () => Navigate(page)); }

        Navigate("Overview");
        if (safe) SetStatus("Safe mode. Shared desktop is stopped; review devices before starting.");
        else if (store.LastRecoveryMessage is { Length: > 0 } message) SetStatus(message);
        if (routingProblem is not null) SetStatus(routingProblem);
    }

    // ------------------------------------------------------------ chrome

    void BuildChrome()
    {
        Background = Brush(P.Background); Foreground = Brush(P.Text);
        Resources.Clear();
        Resources[SystemColors.ControlBrushKey] = Brush(P.Surface);
        Resources[SystemColors.WindowBrushKey] = Brush(P.Surface);
        Resources[SystemColors.ControlTextBrushKey] = Brush(P.Text);
        Resources[SystemColors.WindowTextBrushKey] = Brush(P.Text);
        Resources[SystemColors.HighlightBrushKey] = Brush(P.Accent);
        Resources[SystemColors.HighlightTextBrushKey] = Brush(P.OnAccent);
        Resources[SystemColors.InactiveSelectionHighlightBrushKey] = Brush(P.Hover);
        Resources[SystemColors.InactiveSelectionHighlightTextBrushKey] = Brush(P.Text);
        Resources[SystemColors.GrayTextBrushKey] = Brush(P.Muted);
        var textBox = new Style(typeof(System.Windows.Controls.TextBox));
        textBox.Setters.Add(new Setter(Control.BackgroundProperty, Brush(P.Surface)));
        textBox.Setters.Add(new Setter(Control.ForegroundProperty, Brush(P.Text)));
        textBox.Setters.Add(new Setter(Control.BorderBrushProperty, Brush(P.Stroke)));
        textBox.Setters.Add(new Setter(System.Windows.Controls.TextBox.CaretBrushProperty, Brush(P.Text)));
        Resources[typeof(System.Windows.Controls.TextBox)] = textBox;
        var expander = new Style(typeof(Expander)); expander.Setters.Add(new Setter(Control.ForegroundProperty, Brush(P.Text))); Resources[typeof(Expander)] = expander;

        RegisterControlStyles(Resources);

        var grid = new Grid { Background = Brush(P.Background) };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(232) }); grid.ColumnDefinitions.Add(new ColumnDefinition());

        // Navigation rail
        var rail = new DockPanel { Background = Brush(P.Rail), LastChildFill = true };
        var brand = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(22, 24, 12, 22) };
        brand.Children.Add(BrandMark());
        var brandText = new StackPanel { VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(10, 0, 0, 0) };
        brandText.Children.Add(new TextBlock { Text = "KeyMate", FontSize = 19, FontWeight = FontWeights.SemiBold });
        brandText.Children.Add(new TextBlock { Text = "One desktop, many hands", FontSize = 11.5, Foreground = Brush(P.Muted) });
        brand.Children.Add(brandText);
        DockPanel.SetDock(brand, Dock.Top); rail.Children.Add(brand);
        var railFoot = new StackPanel { Margin = new Thickness(22, 10, 16, 18) };
        railFoot.Children.Add(new TextBlock { Text = "Emergency stop", FontSize = 11.5, Foreground = Brush(P.Muted) });
        railFoot.Children.Add(new TextBlock { Text = "Ctrl + Alt + F11", FontSize = 12.5, FontWeight = FontWeights.SemiBold, Margin = new Thickness(0, 2, 0, 0) });
        DockPanel.SetDock(railFoot, Dock.Bottom); rail.Children.Add(railFoot);
        var selected = currentPage;
        navigation.Items.Clear();
        navigation.ItemContainerStyle = navStyle; navigation.Foreground = Brush(P.Text);
        foreach (var page in Pages) navigation.Items.Add(new ListBoxItem { Content = NavContent(PageGlyphs[page], page), Tag = page, Style = navStyle });
        navigation.SelectionChanged -= NavigationChanged; navigation.SelectionChanged += NavigationChanged;
        ScrollViewer.SetHorizontalScrollBarVisibility(navigation, ScrollBarVisibility.Disabled);
        KeyboardNavigation.SetTabNavigation(navigation, KeyboardNavigationMode.Once);
        rail.Children.Add(navigation);
        grid.Children.Add(rail);

        // Main column: header, scrolling content, status bar
        var main = new DockPanel { LastChildFill = true };
        var header = new DockPanel { Margin = new Thickness(36, 26, 36, 16), LastChildFill = true };
        var headerRight = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        headerPill = Pill("Stopped", P.Muted, out var pillText, out var pillDot); headerPillText = pillText; headerPillDot = pillDot;
        headerPill.Margin = new Thickness(0, 0, 12, 0);
        headerRight.Children.Add(headerPill);
        headerAction = new Button { Margin = new Thickness(0), HorizontalAlignment = HorizontalAlignment.Right };
        headerAction.Click += (_, _) => { if (active) Pause("Shared desktop stopped. Windows input works normally."); else StartSharing(); };
        headerRight.Children.Add(headerAction);
        DockPanel.SetDock(headerRight, Dock.Right); header.Children.Add(headerRight);
        header.Children.Add(pageTitle);
        DockPanel.SetDock(header, Dock.Top); main.Children.Add(header);
        var statusBar = new Border { BorderBrush = Brush(P.Stroke), BorderThickness = new Thickness(0, 1, 0, 0), Background = Brush(P.Rail), Padding = new Thickness(36, 8, 36, 9), Child = statusText };
        System.Windows.Automation.AutomationProperties.SetLiveSetting(statusText, System.Windows.Automation.AutomationLiveSetting.Polite);
        statusText.Foreground = Brush(P.Muted); statusText.Text = lastStatus;
        DockPanel.SetDock(statusBar, Dock.Bottom); main.Children.Add(statusBar);
        if (scroll.Parent is Panel oldParent) oldParent.Children.Remove(scroll);
        scroll.Content = content; main.Children.Add(scroll);
        Grid.SetColumn(main, 1); grid.Children.Add(main);
        Content = grid;
        navigation.SelectedIndex = Array.IndexOf(Pages, selected);
        RefreshChrome();
    }

    FrameworkElement BrandMark()
    {
        var canvas = new Canvas { Width = 30, Height = 30 };
        canvas.Children.Add(new Border { Width = 30, Height = 30, CornerRadius = new CornerRadius(8), Background = Brush(P.Accent) });
        void Arrow(double x, double y, Color fill)
        {
            var a = new System.Windows.Shapes.Path { Data = Geometry.Parse("M0,0 L0,13 L3.3,10 L5.5,15 L7.6,14.1 L5.5,9.2 L9.6,9.2 Z"), Fill = Brush(fill), Stroke = Brush(P.Accent), StrokeThickness = 1 };
            Canvas.SetLeft(a, x); Canvas.SetTop(a, y); canvas.Children.Add(a);
        }
        Arrow(7, 6, P.OnAccent); Arrow(14, 10, WithAlpha(P.OnAccent, 170));
        return canvas;
    }

    void NavigationChanged(object sender, SelectionChangedEventArgs e) { if (navigation.SelectedItem is ListBoxItem { Tag: string page }) ShowPage(page); }
    void Navigate(string page) { var i = Array.IndexOf(Pages, page); if (i < 0) return; if (navigation.SelectedIndex == i) ShowPage(page); else navigation.SelectedIndex = i; }

    void ApplyTheme()
    {
        P = ResolvePalette(); BuildStyles(); BuildChrome(); ApplyTitleBar(this); ShowPage(currentPage);
    }

    void PreferenceChanged(object sender, UserPreferenceChangedEventArgs e)
    {
        if (e.Category is UserPreferenceCategory.General or UserPreferenceCategory.Color or UserPreferenceCategory.Accessibility or UserPreferenceCategory.VisualStyle)
            Dispatcher.BeginInvoke(() => { var next = ResolvePalette(); if (next != P) ApplyTheme(); });
    }

    void RefreshChrome()
    {
        if (headerPill is null || headerPillText is null || headerPillDot is null || headerAction is null) return;
        string text; Color tone;
        if (!host.IsRunning && host.StartError is not null) { text = "Input unavailable"; tone = P.Danger; }
        else if (active) { text = "Sharing · " + config.Profiles.Count(p => HasConnectedDevice(p.Id)) + " active"; tone = P.Success; }
        else if (identifying) { text = "Identifying device"; tone = P.Warning; }
        else { text = "Stopped"; tone = P.Muted; }
        headerPillText.Text = text; headerPillDot.Fill = Brush(tone);
        headerAction.Content = active ? "Stop sharing" : "Start shared desktop";
        headerAction.Style = buttonStyles[active ? ButtonKind.Danger : ButtonKind.Primary];
        headerAction.Visibility = currentPage == "Overview" ? Visibility.Collapsed : Visibility.Visible;
        System.Windows.Automation.AutomationProperties.SetName(headerPill, "Status: " + text);
        if (trayToggle is null || tray is null) return; // chrome is built before the tray exists
        trayToggle.Text = active ? "Stop shared desktop" : "Start shared desktop";
        var trayText = active ? "KeyMate (sharing)" : "KeyMate (stopped)";
        if (tray.Text != trayText) tray.Text = trayText;
    }

    void ShowFromTray() { Show(); if (WindowState == WindowState.Minimized) WindowState = WindowState.Normal; Activate(); }

    // ------------------------------------------------------------ lifecycle

    void StartWatchdog()
    {
        try
        {
            Directory.CreateDirectory(dataDir); heartbeatPath = Path.Combine(dataDir, $"heartbeat-{Environment.ProcessId}.txt");
            File.WriteAllText(heartbeatPath, DateTimeOffset.UtcNow.ToUnixTimeMilliseconds().ToString()); heartbeat.Start();
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { SetStatus("Recovery heartbeat could not be written; shared desktop will not start."); return; }
        var tool = Path.Combine(AppContext.BaseDirectory, "KeyMate.Recovery.exe");
        if (!File.Exists(tool)) { SetStatus("Recovery utility not found next to KeyMate; crash recovery relies on in-process handlers only."); return; }
        try
        {
            var info = new ProcessStartInfo(tool) { UseShellExecute = false, CreateNoWindow = true };
            using var self = Process.GetCurrentProcess();
            foreach (var arg in new[] { "--watch", Environment.ProcessId.ToString(), heartbeatPath, self.StartTime.ToUniversalTime().Ticks.ToString() }) info.ArgumentList.Add(arg);
            Process.Start(info)?.Dispose();
        }
        catch (Exception ex) { SetStatus("Watchdog could not start: " + ex.GetType().Name); }
    }

    void Cleanup()
    {
        if (closing) return; closing = true;
        try { Pause("Closing."); } catch (Exception) { }
        frame.Stop(); uiTick.Stop(); heartbeat.Stop();
        try { sdk.Dispose(); } catch (Exception) { }
        if (saveDebounce.IsEnabled) { saveDebounce.Stop(); Save(quiet: true); }
        SystemEvents.PowerModeChanged -= PowerChanged; SystemEvents.SessionSwitch -= SessionChanged;
        SystemEvents.DisplaySettingsChanged -= DisplayChanged; SystemEvents.UserPreferenceChanged -= PreferenceChanged;
        host.Dispose(); CurrentHost = null;
        overlay.Dispose(); presentation.Dispose(); tray.Visible = false; tray.Dispose();
        try { if (File.Exists(heartbeatPath)) File.Delete(heartbeatPath); } catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { }
    }

    void PowerChanged(object sender, PowerModeChangedEventArgs e) => Dispatcher.BeginInvoke(() => { if (e.Mode == PowerModes.StatusChange) return; Pause("Power state changed; shared desktop stopped. Start again when ready."); host.RefreshDevices(); });
    void SessionChanged(object sender, SessionSwitchEventArgs e) => Dispatcher.BeginInvoke(() => Pause("Windows session changed; shared desktop stopped."));
    void DisplayChanged(object? sender, EventArgs e) => Dispatcher.BeginInvoke(() =>
    {
        if (active) Pause("Display layout changed; shared desktop stopped. Start again to use the new layout.");
        ReconcileLayout();
        presentation.Reposition();
        drawn.Clear(); if (currentPage is "Workspaces" or "Overview") ShowPage(currentPage);
    });

    bool HasConnectedDevice(string userId) => host.Devices.Any(d => d.Connected && config.Assignments.TryGetValue(d.Id, out var u) && u == userId);

    /// <summary>Publishes the device-owner and sensitivity maps to the input thread (atomic immutable swap).</summary>
    void PushMaps()
    {
        var allowed = config.Profiles.Where(p => p.AllowInput).Select(p => p.Id).ToHashSet();
        host.UpdateMaps(
            config.Assignments.Where(a => allowed.Contains(a.Value)).ToArray(),
            config.Profiles.Select(p => new KeyValuePair<string, double>(p.Id, p.Sensitivity)).ToArray());
    }

    RouterOptions CurrentOptions()
    {
        var options = routing.ToOptions(config.Mode, config.Profiles.Select(p => p.Id));
        // Windows claimed by a KeyMate-aware app get their input through the SDK, not posted background input.
        if (routing.SdkEnabled) options = options with { ClaimedWindow = sdk.IsClaimed };
        // While the Collaboration surface owns raw keyboard input locally, do not also route keys natively.
        return localSuppression ? options with { RouteKeyboard = false } : options;
    }

    void StartSharing()
    {
        if (active) return;
        if (!host.IsRunning) { SetStatus("Cannot start: the input service is unavailable (" + (host.StartError ?? "not started") + ")."); return; }
        if (!host.RouterAvailable) { SetStatus("Cannot start: the shared desktop router failed to initialize. See Diagnostics."); return; }
        if (!host.EmergencyShortcutRegistered) { SetStatus("Cannot start: Ctrl+Alt+F11 is taken by another program, so there would be no emergency stop. Close the conflicting utility and restart KeyMate."); return; }
        if (heartbeatPath.Length == 0 || !heartbeat.IsEnabled) { SetStatus("Cannot start: the recovery heartbeat is not running."); return; }
        if (!host.Devices.Any(d => d.Connected && config.Assignments.TryGetValue(d.Id, out var u) && config.Profiles.Any(p => p.Id == u && p.AllowInput)))
        {
            SetStatus("Assign at least one connected mouse or keyboard to a user first.");
            Navigate("Devices"); return;
        }
        identifying = false;
        PushMaps();
        if (!host.StartRouting(CurrentOptions())) { SetStatus("Shared desktop could not start. Normal input was kept. " + (lastFailOpen ?? "See Diagnostics.")); RefreshChrome(); return; }
        active = true; engine.Reset(); drawn.Clear(); lastFailOpen = null;
        ApplyWorkspaceBounds();
        SpreadPointers();
        SetStatus("Shared desktop is on. Each person's mouse moves their own pointer; each keyboard types where its person last clicked. Ctrl+Alt+F11 stops everything.");
        UpdateLocalSuppression(); RefreshChrome();
        if (currentPage == "Overview") ShowPage("Overview");
    }

    /// <summary>Places each user's pointer on a distinct spot of the primary monitor so pointers never start stacked.</summary>
    void SpreadPointers()
    {
        var users = config.Profiles.Where(p => p.AllowInput && HasConnectedDevice(p.Id)).ToArray();
        if (users.Length == 0) return;
        var screen = System.Windows.Forms.Screen.PrimaryScreen?.Bounds ?? DesktopWindows.GetVirtualBounds();
        for (int i = 0; i < users.Length; i++)
        {
            var x = screen.Left + screen.Width * (i + 1) / (users.Length + 1.0);
            var y = screen.Top + screen.Height / 2.0;
            if (users[i].RestrictToWorkspace && users[i].Workspace is { } w) (x, y) = (w.X + w.Width / 2, w.Y + w.Height / 2);
            host.PlaceUser(users[i].Id, x, y);
        }
    }

    public void Pause(string reason)
    {
        var wasActive = active;
        try { host.StopRouting(); } catch (Exception) { SystemCursors.Restore(); }
        active = false; identifying = false; identifyUser = null;
        engine.Reset(); collaboration?.ReleaseAll(); overlay.HideAll(); overlay.ClearAnnotations(); presentation.Clear(); ink.Clear(); drawn.Clear();
        conflicts.Clear(); clipboard.Clear(); // memory-only: nothing copied through KeyMate outlives a sharing session
        snapshot = Array.Empty<PointerSnapshot>();
        UpdateLocalSuppression(); SetStatus(reason); RefreshChrome();
        if (wasActive && !closing && currentPage == "Overview") ShowPage("Overview");
    }

    void OnFailedOpen(string message)
    {
        lastFailOpen = message; lastFailOpenTime = DateTimeOffset.Now;
        SetStatus("Fail-open: " + message);
        if (active && !host.MouseRoutingActive && !host.KeyboardRoutingActive) Pause("Shared desktop stopped automatically: " + message);
    }

    void SetStatus(string text) { lastStatus = text; statusText.Text = text; }

    void Save(bool quiet = false)
    {
        try
        {
            store.Save(config); overlayVersion++; PushMaps(); PublishSdkUsers();
            if (!quiet) SetStatus("Saved.");
        }
        catch (Exception ex) when (ex is IOException or InvalidDataException or UnauthorizedAccessException or ArgumentException) { SetStatus("Settings not saved: " + ex.Message); }
    }
    /// <summary>Coalesces rapid edits (sliders, typing) into one save; the overlay refreshes immediately.</summary>
    void ScheduleSave() { overlayVersion++; saveDebounce.Stop(); saveDebounce.Start(); }

    void SaveRouting()
    {
        try { routing.Save(routingPath); if (active) host.Configure(CurrentOptions()); overlayVersion++; drawn.Clear(); if (!active) return; overlay.HideAll(); }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { SetStatus("Routing settings not saved: " + ex.Message); }
    }

    void RebuildEngine() { Pause("Users changed; shared desktop stopped."); engine = new InputEngine(config); Save(); }

    void UpdateLocalSuppression()
    {
        var suppress = active && IsActive && currentPage == "Collaboration";
        if (suppress == localSuppression) return;
        try
        {
            host.SetLocalLegacySuppression(suppress); localSuppression = suppress;
            if (active) host.Configure(CurrentOptions());
        }
        catch (Exception) { localSuppression = false; if (active) Pause("Local input registration failed; shared desktop stopped."); }
    }

    // ------------------------------------------------------------ input from the input thread (already on the UI thread, batched)

    void OnPackets(IReadOnlyList<RawInputPacket> packets)
    {
        if (active && sdk.IsRunning)
        {
            sdk.PublishPointers(host.Snapshot());
            sdk.PublishPackets(packets, d => config.Assignments.TryGetValue(d, out var u) && config.Profiles.Any(p => p.Id == u && p.AllowInput) ? u : null);
        }
        var any = false;
        foreach (var p in packets) any |= OnInput(p);
        if (any) renderPending = true;
    }

    void OnDevicesChanged(IReadOnlyList<InputDevice> devices)
    {
        foreach (var d in devices.Where(d => !d.Connected))
        {
            engine.Disconnect(d.Id);
            if (config.Assignments.TryGetValue(d.Id, out var owner)) { collaboration?.ReleaseUser(owner); if (active) host.ReleaseUser(owner); }
        }
        if (active && !devices.Any(d => d.Connected && config.Assignments.ContainsKey(d.Id))) Pause("All assigned devices were disconnected; shared desktop stopped.");
        if (currentPage is "Devices" or "Overview" or "Users") ShowPage(currentPage);
        RefreshChrome();
    }

    bool OnInput(RawInputPacket p)
    {
        events++;
        if (!p.Attributable) { unattributed++; return false; }
        activity[p.DeviceId] = Stopwatch.GetTimestamp();
        if (identifying && identifyUser is not null && MatchesIdentify(p))
        {
            var user = config.Profiles.FirstOrDefault(u => u.Id == identifyUser);
            identifying = false;
            if (user is null) return false;
            engine.Assign(p.DeviceId, user.Id); config.SetupVerified = false; Save(quiet: true);
            var device = host.Devices.FirstOrDefault(d => d.Id == p.DeviceId);
            SetStatus($"{device?.Name ?? "Device"} assigned to {user.DisplayName}. Nothing that was typed was kept.");
            identifyUser = null; RefreshChrome();
            if (currentPage is "Devices" or "Users" or "Overview") ShowPage(currentPage);
            return false;
        }
        if (!active || !config.Assignments.TryGetValue(p.DeviceId, out var userId)) return false;
        var profile = config.Profiles.FirstOrDefault(u => u.Id == userId); if (profile is null || !profile.AllowInput) return false;
        var start = Stopwatch.GetTimestamp();
        if (p.Kind == RawInputKind.Mouse)
        {
            // Positions come from the router snapshot; the engine only tracks buttons for click indicators and the Collaboration surface.
            for (var i = 0; i < 5; i++)
            {
                if ((p.ButtonFlags & (1 << (i * 2))) != 0) { engine.Process(new(p.DeviceId, InputKind.ButtonDown, Code: i + 1, Timestamp: p.Timestamp)); if (CanCollaborate) { SyncPosition(userId); collaboration!.PointerDown(userId, i + 1); } }
                if ((p.ButtonFlags & (2 << (i * 2))) != 0) { engine.Process(new(p.DeviceId, InputKind.ButtonUp, Code: i + 1, Timestamp: p.Timestamp)); if (CanCollaborate) { SyncPosition(userId); collaboration!.PointerUp(userId, i + 1); } }
            }
            if ((p.ButtonFlags & 0x400) != 0 && CanCollaborate) collaboration!.Scroll(userId, p.WheelDelta);
            if (CanCollaborate) { SyncPosition(userId); collaboration!.PointerMove(userId); }
        }
        else if (p.Kind == RawInputKind.Keyboard)
        {
            var up = (p.KeyFlags & 1) != 0;
            engine.Process(new(p.DeviceId, up ? InputKind.KeyUp : InputKind.KeyDown, Code: p.VirtualKey, Timestamp: p.Timestamp));
            if (up && CanCollaborate) collaboration!.KeyUp(userId, p.VirtualKey, p.ScanCode, p.KeyFlags);
            if (!up && !RunShortcut(profile, p.VirtualKey) && CanCollaborate) collaboration!.KeyDown(userId, p.VirtualKey, p.ScanCode);
        }
        routed++;
        if (latency.Count < 100000) latency.Add(Stopwatch.GetElapsedTime(start).TotalMicroseconds);
        return true;
    }

    bool MatchesIdentify(RawInputPacket p) => identifyKind switch
    {
        "Keyboard" => p.Kind == RawInputKind.Keyboard,
        "Mouse" => p.Kind == RawInputKind.Mouse && (p.ButtonFlags != 0 || Math.Abs(p.DeltaX) + Math.Abs(p.DeltaY) > 2 || p.Absolute),
        _ => p.Kind == RawInputKind.Keyboard || (p.Kind == RawInputKind.Mouse && (p.ButtonFlags != 0 || Math.Abs(p.DeltaX) + Math.Abs(p.DeltaY) > 2 || p.Absolute)),
    };

    bool CanCollaborate => collaboration is not null && active && IsActive && currentPage == "Collaboration";

    void SyncPosition(string userId)
    {
        foreach (var s in host.Snapshot()) if (s.UserId == userId) { try { engine.SetPosition(userId, s.X, s.Y); } catch (ArgumentException) { } return; }
    }

    bool RunShortcut(UserProfile p, int key)
    {
        if (p.Shortcuts.Count == 0 || !engine.States.TryGetValue(p.Id, out var s)) return false;
        if (ShortcutNames.Chord(key, s.Keys) is not { } chord) return false;
        var action = p.Shortcuts.FirstOrDefault(e => ShortcutChord.TryParse(e.Key, out var c) && c == chord).Value;
        if (action is null) return false;
        switch (action)
        {
            case "Clear annotations": ClearAnnotations(); return true;
            case "Next presentation tool":
                routing.PresentationTool = RoutingSettings.PresentationTools[(Array.IndexOf(RoutingSettings.PresentationTools, routing.PresentationTool) + 1) % RoutingSettings.PresentationTools.Length];
                SaveRouting(); SetStatus("Presentation tool: " + routing.PresentationTool + "."); return true;
            case "Toggle cursor": p.ShowCursor = !p.ShowCursor; break;
            case "Toggle label": p.ShowLabel = !p.ShowLabel; break;
            case "Toggle boundaries": if (p.Workspace is not null) p.RestrictToWorkspace = !p.RestrictToWorkspace; break;
            case "Collaboration": Navigate("Collaboration"); break;
            default: return false;
        }
        Save(quiet: true); return true;
    }

    // ------------------------------------------------------------ rendering

    void RenderFrame()
    {
        host.Drain();
        sdk.SetRouting(active);
        if (!active) return;
        snapshot = host.Snapshot();
        if (sdk.IsRunning) sdk.PublishPointers(snapshot);
        var hidden = routing.HideSystemCursor;
        foreach (var s in snapshot)
        {
            var profile = config.Profiles.FirstOrDefault(p => p.Id == s.UserId);
            if (profile is not null)
            {
                if (engine.States.TryGetValue(profile.Id, out var state) && (state.X != s.X || state.Y != s.Y)) { try { engine.SetPosition(profile.Id, s.X, s.Y); } catch (ArgumentException) { } }
                // When Windows still shows its own cursor, it already marks the holder's position.
                var visible = profile.ShowCursor && (hidden || !s.HoldsSystemPointer);
                Draw(s, profile.Color, profile.ShowLabel ? profile.DisplayName : "", profile.CursorSize, visible, profile.CursorShape.ToString(), profile.ClickIndicators, profile.Trails);
                if (config.Mode == OperatingMode.Presentation) Ink(s, profile.Color, profile.CursorSize);
            }
            else if (s.UserId == "unassigned")
            {
                var visible = routing.ShowUnassignedPointer && (hidden || !s.HoldsSystemPointer);
                Draw(s, P.Dark ? "#B4B9C4" : "#6B7280", "Unassigned", 26, visible, "Pointer", true, false);
            }
        }
        if (CanCollaborate && renderPending) collaboration!.InvalidateVisual();
        renderPending = false;
    }

    /// <summary>Presentation mode (§5 Mode D): the primary button uses the chosen tool (pen, highlighter, laser, eraser),
    /// the secondary button is always the laser pointer, and the middle button clears every annotation.</summary>
    void Ink(PointerSnapshot s, string color, double size)
    {
        if ((s.Buttons & 4) != 0) { ClearAnnotations(); return; }
        var tool = (s.Buttons & 1) != 0 ? routing.PresentationTool : (s.Buttons & 2) != 0 ? "Laser" : null;
        if (tool is null) { ink.Remove(s.UserId); return; }
        var had = ink.TryGetValue(s.UserId, out var last);
        ink[s.UserId] = (s.X, s.Y);
        switch (tool)
        {
            case "Laser": presentation.Laser(s.UserId, s.X, s.Y, color, Math.Clamp(size / 3, 8, 24)); break;
            case "Eraser": presentation.Erase(s.X, s.Y, Math.Clamp(size, 16, 64)); break;
            default:
                if (had && (last.X != s.X || last.Y != s.Y)) presentation.Stroke(last.X, last.Y, s.X, s.Y, color, tool == "Highlighter" ? 22 : 4, tool == "Highlighter");
                break;
        }
    }

    void ClearAnnotations()
    {
        presentation.Clear(); overlay.ClearAnnotations(); ink.Clear();
        SetStatus("Annotations cleared.");
    }

    void Draw(PointerSnapshot s, string color, string label, double size, bool visible, string shape, bool clicks, bool trails)
    {
        var key = (s.X, s.Y, s.Buttons | (visible ? 1 << 16 : 0), overlayVersion);
        if (drawn.TryGetValue(s.UserId, out var last) && last == key) return;
        drawn[s.UserId] = key;
        overlay.SetCursor(s.UserId, s.X, s.Y, color, label, size, visible, shape, clicks && s.Buttons != 0, trails);
    }

    void LiveTick()
    {
        if (++statsAge >= 10) { statsAge = 0; if (currentPage is "Diagnostics" or "Overview" || active) stats = host.Stats(); }
        if (!active && snapshot.Length == 0 && currentPage is "Diagnostics" or "Users" or "Overview") snapshot = host.Snapshot();
        foreach (var update in live.ToArray()) update();
        RefreshChrome();
    }

    void SetMode(OperatingMode mode) { Pause("Operating mode changed; shared desktop stopped."); config.Mode = mode; Save(); ShowPage(currentPage); }

    static string ModeName(OperatingMode mode) => mode switch
    {
        OperatingMode.SharedDesktop => "Shared desktop",
        OperatingMode.DedicatedWorkspaces => "Dedicated workspaces",
        OperatingMode.IsolatedWorkstations => "Isolated workstations",
        OperatingMode.Presentation => "Presentation",
        _ => mode.ToString(),
    };

    void ShowPage(string page)
    {
        currentPage = page; content.Children.Clear(); live.Clear(); collaboration = null;
        pageTitle.Text = page;
        try
        {
            switch (page)
            {
                case "Overview": Overview(); break; case "Users": Users(); break; case "Devices": Devices(); break;
                case "Workspaces": Workspaces(); break; case "Applications": Applications(); break;
                case "Collaboration": Collaboration(); break; case "Diagnostics": Diagnostics(); break; case "Settings": Settings(); break;
            }
        }
        catch (Exception ex) { LastPageError = ex; Banner("This page could not be built (" + ex.GetType().Name + "). Other pages are unaffected.", P.Danger); }
        UpdateLocalSuppression(); RefreshChrome();
        scroll.ScrollToTop();
    }

    internal Exception? LastPageError { get; private set; }
    internal static IReadOnlyList<string> PageNames => Pages;
    internal KeyMateConfig ConfigForTest => config;
    /// <summary>Builds one page and returns the exception it swallowed, if any (smoke tests).</summary>
    internal Exception? BuildPageForTest(string page) { LastPageError = null; ShowPage(page); content.UpdateLayout(); return LastPageError; }

    /// <summary>Renders every page to PNG files (used for layout verification; no input is started).</summary>
    public void CapturePages(string directory)
    {
        Directory.CreateDirectory(directory);
        var errors = new List<string>();
        foreach (var page in Pages)
        {
            try { CapturePage(directory, page); }
            catch (Exception ex) { errors.Add($"{page}: {ex}"); } // capture mode only: no routing, no user input involved
        }
        var log = Path.Combine(directory, "capture-errors.txt");
        if (errors.Count > 0) File.WriteAllLines(log, errors); else File.Delete(log);
    }

    void CapturePage(string directory, string page)
    {
        {
            Navigate(page);
            UpdateLayout(); Dispatcher.Invoke(() => { }, DispatcherPriority.ContextIdle);
            var root = (FrameworkElement)Content;
            var dpi = VisualTreeHelper.GetDpi(this);
            var bitmap = new System.Windows.Media.Imaging.RenderTargetBitmap((int)(root.ActualWidth * dpi.DpiScaleX), (int)(root.ActualHeight * dpi.DpiScaleY), dpi.PixelsPerInchX, dpi.PixelsPerInchY, PixelFormats.Pbgra32);
            bitmap.Render(root);
            var encoder = new System.Windows.Media.Imaging.PngBitmapEncoder(); encoder.Frames.Add(System.Windows.Media.Imaging.BitmapFrame.Create(bitmap));
            using (var file = File.Create(Path.Combine(directory, page + ".png"))) encoder.Save(file);
            // Whole scrollable page too, so cards below the fold can be reviewed.
            if (scroll.Content is FrameworkElement body && body.ActualHeight > scroll.ViewportHeight + 1)
            {
                var full = new System.Windows.Media.Imaging.RenderTargetBitmap((int)(body.ActualWidth * dpi.DpiScaleX), (int)(body.ActualHeight * dpi.DpiScaleY), dpi.PixelsPerInchX, dpi.PixelsPerInchY, PixelFormats.Pbgra32);
                var visual = new DrawingVisual();
                using (var dc = visual.RenderOpen())
                {
                    dc.DrawRectangle(Brush(P.Background), null, new Rect(0, 0, body.ActualWidth, body.ActualHeight));
                    dc.DrawRectangle(new VisualBrush(body) { Stretch = Stretch.None, AlignmentX = AlignmentX.Left, AlignmentY = AlignmentY.Top }, null, new Rect(0, 0, body.ActualWidth, body.ActualHeight));
                }
                full.Render(visual);
                var fullEncoder = new System.Windows.Media.Imaging.PngBitmapEncoder(); fullEncoder.Frames.Add(System.Windows.Media.Imaging.BitmapFrame.Create(full));
                using var fullFile = File.Create(Path.Combine(directory, page + "-full.png")); fullEncoder.Save(fullFile);
            }
        }
    }
}
