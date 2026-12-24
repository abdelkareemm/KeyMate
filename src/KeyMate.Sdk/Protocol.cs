using System.Buffers.Binary;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace KeyMate.Sdk;

/// <summary>
/// KeyMate SDK wire protocol, version 1.
/// Transport: a local named pipe <c>KeyMate.Sdk.&lt;WindowsSessionId&gt;</c> created by KeyMate.App, ACL-restricted to the
/// current user (network logons denied). Every message is one frame: a 4-byte little-endian unsigned payload length
/// (1..<see cref="MaxFrameBytes"/>) followed by that many bytes of UTF-8 JSON. The JSON object's first property is
/// <c>"t"</c>, the message type. Unknown types must be ignored by both sides (forward compatibility).
/// </summary>
public static class KeyMateProtocol
{
    public const int Version = 1;
    public const int MaxFrameBytes = 64 * 1024;
    public const string PipePrefix = "KeyMate.Sdk.";

    /// <summary>Pipe name used by KeyMate for a Windows session (each interactive session has its own server).</summary>
    public static string PipeNameForSession(int sessionId) => PipePrefix + sessionId.ToString(System.Globalization.CultureInfo.InvariantCulture);

    /// <summary>Pipe name for the caller's own Windows session.</summary>
    public static string CurrentSessionPipeName() => PipeNameForSession(System.Diagnostics.Process.GetCurrentProcess().SessionId);

    public static readonly JsonSerializerOptions JsonOptions = CreateOptions();

    static JsonSerializerOptions CreateOptions()
    {
        var o = new JsonSerializerOptions(JsonSerializerDefaults.Web)
        {
            DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
            WriteIndented = false,
        };
        o.Converters.Add(new JsonStringEnumConverter(JsonNamingPolicy.CamelCase));
        o.MakeReadOnly(populateMissingResolver: true);
        return o;
    }

    static readonly HashSet<string> KnownTypes = new(StringComparer.Ordinal)
    {
        "hello", "claim", "ping", "pong", "bye", "welcome", "denied", "state", "users", "pointer", "button", "wheel", "key", "focus",
    };

    /// <summary>Serializes a message to JSON (without the frame header).</summary>
    public static byte[] Serialize(SdkMessage message) => JsonSerializer.SerializeToUtf8Bytes(message, JsonOptions);

    /// <summary>Serializes a message into a complete frame (header + JSON).</summary>
    public static byte[] EncodeFrame(SdkMessage message) => Frame(Serialize(message));

    /// <summary>Prefixes a JSON payload with its 4-byte little-endian length. Throws for empty or oversized payloads.</summary>
    public static byte[] Frame(ReadOnlySpan<byte> payload)
    {
        if (payload.Length == 0 || payload.Length > MaxFrameBytes) throw new InvalidDataException($"Frame payload must be 1..{MaxFrameBytes} bytes (was {payload.Length}).");
        var frame = new byte[4 + payload.Length];
        BinaryPrimitives.WriteUInt32LittleEndian(frame, (uint)payload.Length);
        payload.CopyTo(frame.AsSpan(4));
        return frame;
    }

    /// <summary>
    /// Parses one JSON payload. Returns an <see cref="UnknownMessage"/> for well-formed messages of a type this version
    /// does not know. Throws <see cref="InvalidDataException"/> for malformed JSON or missing/invalid fields.
    /// </summary>
    public static SdkMessage Parse(ReadOnlySpan<byte> payload)
    {
        try
        {
            var reader = new Utf8JsonReader(payload);
            if (!reader.Read() || reader.TokenType != JsonTokenType.StartObject) throw new InvalidDataException("Message is not a JSON object.");
            if (!reader.Read() || reader.TokenType != JsonTokenType.PropertyName || !reader.ValueTextEquals("t")) throw new InvalidDataException("Message type \"t\" must be the first property.");
            if (!reader.Read() || reader.TokenType != JsonTokenType.String) throw new InvalidDataException("Message type must be a string.");
            var type = reader.GetString()!;
            if (!KnownTypes.Contains(type)) { using var _ = JsonDocument.Parse(payload.ToArray()); return new UnknownMessage(type); }
            return JsonSerializer.Deserialize<SdkMessage>(payload, JsonOptions) ?? throw new InvalidDataException("Empty message.");
        }
        catch (JsonException e) { throw new InvalidDataException("Malformed SDK message: " + e.Message, e); }
        catch (NotSupportedException e) { throw new InvalidDataException("Malformed SDK message: " + e.Message, e); }
    }

    /// <summary>Writes one frame. Callers must serialize concurrent writes on the same stream.</summary>
    public static async ValueTask WriteFrameAsync(Stream stream, SdkMessage message, CancellationToken cancellationToken = default)
    {
        var frame = EncodeFrame(message);
        await stream.WriteAsync(frame, cancellationToken).ConfigureAwait(false);
        await stream.FlushAsync(cancellationToken).ConfigureAwait(false);
    }

    /// <summary>
    /// Reads one frame payload. Returns null on a clean end of stream at a frame boundary. Throws
    /// <see cref="InvalidDataException"/> for an invalid length and <see cref="EndOfStreamException"/> for a truncated frame.
    /// </summary>
    public static async ValueTask<byte[]?> ReadFrameAsync(Stream stream, CancellationToken cancellationToken = default)
    {
        var header = new byte[4];
        int got = 0;
        while (got < 4)
        {
            int n = await stream.ReadAsync(header.AsMemory(got), cancellationToken).ConfigureAwait(false);
            if (n == 0)
            {
                if (got == 0) return null;
                throw new EndOfStreamException("Truncated frame header.");
            }
            got += n;
        }
        uint length = BinaryPrimitives.ReadUInt32LittleEndian(header);
        if (length == 0 || length > MaxFrameBytes) throw new InvalidDataException($"Invalid frame length {length}.");
        var payload = new byte[length];
        await stream.ReadExactlyAsync(payload, cancellationToken).ConfigureAwait(false);
        return payload;
    }

