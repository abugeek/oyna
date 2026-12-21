using System.Text.RegularExpressions;
using Xunit;

namespace Oyna.WinUI.Tests;

/// <summary>
/// Keeps the Windows app's copy translatable: no English literal left in a
/// XAML attribute people see or hear, and every key the pages and code ask
/// for exists in <c>Strings/en/Resources.resw</c> (check-resw.py keeps the
/// other languages in step with English).
/// </summary>
public sealed class LocalizationTests
{
    private static readonly string[] VisibleAttributes =
    [
        "Text", "Content", "Header", "PlaceholderText", "Title", "Message",
        "ToolTipService.ToolTip", "AutomationProperties.Name", "AutomationProperties.HelpText",
        "OnContent", "OffContent", "PrimaryButtonText", "SecondaryButtonText", "CloseButtonText",
    ];

    // Names that are the same in every language: the brand, the language
    // pickers (each in its own language) and codec names.
    private static readonly HashSet<string> SameInEveryLanguage =
    [
        "Oyna", "English", "O'zbekcha", "O&apos;zbekcha", "Español", "Русский", "H.264", "HEVC", "AV1",
    ];

    private static string WinUiDir()
    {
        var dir = new DirectoryInfo(AppContext.BaseDirectory);
        while (dir is not null)
        {
            var candidate = Path.Combine(dir.FullName, "windows-app", "Oyna.WinUI");
            if (Directory.Exists(candidate))
            {
                return candidate;
            }
            dir = dir.Parent;
        }
        throw new DirectoryNotFoundException("Could not locate windows-app/Oyna.WinUI from test base directory.");
    }

    private static IEnumerable<string> Files(string pattern) =>
        Directory.EnumerateFiles(WinUiDir(), pattern, SearchOption.AllDirectories)
            .Where(path => !path.Contains($"{Path.DirectorySeparatorChar}obj{Path.DirectorySeparatorChar}", StringComparison.Ordinal)
                && !path.Contains($"{Path.DirectorySeparatorChar}bin{Path.DirectorySeparatorChar}", StringComparison.Ordinal));

    [Fact]
    public void Xaml_has_no_english_literals_in_visible_attributes()
    {
        var attribute = new Regex(
            @"\s(?<name>[\w:.]+)\s*=\s*""(?<value>[^""{][^""]*)""",
            RegexOptions.Compiled);
        var problems = new List<string>();
        foreach (var file in Files("*.xaml"))
        {
            var text = File.ReadAllText(file);
            foreach (Match match in attribute.Matches(text))
            {
                var name = match.Groups["name"].Value;
                var value = match.Groups["value"].Value;
                if (!VisibleAttributes.Contains(name) || !Regex.IsMatch(value, "[A-Za-z]") || SameInEveryLanguage.Contains(value))
                {
                    continue;
                }
                problems.Add($"{Path.GetFileName(file)}: {name}=\"{value}\"");
            }
        }
        Assert.True(problems.Count == 0, "Use local:Loc.<Property>=\"key\" instead of English text:\n" + string.Join("\n", problems));
    }

    [Fact]
    public void Every_key_the_app_asks_for_exists_in_english()
    {
        var keys = new HashSet<string>(StringComparer.Ordinal);
        var problems = new List<string>();
        var xamlKey = new Regex(@"local:Loc\.\w+\s*=\s*""(?<key>[^""]+)""", RegexOptions.Compiled);
        var codeKey = new Regex(@"Strings\.(?:Get|Format)\(\s*""(?<key>[^""]+)""", RegexOptions.Compiled);
        foreach (var file in Files("*.xaml"))
        {
            foreach (Match match in xamlKey.Matches(File.ReadAllText(file)))
            {
                keys.Add(match.Groups["key"].Value);
            }
        }
        foreach (var file in Files("*.cs"))
        {
            foreach (Match match in codeKey.Matches(File.ReadAllText(file)))
            {
                keys.Add(match.Groups["key"].Value);
            }
        }
        Assert.NotEmpty(keys);
        foreach (var key in keys.Order(StringComparer.Ordinal))
        {
            if (!Strings.HasKey(Strings.LangEnglish, key))
            {
                problems.Add(key);
            }
        }
        Assert.True(problems.Count == 0, "Missing from Strings/en/Resources.resw:\n" + string.Join("\n", problems));
    }

    [Fact]
    public void Format_calls_pass_enough_arguments_for_every_language()
    {
        // Strings.Format("key", a, b): every {n} in any language needs n < argument count.
        var call = new Regex(@"Strings\.Format\(\s*""(?<key>[^""]+)""(?<args>[^;]*)", RegexOptions.Compiled);
        var placeholder = new Regex(@"\{(\d+)(?:[,:][^}]*)?\}", RegexOptions.Compiled);
        var problems = new List<string>();
        foreach (var file in Files("*.cs"))
        {
            foreach (Match match in call.Matches(File.ReadAllText(file)))
            {
                var key = match.Groups["key"].Value;
                var count = CountTopLevelArguments(match.Groups["args"].Value);
                foreach (var language in Strings.SupportedLanguages)
                {
                    var highest = placeholder.Matches(Strings.Get(key, language))
                        .Select(m => int.Parse(m.Groups[1].Value, System.Globalization.CultureInfo.InvariantCulture))
                        .DefaultIfEmpty(-1)
                        .Max();
                    if (highest >= count)
                    {
                        problems.Add($"{Path.GetFileName(file)}: {key} ({language}) uses {{{highest}}} with {count} arguments");
                    }
                }
            }
        }
        Assert.True(problems.Count == 0, string.Join("\n", problems));
    }

    /// <summary>Counts the arguments after the key up to the call's closing parenthesis.</summary>
    private static int CountTopLevelArguments(string rest)
    {
        var depth = 0;
        var count = 0;
        var inString = false;
        for (var i = 0; i < rest.Length; i++)
        {
            var c = rest[i];
            if (inString)
            {
                if (c == '\\')
                {
                    i++;
                }
                else if (c == '"')
                {
                    inString = false;
                }
                continue;
            }
            switch (c)
            {
                case '"':
                    inString = true;
                    break;
                case '(':
                case '[':
                case '{':
                    depth++;
                    break;
                case ')':
                case ']':
                case '}':
                    if (depth == 0)
                    {
                        return count;
                    }
                    depth--;
                    break;
                case ',' when depth == 0:
                    count++;
                    break;
            }
        }
        return count;
    }
}
