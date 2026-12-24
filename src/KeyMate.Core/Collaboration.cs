using System.Globalization;
using System.Text.Json;
using System.Text.RegularExpressions;

namespace KeyMate.Core;

// Pure, Windows-independent collaboration policy (masterprompt §8, §14, §15, §17, §18, §19).
// Everything here is deterministic and unit-tested in tests/KeyMate.Tests; the Windows layer and App consume it.

public enum ConflictPolicy { FirstInteraction, OwnerPriority, ExplicitHandoff, Shared }
public enum ClipboardMode { SharedSystem, PerUserLogical, ExplicitCommands, Disabled }
public enum ActionScope { Local, SharedApplication, GlobalSystem, Destructive }
public enum WorkspacePreset { Shared, SideBySide, TopBottom, OnePerMonitor, SharedPrimary, PresenterAudience, Custom }
public enum ShortcutIssueSeverity { Info, Warning, Error }

[Flags]
public enum ShortcutModifiers { None = 0, Ctrl = 1, Alt = 2, Shift = 4, Win = 8 }

public readonly record struct ShortcutChord(ShortcutModifiers Modifiers, string Key)
{
    private static readonly Dictionary<string, string> NamedKeys = new(StringComparer.OrdinalIgnoreCase)
    {
        ["Tab"] = "Tab", ["Esc"] = "Esc", ["Escape"] = "Esc", ["Enter"] = "Enter", ["Return"] = "Enter", ["Space"] = "Space",
        ["Delete"] = "Delete", ["Del"] = "Delete", ["Backspace"] = "Backspace", ["Back"] = "Backspace", ["Insert"] = "Insert", ["Ins"] = "Insert",
        ["Home"] = "Home", ["End"] = "End", ["PageUp"] = "PageUp", ["PgUp"] = "PageUp", ["PageDown"] = "PageDown", ["PgDn"] = "PageDown",
        ["Up"] = "Up", ["Down"] = "Down", ["Left"] = "Left", ["Right"] = "Right", ["PrintScreen"] = "PrintScreen", ["PrtSc"] = "PrintScreen",
        ["Plus"] = "Plus", ["Minus"] = "Minus", ["Pause"] = "Pause",
    };

    public bool IsValid => !string.IsNullOrEmpty(Key);
    public override string ToString()
    {
        var parts = new List<string>(5);
        if (Modifiers.HasFlag(ShortcutModifiers.Ctrl)) parts.Add("Ctrl");
        if (Modifiers.HasFlag(ShortcutModifiers.Alt)) parts.Add("Alt");
        if (Modifiers.HasFlag(ShortcutModifiers.Shift)) parts.Add("Shift");
        if (Modifiers.HasFlag(ShortcutModifiers.Win)) parts.Add("Win");
        parts.Add(Key);
        return string.Join('+', parts);
    }

    /// <summary>Parses "Ctrl+Alt+F6", "ctrl + shift + a", "Win+L". Exactly one non-modifier key is required.</summary>
    public static bool TryParse(string? text, out ShortcutChord chord)
    {
        chord = default;
        if (string.IsNullOrWhiteSpace(text) || text.Length > 128) return false;
        var mods = ShortcutModifiers.None;
        string? key = null;
        foreach (var raw in text.Split('+'))
        {
            var token = raw.Trim();
            if (token.Length == 0) return false;
            var mod = token.ToUpperInvariant() switch
            {
                "CTRL" or "CONTROL" => ShortcutModifiers.Ctrl,
                "ALT" => ShortcutModifiers.Alt,
                "SHIFT" => ShortcutModifiers.Shift,
                "WIN" or "WINDOWS" or "META" => ShortcutModifiers.Win,
                _ => ShortcutModifiers.None,
            };
            if (mod != ShortcutModifiers.None)
            {
                if (mods.HasFlag(mod) || key is not null) return false; // duplicate modifier or modifier after key
                mods |= mod;
                continue;
            }
            if (key is not null) return false;
            key = NormalizeKey(token);
            if (key is null) return false;
        }
        if (key is null) return false;
        chord = new(mods, key);
        return true;
    }

    private static string? NormalizeKey(string token)
    {
        if (token.Length == 1 && char.IsAsciiLetterOrDigit(token[0])) return token.ToUpperInvariant();
        if (NamedKeys.TryGetValue(token, out var named)) return named;
        var f = Regex.Match(token, "^[Ff]([1-9]|1[0-9]|2[0-4])$");
        return f.Success ? "F" + f.Groups[1].Value : null;
    }
}

