using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;

namespace KeyMate.Core;

public enum OperatingMode { SharedDesktop, DedicatedWorkspaces, IsolatedWorkstations, Presentation }
public enum DeviceKind { Keyboard, Mouse, Touchpad, Touchscreen, Pen, Tablet, Other }
public enum CursorShape { Pointer, Text, Resize, Dragging, Crosshair, Busy, Forbidden, Drawing }
public enum CompatibilityLevel { FullyIndependent, TargetableWithLimitations, CoordinatedSharedControl, MonitorOnly, Unsupported }
public enum MouseButton { Left = 1, Right = 2, Middle = 3, X1 = 4, X2 = 5 }
public enum InputKind { Move, AbsoluteMove, ButtonDown, ButtonUp, KeyDown, KeyUp, Scroll, HorizontalScroll, TouchDown, TouchMove, TouchUp }

public readonly record struct RectD(double X, double Y, double Width, double Height)
{
    public bool IsValid => double.IsFinite(X) && double.IsFinite(Y) && double.IsFinite(Width) && double.IsFinite(Height) && Width >= 1 && Height >= 1;
    public (double X, double Y) Clamp(double x, double y) => (Math.Clamp(x, X, X + Math.Max(0, Width - 1)), Math.Clamp(y, Y, Y + Math.Max(0, Height - 1)));
    public bool Contains(double x, double y) => x >= X && y >= Y && x < X + Width && y < Y + Height;
}

public sealed class UserProfile
{
    public string Id { get; set; } = Guid.NewGuid().ToString("N");
    public string Name { get; set; } = "User";
    public string DisplayName { get; set; } = "User";
    public string Initials { get; set; } = "U";
    public string Color { get; set; } = "#168BFF";
    public double CursorSize { get; set; } = 26;
    public CursorShape CursorShape { get; set; }
    public bool CursorOutline { get; set; } = true;
    public bool ShowLabel { get; set; } = true;
    public bool ShowCursor { get; set; } = true;
    public bool Trails { get; set; }
    public bool ClickIndicators { get; set; } = true;
    public double Sensitivity { get; set; } = 1;
    public double ScrollSpeed { get; set; } = 1;
    public int DoubleClickMilliseconds { get; set; } = 500;
    public bool RestrictToWorkspace { get; set; }
    public RectD? Workspace { get; set; }
    public string? MonitorId { get; set; }
    public bool AllowInput { get; set; } = true;
    public bool AllowCollaboration { get; set; } = true;
    public Dictionary<string, string> Shortcuts { get; set; } = new();
    public List<string> PreferredApplications { get; set; } = new();
}

public sealed class ApplicationRule
{
    public string Executable { get; set; } = "";
    public string? OwnerId { get; set; }
    public bool Shared { get; set; } = true;
    public bool Restricted { get; set; }
    public bool Locked { get; set; }
    public string Backend { get; set; } = "MonitorOnly";
}

