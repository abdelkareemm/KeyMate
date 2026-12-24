using System.Text.Json;
using System.Text.Json.Serialization;
using System.Text.Json.Nodes;

namespace KeyMate.Core;

public sealed class ConfigStore
{
    public string Path { get; }
    public string? LastRecoveryMessage { get; private set; }
    public static JsonSerializerOptions JsonOptions { get; } = new() { WriteIndented = true, PropertyNameCaseInsensitive = true, MaxDepth = 32, Converters = { new JsonStringEnumConverter() } };
    public ConfigStore(string path) => Path = System.IO.Path.GetFullPath(path);
    public KeyMateConfig Load()
    {
        LastRecoveryMessage = null;
        if (!File.Exists(Path)) return KeyMateConfig.CreateDefault();
        try
        {
            var config = Read(Path, out var originalVersion);
            if (originalVersion < KeyMateConfig.CurrentSchemaVersion)
            {
                // Keep the pre-migration file so a downgrade or a migration bug never loses the user's settings.
                var preserved = Path + ".v" + originalVersion + ".bak";
                if (!File.Exists(preserved)) File.Copy(Path, preserved);
                LastRecoveryMessage = $"Configuration was upgraded from version {originalVersion}; the original was preserved as {System.IO.Path.GetFileName(preserved)}.";
            }
            return config;
        }
        catch (Exception ex) when (ex is JsonException or InvalidDataException or IOException or UnauthorizedAccessException or ArgumentException or InvalidOperationException or FormatException)
        {
            if (File.Exists(Path + ".bak"))
            {
                try { var backup = Read(Path + ".bak"); LastRecoveryMessage = "Configuration was invalid. A validated backup was loaded; the original file was preserved."; return backup; }
                catch (Exception backupError) when (backupError is JsonException or InvalidDataException or IOException or UnauthorizedAccessException or ArgumentException or InvalidOperationException or FormatException) { }
            }
            LastRecoveryMessage = "Configuration could not be read. Safe defaults were loaded; the original file was preserved.";
            return KeyMateConfig.CreateDefault();
        }
    }
    private static KeyMateConfig Read(string path, out int originalVersion)
    {
        using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read);
        if (stream.Length > 4 * 1024 * 1024) throw new InvalidDataException("Configuration exceeds size limit.");
        var root = JsonNode.Parse(stream, documentOptions: new() { MaxDepth = 32 }) as JsonObject ?? throw new InvalidDataException("Configuration must be an object.");
        var versionNode = root.FirstOrDefault(p => string.Equals(p.Key, "SchemaVersion", StringComparison.OrdinalIgnoreCase));
        var version = versionNode.Value?.GetValue<int>() ?? 1;
        if (version is < 1 or > KeyMateConfig.CurrentSchemaVersion) throw new InvalidDataException("Unsupported configuration version.");
        originalVersion = version;
        if (versionNode.Key is not null) root.Remove(versionNode.Key);
        // Stepwise migrations; each step only adds data so older files keep their meaning.
        // v1 -> v2: v1 lacked the explicit ownership switch; absent property keeps unrestricted shared-desktop default.
        // v2 -> v3: new ConflictPolicy/ClipboardMode properties take safe defaults; existing per-profile workspaces are
        //           captured as a "Migrated layout" so the new layout model reflects what the user had configured.
        root["SchemaVersion"] = KeyMateConfig.CurrentSchemaVersion;
        var config = root.Deserialize<KeyMateConfig>(JsonOptions) ?? throw new InvalidDataException("Empty configuration.");
        if (version < 3 && config.SavedLayouts.Count == 0 && config.Profiles is not null && config.Profiles.Any(p => p?.Workspace is { IsValid: true }))
        {
            var migrated = new SavedLayout { Name = "Migrated layout", Preset = WorkspacePreset.Custom };
            foreach (var p in config.Profiles.Where(p => p?.Workspace is { IsValid: true }))
                migrated.Assignments.Add(new() { UserId = p.Id, MonitorId = p.MonitorId, Region = p.Workspace!.Value, Restricted = p.RestrictToWorkspace });
            config.SavedLayouts.Add(migrated);
            config.ActiveLayout = migrated.Name;
        }
        config.Validate();
        config.Assignments = new(config.Assignments, StringComparer.OrdinalIgnoreCase);
        return config;
    }
    private static KeyMateConfig Read(string path) => Read(path, out _);
    public void Save(KeyMateConfig config)
    {
        config.Validate();
        var directory = System.IO.Path.GetDirectoryName(Path)!;
        Directory.CreateDirectory(directory);
        var temp = System.IO.Path.Combine(directory, $".{System.IO.Path.GetFileName(Path)}.{Guid.NewGuid():N}.tmp");
        try
        {
            using (var stream = new FileStream(temp, FileMode.CreateNew, FileAccess.Write, FileShare.None, 4096, FileOptions.WriteThrough)) { JsonSerializer.Serialize(stream, config, JsonOptions); stream.Flush(true); }
            _ = Read(temp);
            if (File.Exists(Path))
            {
                // Do not replace a known-good backup with a corrupt source configuration.
                var sourceValid = false;
                try { _ = Read(Path); sourceValid = true; }
                catch (Exception ex) when (ex is JsonException or InvalidDataException or IOException or UnauthorizedAccessException or ArgumentException or InvalidOperationException or FormatException) { }
                if (!sourceValid) File.Copy(Path, Path + ".corrupt-" + DateTime.UtcNow.ToString("yyyyMMddHHmmssfffffff"), false);
                File.Replace(temp, Path, sourceValid ? Path + ".bak" : null, true);
            }
            else File.Move(temp, Path);
        }
        finally { if (File.Exists(temp)) File.Delete(temp); }
    }
    public KeyMateConfig Import(string sourcePath) { var config = Read(sourcePath); Save(config); return config; }
    public void Export(KeyMateConfig config, string destinationPath) => new ConfigStore(destinationPath).Save(config);
    public KeyMateConfig Reset() { var defaults = KeyMateConfig.CreateDefault(); Save(defaults); return defaults; }
}
