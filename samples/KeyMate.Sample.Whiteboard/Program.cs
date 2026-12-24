using System;
using System.Collections.Generic;
using System.Linq;
using System.Text;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Shapes;
using System.Windows.Threading;
using KeyMate.Sdk;

namespace KeyMate.Sample.Whiteboard;

/// <summary>
/// KeyMate-aware sample: a shared whiteboard where every KeyMate user has their own cursor, their own pen stroke in
/// progress and their own text caret — all at the same time in one window. Drag to draw, click to place a caret and
/// type, Backspace/Enter/Escape edit the note, Ctrl+Z undoes that user's last item, right-click removes that user's
/// item under the pointer. Without KeyMate (or while its routing is off) the board works with the ordinary mouse and
/// keyboard as a single "Local" user.
/// </summary>
public static class Program
{
    [STAThread]
    public static int Main()
    {
        var app = new Application { ShutdownMode = ShutdownMode.OnMainWindowClose };
        return app.Run(new BoardWindow());
    }
}

public sealed class BoardWindow : Window
{
    const string LocalUser = "local";
    const double ClickSlop = 4; // device-independent px: a press/release closer than this is a click, not a stroke

    readonly Canvas board = new() { Background = new SolidColorBrush(Color.FromRgb(0xFB, 0xFA, 0xF7)), ClipToBounds = true, Focusable = true };
    readonly Canvas overlay = new() { IsHitTestVisible = false };
    readonly TextBlock status = new() { Margin = new Thickness(12, 6, 12, 6), VerticalAlignment = VerticalAlignment.Center, Foreground = new SolidColorBrush(Color.FromRgb(0x44, 0x44, 0x44)) };
    readonly StackPanel legend = new() { Orientation = Orientation.Horizontal, Margin = new Thickness(6, 0, 6, 0) };
    readonly Dictionary<string, Participant> people = new(StringComparer.Ordinal);
    readonly List<Item> items = new();
    readonly DispatcherTimer blink = new() { Interval = TimeSpan.FromMilliseconds(530) };
    readonly KeyMateClient keymate;

