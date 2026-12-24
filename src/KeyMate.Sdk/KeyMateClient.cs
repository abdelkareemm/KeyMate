using System.IO.Pipes;

namespace KeyMate.Sdk;

/// <summary>Options for <see cref="KeyMateClient"/>.</summary>
public sealed class KeyMateClientOptions
{
    /// <summary>Name shown in KeyMate's list of connected apps (max 128 characters).</summary>
    public string AppName { get; init; } = AppDomain.CurrentDomain.FriendlyName;
    /// <summary>
    /// Tell KeyMate this app handles per-user input itself (it reads SDK events instead of ordinary Windows input in its
    /// windows). KeyMate exposes this as a hint for its router; see docs/SDK.md "Double delivery".
    /// </summary>
    public bool ClaimInput { get; init; } = true;
    /// <summary>Pipe name override (tests). Default: <see cref="KeyMateProtocol.CurrentSessionPipeName"/>.</summary>
    public string? PipeName { get; init; }
    /// <summary>Delay between connection attempts while KeyMate is not running.</summary>
    public TimeSpan ReconnectDelay { get; init; } = TimeSpan.FromSeconds(1);
    /// <summary>Delay before retrying after KeyMate refused the connection.</summary>
    public TimeSpan DeniedRetryDelay { get; init; } = TimeSpan.FromSeconds(10);
    /// <summary>Timeout of a single connection attempt.</summary>
    public TimeSpan ConnectTimeout { get; init; } = TimeSpan.FromMilliseconds(500);
    /// <summary>
    /// Where events are raised. Default: the <see cref="SynchronizationContext.Current"/> of the thread that constructed
    /// the client (the UI thread in WPF/WinForms), or the background reader thread when there is none.
    /// </summary>
    public SynchronizationContext? SynchronizationContext { get; init; }
}

/// <summary>
/// Connects a KeyMate-aware application to KeyMate. Raises independent per-user pointer, button, wheel, focus and key
/// events for the users whose pointer or keyboard target is in this process's windows. Connects lazily and reconnects
/// automatically; when KeyMate is not running the app simply sees <see cref="IsConnected"/> = false and should fall back
/// to ordinary Windows input. State properties are updated on the event thread, right before the matching event.
/// </summary>
public sealed class KeyMateClient : IDisposable, IAsyncDisposable
{
    readonly KeyMateClientOptions options;
    readonly SynchronizationContext? context;
    readonly string pipeName;
    readonly SemaphoreSlim writeLock = new(1, 1);
    readonly CancellationTokenSource stop = new();
    readonly Dictionary<string, KeyMateUser> users = new(StringComparer.Ordinal);
    readonly Dictionary<string, PointerMessage> pointers = new(StringComparer.Ordinal);
    readonly HashSet<string> focused = new(StringComparer.Ordinal);
    Task? loop;
    volatile NamedPipeClientStream? pipe;
    bool claim;
    int disposed;

    public KeyMateClient(KeyMateClientOptions? options = null)
    {
        this.options = options ?? new KeyMateClientOptions();
        context = this.options.SynchronizationContext ?? SynchronizationContext.Current;
        pipeName = this.options.PipeName ?? KeyMateProtocol.CurrentSessionPipeName();
        claim = this.options.ClaimInput;
    }

    // ------------------------------------------------------------------ state (event thread)

    public bool IsConnected { get; private set; }
    /// <summary>KeyMate's shared-desktop routing is active: users have independent pointers and SDK input flows.</summary>
    public bool RoutingActive { get; private set; }
    public WelcomeMessage? Session { get; private set; }
    public string? LastDenial { get; private set; }
    public IReadOnlyCollection<KeyMateUser> Users => users.Values;
    /// <summary>Last pointer of every user currently inside this app's windows.</summary>
    public IReadOnlyDictionary<string, PointerMessage> Pointers => pointers;
    /// <summary>Users whose keyboard target is currently one of this app's windows.</summary>
    public IReadOnlyCollection<string> FocusedUsers => focused;
    public KeyMateUser? FindUser(string id) => users.TryGetValue(id, out var u) ? u : null;

