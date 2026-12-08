using System.Text.Json;
using System.Text.Json.Serialization;

namespace Oyna.WinUI;

/// <summary>
/// Shared onboarding step script loaded from <c>onboarding/steps.json</c>
/// (copied from <c>docs/onboarding/steps.json</c> at build time), plus the
/// persistent per-app onboarding / hint / What's New state (Task 28 §4).
/// </summary>
internal sealed class OnboardingScript
{
    internal static readonly string[] DefaultWindowsStepIds =
    [
        "welcome",
        "name",
        "role",
        "connections",
        "permissions",
        "pair_first",
    ];

    [JsonPropertyName("version")]
    public int Version { get; set; } = 1;

    [JsonPropertyName("steps")]
    public List<OnboardingStepDefinition> Steps { get; set; } = [];

    [JsonPropertyName("whats_new")]
    public List<WhatsNewEntry> WhatsNew { get; set; } = [];

    internal IReadOnlyList<OnboardingStepDefinition> StepsForWindows()
    {
        var list = Steps
            .Where(step => step.Platforms.Count == 0 ||
                           step.Platforms.Any(p =>
                               string.Equals(p, "*", StringComparison.Ordinal) ||
                               string.Equals(p, "windows", StringComparison.OrdinalIgnoreCase)))
            .ToList();
        if (list.Count > 0)
        {
            return list;
        }
        return DefaultWindowsStepIds
            .Select(id => new OnboardingStepDefinition
            {
                Id = id,
                Platforms = ["*"],
                Required = id == "name",
                PerPlatform = id == "permissions",
                Skippable = id == "pair_first",
            })
            .ToList();
    }

    internal static OnboardingScript Load(string? jsonPath = null, Action<string>? log = null)
    {
        var path = jsonPath ?? Path.Combine(AppContext.BaseDirectory, "onboarding", "steps.json");
        try
        {
            if (File.Exists(path))
            {
                var text = File.ReadAllText(path);
                var parsed = JsonSerializer.Deserialize<OnboardingScript>(text);
                if (parsed is not null && parsed.Steps.Count > 0)
                {
                    return parsed;
                }
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or JsonException)
        {
            log?.Invoke($"could not read onboarding steps from {path}: {error.Message}");
        }
        return new OnboardingScript
        {
            Version = 1,
            Steps = DefaultWindowsStepIds.Select(id => new OnboardingStepDefinition
            {
                Id = id,
                Platforms = ["*"],
                Required = id == "name",
                PerPlatform = id == "permissions",
                Skippable = id == "pair_first",
            }).ToList(),
            WhatsNew = [new WhatsNewEntry { Id = "drop", MinVersion = "x.y.0" }],
        };
    }
}

internal sealed class OnboardingStepDefinition
{
    [JsonPropertyName("id")]
    public string Id { get; set; } = string.Empty;

    [JsonPropertyName("platforms")]
    public List<string> Platforms { get; set; } = [];

    [JsonPropertyName("required")]
    public bool Required { get; set; }

    [JsonPropertyName("per_platform")]
    public bool PerPlatform { get; set; }

    [JsonPropertyName("skippable")]
    public bool Skippable { get; set; }
}

internal sealed class WhatsNewEntry
{
    [JsonPropertyName("id")]
    public string Id { get; set; } = string.Empty;

    [JsonPropertyName("min_version")]
    public string MinVersion { get; set; } = string.Empty;
}

internal sealed class OnboardingState
{
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        WriteIndented = true,
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
    };

    private string _path = string.Empty;
    private Action<string>? _log;

    [JsonPropertyName("onboarding_version_done")]
    public int OnboardingVersionDone { get; set; }

    /// <summary>"share", "view", or "both".</summary>
    [JsonPropertyName("role")]
    public string Role { get; set; } = "both";

    [JsonPropertyName("language")]
    public string? Language { get; set; }

    [JsonPropertyName("hints_seen")]
    public HashSet<string> HintsSeen { get; set; } = new(StringComparer.Ordinal);

    [JsonPropertyName("last_whats_new_shown")]
    public string? LastWhatsNewShown { get; set; }

    [JsonPropertyName("dismissed_stale_devices")]
    public Dictionary<string, ulong> DismissedStaleDevices { get; set; } = new(StringComparer.Ordinal);

    internal static OnboardingState Load(string dataDirectory, Action<string>? log = null)
    {
        var path = Path.Combine(dataDirectory, "onboarding.json");
        try
        {
            if (File.Exists(path))
            {
                var text = File.ReadAllText(path);
                var loaded = JsonSerializer.Deserialize<OnboardingState>(text, JsonOptions);
                if (loaded is not null)
                {
                    loaded._path = path;
                    loaded._log = log;
                    loaded.HintsSeen ??= new HashSet<string>(StringComparer.Ordinal);
                    loaded.DismissedStaleDevices ??= new Dictionary<string, ulong>(StringComparer.Ordinal);
                    if (string.IsNullOrWhiteSpace(loaded.Role))
                    {
                        loaded.Role = "both";
                    }
                    return loaded;
                }
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or JsonException)
        {
            log?.Invoke($"could not read {path}: {error.Message}");
        }
        return new OnboardingState
        {
            _path = path,
            _log = log,
        };
    }

    internal void Save()
    {
        if (string.IsNullOrWhiteSpace(_path))
        {
            return;
        }
        try
        {
            var directory = Path.GetDirectoryName(_path);
            if (!string.IsNullOrEmpty(directory))
            {
                Directory.CreateDirectory(directory);
            }
            var temporary = _path + ".tmp";
            File.WriteAllText(temporary, JsonSerializer.Serialize(this, JsonOptions));
            File.Move(temporary, _path, overwrite: true);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            _log?.Invoke($"could not save {_path}: {error.Message}");
        }
    }

    internal bool MarkHintSeen(string hintId)
    {
        if (!HintsSeen.Add(hintId))
        {
            return false;
        }
        Save();
        return true;
    }

    internal bool IsStaleDismissed(string publicKeyHex, ulong nowUnix, ulong reviewSeconds)
    {
        if (!DismissedStaleDevices.TryGetValue(publicKeyHex, out var dismissedAt))
        {
            return false;
        }
        return nowUnix >= dismissedAt && (nowUnix - dismissedAt) < reviewSeconds;
    }

    internal void DismissStale(IEnumerable<string> publicKeyHexes, ulong nowUnix)
    {
        var changed = false;
        foreach (var key in publicKeyHexes)
        {
            DismissedStaleDevices[key] = nowUnix;
            changed = true;
        }
        if (changed)
        {
            Save();
        }
    }
}