public sealed record ShortcutIssue(string? UserId, string Shortcut, ShortcutIssueSeverity Severity, string Message);

public static class ShortcutPolicy
{
    public static readonly ShortcutChord EmergencyRestore = new(ShortcutModifiers.Ctrl | ShortcutModifiers.Alt, "F11");

    // Combinations Windows owns globally; KeyMate must never capture them for one user (§19, §22).
    private static readonly HashSet<string> WindowsGlobal = new(StringComparer.Ordinal)
    {
        "Ctrl+Alt+Delete", "Ctrl+Shift+Esc", "Alt+Tab", "Alt+Shift+Tab", "Ctrl+Alt+Tab", "Alt+Esc", "Ctrl+Esc", "Alt+F4", "Alt+Space", "PrintScreen",
    };

    // Per-application shortcuts that users expect to keep working inside apps; assigning them to KeyMate actions shadows them.
    private static readonly HashSet<string> CommonApplication = new(StringComparer.Ordinal)
    {
        "Ctrl+C", "Ctrl+V", "Ctrl+X", "Ctrl+Z", "Ctrl+Y", "Ctrl+A", "Ctrl+S", "Ctrl+F", "Ctrl+P", "Ctrl+N", "Ctrl+O", "Ctrl+W", "Ctrl+T", "Ctrl+Tab", "Ctrl+Shift+Tab",
    };

    public static bool IsWindowsGlobal(ShortcutChord chord) => chord.Modifiers.HasFlag(ShortcutModifiers.Win) || WindowsGlobal.Contains(chord.ToString());

    /// <summary>Classifies a key combination so the router/arbiter can treat OS-global and destructive actions specially (§15).</summary>
    public static ActionScope Classify(ShortcutChord chord)
    {
        var text = chord.ToString();
        if (text is "Alt+F4" or "Ctrl+Alt+Delete" or "Win+L" or "Ctrl+W" or "Ctrl+Shift+Delete" or "Shift+Delete") return ActionScope.Destructive;
        if (IsWindowsGlobal(chord)) return ActionScope.GlobalSystem;
        if (chord.Modifiers.HasFlag(ShortcutModifiers.Ctrl) || chord.Modifiers.HasFlag(ShortcutModifiers.Alt)) return ActionScope.SharedApplication;
        return ActionScope.Local;
    }

    /// <summary>Validates every user's shortcut table: syntax, emergency reservation, Windows-global conflicts, duplicates, typing collisions.</summary>
    public static IReadOnlyList<ShortcutIssue> Validate(IEnumerable<UserProfile> profiles)
    {
        var issues = new List<ShortcutIssue>();
        var owners = new Dictionary<string, List<string>>(StringComparer.Ordinal);
        foreach (var profile in profiles)
        {
            var seen = new HashSet<string>(StringComparer.Ordinal);
            foreach (var entry in profile.Shortcuts)
            {
                if (!ShortcutChord.TryParse(entry.Key, out var chord)) { issues.Add(new(profile.Id, entry.Key, ShortcutIssueSeverity.Error, "Not a valid key combination.")); continue; }
                var normal = chord.ToString();
                if (!seen.Add(normal)) { issues.Add(new(profile.Id, normal, ShortcutIssueSeverity.Error, "Assigned more than once for this user.")); continue; }
                if (chord == EmergencyRestore) issues.Add(new(profile.Id, normal, ShortcutIssueSeverity.Error, "Reserved for emergency restore."));
                else if (IsWindowsGlobal(chord)) issues.Add(new(profile.Id, normal, ShortcutIssueSeverity.Error, "Conflicts with a Windows system shortcut."));
                else if (CommonApplication.Contains(normal)) issues.Add(new(profile.Id, normal, ShortcutIssueSeverity.Warning, "Shadows a common application shortcut."));
                else if ((chord.Modifiers & ~ShortcutModifiers.Shift) == ShortcutModifiers.None && !Regex.IsMatch(chord.Key, "^F[0-9]+$"))
                    issues.Add(new(profile.Id, normal, ShortcutIssueSeverity.Warning, "Without Ctrl or Alt this key would interfere with typing."));
                if (!owners.TryGetValue(normal, out var list)) owners[normal] = list = new();
                list.Add(profile.Id);
            }
        }
        // Per-user shortcuts are routed by keyboard, so sharing a chord across users is legal but worth surfacing.
        foreach (var (chord, users) in owners.Where(o => o.Value.Count > 1))
            issues.Add(new(null, chord, ShortcutIssueSeverity.Info, "Also used by: " + string.Join(", ", users)));
        return issues;
    }
}

