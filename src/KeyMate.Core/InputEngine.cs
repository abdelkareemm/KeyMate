namespace KeyMate.Core;

public sealed class UserInputState
{
    public string UserId { get; }
    public double X { get; internal set; }
    public double Y { get; internal set; }
    public HashSet<int> Keys { get; } = new();
    public HashSet<MouseButton> Buttons { get; } = new();
    public Dictionary<(string Device, int Contact), (double X, double Y)> Touches { get; } = new();
    public bool Shift => Keys.Contains(16) || Keys.Contains(160) || Keys.Contains(161);
    public bool Control => Keys.Contains(17) || Keys.Contains(162) || Keys.Contains(163);
    public bool Alt => Keys.Contains(18) || Keys.Contains(164) || Keys.Contains(165);
    public bool Windows => Keys.Contains(91) || Keys.Contains(92);
    public bool Dragging => Buttons.Contains(MouseButton.Left);
    public string? HoverTarget { get; set; }
    public string? KeyboardTarget { get; set; }
    public string? ScrollTarget { get; set; }
    public string? DragTarget { get; set; }
    public long LastSequence { get; internal set; }
    public long LastActivityTimestamp { get; internal set; }
    public double VerticalScroll { get; internal set; }
    public double HorizontalScroll { get; internal set; }
    public int ClickCount { get; internal set; }
    public long LastClickTimestamp { get; internal set; }
    internal double LastClickX, LastClickY;
    internal MouseButton LastClickButton;
    public UserInputState(string userId) => UserId = userId;
}