    // ------------------------------------------------------------------ events

    public event Action<bool>? ConnectionChanged;
    public event Action<string>? Denied;
    public event Action<bool>? RoutingChanged;
    public event Action<IReadOnlyCollection<KeyMateUser>>? UsersChanged;
    public event Action<PointerMessage>? PointerMoved;
    /// <summary>The user's pointer left this app's windows (or the user disappeared).</summary>
    public event Action<string>? PointerLeft;
    public event Action<ButtonMessage>? ButtonChanged;
    public event Action<WheelMessage>? Wheel;
    public event Action<KeyMessage>? Key;
    /// <summary>(userId, has): the user's keyboard target entered or left this app's windows.</summary>
    public event Action<string, bool>? FocusChanged;
    /// <summary>Every message received, after the typed events (diagnostics, protocol extensions).</summary>
    public event Action<SdkMessage>? MessageReceived;

    // ------------------------------------------------------------------ lifecycle

    /// <summary>Starts connecting in the background. Idempotent.</summary>
    public void Start()
    {
        if (Volatile.Read(ref disposed) != 0) throw new ObjectDisposedException(nameof(KeyMateClient));
        loop ??= Task.Run(() => RunAsync(stop.Token));
    }

    /// <summary>Changes the input claim (see <see cref="KeyMateClientOptions.ClaimInput"/>); sent now if connected.</summary>
    public async Task SetClaimAsync(bool enabled)
    {
        claim = enabled;
        await SendAsync(new ClaimMessage(enabled)).ConfigureAwait(false);
    }

    /// <summary>Sends a message if connected; returns false otherwise.</summary>
    public async Task<bool> SendAsync(SdkMessage message)
    {
        var p = pipe;
        if (p is null) return false;
        await writeLock.WaitAsync().ConfigureAwait(false);
        try { await KeyMateProtocol.WriteFrameAsync(p, message, stop.Token).ConfigureAwait(false); return true; }
        catch (Exception e) when (e is IOException or ObjectDisposedException or OperationCanceledException or InvalidOperationException) { return false; }
        finally { writeLock.Release(); }
    }

