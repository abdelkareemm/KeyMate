using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Threading;
using KeyMate.Windows;

namespace KeyMate.App;

/// <summary>
/// Presentation annotations (§5 Mode D) in physical virtual-desktop pixels: pen and highlighter strokes that stay until
/// cleared or erased, and laser-pointer trails that fade within <see cref="LaserLifetime"/>. Pure data; no UI.
/// </summary>
public sealed class AnnotationModel
{
    public readonly record struct Segment(Point A, Point B, string Color, double Width, bool Highlighter);
    public static readonly TimeSpan LaserLifetime = TimeSpan.FromMilliseconds(700);
    public const int MaxSegments = 20000;
    readonly List<Segment> segments = new();
    readonly Dictionary<string, (string Color, double Size, Queue<(Point P, DateTime Time)> Trail)> lasers = new();

    public IReadOnlyList<Segment> Segments => segments;
    public int LaserCount => lasers.Count;
    public bool IsEmpty => segments.Count == 0 && lasers.Count == 0;

    public void Stroke(Point a, Point b, string color, double width, bool highlighter)
    {
        if (segments.Count >= MaxSegments) segments.RemoveRange(0, segments.Count - MaxSegments + 1);
        segments.Add(new(a, b, color, width, highlighter));
    }

    /// <summary>Removes every segment with a point within <paramref name="radius"/> of <paramref name="at"/>; returns how many.</summary>
    public int Erase(Point at, double radius)
    {
        var r2 = radius * radius;
        return segments.RemoveAll(s => DistanceSquared(at, s.A, s.B) <= r2);
    }

    public void Laser(string userId, Point at, string color, double size, DateTime now)
    {
        if (!lasers.TryGetValue(userId, out var laser)) lasers[userId] = laser = (color, size, new());
        else lasers[userId] = laser = (color, size, laser.Trail);
        laser.Trail.Enqueue((at, now));
        while (laser.Trail.Count > 64) laser.Trail.Dequeue();
    }

    public IEnumerable<(string Color, double Size, IReadOnlyList<(Point P, double Age)> Trail)> Lasers(DateTime now) =>
        lasers.Values.Select(l => (l.Color, l.Size, (IReadOnlyList<(Point, double)>)l.Trail.Select(t => (t.P, (now - t.Time).TotalMilliseconds / LaserLifetime.TotalMilliseconds)).ToList()));

    /// <summary>Drops laser points older than the lifetime; returns true while anything is still animating.</summary>
    public bool Expire(DateTime now)
    {
        foreach (var (id, laser) in lasers.ToArray())
        {
            while (laser.Trail.TryPeek(out var t) && now - t.Time > LaserLifetime) laser.Trail.Dequeue();
            if (laser.Trail.Count == 0) lasers.Remove(id);
        }
        return lasers.Count > 0;
    }

    public void Clear() { segments.Clear(); lasers.Clear(); }

    static double DistanceSquared(Point p, Point a, Point b)
    {
        double dx = b.X - a.X, dy = b.Y - a.Y, len = dx * dx + dy * dy;
        var t = len == 0 ? 0 : Math.Clamp(((p.X - a.X) * dx + (p.Y - a.Y) * dy) / len, 0, 1);
        double x = a.X + t * dx - p.X, y = a.Y + t * dy - p.Y;
        return x * x + y * y;
    }
}

/// <summary>Click-through, non-activating, topmost window over the virtual desktop that renders an <see cref="AnnotationModel"/>.</summary>
public sealed class PresentationLayer : IDisposable
{
    public AnnotationModel Model { get; } = new();
    LayerWindow? window;
    readonly DispatcherTimer animation = new(DispatcherPriority.Render) { Interval = TimeSpan.FromMilliseconds(16) };
    bool disposed;

    public PresentationLayer()
    {
        animation.Tick += (_, _) => { if (!Model.Expire(DateTime.UtcNow)) animation.Stop(); Refresh(); };
    }

    public void Stroke(double x1, double y1, double x2, double y2, string color, double width, bool highlighter) { Model.Stroke(new(x1, y1), new(x2, y2), color, width, highlighter); Refresh(); }
    public void Erase(double x, double y, double radius) { if (Model.Erase(new(x, y), radius) > 0) Refresh(); }
    public void Laser(string userId, double x, double y, string color, double size) { Model.Laser(userId, new(x, y), color, size, DateTime.UtcNow); if (!animation.IsEnabled) animation.Start(); Refresh(); }
    public void Clear() { Model.Clear(); animation.Stop(); Refresh(); }
    /// <summary>Call after a display change so the layer covers the new virtual desktop.</summary>
    public void Reposition() { if (window is { IsVisible: true }) window.Cover(); }

    void Refresh()
    {
        if (disposed) return;
        if (Model.IsEmpty) { window?.Hide(); return; }
        window ??= new LayerWindow(Model);
        if (!window.IsVisible) { window.Show(); window.Cover(); }
        window.Drawing.InvalidateVisual();
    }

    public void Dispose() { if (disposed) return; disposed = true; animation.Stop(); window?.Close(); window = null; }