public sealed class InputEngine
{
    private sealed class DeviceState
    {
        public HashSet<int> Keys { get; } = new();
        public HashSet<MouseButton> Buttons { get; } = new();
    }
    private readonly Dictionary<string, DeviceState> devices = new(StringComparer.OrdinalIgnoreCase);
    private readonly Dictionary<string, UserInputState> states = new();
    private readonly KeyMateConfig config;
    public IReadOnlyDictionary<string, UserInputState> States => states;
    public long ProcessedEvents { get; private set; }
    public long IgnoredEvents { get; private set; }
    public RectD? DesktopBounds { get; set; }
    public long Sequence { get; private set; }
    public InputEngine(KeyMateConfig config)
    {
        config.Validate();
        this.config = config;
        SynchronizeProfiles();
    }
    public void SynchronizeProfiles()
    {
        foreach (var p in config.Profiles) states.TryAdd(p.Id, new(p.Id));
        foreach (var id in states.Keys.Where(id => !config.Profiles.Any(p => p.Id == id)).ToArray()) states.Remove(id);
    }
    public void Assign(string deviceId, string userId)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(deviceId);
        if (!config.Profiles.Any(p => p.Id == userId)) throw new ArgumentException("Unknown user.", nameof(userId));
        Disconnect(deviceId);
        config.Assignments[deviceId] = userId;
        SynchronizeProfiles();
    }
    public void SetPosition(string userId, double x, double y)
    {
        if (!double.IsFinite(x) || !double.IsFinite(y)) throw new ArgumentOutOfRangeException(nameof(x), "Cursor coordinates must be finite.");
        if (!states.TryGetValue(userId, out var state)) throw new ArgumentException("Unknown user.", nameof(userId));
        var profile = config.Profiles.Find(p => p.Id == userId) ?? throw new ArgumentException("Unknown profile.", nameof(userId));
        if (profile.RestrictToWorkspace && profile.Workspace is { } workspace) (x, y) = workspace.Clamp(x, y);
        else if (DesktopBounds is { } desktop) (x, y) = desktop.Clamp(x, y);
        state.X = x; state.Y = y;
    }
    public bool Process(InputEvent input)
    {
        if (input.Synthetic || string.IsNullOrEmpty(input.DeviceId) || input.Kind is < InputKind.Move or > InputKind.TouchUp || !double.IsFinite(input.X) || !double.IsFinite(input.Y) || !double.IsFinite(input.Value) || !config.Assignments.TryGetValue(input.DeviceId, out var userId) || !states.TryGetValue(userId, out var state)) { IgnoredEvents++; return false; }
        UserProfile? profile = null;
        for (var i = 0; i < config.Profiles.Count; i++) if (config.Profiles[i].Id == userId) { profile = config.Profiles[i]; break; }
        if (profile is null || !profile.AllowInput) { IgnoredEvents++; return false; }
        if ((input.Kind is InputKind.KeyDown or InputKind.KeyUp) && input.Code is < 0 or > 255) { IgnoredEvents++; return false; }
        if ((input.Kind is InputKind.ButtonDown or InputKind.ButtonUp) && input.Code is < 1 or > 5) { IgnoredEvents++; return false; }
        if ((input.Kind == InputKind.TouchDown && state.Touches.Count >= 128 && !state.Touches.ContainsKey((input.DeviceId, input.ContactId))) ||
            (input.Kind == InputKind.TouchMove && !state.Touches.ContainsKey((input.DeviceId, input.ContactId)))) { IgnoredEvents++; return false; }
        if ((input.Kind == InputKind.Move && (!double.IsFinite(state.X + input.X * profile.Sensitivity) || !double.IsFinite(state.Y + input.Y * profile.Sensitivity))) ||
            (input.Kind == InputKind.Scroll && !double.IsFinite(state.VerticalScroll + input.Value * profile.ScrollSpeed)) ||
            (input.Kind == InputKind.HorizontalScroll && !double.IsFinite(state.HorizontalScroll + input.Value * profile.ScrollSpeed))) { IgnoredEvents++; return false; }
        if (!devices.TryGetValue(input.DeviceId, out var device)) devices[input.DeviceId] = device = new();
        switch (input.Kind)
        {
            case InputKind.Move: state.X += input.X * profile.Sensitivity; state.Y += input.Y * profile.Sensitivity; break;
            case InputKind.AbsoluteMove: state.X = input.X; state.Y = input.Y; break;
            case InputKind.KeyDown: device.Keys.Add(input.Code); state.Keys.Add(input.Code); break;
            case InputKind.KeyUp:
                device.Keys.Remove(input.Code);
                if (!AnyDeviceHolding(userId, input.Code, false)) state.Keys.Remove(input.Code);
                break;
            case InputKind.ButtonDown:
                var button = (MouseButton)input.Code;
                if (device.Buttons.Add(button))
                {
                    var elapsedMs = (input.Timestamp - state.LastClickTimestamp) * 1000.0 / System.Diagnostics.Stopwatch.Frequency;
                    state.ClickCount = button == state.LastClickButton && elapsedMs >= 0 && elapsedMs <= profile.DoubleClickMilliseconds && Math.Abs(state.X - state.LastClickX) <= 4 && Math.Abs(state.Y - state.LastClickY) <= 4 ? state.ClickCount % 2 + 1 : 1;
                    state.LastClickTimestamp = input.Timestamp; state.LastClickButton = button; state.LastClickX = state.X; state.LastClickY = state.Y;
                }
                state.Buttons.Add(button); break;
            case InputKind.ButtonUp:
                device.Buttons.Remove((MouseButton)input.Code);
                if (!AnyDeviceHolding(userId, input.Code, true)) state.Buttons.Remove((MouseButton)input.Code);
                if (!state.Dragging) state.DragTarget = null;
                break;
            case InputKind.Scroll: state.VerticalScroll += input.Value * profile.ScrollSpeed; break;
            case InputKind.HorizontalScroll: state.HorizontalScroll += input.Value * profile.ScrollSpeed; break;
            case InputKind.TouchDown:
            case InputKind.TouchMove: state.Touches[(input.DeviceId, input.ContactId)] = (input.X, input.Y); break;
            case InputKind.TouchUp: state.Touches.Remove((input.DeviceId, input.ContactId)); break;
        }
        if (profile.RestrictToWorkspace && profile.Workspace is { } workspace) (state.X, state.Y) = workspace.Clamp(state.X, state.Y);
        else if (DesktopBounds is { } desktop) (state.X, state.Y) = desktop.Clamp(state.X, state.Y);
        state.LastSequence = ++Sequence;
        state.LastActivityTimestamp = input.Timestamp;
        ProcessedEvents++;
        return true;
    }
    private bool AnyDeviceHolding(string userId, int code, bool button)
    {
        foreach (var pair in devices)
            if (config.Assignments.TryGetValue(pair.Key, out var owner) && owner == userId && (button ? pair.Value.Buttons.Contains((MouseButton)code) : pair.Value.Keys.Contains(code))) return true;
        return false;
    }
    public void Disconnect(string deviceId)
    {
        devices.Remove(deviceId);
        if (!config.Assignments.TryGetValue(deviceId, out var owner) || !states.TryGetValue(owner, out var state)) return;
        state.Keys.RemoveWhere(k => !AnyDeviceHolding(owner, k, false));
        state.Buttons.RemoveWhere(b => !AnyDeviceHolding(owner, (int)b, true));
        foreach (var contact in state.Touches.Keys.Where(c => c.Device == deviceId).ToArray()) state.Touches.Remove(contact);
        if (!state.Dragging) state.DragTarget = null;
    }
    public void Reset()
    {
        devices.Clear();
        foreach (var state in states.Values)
        {
            state.Keys.Clear(); state.Buttons.Clear(); state.Touches.Clear(); state.DragTarget = null;
            state.KeyboardTarget = null; state.HoverTarget = null; state.ScrollTarget = null;
            state.VerticalScroll = 0; state.HorizontalScroll = 0; state.ClickCount = 0; state.LastClickTimestamp = 0;
        }
    }
}