    async Task RunAsync(CancellationToken ct)
    {
        while (!ct.IsCancellationRequested)
        {
            var delay = options.ReconnectDelay;
            var client = new NamedPipeClientStream(".", pipeName, PipeDirection.InOut, PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
            try
            {
                using (var attempt = CancellationTokenSource.CreateLinkedTokenSource(ct))
                {
                    attempt.CancelAfter(options.ConnectTimeout);
                    await client.ConnectAsync(attempt.Token).ConfigureAwait(false);
                }
                // Hello goes first, before any other writer can see the pipe.
                await KeyMateProtocol.WriteFrameAsync(client, new HelloMessage(KeyMateProtocol.Version, Truncate(options.AppName, 128), Environment.ProcessId, claim), ct).ConfigureAwait(false);
                pipe = client;
                while (!ct.IsCancellationRequested)
                {
                    var message = await KeyMateProtocol.ReadMessageAsync(client, ct).ConfigureAwait(false);
                    if (message is null) break;
                    if (message is DeniedMessage) delay = options.DeniedRetryDelay;
                    Dispatch(message);
                }
            }
            catch (OperationCanceledException) when (!ct.IsCancellationRequested) { } // connect timeout: KeyMate not running
            catch (OperationCanceledException) { }
            catch (Exception e) when (e is IOException or InvalidDataException or TimeoutException or UnauthorizedAccessException or EndOfStreamException) { }
            finally
            {
                pipe = null;
                await writeLock.WaitAsync(CancellationToken.None).ConfigureAwait(false);
                try { client.Dispose(); } finally { writeLock.Release(); }
                Post(OnDisconnected);
            }
            try { await Task.Delay(delay, ct).ConfigureAwait(false); } catch (OperationCanceledException) { }
        }
    }

    static string Truncate(string s, int max) => string.IsNullOrEmpty(s) ? "app" : s.Length <= max ? s : s[..max];

    void Dispatch(SdkMessage message) => Post(() => Apply(message));

    void Post(Action action)
    {
        if (context is null) { Safe(action); return; }
        context.Post(static s => Safe((Action)s!), action);
    }

    static void Safe(Action a)
    {
        // Event handler exceptions belong to the app; they must not kill the connection loop. On a UI context they
        // surface through the dispatcher's own unhandled-exception handling instead.
        if (SynchronizationContext.Current is null) { try { a(); } catch (Exception) { } }
        else a();
    }

    void OnDisconnected()
    {
        var wasConnected = IsConnected;
        foreach (var id in pointers.Keys.ToArray()) { pointers.Remove(id); PointerLeft?.Invoke(id); }
        foreach (var id in focused.ToArray()) { focused.Remove(id); FocusChanged?.Invoke(id, false); }
        if (users.Count > 0) { users.Clear(); UsersChanged?.Invoke(Users); }
        if (RoutingActive) { RoutingActive = false; RoutingChanged?.Invoke(false); }
        IsConnected = false; Session = null;
        if (wasConnected) ConnectionChanged?.Invoke(false);
    }

    void Apply(SdkMessage message)
    {
        switch (message)
        {
            case WelcomeMessage w:
                Session = w; IsConnected = true; LastDenial = null;
                ConnectionChanged?.Invoke(true);
                if (w.Routing != RoutingActive) { RoutingActive = w.Routing; RoutingChanged?.Invoke(w.Routing); }
                break;
            case DeniedMessage d:
                LastDenial = d.Reason; Denied?.Invoke(d.Reason);
                break;
            case StateMessage s:
                if (s.Routing != RoutingActive) { RoutingActive = s.Routing; RoutingChanged?.Invoke(s.Routing); }
                break;
            case UsersMessage u:
                users.Clear();
                foreach (var user in u.Users ?? Array.Empty<KeyMateUser>()) if (user?.Id is not null) users[user.Id] = user;
                foreach (var id in pointers.Keys.Where(id => !users.ContainsKey(id)).ToArray()) { pointers.Remove(id); PointerLeft?.Invoke(id); }
                foreach (var id in focused.Where(id => !users.ContainsKey(id)).ToArray()) { focused.Remove(id); FocusChanged?.Invoke(id, false); }
                UsersChanged?.Invoke(Users);
                break;
            case PointerMessage p when p.User is not null:
                if (p.Inside) { pointers[p.User] = p; PointerMoved?.Invoke(p); }
                else if (pointers.Remove(p.User)) PointerLeft?.Invoke(p.User);
                break;
            case ButtonMessage b when b.User is not null:
                if (pointers.TryGetValue(b.User, out var last)) pointers[b.User] = last with { X = b.X, Y = b.Y, Buttons = b.Down ? last.Buttons | (1 << (int)b.Button) : last.Buttons & ~(1 << (int)b.Button) };
                ButtonChanged?.Invoke(b);
                break;
            case WheelMessage wh when wh.User is not null:
                Wheel?.Invoke(wh);
                break;
            case KeyMessage k when k.User is not null:
                Key?.Invoke(k);
                break;
            case FocusMessage f when f.User is not null:
                if (f.Has ? focused.Add(f.User) : focused.Remove(f.User)) FocusChanged?.Invoke(f.User, f.Has);
                break;
        }
        MessageReceived?.Invoke(message);
    }

    /// <summary>Stops the connection loop and closes the pipe (KeyMate releases everything it tracked for this app).</summary>
    public async ValueTask DisposeAsync()
    {
        if (Interlocked.Exchange(ref disposed, 1) != 0) return;
        await SendAsync(new ByeMessage()).ConfigureAwait(false);
        stop.Cancel();
        try { pipe?.Dispose(); } catch (Exception) { }
        if (loop is not null) { try { await loop.ConfigureAwait(false); } catch (Exception) { } }
    }

    public void Dispose()
    {
        if (Interlocked.Exchange(ref disposed, 1) != 0) return;
        stop.Cancel();
        try { pipe?.Dispose(); } catch (Exception) { }
        try { loop?.Wait(TimeSpan.FromSeconds(2)); } catch (Exception) { }
    }
}