    public BoardWindow()
    {
        Title = "KeyMate Whiteboard (sample)";
        Width = 1100; Height = 720;
        var root = new DockPanel();
        var bar = new DockPanel { Background = new SolidColorBrush(Color.FromRgb(0xEE, 0xEC, 0xE6)) };
        var clear = new Button { Content = "Clear board", Margin = new Thickness(6, 4, 8, 4), Padding = new Thickness(10, 2, 10, 2), Focusable = false };
        clear.Click += (_, _) => ClearBoard();
        DockPanel.SetDock(clear, Dock.Right);
        bar.Children.Add(clear);
        DockPanel.SetDock(legend, Dock.Right);
        bar.Children.Add(legend);
        bar.Children.Add(status);
        DockPanel.SetDock(bar, Dock.Bottom);
        root.Children.Add(bar);
        var layers = new Grid();
        layers.Children.Add(board);
        layers.Children.Add(overlay);
        root.Children.Add(layers);
        Content = root;

        // Ordinary input: used only when KeyMate is not delivering per-user input.
        board.MouseLeftButtonDown += (_, e) => { if (Local) { board.Focus(); board.CaptureMouse(); Press(LocalUser, e.GetPosition(board)); } };
        board.MouseMove += (_, e) => { if (Local) Move(LocalUser, e.GetPosition(board), e.LeftButton == MouseButtonState.Pressed); };
        board.MouseLeftButtonUp += (_, e) => { if (Local) { board.ReleaseMouseCapture(); Release(LocalUser, e.GetPosition(board)); } };
        board.MouseRightButtonUp += (_, e) => { if (Local) RemoveAt(LocalUser, e.GetPosition(board)); };
        board.MouseLeave += (_, _) => { if (Local && people.TryGetValue(LocalUser, out var p)) p.Cursor.Visibility = Visibility.Collapsed; };
        TextInput += (_, e) => { if (Local) TypeText(LocalUser, e.Text); };
        PreviewKeyDown += (_, e) => { if (Local && Command(LocalUser, KeyInterop.VirtualKeyFromKey(e.Key == Key.System ? e.SystemKey : e.Key), Keyboard.Modifiers.HasFlag(ModifierKeys.Control))) e.Handled = true; };

        keymate = new KeyMateClient(new KeyMateClientOptions { AppName = "KeyMate Whiteboard sample", ClaimInput = true });
        keymate.ConnectionChanged += _ => Refresh();
        keymate.RoutingChanged += _ => Refresh();
        keymate.UsersChanged += _ => SyncUsers();
        keymate.FocusChanged += (_, _) => RefreshLegend();
        keymate.PointerMoved += p => { if (!Local) Move(p.User, FromScreen(p.X, p.Y), (p.Buttons & 1) != 0); };
        keymate.PointerLeft += id => { if (people.TryGetValue(id, out var p)) { p.Cursor.Visibility = Visibility.Collapsed; } };
        keymate.ButtonChanged += b =>
        {
            if (Local) return;
            var at = FromScreen(b.X, b.Y);
            if (b.Button == KeyMateButton.Left) { if (b.Down) Press(b.User, at); else Release(b.User, at); }
            else if (b.Button == KeyMateButton.Right && !b.Down) RemoveAt(b.User, at);
        };
        keymate.Key += k =>
        {
            if (Local || !k.Down) return;
            if (k.Text is not null) TypeText(k.User, k.Text); // KeyMate gives text only for real characters (incl. AltGr), never for Ctrl/Alt shortcuts
            else Command(k.User, k.Vk, k.Modifiers.HasFlag(KeyMateModifiers.Control));
        };
        keymate.Start();

        blink.Tick += (_, _) => { foreach (var p in people.Values) p.CaretOn = !p.CaretOn; UpdateCarets(); };
        blink.Start();
        Closed += (_, _) => { blink.Stop(); keymate.Dispose(); };
        Loaded += (_, _) => { Refresh(); board.Focus(); };
    }

    /// <summary>True when input comes from the ordinary mouse/keyboard (KeyMate absent or not routing).</summary>
    bool Local => !keymate.IsConnected || !keymate.RoutingActive;

    Point FromScreen(double x, double y)
    {
        try { return board.PointFromScreen(new Point(x, y)); } // physical px → board DIPs (per-monitor DPI aware)
        catch (InvalidOperationException) { return new Point(double.NaN, double.NaN); }
    }

    // ------------------------------------------------------------------ participants

    sealed class Participant
    {
        public required string Id;
        public required string Name;
        public required Color Color;
        public required Canvas Cursor;
        public required Rectangle Caret;
        public Polyline? Stroke;
        public Point PressAt;
        public bool Pressed, CaretOn = true;
        public Item? Note; // the note this user is typing into
        public Point CaretAnchor = new(double.NaN, double.NaN);
    }

    sealed class Item
    {
        public required string Owner;
        public required FrameworkElement Visual;
        public StringBuilder? Text;
    }

    Participant Person(string id)
    {
        if (people.TryGetValue(id, out var p)) return p;
        var user = keymate.FindUser(id);
        var color = ParseColor(user?.Color) ?? Color.FromRgb(0x16, 0x8B, 0xFF);
        var name = user?.Name ?? (id == LocalUser ? "You" : id);
        p = new Participant { Id = id, Name = name, Color = color, Cursor = MakeCursor(name, color), Caret = new Rectangle { Width = 2, Height = 22, Fill = new SolidColorBrush(color), Visibility = Visibility.Collapsed } };
        overlay.Children.Add(p.Caret);
        overlay.Children.Add(p.Cursor);
        people[id] = p;
        RefreshLegend();
        return p;
    }

