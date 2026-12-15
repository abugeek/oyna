using System.Globalization;

namespace Oyna.WinUI;

/// <summary>
/// Localized UI copy for English (default/fallback), Uzbek (Latin), Russian and Spanish
/// (Task 27 &amp; Task 28 §2, §4.1). Kept free of WinUI types so unit tests can
/// validate every key and onboarding step ID against <c>docs/onboarding/steps.json</c>.
/// </summary>
internal static class Strings
{
    internal const string LangEnglish = "en";
    internal const string LangUzbek = "uz";
    internal const string LangRussian = "ru";
    internal const string LangSpanish = "es";

    private static string _language = DetectSystemLanguage();

    internal static string Language
    {
        get => _language;
        set => _language = NormalizeLanguage(value);
    }

    internal static IReadOnlyList<string> SupportedLanguages { get; } =
        [LangEnglish, LangUzbek, LangRussian, LangSpanish];

    internal static string NormalizeLanguage(string? code)
    {
        if (string.IsNullOrWhiteSpace(code))
        {
            return LangEnglish;
        }
        var lower = code.Trim().ToLowerInvariant();
        if (lower.StartsWith("uz", StringComparison.Ordinal))
        {
            return LangUzbek;
        }
        if (lower.StartsWith("ru", StringComparison.Ordinal))
        {
            return LangRussian;
        }
        if (lower.StartsWith("es", StringComparison.Ordinal))
        {
            return LangSpanish;
        }
        return LangEnglish;
    }

    private static string DetectSystemLanguage() =>
        NormalizeLanguage(CultureInfo.CurrentUICulture.TwoLetterISOLanguageName);

    internal static string Get(string key, string? language = null)
    {
        var lang = language is null ? _language : NormalizeLanguage(language);
        if (Table.TryGetValue(lang, out var dict) && dict.TryGetValue(key, out var value))
        {
            return value;
        }
        if (Table[LangEnglish].TryGetValue(key, out var fallback))
        {
            return fallback;
        }
        return key;
    }

    internal static string Format(string key, params object[] args) =>
        string.Format(CultureInfo.CurrentCulture, Get(key), args);

    internal static bool HasKey(string language, string key)
    {
        var lang = NormalizeLanguage(language);
        return Table.TryGetValue(lang, out var dict) &&
               dict.TryGetValue(key, out var val) &&
               !string.IsNullOrWhiteSpace(val);
    }

    /// <summary>
    /// The copy lives in <c>Strings/&lt;lang&gt;/Resources.resw</c>, the format
    /// translators and Windows tools expect. The same files are embedded in this
    /// assembly (and in the tests) and read here as plain XML, so this class
    /// stays free of WinUI types and works without a packaged app.
    /// <c>scripts/check-resw.py</c> keeps the four files in step.
    /// </summary>
    private static readonly Lazy<Dictionary<string, Dictionary<string, string>>> LazyTable = new(LoadAll);

    private static Dictionary<string, Dictionary<string, string>> Table => LazyTable.Value;

    internal static string ResourceName(string language) => $"Oyna.Strings.{language}.Resources.resw";

    private static Dictionary<string, Dictionary<string, string>> LoadAll()
    {
        var all = new Dictionary<string, Dictionary<string, string>>(StringComparer.Ordinal);
        var assembly = typeof(Strings).Assembly;
        foreach (var lang in SupportedLanguages)
        {
            using var stream = assembly.GetManifestResourceStream(ResourceName(lang));
            all[lang] = stream is null
                ? new Dictionary<string, string>(StringComparer.Ordinal)
                : Parse(stream);
        }
        return all;
    }

    internal static Dictionary<string, string> Parse(Stream stream)
    {
        var table = new Dictionary<string, string>(StringComparer.Ordinal);
        var document = System.Xml.Linq.XDocument.Load(stream, System.Xml.Linq.LoadOptions.PreserveWhitespace);
        foreach (var data in document.Root?.Elements("data") ?? [])
        {
            var name = (string?)data.Attribute("name");
            var value = (string?)data.Element("value");
            if (!string.IsNullOrEmpty(name) && value is not null)
            {
                table[name] = value;
            }
        }
        return table;
    }
}