public sealed class KeyMateConfig
{
    // v1: initial. v2: OwnershipEnabled switch. v3: ConflictPolicy, ClipboardMode, SavedLayouts/ActiveLayout (see ConfigStore migrations).
    public const int CurrentSchemaVersion = 3;
    public int SchemaVersion { get; set; } = CurrentSchemaVersion;
    public List<UserProfile> Profiles { get; set; } = new();
    public Dictionary<string, string> Assignments { get; set; } = new(StringComparer.OrdinalIgnoreCase);
    public OperatingMode Mode { get; set; } = OperatingMode.SharedDesktop;
    public bool OwnershipEnabled { get; set; }
    public string Theme { get; set; } = "System";
    public bool StartWithWindows { get; set; }
    public bool SetupVerified { get; set; }
    public int ConflictTimeoutMilliseconds { get; set; } = 1500;
    public List<ApplicationRule> ApplicationRules { get; set; } = new();
    public Dictionary<string, CompatibilityLevel> CompatibilityOverrides { get; set; } = new();
    public ConflictPolicy ConflictPolicy { get; set; } = ConflictPolicy.FirstInteraction;
    public ClipboardMode ClipboardMode { get; set; } = ClipboardMode.SharedSystem;
    public List<SavedLayout> SavedLayouts { get; set; } = new();
    public string? ActiveLayout { get; set; }
    public static readonly string[] DefaultColors = ["#168BFF", "#00A875", "#9868E8", "#F18A30", "#E85AA6", "#00B7CA"];
    public static KeyMateConfig CreateDefault() => new() { Profiles = [new() { Id = "user-1", Name = "User 1", DisplayName = "User 1", Initials = "U1", Color = DefaultColors[0] }, new() { Id = "user-2", Name = "User 2", DisplayName = "User 2", Initials = "U2", Color = DefaultColors[1] }] };
    public void Validate()
    {
        if (SchemaVersion != CurrentSchemaVersion) throw new InvalidDataException("Unsupported configuration version.");
        if (Profiles is null || Profiles.Count is < 1 or > 128 || Profiles.Any(p => p is null)) throw new InvalidDataException("Configuration requires 1–128 profiles.");
        var ids = new HashSet<string>(StringComparer.Ordinal);
        foreach (var p in Profiles)
        {
            if (string.IsNullOrWhiteSpace(p.Id) || p.Id.Length > 128 || !ids.Add(p.Id)) throw new InvalidDataException("Profile identifiers must be unique.");
            if (string.IsNullOrWhiteSpace(p.Name) || p.Name.Length > 128 || string.IsNullOrWhiteSpace(p.DisplayName) || p.DisplayName.Length > 128 || p.Initials is null || p.Initials.Length > 12) throw new InvalidDataException("Invalid profile name.");
            if (p.Color is null || !Regex.IsMatch(p.Color, "^#[0-9A-Fa-f]{6}$") || !Enum.IsDefined(p.CursorShape)) throw new InvalidDataException("Invalid cursor appearance.");
            if (!double.IsFinite(p.Sensitivity) || p.Sensitivity is < .05 or > 20 || !double.IsFinite(p.ScrollSpeed) || p.ScrollSpeed is < .05 or > 20 || !double.IsFinite(p.CursorSize) || p.CursorSize is < 12 or > 128 || p.DoubleClickMilliseconds is < 100 or > 2000) throw new InvalidDataException("Invalid pointer settings.");
            if (p.Workspace is { IsValid: false } || (p.RestrictToWorkspace && p.Workspace is null)) throw new InvalidDataException("Invalid workspace bounds.");
            if (p.Shortcuts is null || p.Shortcuts.Count > 64 || p.Shortcuts.Any(k => k.Key.Length > 128 || k.Value is null || k.Value.Length > 256) || p.PreferredApplications is null || p.PreferredApplications.Count > 128 || p.PreferredApplications.Any(a => a is null || a.Length > 32767)) throw new InvalidDataException("Invalid shortcut or application settings.");
        }
        if (Assignments is null || Assignments.Count > 4096 || Assignments.Any(a => string.IsNullOrWhiteSpace(a.Key) || a.Key.Length > 4096 || !ids.Contains(a.Value))) throw new InvalidDataException("Invalid device assignment.");
        if (!Enum.IsDefined(Mode) || Theme is not ("System" or "Light" or "Dark") || ConflictTimeoutMilliseconds is < 100 or > 60000) throw new InvalidDataException("Invalid operating settings.");
        if (ApplicationRules is null || ApplicationRules.Count > 1024 || ApplicationRules.Any(r => r is null || r.Executable is null || r.Executable.Length > 32767 || (r.OwnerId is not null && !ids.Contains(r.OwnerId)) || r.Backend is null || r.Backend.Length > 128)) throw new InvalidDataException("Invalid application rules.");
        if (CompatibilityOverrides is null || CompatibilityOverrides.Count > 1024 || CompatibilityOverrides.Any(o => o.Key.Length > 32767 || !Enum.IsDefined(o.Value))) throw new InvalidDataException("Invalid compatibility override.");
        if (!Enum.IsDefined(ConflictPolicy) || !Enum.IsDefined(ClipboardMode)) throw new InvalidDataException("Invalid collaboration policy.");
        var layoutNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        if (SavedLayouts is null || SavedLayouts.Count > 64 || SavedLayouts.Any(l => l is null || string.IsNullOrWhiteSpace(l.Name) || l.Name.Length > 128 || !layoutNames.Add(l.Name) || !Enum.IsDefined(l.Preset)
            || l.Assignments is null || l.Assignments.Count > 128 || l.Assignments.Any(a => a is null || !ids.Contains(a.UserId) || !a.Region.IsValid || a.MonitorBounds is { IsValid: false } || a.MonitorId is { Length: > 4096 })))
            throw new InvalidDataException("Invalid saved layout.");
        if (ActiveLayout is not null && !layoutNames.Contains(ActiveLayout)) throw new InvalidDataException("Active layout does not exist.");
    }
}

public sealed class DeviceInfo
{
    public string Id { get; set; } = "";
    public string FriendlyName { get; set; } = "Unknown device";
    public DeviceKind Kind { get; set; }
    public string ConnectionType { get; set; } = "Unknown";
    public string Manufacturer { get; set; } = "Unknown";
    public string HardwareId { get; set; } = "";
    public bool Connected { get; set; } = true;
    public string? AssignedUserId { get; set; }
    public string Capabilities { get; set; } = "Observation only";
    public DateTimeOffset? LastActivity { get; set; }
    public DateTimeOffset ConnectedAt { get; set; } = DateTimeOffset.UtcNow;
    public bool IdentityMayChangeAcrossPorts { get; set; } = true;
    public static string StableId(string devicePath, string? serial = null, string? containerId = null)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(devicePath);
        // Without hardware serial/container identity, paths distinguish identical devices but may change across ports.
        var identity = !string.IsNullOrWhiteSpace(serial) ? $"serial:{containerId}:{DeviceModel(devicePath)}:{serial}:{DeviceCollection(devicePath)}" : $"path:{devicePath}";
        return Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(identity.ToUpperInvariant())));
    }
    private static string DeviceCollection(string path) => Regex.Match(path, "COL[0-9A-F]{2}", RegexOptions.IgnoreCase).Value;
    private static string DeviceModel(string path) => Regex.Match(path, "VID_[0-9A-F]{4}&PID_[0-9A-F]{4}", RegexOptions.IgnoreCase).Value;
}

public readonly record struct InputEvent(string DeviceId, InputKind Kind, double X = 0, double Y = 0, int Code = 0, double Value = 0, long Timestamp = 0, bool Synthetic = false, int ContactId = 0);
