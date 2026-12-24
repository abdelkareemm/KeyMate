using System.Globalization;
using System.Windows;
using System.Windows.Media;
using KeyMate.Core;
using KeyMate.Windows;

namespace KeyMate.App;

/// <summary>A KeyMate-aware application: raw device identity selects each independent interaction context.</summary>
public sealed class CollaborationSurface : FrameworkElement
{
    readonly KeyMateConfig config;
    readonly InputEngine engine;
    readonly ConflictArbiter conflicts;
    readonly ClipboardBroker clipboard;
    readonly Action<string> status;
    readonly Dictionary<string, string> targets = new();
    readonly Dictionary<string, string> documents = new();
    readonly Dictionary<string, int> carets = new();
    readonly Dictionary<string, int> anchors = new();
    readonly Dictionary<string, int> counters = new();
    readonly Dictionary<string, string> drags = new();
    readonly Dictionary<string, Point> previous = new();
    readonly Dictionary<string, Point> objects = new() { ["object-blue"] = new(100, 370), ["object-green"] = new(270, 370), ["object-purple"] = new(430, 370) };
    readonly Dictionary<string, UserTextTranslator> translators = new();
    readonly List<(Point A, Point B, string Color)> strokes = new();
    readonly Dictionary<string, double> scrolls = new();
    readonly Dictionary<string, string> pendingDead = new();
    const double TextTop = 24, TextHeight = 142, DrawTop = 240;
    public CollaborationSurface(KeyMateConfig config, InputEngine engine, ConflictArbiter conflicts, ClipboardBroker clipboard, Action<string> status)
    {
        this.config = config; this.engine = engine; this.conflicts = conflicts; this.clipboard = clipboard; this.status = status;
        foreach (var p in config.Profiles) { documents[p.Id] = ""; counters[p.Id] = 0; translators[p.Id] = new(); }
        ClipToBounds = true;
    }
    Point Position(string user)
    {
        var s = engine.States[user];
        try { return PointFromScreen(new(s.X, s.Y)); } catch (InvalidOperationException) { return new(-1, -1); }
    }
    bool Allowed(string user) => config.Profiles.First(p => p.Id == user).AllowCollaboration;
    Rect FieldRect(int i) { var width = Math.Max(450, ActualWidth) / config.Profiles.Count; return new(i * width + 8, TextTop, Math.Max(25, width - 16), TextHeight); }
    bool Lease(string resource, string user)
    {
        // Only the contested resource is arbitrated (§15); every other field and object stays available.
        var owner = resource.StartsWith("field:", StringComparison.Ordinal) ? resource[6..] : null;
        var decision = conflicts.Request(resource, user, DateTimeOffset.UtcNow, ActionScope.Local, config.OwnershipEnabled || conflicts.Policy == ConflictPolicy.OwnerPriority ? owner : null);
        if (decision.Granted) return true;
        var holder = config.Profiles.FirstOrDefault(p => p.Id == decision.HolderId)?.DisplayName ?? "another person";
        status(conflicts.Policy == ConflictPolicy.ExplicitHandoff
            ? $"{holder} has control of that item. A control request was sent; {holder} can hand it over on the Collaboration page."
            : $"{holder} is using that item right now. Other objects and fields remain available.");
        return false;
    }
    public void PointerDown(string user, int button)
        => PointerDownAt(user, button, Position(user));
    internal void PointerDownAt(string user, int button, Point pos)
    {
        if (!Allowed(user)) return;
        if (pos.X < 0 || pos.Y < 0 || pos.X >= ActualWidth || pos.Y >= ActualHeight) return;
        if (button == 2) { foreach (var stroke in strokes.Select((s, i) => (s, i)).Reverse().Where(t => (t.s.B - pos).Length < 26).Take(1)) strokes.RemoveAt(stroke.i); InvalidateVisual(); return; }
        if (button != 1) return;
        for (int i = 0; i < config.Profiles.Count; i++)
        {
            if (FieldRect(i).Contains(pos))
            {
                var doc = config.Profiles[i].Id; targets[user] = doc; carets[user] = documents[doc].Length; anchors[user] = carets[user];
                engine.States[user].KeyboardTarget = "field:" + doc; status($"{config.Profiles.First(p => p.Id == user).DisplayName}: independent keyboard target selected."); InvalidateVisual(); return;
            }
            var counterRect = new Rect(FieldRect(i).X, 178, FieldRect(i).Width, 42);
            if (counterRect.Contains(pos)) { counters[config.Profiles[i].Id]++; InvalidateVisual(); return; }
        }
        if (pos.Y < DrawTop) return;
        foreach (var obj in objects.Reverse())
            if (new Rect(obj.Value.X, obj.Value.Y, 90, 60).Contains(pos))
            {
                if (Lease(obj.Key, user)) { drags[user] = obj.Key; previous[user] = pos; engine.States[user].DragTarget = obj.Key; } return;
            }
        drags[user] = "ink"; previous[user] = pos;
    }
    public void PointerMove(string user)
        => PointerMoveAt(user, Position(user));
    internal void PointerMoveAt(string user, Point pos)
    {
        if (!Allowed(user)) return;
        engine.States[user].HoverTarget = pos.Y >= DrawTop ? "canvas" : "controls";
        if (!drags.TryGetValue(user, out var target) || !engine.States[user].Buttons.Contains(MouseButton.Left)) return;
        if (pos.X < 0 || pos.X >= ActualWidth || pos.Y < DrawTop || pos.Y >= ActualHeight) { previous[user] = pos; return; }
        if (!previous.TryGetValue(user, out var old)) old = pos;
        if (target == "ink")
        {
            if (old.Y >= DrawTop && strokes.Count < 30000) strokes.Add((old, pos, config.Profiles.First(p => p.Id == user).Color));
        }
        else if (Lease(target, user))
        {
            var current = objects[target]; objects[target] = new(Math.Clamp(current.X + pos.X - old.X, 0, Math.Max(0, ActualWidth - 90)), Math.Clamp(current.Y + pos.Y - old.Y, DrawTop, Math.Max(DrawTop, ActualHeight - 60)));
        }
        previous[user] = pos;
        InvalidateVisual();
    }
    public void PointerUp(string user, int button)
    {
        if (button != 1) return;
        if (drags.Remove(user, out var target)) conflicts.Release(target, user); previous.Remove(user); engine.States[user].DragTarget = null; InvalidateVisual();
    }
    public void Scroll(string user, short delta)
    {
        if (!targets.TryGetValue(user, out var target)) return;
        scrolls[user] = Math.Clamp(scrolls.GetValueOrDefault(user) - delta / 120.0 * 18, 0, 1000);
        engine.States[user].ScrollTarget = target; InvalidateVisual();
    }
    public new void KeyDown(string user, ushort key, ushort scan)
    {
        if (!Allowed(user) || !targets.TryGetValue(user, out var target)) return;
        var state = engine.States[user]; var text = documents[target]; var caret = Math.Clamp(carets.GetValueOrDefault(user, text.Length), 0, text.Length); var anchor = Math.Clamp(anchors.GetValueOrDefault(user, caret), 0, text.Length);
        bool ctrl = state.Keys.Contains(17) || state.Keys.Contains(162) || state.Keys.Contains(163);
        bool shift = state.Keys.Contains(16) || state.Keys.Contains(160) || state.Keys.Contains(161);
        if (ctrl && key == 65) { anchors[user] = 0; carets[user] = text.Length; InvalidateVisual(); return; }
        if (ctrl && key == 67) { Copy(user, text[Math.Min(anchor, caret)..Math.Max(anchor, caret)], shift); return; }
        if (ctrl && key == 86) { if (PasteText(user, shift) is { } pasted) ReplaceSelection(pasted); return; }
        if (ctrl) return;
        if (key is 37 or 39 or 36 or 35)
        {
            caret = key switch { 37 => Math.Max(0, caret - 1), 39 => Math.Min(text.Length, caret + 1), 36 => 0, _ => text.Length };
            carets[user] = caret; if (!shift) anchors[user] = caret; InvalidateVisual(); return;
        }
        if (key == 8) { if (anchor == caret && caret > 0) anchor = caret - 1; ReplaceSelection(""); return; }
        if (key == 46) { if (anchor == caret && caret < text.Length) anchor = caret + 1; ReplaceSelection(""); return; }
        if (key == 13) { ReplaceSelection("\n"); return; }
        if (key == 9)
        {
            var index = config.Profiles.FindIndex(p => p.Id == target); targets[user] = config.Profiles[(index + (shift ? config.Profiles.Count - 1 : 1)) % config.Profiles.Count].Id; carets[user] = documents[targets[user]].Length; anchors[user] = carets[user]; engine.States[user].KeyboardTarget = "field:" + targets[user]; InvalidateVisual(); return;
        }
        var translated = translators[user].Translate(key, scan, 0, state.Keys);
        if (!string.IsNullOrEmpty(translated)) ReplaceSelection(translated);
        void ReplaceSelection(string insert)
        {
            int start = Math.Min(anchor, caret), end = Math.Max(anchor, caret);
            if (text.Length - (end - start) + insert.Length > 10000) { status("This in-memory field has reached its 10,000-character limit."); return; }
            if (insert.Length == 0 && start == end) return;
            if (!Lease("field:" + target, user)) return;
            documents[target] = text[..start] + insert + text[end..]; carets[user] = start + insert.Length; anchors[user] = carets[user];
            // Preserve other carets in this document as edits shift positions.
            foreach (var other in targets.Where(t => t.Key != user && t.Value == target).Select(t => t.Key).ToArray())
            {
                carets[other] = Adjust(carets.GetValueOrDefault(other)); anchors[other] = Adjust(anchors.GetValueOrDefault(other));
            }
            int Adjust(int pos) => pos <= start ? pos : pos <= end ? start + insert.Length : pos + insert.Length - (end - start);
            InvalidateVisual();
        }
    }
    public new void KeyUp(string user, ushort key, ushort scan, ushort flags = 1)
    {
        if (translators.TryGetValue(user, out var translator) && engine.States.TryGetValue(user, out var state)) translator.Translate(key, scan, (ushort)(flags | 1), state.Keys);
    }
    /// <summary>Ctrl+C copies per the clipboard mode; Ctrl+Shift+C is the explicit KeyMate copy command.</summary>
    void Copy(string user, string selection, bool explicitCommand)
    {
        if (selection.Length == 0) return;
        if (explicitCommand) { status(clipboard.CopyExplicit(user, selection) ? "Copied to this person's KeyMate clipboard (memory only)." : ClipboardHint()); return; }
        switch (clipboard.Copy(user, selection))
        {
            case ClipboardTarget.SystemClipboard:
                try { System.Windows.Clipboard.SetText(selection); status("Copied to the shared Windows clipboard (everyone pastes the same contents)."); }
                catch (System.Runtime.InteropServices.COMException) { status("The Windows clipboard is busy; try again."); }
                break;
            case ClipboardTarget.LogicalClipboard: status("Copied to this person's KeyMate clipboard (memory only)."); break;
            default: status(ClipboardHint()); break;
        }
    }
    string? PasteText(string user, bool explicitCommand)
    {
        if (clipboard.Mode == ClipboardMode.Disabled) { status(ClipboardHint()); return null; }
        if (clipboard.Mode == ClipboardMode.SharedSystem)
        {
            try { return System.Windows.Clipboard.ContainsText() ? System.Windows.Clipboard.GetText() : null; }
            catch (System.Runtime.InteropServices.COMException) { status("The Windows clipboard is busy; try again."); return null; }
        }
        if (clipboard.Mode == ClipboardMode.ExplicitCommands && !explicitCommand) { status(ClipboardHint()); return null; }
        return clipboard.Paste(user);
    }
    string ClipboardHint() => clipboard.Mode switch
    {
        ClipboardMode.Disabled => "Clipboard is disabled in KeyMate settings.",
        ClipboardMode.ExplicitCommands => "Clipboard uses explicit commands: Ctrl+Shift+C copies and Ctrl+Shift+V pastes this person's KeyMate clipboard.",
        _ => "Explicit copy works only with a per-person or explicit-command clipboard mode.",
    };
    /// <summary>Asks to send <paramref name="from"/>'s KeyMate clipboard to <paramref name="to"/>; the receiver must approve.</summary>
    public ClipboardTransferRequest? RequestClipboardTransfer(string from, string to) => clipboard.RequestTransfer(from, to);
    public void ReleaseUser(string user)
    {
        if (drags.Remove(user, out var target)) conflicts.Release(target, user);
        previous.Remove(user); targets.Remove(user); carets.Remove(user); anchors.Remove(user); scrolls.Remove(user); pendingDead.Remove(user);
        conflicts.ReleaseUser(user);
        if (engine.States.TryGetValue(user, out var state)) { state.DragTarget = null; state.KeyboardTarget = null; state.HoverTarget = null; state.ScrollTarget = null; }
        if (translators.Remove(user, out var translator)) translator.Reset();
        if (config.Profiles.Any(p => p.Id == user)) translators[user] = new();
        InvalidateVisual();
    }
    public void ReleaseAll() { foreach (var user in config.Profiles.Select(p => p.Id)) ReleaseUser(user); conflicts.Clear(); clipboard.Clear(); }
    internal CollaborationSnapshot Snapshot() => new(new Dictionary<string,string>(documents), new Dictionary<string,int>(carets), new Dictionary<string,int>(anchors), new Dictionary<string,int>(counters), new Dictionary<string,Point>(objects), strokes.Count, new Dictionary<string,string>(targets),new Dictionary<string,string>(drags));
    public void Clear() { strokes.Clear(); foreach (var key in documents.Keys.ToArray()) documents[key] = ""; targets.Clear(); carets.Clear(); anchors.Clear(); clipboard.Clear(); ReleaseAll(); InvalidateVisual(); }
    protected override void OnRender(DrawingContext dc)
    {
        base.OnRender(dc); dc.DrawRoundedRectangle(new SolidColorBrush(Color.FromRgb(240, 245, 252)), new Pen(Brushes.SlateGray, 1), new Rect(0, 0, ActualWidth, ActualHeight), 8, 8);
        var type = new Typeface("Segoe UI");
        void Label(string text, double x, double y, Brush brush, double size = 13, double? maxWidth = null)
        {
            var f = new FormattedText(text, CultureInfo.CurrentUICulture, FlowDirection.LeftToRight, type, size, brush, VisualTreeHelper.GetDpi(this).PixelsPerDip);
            if (maxWidth is { } width) f.MaxTextWidth = Math.Max(1, width); dc.DrawText(f, new(x, y));
        }
        for (int i = 0; i < config.Profiles.Count; i++)
        {
            var p = config.Profiles[i]; var rect = FieldRect(i); var brush = new SolidColorBrush((Color)ColorConverter.ConvertFromString(p.Color));
            dc.DrawRoundedRectangle(Brushes.White, new Pen(brush, 2), rect, 5, 5);
            Label(p.DisplayName + " · text area", rect.X + 8, rect.Y + 6, brush, 13, rect.Width - 16);
            dc.PushClip(new RectangleGeometry(new Rect(rect.X + 6, rect.Y + 29, Math.Max(1, rect.Width - 12), rect.Height - 35)));
            var scroll = targets.FirstOrDefault(t => t.Value == p.Id).Key; var offset = scroll is not null ? scrolls.GetValueOrDefault(scroll) : 0;
            var textY = rect.Y + 32 - offset; Label(documents[p.Id].Length == 0 ? "Click here, then type with your assigned keyboard" : documents[p.Id], rect.X + 10, textY, Brushes.DarkSlateGray, 15, rect.Width - 20);
            foreach (var user in targets.Where(t => t.Value == p.Id))
            {
                var profile = config.Profiles.First(p => p.Id == user.Key); var caretBrush = new SolidColorBrush((Color)ColorConverter.ConvertFromString(profile.Color));
                var prefix = documents[p.Id][..Math.Clamp(carets.GetValueOrDefault(user.Key), 0, documents[p.Id].Length)];
                var lines = prefix.Split('\n'); var measured = new FormattedText(lines[^1], CultureInfo.CurrentUICulture, FlowDirection.LeftToRight, type, 15, caretBrush, VisualTreeHelper.GetDpi(this).PixelsPerDip);
                var cx = rect.X + 10 + Math.Min(rect.Width - 24, measured.WidthIncludingTrailingWhitespace); var cy = textY + (lines.Length - 1) * 20;
                dc.DrawLine(new Pen(caretBrush, 2), new(cx, cy), new(cx, cy + 19));
                if (anchors.GetValueOrDefault(user.Key) != carets.GetValueOrDefault(user.Key)) Label(profile.Initials + " selection", rect.X + 10, rect.Bottom - 23, caretBrush, 11);
            }
            dc.Pop();
            dc.DrawRoundedRectangle(brush, null, new Rect(rect.X, 178, rect.Width, 42), 5, 5); Label("Click counter: " + counters[p.Id], rect.X + 10, 188, Brushes.White, 14, rect.Width - 20);
        }
        Label("Shared canvas · left drag draws · right click erases · drag an object to move it", 12, DrawTop + 5, Brushes.DarkSlateGray, 13, ActualWidth - 24);
        foreach (var stroke in strokes) dc.DrawLine(new Pen(new SolidColorBrush((Color)ColorConverter.ConvertFromString(stroke.Color)), 3), stroke.A, stroke.B);
        int n = 0;
        foreach (var obj in objects)
        {
            var brush = new SolidColorBrush((Color)ColorConverter.ConvertFromString(KeyMateConfig.DefaultColors[n++ % 6]));
            dc.DrawRoundedRectangle(brush, null, new Rect(obj.Value, new Size(90, 60)), 8, 8); Label("Move me", obj.Value.X + 12, obj.Value.Y + 20, Brushes.White, 13);
        }
    }
}

internal sealed record CollaborationSnapshot(IReadOnlyDictionary<string,string> Documents, IReadOnlyDictionary<string,int> Carets, IReadOnlyDictionary<string,int> Anchors, IReadOnlyDictionary<string,int> Counters, IReadOnlyDictionary<string,Point> Objects, int StrokeCount, IReadOnlyDictionary<string,string> Targets, IReadOnlyDictionary<string,string> Drags);