    sealed class LayerWindow : Window
    {
        public readonly LayerDrawing Drawing;
        nint hwnd;
        public LayerWindow(AnnotationModel model)
        {
            WindowStyle = WindowStyle.None; AllowsTransparency = true; Background = Brushes.Transparent; ShowInTaskbar = false; ShowActivated = false;
            Topmost = true; ResizeMode = ResizeMode.NoResize; Focusable = false; IsHitTestVisible = false; Title = "KeyMate annotations";
            Content = Drawing = new LayerDrawing(model);
            SourceInitialized += (_, _) =>
            {
                hwnd = new WindowInteropHelper(this).Handle;
                var style = GetWindowLongPtr(hwnd, -20).ToInt64();
                SetWindowLongPtr(hwnd, -20, new nint(style | 0x20 | 0x80 | 0x08000000)); // WS_EX_TRANSPARENT | TOOLWINDOW | NOACTIVATE
                HwndSource.FromHwnd(hwnd)?.AddHook((nint h, int msg, nint wp, nint lp, ref bool handled) =>
                {
                    if (msg == 0x84) { handled = true; return new nint(-1); } // WM_NCHITTEST: HTTRANSPARENT
                    if (msg == 0x21) { handled = true; return new nint(3); }  // WM_MOUSEACTIVATE: MA_NOACTIVATE
                    return 0;
                });
            };
        }
        /// <summary>Sizes the window to the virtual desktop in physical pixels and tells the drawing how to map them.</summary>
        public void Cover()
        {
            var b = DesktopWindows.GetVirtualBounds();
            if (hwnd != 0) SetWindowPos(hwnd, new nint(-1), b.X, b.Y, b.Width, b.Height, 0x10 | 0x40);
            var scale = hwnd == 0 ? 1 : GetDpiForWindow(hwnd) / 96d;
            Drawing.Origin = new(b.X, b.Y); Drawing.Scale = scale <= 0 ? 1 : scale;
            Drawing.InvalidateVisual();
        }
        [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW")] static extern nint GetWindowLongPtr(nint hwnd, int index);
        [DllImport("user32.dll", EntryPoint = "SetWindowLongPtrW")] static extern nint SetWindowLongPtr(nint hwnd, int index, nint value);
        [DllImport("user32.dll")] static extern bool SetWindowPos(nint hwnd, nint after, int x, int y, int cx, int cy, uint flags);
        [DllImport("user32.dll")] static extern uint GetDpiForWindow(nint hwnd);
    }

    sealed class LayerDrawing : FrameworkElement
    {
        readonly AnnotationModel model;
        readonly Dictionary<string, Color> colors = new();
        public Point Origin; public double Scale = 1;
        public LayerDrawing(AnnotationModel model) => this.model = model;
        Point Map(Point p) => new((p.X - Origin.X) / Scale, (p.Y - Origin.Y) / Scale);
        Color ColorOf(string text)
        {
            if (colors.TryGetValue(text, out var c)) return c;
            try { c = (Color)ColorConverter.ConvertFromString(text); } catch (Exception e) when (e is FormatException or NotSupportedException or ArgumentException) { c = Colors.DodgerBlue; }
            return colors[text] = c;
        }
        protected override void OnRender(DrawingContext dc)
        {
            foreach (var s in model.Segments)
            {
                var c = ColorOf(s.Color); if (s.Highlighter) c = Color.FromArgb(96, c.R, c.G, c.B);
                var pen = new Pen(new SolidColorBrush(c), s.Width / Scale) { StartLineCap = PenLineCap.Round, EndLineCap = PenLineCap.Round };
                dc.DrawLine(pen, Map(s.A), Map(s.B));
            }
            foreach (var (color, size, trail) in model.Lasers(DateTime.UtcNow))
            {
                var c = ColorOf(color);
                for (var i = 1; i < trail.Count; i++)
                {
                    var alpha = (byte)(Math.Clamp(1 - trail[i].Age, 0, 1) * 200);
                    dc.DrawLine(new Pen(new SolidColorBrush(Color.FromArgb(alpha, c.R, c.G, c.B)), size / Scale * 0.6) { StartLineCap = PenLineCap.Round, EndLineCap = PenLineCap.Round }, Map(trail[i - 1].P), Map(trail[i].P));
                }
                if (trail.Count == 0) continue;
                var head = trail[^1]; var fade = Math.Clamp(1 - head.Age, 0, 1);
                var center = Map(head.P);
                dc.DrawEllipse(new SolidColorBrush(Color.FromArgb((byte)(70 * fade), c.R, c.G, c.B)), null, center, size / Scale * 1.4, size / Scale * 1.4);
                dc.DrawEllipse(new SolidColorBrush(Color.FromArgb((byte)(255 * fade), c.R, c.G, c.B)), new Pen(new SolidColorBrush(Color.FromArgb((byte)(255 * fade), 255, 255, 255)), 1.5), center, size / Scale * 0.5, size / Scale * 0.5);
            }
        }
    }
}
