namespace KeyMate.Core;

public readonly record struct WindowIdentity(nint Handle, int ProcessId, long ProcessStartTicks);
public sealed record WindowOwnership(string? OwnerId, bool Shared = true, bool Restricted = false, bool Locked = false);

/// <summary>Optional logical policy only; this does not create an OS security boundary.</summary>
public sealed class WindowOwnershipManager
{
    private readonly Dictionary<WindowIdentity, WindowOwnership> ownership = new();
    public bool Enabled { get; set; }
    public WindowOwnership Get(WindowIdentity window) => ownership.GetValueOrDefault(window) ?? new(null);
    public bool CanInteract(WindowIdentity window, string userId)
    {
        if (!Enabled) return true;
        var value = Get(window);
        return !value.Restricted && (value.Shared || value.OwnerId is null || value.OwnerId == userId);
    }
    public bool Claim(WindowIdentity window, string userId)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(userId);
        var current = Get(window);
        if (current.OwnerId is not null && current.OwnerId != userId) return false;
        ownership[window] = current with { OwnerId = userId, Shared = false };
        return true;
    }
    public bool Update(WindowIdentity window, string requestingUserId, WindowOwnership value)
    {
        var current = Get(window);
        if (current.Locked || current.OwnerId is not null && current.OwnerId != requestingUserId) return false;
        ownership[window] = value;
        return true;
    }
    public bool Unlock(WindowIdentity window, string userId)
    {
        var current = Get(window);
        if (current.OwnerId != userId) return false;
        ownership[window] = current with { Locked = false };
        return true;
    }
    public bool Release(WindowIdentity window, string userId)
    {
        var current = Get(window);
        return !current.Locked && current.OwnerId == userId && ownership.Remove(window);
    }
    public void Prune(IEnumerable<WindowIdentity> liveWindows)
    {
        var live = liveWindows.ToHashSet();
        foreach (var stale in ownership.Keys.Where(w => !live.Contains(w)).ToArray()) ownership.Remove(stale);
    }
    public void Reset() => ownership.Clear();
}

public static class WorkspaceLayouts
{
    public static IReadOnlyList<RectD> VerticalSplit(RectD screen, int users) => Split(screen, users, false);
    public static IReadOnlyList<RectD> HorizontalSplit(RectD screen, int users) => Split(screen, users, true);
    private static IReadOnlyList<RectD> Split(RectD screen, int users, bool horizontal)
    {
        if (!screen.IsValid || users is < 1 or > 128 || (horizontal ? screen.Height : screen.Width) < users) throw new ArgumentOutOfRangeException(nameof(users));
        var result = new RectD[users];
        for (var i = 0; i < users; i++)
        {
            var start = Math.Floor((horizontal ? screen.Height : screen.Width) * i / users);
            var end = Math.Floor((horizontal ? screen.Height : screen.Width) * (i + 1) / users);
            result[i] = horizontal ? new(screen.X, screen.Y + start, screen.Width, end - start) : new(screen.X + start, screen.Y, end - start, screen.Height);
        }
        return result;
    }
}