public sealed record ControlRequest(string Resource, string RequesterId, string HolderId, DateTimeOffset RequestedAt);
public sealed record ArbitrationDecision(bool Granted, string? HolderId, bool RequiresConfirmation, string Reason);

/// <summary>
/// Arbitrates only genuinely conflicting interaction (same control, same drag/selection, OS-global action) per §15.
/// Non-conflicting interaction is never routed through here. Not thread-safe: owned by the router/UI input thread.
/// </summary>
public sealed class ConflictArbiter
{
    private readonly Dictionary<string, (string User, DateTimeOffset Expires)> leases = new(StringComparer.Ordinal);
    private readonly List<ControlRequest> requests = new();
    public ConflictPolicy Policy { get; set; }
    public TimeSpan Timeout { get; set; }
    public IReadOnlyList<ControlRequest> PendingRequests => requests;
    public event Action<ControlRequest>? ControlRequested;

    public ConflictArbiter(ConflictPolicy policy = ConflictPolicy.FirstInteraction, TimeSpan? timeout = null)
    {
        Policy = policy;
        Timeout = timeout ?? TimeSpan.FromMilliseconds(1500);
        if (Timeout <= TimeSpan.Zero) throw new ArgumentOutOfRangeException(nameof(timeout));
    }

    public string? Holder(string resource, DateTimeOffset now) =>
        leases.TryGetValue(resource, out var lease) && (Policy == ConflictPolicy.ExplicitHandoff || lease.Expires > now) ? lease.User : null;

    /// <param name="ownerId">Owner of the resource (window/app/workspace), when ownership is enabled.</param>
    public ArbitrationDecision Request(string resource, string userId, DateTimeOffset now, ActionScope scope = ActionScope.Local, string? ownerId = null)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(resource);
        ArgumentException.ThrowIfNullOrWhiteSpace(userId);
        var confirm = scope == ActionScope.Destructive;
        // Shared policy: everyone may interact, except OS-global/destructive actions which stay exclusive.
        if (Policy == ConflictPolicy.Shared && scope is ActionScope.Local or ActionScope.SharedApplication)
            return new(true, null, false, "Shared resource.");
        var holder = Holder(resource, now);
        if (holder is null || holder == userId) return Grant(resource, userId, now, confirm, holder is null ? "Available." : "Lease renewed.");
        if (Policy == ConflictPolicy.OwnerPriority && ownerId == userId && scope != ActionScope.Destructive)
            return Grant(resource, userId, now, confirm, "Owner priority.");
        var request = new ControlRequest(resource, userId, holder, now);
        if (!requests.Any(r => r.Resource == resource && r.RequesterId == userId)) { requests.Add(request); ControlRequested?.Invoke(request); }
        return new(false, holder, confirm, "Held by another user; control requested.");
    }

    /// <summary>The holder (or anyone when unheld) hands control to another user; satisfies that user's pending request.</summary>
    public bool Handoff(string resource, string fromUserId, string toUserId, DateTimeOffset now)
    {
        var holder = Holder(resource, now);
        if (holder is not null && holder != fromUserId) return false;
        Grant(resource, toUserId, now, false, "Handoff.");
        return true;
    }

    public void Release(string resource, string userId)
    {
        if (leases.TryGetValue(resource, out var lease) && lease.User == userId) leases.Remove(resource);
        requests.RemoveAll(r => r.Resource == resource && r.RequesterId == userId);
    }

    public void ReleaseUser(string userId)
    {
        foreach (var key in leases.Where(l => l.Value.User == userId).Select(l => l.Key).ToList()) leases.Remove(key);
        requests.RemoveAll(r => r.RequesterId == userId || r.HolderId == userId);
    }

    public void Clear() { leases.Clear(); requests.Clear(); }

    private ArbitrationDecision Grant(string resource, string userId, DateTimeOffset now, bool confirm, string reason)
    {
        leases[resource] = (userId, now + Timeout);
        requests.RemoveAll(r => r.Resource == resource && r.RequesterId == userId);
        return new(true, userId, confirm, reason);
    }
}