    static Canvas MakeCursor(string name, Color color)
    {
        var brush = new SolidColorBrush(color);
        var arrow = new Path
        {
            Data = Geometry.Parse("M0,0 L0,17 L4.5,13 L7.5,20 L10,19 L7,12 L13,12 Z"),
            Fill = brush, Stroke = Brushes.White, StrokeThickness = 1.2,
        };
        var label = new Border
        {
            Background = brush, CornerRadius = new CornerRadius(3), Padding = new Thickness(5, 1, 5, 1),
            Child = new TextBlock { Text = name, Foreground = Brushes.White, FontSize = 11, FontWeight = FontWeights.SemiBold },
        };
        Canvas.SetLeft(label, 14); Canvas.SetTop(label, 16);
        var c = new Canvas { Visibility = Visibility.Collapsed };
        c.Children.Add(arrow);
        c.Children.Add(label);
        return c;
    }

    static Color? ParseColor(string? hex)
    {
        try { return hex is { Length: 7 } && hex[0] == '#' ? (Color)ColorConverter.ConvertFromString(hex) : null; }
        catch (FormatException) { return null; }
    }

    void SyncUsers()
    {
        foreach (var u in keymate.Users)
        {
            if (!people.TryGetValue(u.Id, out var p)) continue;
            var color = ParseColor(u.Color) ?? p.Color;
            if (p.Name == u.Name && p.Color == color) continue;
            // Profile renamed/recoloured: rebuild the cursor, keep the user's work.
            overlay.Children.Remove(p.Cursor);
            p.Name = u.Name; p.Color = color;
            p.Cursor = MakeCursor(u.Name, color);
            p.Caret.Fill = new SolidColorBrush(color);
            overlay.Children.Add(p.Cursor);
        }
        foreach (var gone in people.Keys.Where(id => id != LocalUser && keymate.FindUser(id) is null).ToArray()) Forget(gone);
        RefreshLegend();
    }

    void Forget(string id)
    {
        if (!people.Remove(id, out var p)) return;
        if (p.Stroke is not null) FinishStroke(p);
        overlay.Children.Remove(p.Cursor);
        overlay.Children.Remove(p.Caret);
    }

    // ------------------------------------------------------------------ pointer

    void Move(string id, Point at, bool leftHeld)
    {
        if (double.IsNaN(at.X)) return;
        var p = Person(id);
        Canvas.SetLeft(p.Cursor, at.X); Canvas.SetTop(p.Cursor, at.Y);
        p.Cursor.Visibility = Visibility.Visible;
        if (!p.Pressed || !leftHeld) return;
        if (p.Stroke is null)
        {
            if ((at - p.PressAt).Length < ClickSlop) return;
            p.Stroke = new Polyline { Stroke = new SolidColorBrush(p.Color), StrokeThickness = 3, StrokeLineJoin = PenLineJoin.Round, StrokeStartLineCap = PenLineCap.Round, StrokeEndLineCap = PenLineCap.Round };
            p.Stroke.Points.Add(p.PressAt);
            board.Children.Add(p.Stroke);
        }
        p.Stroke.Points.Add(at);
    }

    void Press(string id, Point at)
    {
        if (double.IsNaN(at.X)) return;
        var p = Person(id);
        p.Pressed = true; p.PressAt = at;
        Move(id, at, false);
    }

    void Release(string id, Point at)
    {
        if (!people.TryGetValue(id, out var p) || !p.Pressed) return;
        p.Pressed = false;
        if (p.Stroke is not null) { if (!double.IsNaN(at.X)) p.Stroke.Points.Add(at); FinishStroke(p); return; }
        // A click: put this user's caret there (into the note under the pointer, or a new note).
        var hit = NoteAt(p.PressAt);
        p.Note = hit;
        p.CaretAnchor = hit is null ? p.PressAt : new Point(double.NaN, double.NaN);
        p.CaretOn = true;
        UpdateCarets();
    }

