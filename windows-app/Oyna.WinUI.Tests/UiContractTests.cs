using System.Text.RegularExpressions;
using System.Xml.Linq;
using Xunit;

namespace Oyna.WinUI.Tests;

/// <summary>
/// Mechanically enforces Oyna's WinUI design, accessibility, animation, dead-UI,
/// and plain-language contracts so they are verified by `dotnet test` instead of
/// relying on unstructured prose rules.
/// </summary>
public sealed class UiContractTests
{
    private static readonly XNamespace XamlNs = "http://schemas.microsoft.com/winfx/2006/xaml";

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

    [Fact]
    public void App_xaml_defines_samarkand_firuza_palette_and_theme_brushes()
    {
        var xaml = File.ReadAllText(Path.Combine(WinUiDir(), "App.xaml"));

        string[] requiredTokens =
        [
            "#0E7872",
            "#55C6BE",
            "#F4EFE6",
            "#E9E3D8",
            "#0C141D",
            "#16212D",
            "OynaCanvasBrush",
            "OynaSurfaceBrush",
            "OynaTextPrimaryBrush",
            "OynaTextMutedBrush",
            "OynaAccentBrush",
        ];

        foreach (var token in requiredTokens)
        {
            Assert.Contains(token, xaml, StringComparison.OrdinalIgnoreCase);
        }

        // Obsolete Tauri/React sage palette must not regress into WinUI resources.
        Assert.DoesNotContain("#a9b998", xaml, StringComparison.OrdinalIgnoreCase);
    }

    [Fact]
    public void Critical_automation_ids_remain_present_for_ui_verification()
    {
        var dir = WinUiDir();
        var mainXaml = File.ReadAllText(Path.Combine(dir, "MainWindow.xaml"));
        var pairingXaml = File.ReadAllText(Path.Combine(dir, "PairingSheet.xaml"));
        var sessionXaml = File.ReadAllText(Path.Combine(dir, "SessionWindow.xaml"));
        var bannerXaml = File.ReadAllText(Path.Combine(dir, "SharingBanner.xaml"));

        string[] mainIds =
        [
            "DevicesNav",
            "ThisPcNav",
            "SettingsNav",
            "AddDeviceButton",
            "EmptyAddButton",
            "StoredDataButton",
            "ForgetEverythingButton",
            "YoursGrid",
            "SavedGrid",
            "NearbyGrid",
            "ShareToggle",
            "DetailsToggle",
        ];
        foreach (var id in mainIds)
        {
            Assert.Contains($"AutomationId=\"{id}\"", mainXaml, StringComparison.Ordinal);
        }

        Assert.Contains("AutomationId=\"CodeBox\"", pairingXaml, StringComparison.Ordinal);
        Assert.Contains("AutomationId=\"SendFilesButton\"", sessionXaml, StringComparison.Ordinal);
        Assert.Contains("AutomationId=\"DetailsToggleButton\"", sessionXaml, StringComparison.Ordinal);
        Assert.Contains("AutomationId=\"AutoHideButton\"", sessionXaml, StringComparison.Ordinal);
        Assert.Contains("AutomationId=\"SharingBanner\"", bannerXaml, StringComparison.Ordinal);
    }

    [Fact]
    public void Pairing_codes_and_live_telemetry_use_tabular_numerals()
    {
        var dir = WinUiDir();
        var pairingXaml = File.ReadAllText(Path.Combine(dir, "PairingSheet.xaml"));
        var sessionXaml = File.ReadAllText(Path.Combine(dir, "SessionWindow.xaml"));
        var mainXaml = File.ReadAllText(Path.Combine(dir, "MainWindow.xaml"));

        Assert.Contains("Typography.NumeralAlignment=\"Tabular\"", pairingXaml, StringComparison.Ordinal);
        Assert.Contains("Typography.NumeralAlignment=\"Tabular\"", sessionXaml, StringComparison.Ordinal);
        Assert.Contains("Typography.NumeralAlignment=\"Tabular\"", mainXaml, StringComparison.Ordinal);
    }

    [Fact]
    public void Xaml_storyboards_never_animate_layout_properties_and_animations_respect_reduced_motion()
    {
        var dir = WinUiDir();
        var forbiddenLayoutProp = new Regex(
            @"TargetProperty\s*=\s*""(?:Width|Height|Margin)""",
            RegexOptions.IgnoreCase | RegexOptions.CultureInvariant);

        foreach (var xamlFile in Directory.GetFiles(dir, "*.xaml"))
        {
            var text = File.ReadAllText(xamlFile);
            Assert.False(
                forbiddenLayoutProp.IsMatch(text),
                $"{Path.GetFileName(xamlFile)} animates a layout property (Width/Height/Margin); animate Scale/Opacity/Translation only.");
        }

        var mainCs = File.ReadAllText(Path.Combine(dir, "MainWindow.xaml.cs"));
        Assert.Contains("AnimationsEnabled", mainCs, StringComparison.Ordinal);
    }