public sealed record ClipboardTransferRequest(int Id, string FromUserId, string ToUserId);
public enum ClipboardTarget { SystemClipboard, LogicalClipboard, Rejected }

/// <summary>Clipboard policy per §18. Logical contents are memory-only and never written to disk.</summary>
public sealed class ClipboardBroker
{
    private readonly LogicalClipboard store = new() { SharingEnabled = true };
    private readonly List<ClipboardTransferRequest> pending = new();
    private int nextId = 1;
    public ClipboardMode Mode { get; set; }
    public IReadOnlyList<ClipboardTransferRequest> PendingTransfers => pending;
    public ClipboardBroker(ClipboardMode mode = ClipboardMode.SharedSystem) => Mode = mode;

    /// <summary>Decides where a user's ordinary copy goes. SystemClipboard means: let Windows handle it natively.</summary>
    public ClipboardTarget Copy(string userId, string text)
    {
        switch (Mode)
        {
            case ClipboardMode.SharedSystem: return ClipboardTarget.SystemClipboard;
            case ClipboardMode.PerUserLogical: store.Set(userId, text); return ClipboardTarget.LogicalClipboard;
            default: return ClipboardTarget.Rejected; // ExplicitCommands requires CopyExplicit; Disabled blocks.
        }
    }

    /// <summary>Explicit "copy to my KeyMate clipboard" command (works in PerUserLogical and ExplicitCommands modes).</summary>
    public bool CopyExplicit(string userId, string text)
    {
        if (Mode is not (ClipboardMode.PerUserLogical or ClipboardMode.ExplicitCommands)) return false;
        store.Set(userId, text);
        return true;
    }

    /// <summary>Returns the user's logical contents, or null meaning "use the system clipboard / nothing".</summary>
    public string? Paste(string userId) => Mode is ClipboardMode.PerUserLogical or ClipboardMode.ExplicitCommands ? store.Get(userId) : null;

    public ClipboardTransferRequest? RequestTransfer(string fromUserId, string toUserId)
    {
        if (Mode is ClipboardMode.SharedSystem or ClipboardMode.Disabled || fromUserId == toUserId || store.Get(fromUserId) is null) return null;
        var request = new ClipboardTransferRequest(nextId++, fromUserId, toUserId);
        pending.Add(request);
        return request;
    }

    /// <summary>Only the receiving user may approve a transfer.</summary>
    public bool Approve(int requestId, string approverId)
    {
        var request = pending.FirstOrDefault(r => r.Id == requestId);
        if (request is null || request.ToUserId != approverId) return false;
        pending.Remove(request);
        return store.Transfer(request.FromUserId, request.ToUserId, true);
    }

    public bool Deny(int requestId) => pending.RemoveAll(r => r.Id == requestId) > 0;
    public void Clear() { store.Clear(); pending.Clear(); }
}

public sealed record MonitorInfo(string Id, RectD Bounds, bool Primary);

public sealed class WorkspaceAssignment
{
    public string UserId { get; set; } = "";
    public string? MonitorId { get; set; }
    /// <summary>Bounds of the monitor when the layout was saved; used to rescale on reconnection.</summary>
    public RectD? MonitorBounds { get; set; }
    public RectD Region { get; set; }
    public bool Restricted { get; set; }
    /// <summary>True when the saved monitor was missing and the region was mapped onto the primary monitor.</summary>
    public bool Fallback { get; set; }
}

public sealed class SavedLayout
{
    public string Name { get; set; } = "";
    public WorkspacePreset Preset { get; set; }
    public List<WorkspaceAssignment> Assignments { get; set; } = new();
}

/// <summary>Workspace presets per §17. Regions are "home areas"; restriction is opt-in (shared desktop is the default).</summary>
public static class WorkspacePresets
{
    public static IReadOnlyList<MonitorInfo> Ordered(IReadOnlyList<MonitorInfo> monitors) =>
        monitors.OrderByDescending(m => m.Primary).ThenBy(m => m.Bounds.X).ThenBy(m => m.Bounds.Y).ThenBy(m => m.Id, StringComparer.Ordinal).ToList();

