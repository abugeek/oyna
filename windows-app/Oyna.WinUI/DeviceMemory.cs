using System.Text.Json;
using System.Text.Json.Serialization;

namespace Oyna.WinUI;

/// <summary>
/// What the Devices page remembers between launches: the devices you added
/// and the "Show technical details" switch. Kept in
/// %LOCALAPPDATA%\OynaData beside the device identity, outside the Velopack
/// install root, so an update keeps it. The trust itself lives in the native
/// trust store; this is only the list of cards.
/// </summary>
internal sealed class DeviceMemory
{
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        WriteIndented = true,
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
    };

    private readonly string _path;
    private Stored _stored = new();

    private DeviceMemory(string path)
    {
        _path = path;
    }

    internal IReadOnlyList<RememberedDevice> Devices => _stored.Devices;

    internal bool MarksEnabled
    {
        get => _stored.MarksEnabled;
        set { _stored.MarksEnabled = value; Save(); }
    }

    internal static string DefaultDropFolder => Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "Downloads", "Oyna");

    internal string DropFolder
    {
        get => string.IsNullOrWhiteSpace(_stored.DropFolder)
            ? DefaultDropFolder
            : _stored.DropFolder;
        set { _stored.DropFolder = value; Save(); }
    }

    internal bool ShowDetails
    {
        get => _stored.ShowDetails;
        set
        {
            if (_stored.ShowDetails == value)
            {
                return;
            }
            _stored.ShowDetails = value;
            Save();
        }
    }

    /// <summary>
    /// While sharing is on, share this PC again when this person signs in to
    /// Windows. On unless they turned it off.
    /// </summary>
    internal bool ShareAtSignIn
    {
        get => _stored.ShareAtSignIn;
        set
        {
            if (_stored.ShareAtSignIn == value)
            {
                return;
            }
            _stored.ShareAtSignIn = value;
            Save();
        }
    }

    /// <summary>My Devices and Saved may send files to this PC. On unless they turned it off.</summary>
    internal bool ReceivesFiles
    {
        get => _stored.ReceivesFiles && _stored.DropEnabled;
        set
        {
            if (ReceivesFiles == value)
            {
                return;
            }
            _stored.DropEnabled = _stored.ReceivesFiles = value;
            Save();
        }
    }

    internal static DeviceMemory Load(string? dataDirectory = null)
    {
        var dir = string.IsNullOrWhiteSpace(dataDirectory) ? App.DataDirectory : dataDirectory;
        var memory = new DeviceMemory(Path.Combine(dir, "devices.json"));
        try
        {
            if (File.Exists(memory._path))
            {
                var text = File.ReadAllText(memory._path);
                memory._stored = JsonSerializer.Deserialize<Stored>(text, JsonOptions) ?? new Stored();
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or JsonException)
        {
            // A damaged file loses the card list, not the trust: the devices
            // show up again as Nearby and open without a new comparison.
            Log.Write("devices", $"could not read {memory._path}: {error.Message}");
            memory._stored = new Stored();
        }
        return memory;
    }

    internal bool Contains(string name) =>
        _stored.Devices.Any(device => device.Name == name);

    internal static bool IsTemporaryNeutralName(string name) =>
        name.StartsWith("Mac \u00b7 ", StringComparison.Ordinal) ||
        name.StartsWith("Windows \u00b7 ", StringComparison.Ordinal) ||
        name.StartsWith("Computer \u00b7 ", StringComparison.Ordinal);

    internal void Remember(string name, string host, ushort port)
    {
        var existing = _stored.Devices.FindIndex(device => device.Name == name);
        if (existing >= 0)
        {
            var device = _stored.Devices[existing];
            if (device.Host == host && device.Port == port)
            {
                return;
            }
            _stored.Devices[existing] = new RememberedDevice
            {
                Name = name,
                Host = host,
                Port = port,
                LastUsedUnix = device.LastUsedUnix,
            };
        }
        else
        {
            _stored.Devices.Add(new RememberedDevice { Name = name, Host = host, Port = port });
        }
        Save();
    }

    /// <summary>Notes that a session to this device just opened; recents sort first.</summary>
    internal void MarkUsed(string name)
    {
        var device = _stored.Devices.Find(candidate => candidate.Name == name);
        if (device is null)
        {
            return;
        }
        device.LastUsedUnix = DateTimeOffset.UtcNow.ToUnixTimeSeconds();
        Save();
    }

    /// <summary>Updates the address of a device you added; ignores others.</summary>
    internal void UpdateAddress(string name, string host, ushort port)
    {
        if (Contains(name))
        {
            Remember(name, host, port);
        }
    }

    internal void ReplaceNeutralEndpoint(string realName, string host, ushort port)
    {
        if (string.IsNullOrWhiteSpace(realName) || IsTemporaryNeutralName(realName))
        {
            UpdateAddress(realName, host, port);
            return;
        }
        var removed = _stored.Devices.RemoveAll(device =>
            IsTemporaryNeutralName(device.Name) &&
            string.Equals(device.Host, host, StringComparison.OrdinalIgnoreCase) &&
            device.Port == port);
        var beforeCount = _stored.Devices.Count;
        Remember(realName, host, port);
        if (removed > 0 && _stored.Devices.Count == beforeCount)
        {
            // Remember returned early because realName/host/port was already present.
            Save();
        }
    }

    internal void Forget(string name)
    {
        if (_stored.Devices.RemoveAll(device => device.Name == name) > 0)
        {
            Save();
        }
    }

    internal void Forget(string name, string host, ushort port)
    {
        var removed = _stored.Devices.RemoveAll(device =>
            device.Name == name &&
            string.Equals(device.Host, host, StringComparison.OrdinalIgnoreCase) &&
            device.Port == port);
        if (removed > 0)
        {
            Save();
        }
    }

    private void Save()
    {
        try
        {
            var directory = Path.GetDirectoryName(_path);
            if (!string.IsNullOrEmpty(directory))
            {
                Directory.CreateDirectory(directory);
            }
            var temporary = _path + ".tmp";
            File.WriteAllText(temporary, JsonSerializer.Serialize(_stored, JsonOptions));
            File.Move(temporary, _path, overwrite: true);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            Log.Write("devices", $"could not save {_path}: {error.Message}");
        }
    }

    private sealed class Stored
    {
        [JsonPropertyName("devices")]
        public List<RememberedDevice> Devices { get; set; } = [];

        public bool MarksEnabled { get; set; } = true;
        public bool DropEnabled { get; set; } = true;
        public string? DropFolder { get; set; }

        [JsonPropertyName("showDetails")]
        public bool ShowDetails { get; set; }

        [JsonPropertyName("shareAtSignIn")]
        public bool ShareAtSignIn { get; set; } = true;

        [JsonPropertyName("receivesFiles")]
        public bool ReceivesFiles { get; set; } = true;
    }
}

internal sealed class RememberedDevice
{
    public string Name { get; set; } = string.Empty;

    public string Host { get; set; } = string.Empty;

    public ushort Port { get; set; } = Native.DefaultPort;

    /// <summary>When a session to it last opened, Unix seconds; 0 when never.</summary>
    public long LastUsedUnix { get; set; }
}