public sealed class ConflictManager
{
    private readonly Dictionary<string, (string User, DateTimeOffset Expires)> leases = new(StringComparer.Ordinal);
    public bool TryAcquire(string resourceId, string userId, DateTimeOffset now, TimeSpan timeout)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(resourceId); ArgumentException.ThrowIfNullOrWhiteSpace(userId);
        if (timeout <= TimeSpan.Zero || timeout > TimeSpan.FromMinutes(1)) throw new ArgumentOutOfRangeException(nameof(timeout));
        if (leases.TryGetValue(resourceId, out var lease) && lease.User != userId && lease.Expires > now) return false;
        leases[resourceId] = (userId, now + timeout); return true;
    }
    public string? Owner(string resourceId, DateTimeOffset now) => leases.TryGetValue(resourceId, out var lease) && lease.Expires > now ? lease.User : null;
    public void Release(string resourceId, string userId) { if (leases.TryGetValue(resourceId, out var lease) && lease.User == userId) leases.Remove(resourceId); }
    public void ReleaseUser(string userId) { foreach (var key in leases.Where(l => l.Value.User == userId).Select(l => l.Key).ToArray()) leases.Remove(key); }
    public void Clear() => leases.Clear();
}

public sealed class LogicalClipboard
{
    private readonly Dictionary<string, string> contents = new();
    public bool SharingEnabled { get; set; }
    public void Set(string userId, string text) { ArgumentException.ThrowIfNullOrWhiteSpace(userId); ArgumentNullException.ThrowIfNull(text); if (text.Length > 1_000_000) throw new ArgumentException("Clipboard entry exceeds limit."); contents[userId] = text; }
    public string? Get(string userId) => contents.GetValueOrDefault(userId);
    public bool Transfer(string from, string to, bool approved) { if (!SharingEnabled || !approved || !contents.TryGetValue(from, out var text)) return false; Set(to, text); return true; }
    public void Clear() => contents.Clear();
}