    public static RectD VirtualBounds(IReadOnlyList<MonitorInfo> monitors)
    {
        if (monitors.Count == 0) throw new ArgumentException("At least one monitor is required.", nameof(monitors));
        var left = monitors.Min(m => m.Bounds.X); var top = monitors.Min(m => m.Bounds.Y);
        var right = monitors.Max(m => m.Bounds.X + m.Bounds.Width); var bottom = monitors.Max(m => m.Bounds.Y + m.Bounds.Height);
        return new(left, top, right - left, bottom - top);
    }

    public static SavedLayout Build(WorkspacePreset preset, IReadOnlyList<string> userIds, IReadOnlyList<MonitorInfo> monitors, bool restrict = false, string? name = null)
    {
        if (userIds.Count == 0) throw new ArgumentException("At least one user is required.", nameof(userIds));
        if (preset == WorkspacePreset.Custom) throw new ArgumentException("Custom layouts are saved from explicit assignments.", nameof(preset));
        var ordered = Ordered(monitors);
        if (ordered.Any(m => !m.Bounds.IsValid)) throw new ArgumentException("Invalid monitor bounds.", nameof(monitors));
        var primary = ordered[0];
        var all = VirtualBounds(ordered);
        var layout = new SavedLayout { Name = name ?? preset.ToString(), Preset = preset };
        void Add(string user, MonitorInfo? monitor, RectD region, bool restricted) =>
            layout.Assignments.Add(new() { UserId = user, MonitorId = monitor?.Id, MonitorBounds = monitor?.Bounds, Region = region, Restricted = restricted });
        switch (preset)
        {
            case WorkspacePreset.Shared:
                foreach (var u in userIds) Add(u, null, all, false);
                break;
            case WorkspacePreset.SharedPrimary:
                foreach (var u in userIds) Add(u, primary, primary.Bounds, restrict);
                break;
            case WorkspacePreset.SideBySide:
            case WorkspacePreset.TopBottom:
                var split = preset == WorkspacePreset.SideBySide ? WorkspaceLayouts.VerticalSplit(primary.Bounds, userIds.Count) : WorkspaceLayouts.HorizontalSplit(primary.Bounds, userIds.Count);
                for (var i = 0; i < userIds.Count; i++) Add(userIds[i], primary, split[i], restrict);
                break;
            case WorkspacePreset.OnePerMonitor:
                // Users beyond the monitor count share monitors side by side.
                for (var m = 0; m < ordered.Count; m++)
                {
                    var group = Enumerable.Range(0, userIds.Count).Where(i => i % ordered.Count == m).ToList();
                    if (group.Count == 0) continue;
                    var parts = WorkspaceLayouts.VerticalSplit(ordered[m].Bounds, group.Count);
                    for (var g = 0; g < group.Count; g++) Add(userIds[group[g]], ordered[m], parts[g], restrict);
                }
                break;
            case WorkspacePreset.PresenterAudience:
                // Presenter (first user) roams everywhere; audience members share the secondary display (or the primary on single-monitor systems).
                Add(userIds[0], null, all, false);
                var audience = ordered.Count > 1 ? ordered[1] : primary;
                foreach (var u in userIds.Skip(1)) Add(u, audience, audience.Bounds, restrict);
                break;
            default: throw new ArgumentOutOfRangeException(nameof(preset));
        }
        return layout;
    }

