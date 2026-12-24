using System.IO;
using System.Text.Json;
using KeyMate.Windows;

namespace KeyMate.App;

/// <summary>Shared-desktop routing preferences, stored beside config.json in routing.json (atomic write).</summary>
public sealed class RoutingSettings
{
    public int Version { get; set; } = 1;
    /// <summary>Each mouse drives its own pointer (low-level hook + Raw Input attribution).</summary>
    public bool RouteMouse { get; set; } = true;
    /// <summary>Each keyboard types into its own user's window.</summary>
    public bool RouteKeyboard { get; set; } = true;
    public bool HideSystemCursor { get; set; } = true;
    public bool BackgroundClicksDuringDrag { get; set; } = true;
    public int HoverLeaseMilliseconds { get; set; } = 140;
    /// <summary>Draw a neutral pointer for mice that are not assigned to anyone.</summary>
    public bool ShowUnassignedPointer { get; set; } = true;
    /// <summary>Presentation mode: people's mice are pointers only (point, annotate, laser) and their clicks never reach
    /// applications, except for the people listed in <see cref="PresentationClickThrough"/>.</summary>
    public bool PresentationPointerOnly { get; set; } = true;
    /// <summary>User ids whose clicks still reach applications in Presentation mode (e.g. the presenter).</summary>
    public List<string> PresentationClickThrough { get; set; } = new();
    /// <summary>What the primary button does in Presentation mode: Pen, Highlighter, Laser or Eraser.</summary>
    public string PresentationTool { get; set; } = "Pen";

    /// <summary>Local SDK pipe for KeyMate-aware apps (docs/SDK.md). Off by default (privacy: per-user input is shared with those apps).</summary>
    public bool SdkEnabled { get; set; }

    public static readonly string[] PresentationTools = { "Pen", "Highlighter", "Laser", "Eraser" };

    static readonly JsonSerializerOptions Json = new() { WriteIndented = true };

    public RouterOptions ToOptions() => new()
    {
        RouteMouse = RouteMouse,
        RouteKeyboard = RouteKeyboard,
        HideSystemCursor = HideSystemCursor,
        BackgroundClicksDuringDrag = BackgroundClicksDuringDrag,
        HoverLeaseMilliseconds = Math.Clamp(HoverLeaseMilliseconds, 40, 1000),
    };

    /// <summary>Router options for an operating mode. In Presentation mode (with <see cref="PresentationPointerOnly"/>)
    /// every user except the click-through list becomes pointer-only.</summary>
    public RouterOptions ToOptions(KeyMate.Core.OperatingMode mode, IEnumerable<string> userIds)
    {
        var options = ToOptions();
        if (mode != KeyMate.Core.OperatingMode.Presentation || !PresentationPointerOnly) return options;
        var pointerOnly = userIds.Where(id => !PresentationClickThrough.Contains(id)).ToHashSet(StringComparer.Ordinal);
        return pointerOnly.Count == 0 ? options : options with { PointerOnlyUsers = pointerOnly };
    }

    public static RoutingSettings Load(string path, out string? problem)
    {
        problem = null;
        try
        {
            if (!File.Exists(path)) return new();
            var loaded = JsonSerializer.Deserialize<RoutingSettings>(File.ReadAllText(path), Json) ?? new();
            loaded.HoverLeaseMilliseconds = Math.Clamp(loaded.HoverLeaseMilliseconds, 40, 1000);
            loaded.PresentationClickThrough ??= new();
            if (!PresentationTools.Contains(loaded.PresentationTool)) loaded.PresentationTool = "Pen";
            return loaded;
        }
        catch (Exception ex) when (ex is IOException or JsonException or UnauthorizedAccessException or NotSupportedException)
        {
            problem = "Routing settings could not be read; defaults are in use.";
            return new();
        }
    }

    public void Save(string path)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        var temp = path + "." + Environment.ProcessId + ".tmp";
        File.WriteAllText(temp, JsonSerializer.Serialize(this, Json));
        File.Move(temp, path, overwrite: true);
    }
}