    void FinishStroke(Participant p)
    {
        if (p.Stroke is null) return;
        items.Add(new Item { Owner = p.Id, Visual = p.Stroke });
        p.Stroke = null;
    }

    Item? NoteAt(Point at) => items.LastOrDefault(i => i.Text is not null && Bounds(i.Visual).Contains(at));

    static Rect Bounds(FrameworkElement e)
    {
        double x = Canvas.GetLeft(e), y = Canvas.GetTop(e);
        return new Rect(double.IsNaN(x) ? 0 : x, double.IsNaN(y) ? 0 : y, Math.Max(e.ActualWidth, 8), Math.Max(e.ActualHeight, 8));
    }

    void RemoveAt(string id, Point at)
    {
        if (double.IsNaN(at.X)) return;
        var target = items.LastOrDefault(i => i.Owner == id && (i.Text is not null ? Bounds(i.Visual).Contains(at) : NearStroke((Polyline)i.Visual, at)));
        if (target is not null) Remove(target);
    }

    static bool NearStroke(Polyline line, Point at) => line.Points.Any(pt => (pt - at).Length < 8);

    void Remove(Item item)
    {
        items.Remove(item);
        board.Children.Remove(item.Visual);
        foreach (var p in people.Values.Where(p => p.Note == item)) { p.Note = null; p.CaretAnchor = new Point(double.NaN, double.NaN); }
        UpdateCarets();
    }

    // ------------------------------------------------------------------ keyboard (per user)

    void TypeText(string id, string text)
    {
        var clean = new string(text.Where(c => !char.IsControl(c)).ToArray());
        if (clean.Length == 0) return;
        var p = Person(id);
        var note = p.Note ?? StartNote(p);
        if (note is null) return;
        note.Text!.Append(clean);
        Render(note);
    }

    Item? StartNote(Participant p)
    {
        var at = p.CaretAnchor;
        if (double.IsNaN(at.X))
        {
            if (p.Cursor.Visibility != Visibility.Visible) return null; // no caret yet: click somewhere first
            at = new Point(Canvas.GetLeft(p.Cursor), Canvas.GetTop(p.Cursor));
        }
        var block = new TextBlock { FontSize = 18, Foreground = new SolidColorBrush(p.Color), FontFamily = new FontFamily("Segoe UI"), MinWidth = 4, MinHeight = 24 };
        Canvas.SetLeft(block, at.X); Canvas.SetTop(block, at.Y - 12);
        board.Children.Add(block);
        var note = new Item { Owner = p.Id, Visual = block, Text = new StringBuilder() };
        items.Add(note);
        p.Note = note;
        p.CaretAnchor = new Point(double.NaN, double.NaN);
        return note;
    }

    /// <summary>Non-text keys. Returns true when the key was used.</summary>
    bool Command(string id, int vk, bool ctrl)
    {
        var p = Person(id);
        switch (vk)
        {
            case 0x08 when p.Note?.Text is { Length: > 0 } t: // Backspace
                t.Length--;
                if (char.IsHighSurrogate(t.Length > 0 ? t[^1] : 'a')) t.Length--;
                Render(p.Note);
                return true;
            case 0x0D when p.Note is not null: // Enter
                p.Note.Text!.Append('\n');
                Render(p.Note);
                return true;
            case 0x1B: // Escape: put the caret down
                if (p.Note is { Text.Length: 0 } empty) Remove(empty);
                p.Note = null; p.CaretAnchor = new Point(double.NaN, double.NaN);
                UpdateCarets();
                return true;
            case 0x5A when ctrl: // Ctrl+Z: undo this user's own last item only
                var last = items.LastOrDefault(i => i.Owner == id);
                if (last is not null) Remove(last);
                return true;
        }
        return false;
    }