    /// <summary>Maps a saved layout onto the currently connected monitors (§17 "persist across reconnections").</summary>
    public static SavedLayout Reconcile(SavedLayout saved, IReadOnlyList<MonitorInfo> monitors)
    {
        var ordered = Ordered(monitors);
        var primary = ordered[0];
        var all = VirtualBounds(ordered);
        var result = new SavedLayout { Name = saved.Name, Preset = saved.Preset };
        foreach (var a in saved.Assignments)
        {
            var copy = new WorkspaceAssignment { UserId = a.UserId, MonitorId = a.MonitorId, MonitorBounds = a.MonitorBounds, Region = a.Region, Restricted = a.Restricted };
            if (a.MonitorId is null) copy.Region = saved.Preset == WorkspacePreset.Shared || saved.Preset == WorkspacePreset.PresenterAudience || !Within(a.Region, all) ? all : a.Region;
            else
            {
                var current = ordered.FirstOrDefault(m => m.Id == a.MonitorId);
                var target = current ?? primary;
                copy.Fallback = current is null;
                copy.MonitorId = target.Id;
                copy.MonitorBounds = target.Bounds;
                copy.Region = a.MonitorBounds is { IsValid: true } from ? Rescale(a.Region, from, target.Bounds) : target.Bounds;
            }
            result.Assignments.Add(copy);
        }
        return result;
    }

    /// <summary>Writes a layout into profiles (Workspace, MonitorId, RestrictToWorkspace). Unknown users are ignored.</summary>
    public static void Apply(KeyMateConfig config, SavedLayout layout)
    {
        foreach (var a in layout.Assignments)
        {
            var profile = config.Profiles.FirstOrDefault(p => p.Id == a.UserId);
            if (profile is null) continue;
            profile.Workspace = a.Region;
            profile.MonitorId = a.MonitorId;
            profile.RestrictToWorkspace = a.Restricted;
        }
    }

    private static bool Within(RectD inner, RectD outer) =>
        inner.IsValid && inner.X >= outer.X && inner.Y >= outer.Y && inner.X + inner.Width <= outer.X + outer.Width && inner.Y + inner.Height <= outer.Y + outer.Height;

    private static RectD Rescale(RectD region, RectD from, RectD to)
    {
        var sx = to.Width / from.Width; var sy = to.Height / from.Height;
        return new(to.X + (region.X - from.X) * sx, to.Y + (region.Y - from.Y) * sy, region.Width * sx, region.Height * sy);
    }
}

/// <summary>Per-app rules (§14, §16): matching, ownership of new windows, lock enforcement.</summary>
public static class ApplicationRuleResolver
{
    /// <summary>Full-path rules win over file-name rules; comparisons are case-insensitive (Windows paths).</summary>
    public static ApplicationRule? Match(IEnumerable<ApplicationRule> rules, string executablePath)
    {
        if (string.IsNullOrWhiteSpace(executablePath)) return null;
        var fileName = Path.GetFileName(executablePath);
        ApplicationRule? byName = null;
        foreach (var rule in rules)
        {
            if (string.IsNullOrWhiteSpace(rule.Executable)) continue;
            if (string.Equals(rule.Executable, executablePath, StringComparison.OrdinalIgnoreCase)) return rule;
            if (byName is null && !rule.Executable.Contains('\\') && !rule.Executable.Contains('/') && string.Equals(rule.Executable, fileName, StringComparison.OrdinalIgnoreCase)) byName = rule;
        }
        return byName;
    }

    /// <summary>Owner for a newly opened window: rule owner, else (only when ownership is enabled and the app is not shared) the launching user.</summary>
    public static string? OwnerForNewWindow(KeyMateConfig config, string executablePath, string? launchingUserId)
    {
        var rule = Match(config.ApplicationRules, executablePath);
        if (rule?.OwnerId is not null) return rule.OwnerId;
        if (!config.OwnershipEnabled || rule is { Shared: true }) return null;
        return launchingUserId;
    }

    public static bool CanInteract(KeyMateConfig config, string executablePath, string userId)
    {
        var rule = Match(config.ApplicationRules, executablePath);
        if (rule is null || !config.OwnershipEnabled) return true; // shared desktop default: no restriction
        return !(rule.Locked || rule.Restricted) || rule.OwnerId is null || rule.OwnerId == userId;
    }

    public static CompatibilityLevel Compatibility(KeyMateConfig config, string executablePath)
    {
        var name = Path.GetFileName(executablePath);
        if (config.CompatibilityOverrides.TryGetValue(executablePath, out var level) || config.CompatibilityOverrides.TryGetValue(name, out level)) return level;
        var rule = Match(config.ApplicationRules, executablePath);
        return rule is not null && Enum.TryParse<CompatibilityLevel>(rule.Backend, true, out var parsed) ? parsed : CompatibilityLevel.CoordinatedSharedControl;
    }
}