    [Fact]
    public void Default_stream_quality_words_never_leak_protocol_jargon()
    {
        string[] forbiddenJargon = ["HEVC", "H.264", "AV1", "TLS", "UDP", "TCP", "RTT", "fps", "loss"];

        foreach (var lang in Strings.SupportedLanguages)
        {
            foreach (var level in Enum.GetValues<StreamQualityLevel>())
            {
                var word = ConsoleExperience.GetQualityWord(level, lang);
                Assert.False(string.IsNullOrWhiteSpace(word));
                foreach (var jargon in forbiddenJargon)
                {
                    Assert.DoesNotContain(jargon, word, StringComparison.OrdinalIgnoreCase);
                }
            }
        }
    }

    [Fact]
    public void Session_window_has_zero_assertive_live_regions_and_zero_hardcoded_brand_accent_hex()
    {
        var dir = WinUiDir();
        var sessionXaml = File.ReadAllText(Path.Combine(dir, "SessionWindow.xaml"));
        Assert.DoesNotContain("LiveSetting=\"Assertive\"", sessionXaml, StringComparison.Ordinal);
        Assert.DoesNotContain("#a9b998", sessionXaml, StringComparison.OrdinalIgnoreCase);
        Assert.DoesNotContain("#55C6BE", sessionXaml, StringComparison.OrdinalIgnoreCase);
        Assert.DoesNotContain("#0E7872", sessionXaml, StringComparison.OrdinalIgnoreCase);
    }

    [Fact]
    public void Collapsed_overlays_with_xName_are_wired_in_code_behind_and_never_leave_spinners_active()
    {
        var dir = WinUiDir();
        string[] containerTags = ["Border", "Grid", "StackPanel", "InfoBar"];

        foreach (var xamlFile in Directory.GetFiles(dir, "*.xaml"))
        {
            var fileName = Path.GetFileName(xamlFile);
            if (string.Equals(fileName, "App.xaml", StringComparison.OrdinalIgnoreCase))
            {
                continue;
            }

            var doc = XDocument.Parse(File.ReadAllText(xamlFile));
            var stem = Path.GetFileNameWithoutExtension(xamlFile);
            var csText = string.Join(
                "\n",
                Directory.GetFiles(dir, $"{stem}*.cs").Select(File.ReadAllText));

            void Walk(XElement elem, bool ancestorCollapsed)
            {
                var isCollapsed = string.Equals(
                    elem.Attribute("Visibility")?.Value,
                    "Collapsed",
                    StringComparison.Ordinal);
                var nowCollapsed = ancestorCollapsed || isCollapsed;
                var localName = elem.Name.LocalName;

                // Any collapsed container with x:Name must be referenced in code-behind,
                // otherwise it is dead UI that can never become visible at runtime.
                if (isCollapsed && containerTags.Contains(localName, StringComparer.Ordinal))
                {
                    var xName = elem.Attribute(XamlNs + "Name")?.Value;
                    if (!string.IsNullOrWhiteSpace(xName))
                    {
                        var referenced = Regex.IsMatch(
                            csText,
                            $@"\b{Regex.Escape(xName)}\b",
                            RegexOptions.CultureInvariant);
                        Assert.True(
                            referenced,
                            $"{fileName}: collapsed {localName} x:Name=\"{xName}\" is never referenced in {stem}*.cs (dead UI).");
                    }
                }

                // A ProgressRing inside a collapsed subtree must not start IsActive="True".
                if (nowCollapsed && string.Equals(localName, "ProgressRing", StringComparison.Ordinal))
                {
                    var active = string.Equals(
                        elem.Attribute("IsActive")?.Value,
                        "True",
                        StringComparison.OrdinalIgnoreCase);
                    Assert.False(
                        active,
                        $"{fileName}: ProgressRing inside a Collapsed container sets IsActive=\"True\" (wastes CPU/GPU while hidden).");
                }

                foreach (var child in elem.Elements())
                {
                    Walk(child, nowCollapsed);
                }
            }

            if (doc.Root is not null)
            {
                Walk(doc.Root, ancestorCollapsed: false);
            }
        }
    }

    [Fact]
    public void Motion_policy_enforces_spring_profiles_and_reduced_motion_fallback()
    {
        var snap = OynaMotionPolicy.Resolve(MotionProfile.Snap, animationsEnabled: true);
        var glide = OynaMotionPolicy.Resolve(MotionProfile.Glide, animationsEnabled: true);
        var bloom = OynaMotionPolicy.Resolve(MotionProfile.Bloom, animationsEnabled: true);
        var reduced = OynaMotionPolicy.Resolve(MotionProfile.Bloom, animationsEnabled: false);

        Assert.True(snap.Duration < glide.Duration && glide.Duration < bloom.Duration);
        Assert.All([snap, glide, bloom], s =>
        {
            Assert.True(s.UseSpring);
            Assert.InRange(s.InitialScale, 0.90f, 0.99f);
            Assert.True(s.Duration <= TimeSpan.FromMilliseconds(550));
        });

        Assert.False(reduced.UseSpring);
        Assert.Equal(OynaMotionPolicy.ReducedMotionDuration, reduced.Duration);
        Assert.Equal(1.0f, reduced.InitialScale);
    }
}