    void Render(Item note)
    {
        ((TextBlock)note.Visual).Text = note.Text!.ToString();
        note.Visual.UpdateLayout();
        UpdateCarets();
    }

    void UpdateCarets()
    {
        foreach (var p in people.Values)
        {
            Point? at = null;
            if (p.Note is { } note)
            {
                var block = (TextBlock)note.Visual;
                block.UpdateLayout();
                var lines = (note.Text!.ToString()).Split('\n');
                var ft = new FormattedText(lines[^1], System.Globalization.CultureInfo.CurrentCulture, FlowDirection.LeftToRight,
                    new Typeface(block.FontFamily, block.FontStyle, block.FontWeight, block.FontStretch), block.FontSize, Brushes.Black, VisualTreeHelper.GetDpi(block).PixelsPerDip);
                double lineHeight = block.FontSize * block.FontFamily.LineSpacing;
                at = new Point(Canvas.GetLeft(block) + ft.WidthIncludingTrailingWhitespace + 1, Canvas.GetTop(block) + (lines.Length - 1) * lineHeight);
                p.Caret.Height = lineHeight;
            }
            else if (!double.IsNaN(p.CaretAnchor.X)) { at = new Point(p.CaretAnchor.X, p.CaretAnchor.Y - 12); p.Caret.Height = 24; }
            p.Caret.Visibility = at is not null && p.CaretOn ? Visibility.Visible : Visibility.Hidden;
            if (at is { } a) { Canvas.SetLeft(p.Caret, a.X); Canvas.SetTop(p.Caret, a.Y); }
        }
    }

    void ClearBoard()
    {
        foreach (var i in items.ToArray()) Remove(i);
        foreach (var p in people.Values) { if (p.Stroke is not null) { board.Children.Remove(p.Stroke); p.Stroke = null; } p.Pressed = false; }
    }

    // ------------------------------------------------------------------ status

    void Refresh()
    {
        if (Local)
        {
            // Switching to ordinary input: hide KeyMate users' cursors; their notes stay.
            foreach (var p in people.Values.Where(p => p.Id != LocalUser)) { p.Cursor.Visibility = Visibility.Collapsed; p.Pressed = false; FinishStroke(p); }
        }
        else if (people.TryGetValue(LocalUser, out var local)) local.Cursor.Visibility = Visibility.Collapsed;
        board.Cursor = Local ? Cursors.Pen : Cursors.None; // with KeyMate every user (including the system pointer's owner) gets a drawn cursor
        status.Text = !keymate.IsConnected
            ? (keymate.LastDenial is { } why ? "KeyMate refused the connection: " + why + " — using this PC's mouse and keyboard." : "KeyMate is not running — using this PC's mouse and keyboard. Start KeyMate and enable the SDK to collaborate.")
            : keymate.RoutingActive
                ? "Connected to KeyMate — every user has their own cursor, pen and caret here. Click to type, drag to draw, Ctrl+Z undoes your own last item."
                : "Connected to KeyMate — start shared-desktop routing to let everyone use this board at once.";
        RefreshLegend();
    }

    void RefreshLegend()
    {
        legend.Children.Clear();
        if (Local) return;
        foreach (var u in keymate.Users)
        {
            var color = ParseColor(u.Color) ?? Colors.Gray;
            bool typing = keymate.FocusedUsers.Contains(u.Id);
            var chip = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(6, 0, 6, 0), VerticalAlignment = VerticalAlignment.Center, ToolTip = typing ? u.Name + "'s keyboard types here" : u.Name + "'s keyboard is in another app" };
            chip.Children.Add(new Ellipse { Width = 10, Height = 10, Fill = new SolidColorBrush(color), Margin = new Thickness(0, 0, 5, 0) });
            chip.Children.Add(new TextBlock { Text = u.Name + (typing ? " ⌨" : ""), VerticalAlignment = VerticalAlignment.Center });
            legend.Children.Add(chip);
        }
    }
}