/// <summary>Cursor color palettes (§8) and WCAG contrast helpers.</summary>
public static class ColorPalettes
{
    public static IReadOnlyList<string> Standard => KeyMateConfig.DefaultColors;
    /// <summary>Each colour has ≥4.5:1 contrast against white backgrounds; paired with a white outline it stays visible on dark ones.</summary>
    public static readonly IReadOnlyList<string> HighContrast = ["#0040C0", "#006B3C", "#6A1B9A", "#A33F00", "#A3004F", "#005F70"];
    /// <summary>Okabe–Ito colour-blind-safe palette.</summary>
    public static readonly IReadOnlyList<string> ColorBlindSafe = ["#0072B2", "#009E73", "#CC79A7", "#E69F00", "#56B4E9", "#D55E00"];

    public static double RelativeLuminance(string hex)
    {
        if (hex is null || !Regex.IsMatch(hex, "^#[0-9A-Fa-f]{6}$")) throw new ArgumentException("Expected #RRGGBB.", nameof(hex));
        static double Channel(int v) { var c = v / 255.0; return c <= 0.03928 ? c / 12.92 : Math.Pow((c + 0.055) / 1.055, 2.4); }
        var rgb = int.Parse(hex.AsSpan(1), NumberStyles.HexNumber, CultureInfo.InvariantCulture);
        return 0.2126 * Channel((rgb >> 16) & 0xFF) + 0.7152 * Channel((rgb >> 8) & 0xFF) + 0.0722 * Channel(rgb & 0xFF);
    }

    public static double ContrastRatio(string a, string b)
    {
        var la = RelativeLuminance(a); var lb = RelativeLuminance(b);
        return (Math.Max(la, lb) + 0.05) / (Math.Min(la, lb) + 0.05);
    }

    /// <summary>First palette colour not used by any profile; cycles when all are taken.</summary>
    public static string NextColor(IEnumerable<UserProfile> profiles, IReadOnlyList<string>? palette = null)
    {
        palette ??= Standard;
        var used = new HashSet<string>(profiles.Select(p => p.Color), StringComparer.OrdinalIgnoreCase);
        return palette.FirstOrDefault(c => !used.Contains(c)) ?? palette[used.Count % palette.Count];
    }
}

/// <summary>Single-profile export/import (§8, §26). Imported profiles never carry device assignments.</summary>
public static class ProfilePortability
{
    public const string Format = "keymate-profile";
    public const int FormatVersion = 1;
    private sealed class Envelope { public string Format { get; set; } = ""; public int Version { get; set; } public UserProfile? Profile { get; set; } }

    public static string Export(UserProfile profile) =>
        JsonSerializer.Serialize(new Envelope { Format = Format, Version = FormatVersion, Profile = profile }, ConfigStore.JsonOptions);

    /// <summary>Adds the profile to <paramref name="config"/>. On an id collision it is replaced (if requested) or given a fresh id. The config is validated; on failure nothing changes.</summary>
    public static UserProfile Import(KeyMateConfig config, string json, bool replaceExisting = false)
    {
        if (json is null || json.Length > 1024 * 1024) throw new InvalidDataException("Profile file is too large.");
        Envelope envelope;
        try { envelope = JsonSerializer.Deserialize<Envelope>(json, ConfigStore.JsonOptions) ?? throw new InvalidDataException("Empty profile file."); }
        catch (JsonException ex) { throw new InvalidDataException("Profile file is not valid JSON.", ex); }
        if (envelope.Format != Format || envelope.Version is < 1 or > FormatVersion || envelope.Profile is null) throw new InvalidDataException("Not a KeyMate profile file.");
        var profile = envelope.Profile;
        var existing = config.Profiles.FindIndex(p => p.Id == profile.Id);
        var snapshot = config.Profiles.ToList();
        if (existing >= 0 && replaceExisting) config.Profiles[existing] = profile;
        else
        {
            if (existing >= 0 || string.IsNullOrWhiteSpace(profile.Id))
            {
                var n = config.Profiles.Count + 1;
                while (config.Profiles.Any(p => p.Id == "user-" + n)) n++;
                profile.Id = "user-" + n;
            }
            config.Profiles.Add(profile);
        }
        try { config.Validate(); }
        catch { config.Profiles = snapshot; throw; }
        return profile;
    }
}
