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
    private string _path = string.Empty;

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

    internal static MatchScreenSettings Load(string? dataDirectory = null)
    {
        var dir = string.IsNullOrWhiteSpace(dataDirectory) ? App.DataDirectory : dataDirectory;
        var path = Path.Combine(dir, "match_screen.json");
        try
        {
            if (File.Exists(path))
            {
                var json = File.ReadAllText(path);
                var loaded = JsonSerializer.Deserialize<MatchScreenSettings>(json);
                if (loaded is not null)
                {
                    loaded._path = path;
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
        return new MatchScreenSettings { _path = path };
    }

    internal void Save()
    {
        var path = string.IsNullOrEmpty(_path)
            ? Path.Combine(App.DataDirectory, "match_screen.json")
            : _path;
        try
        {
            var directory = Path.GetDirectoryName(path);
            if (!string.IsNullOrEmpty(directory))
            {
                Directory.CreateDirectory(directory);
            }
            File.WriteAllText(path, JsonSerializer.Serialize(this));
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