    /// <summary>Reads and parses one message; null at end of stream.</summary>
    public static async ValueTask<SdkMessage?> ReadMessageAsync(Stream stream, CancellationToken cancellationToken = default)
    {
        var payload = await ReadFrameAsync(stream, cancellationToken).ConfigureAwait(false);
        return payload is null ? null : Parse(payload);
    }
}

/// <summary>Mouse buttons, also used as bits in <see cref="PointerMessage.Buttons"/> (Left=1, Right=2, Middle=4, X1=8, X2=16).</summary>
public enum KeyMateButton { Left, Right, Middle, X1, X2 }

/// <summary>Per-user modifier/lock state bits carried by key events.</summary>
[Flags]
public enum KeyMateModifiers { None = 0, Shift = 1, Control = 2, Alt = 4, Windows = 8, CapsLock = 16 }

/// <summary>A KeyMate user (profile) as shown to SDK clients: no device or input history.</summary>
public sealed record KeyMateUser(string Id, string Name, string Color);

[JsonPolymorphic(TypeDiscriminatorPropertyName = "t")]
[JsonDerivedType(typeof(HelloMessage), "hello")]
[JsonDerivedType(typeof(ClaimMessage), "claim")]
[JsonDerivedType(typeof(PingMessage), "ping")]
[JsonDerivedType(typeof(PongMessage), "pong")]
[JsonDerivedType(typeof(ByeMessage), "bye")]
[JsonDerivedType(typeof(WelcomeMessage), "welcome")]
[JsonDerivedType(typeof(DeniedMessage), "denied")]
[JsonDerivedType(typeof(StateMessage), "state")]
[JsonDerivedType(typeof(UsersMessage), "users")]
[JsonDerivedType(typeof(PointerMessage), "pointer")]
[JsonDerivedType(typeof(ButtonMessage), "button")]
[JsonDerivedType(typeof(WheelMessage), "wheel")]
[JsonDerivedType(typeof(KeyMessage), "key")]
[JsonDerivedType(typeof(FocusMessage), "focus")]
public abstract record SdkMessage;

/// <summary>Client → server, first message. <paramref name="Pid"/> is informational: KeyMate uses the pipe's OS-reported client PID.</summary>
public sealed record HelloMessage(int Protocol, string App, int Pid, bool Claim) : SdkMessage;
/// <summary>Client → server: the app handles KeyMate per-user input itself in its windows (see docs/SDK.md, double delivery).</summary>
public sealed record ClaimMessage(bool Enabled) : SdkMessage;
public sealed record PingMessage(long Id) : SdkMessage;
public sealed record PongMessage(long Id) : SdkMessage;
public sealed record ByeMessage : SdkMessage;

/// <summary>Server → client after a successful hello.</summary>
public sealed record WelcomeMessage(int Protocol, int ServerPid, int Session, bool Routing, int ClientId, int ClientPid) : SdkMessage;
/// <summary>Server → client: connection refused (version, session, policy). The server closes the pipe afterwards.</summary>
public sealed record DeniedMessage(string Reason) : SdkMessage;
/// <summary>Server → client: whether KeyMate's shared-desktop routing is active (per-user pointers exist).</summary>
public sealed record StateMessage(bool Routing) : SdkMessage;
public sealed record UsersMessage(IReadOnlyList<KeyMateUser> Users) : SdkMessage;
/// <summary>
/// Server → client: a user's pointer in physical screen pixels. Sent while the pointer is over one of the client's windows
/// (or captured by it after a press there). <paramref name="Inside"/> = false is sent once when it leaves.
/// </summary>
public sealed record PointerMessage(string User, double X, double Y, int Buttons, bool Inside) : SdkMessage;
public sealed record ButtonMessage(string User, KeyMateButton Button, bool Down, double X, double Y) : SdkMessage;
/// <summary>Wheel delta in WHEEL_DELTA units (120 per notch); positive = away from the user / to the right.</summary>
public sealed record WheelMessage(string User, int Delta, bool Horizontal, double X, double Y) : SdkMessage;
/// <summary>
/// Server → client: a key of this user's keyboard, only while the user's keyboard target is one of the client's windows.
/// <paramref name="Vk"/> is side-specific for Shift/Ctrl/Alt (0xA0..0xA5). <paramref name="Text"/> holds the printable
/// character(s) produced with this user's own modifier/Caps state and the target window's layout (null for non-text keys).
/// </summary>
public sealed record KeyMessage(string User, int Vk, int Scan, bool Down, bool Repeat, bool Extended, int Mods, string? Text) : SdkMessage
{
    /// <summary><see cref="Mods"/> as flags.</summary>
    [JsonIgnore] public KeyMateModifiers Modifiers => (KeyMateModifiers)Mods;
}
/// <summary>Server → client: the user's keyboard target entered (Has = true) or left one of the client's windows.</summary>
public sealed record FocusMessage(string User, bool Has) : SdkMessage;

/// <summary>A well-formed message of a type unknown to this protocol version. Never sent.</summary>
public sealed record UnknownMessage(string Type) : SdkMessage;
