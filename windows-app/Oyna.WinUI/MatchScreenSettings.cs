using System.IO;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace Oyna.WinUI;

/// <summary>
/// The persistent "Match this screen" setting (Phase 3 plan 11 M2).
/// </summary>
/// <remarks>
/// This is the same file the Rust host reads, so the setting and the first-time
/// confirmation are one thing rather than two that can disagree. The host owns
/// the rules; this class only remembers what the person chose.
/// </remarks>
internal sealed class MatchScreenSettings
{
    private static readonly string SettingsPath = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
        "OynaData",
        "match_screen.json");

    /// <summary>
    /// The persistent setting. Null means it has never been touched, so the
    /// default applies: on when the viewer's screen is faster than this PC's.
    /// </summary>
    [JsonPropertyName("enabled")]
    public bool? Enabled { get; set; }

    /// <summary>
    /// The per-session override. Null follows <see cref="Enabled"/>.
    /// </summary>
    [JsonPropertyName("session")]
    public bool? Session { get; set; }

    /// <summary>
    /// Whether the person has been told that matching blanks this PC's screen.
    /// The confirmation is asked once, not every session.
    /// </summary>
    [JsonPropertyName("confirmed")]
    public bool Confirmed { get; set; }

    /// <summary>
    /// What the switch should show: the session override, then the persistent
    /// setting, then the default.
    /// </summary>
    internal bool IsOn => Session ?? Enabled ?? true;

    internal static MatchScreenSettings Load()
    {
        try
        {
            if (File.Exists(SettingsPath))
            {
                var json = File.ReadAllText(SettingsPath);
                var loaded = JsonSerializer.Deserialize<MatchScreenSettings>(json);
                if (loaded is not null)
                {
                    return loaded;
                }
                Log.Write("match", "the saved screen-matching choice was empty; using the default");
            }
        }
        catch (IOException error)
        {
            Log.Write("match", $"could not read the screen-matching choice: {error.Message}");
        }
        catch (UnauthorizedAccessException error)
        {
            Log.Write("match", $"could not read the screen-matching choice: {error.Message}");
        }
        catch (JsonException error)
        {
            // A damaged file is the default, not a shell that will not start.
            Log.Write("match", $"the saved screen-matching choice is unreadable: {error.Message}");
        }
        return new MatchScreenSettings();
    }

    internal void Save()
    {
        try
        {
            var directory = Path.GetDirectoryName(SettingsPath);
            if (!string.IsNullOrEmpty(directory))
            {
                Directory.CreateDirectory(directory);
            }
            File.WriteAllText(SettingsPath, JsonSerializer.Serialize(this));
        }
        catch (IOException error)
        {
            Log.Write("match", $"could not save the screen-matching choice: {error.Message}");
        }
        catch (UnauthorizedAccessException error)
        {
            Log.Write("match", $"could not save the screen-matching choice: {error.Message}");
        }
    }
}
