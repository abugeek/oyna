using Xunit;

namespace Oyna.WinUI.Tests;

public sealed class ConsoleExperienceTests
{
    [Fact]
    public void Evaluate_stream_quality_maps_states_and_thresholds()
    {
        Assert.Equal(
            StreamQualityLevel.Paused,
            ConsoleExperience.EvaluateStreamQuality(true, isPaused: true, isReconnecting: false, 5, 0, 0));

        Assert.Equal(
            StreamQualityLevel.Reconnecting,
            ConsoleExperience.EvaluateStreamQuality(true, isPaused: false, isReconnecting: true, 5, 0, 0));

        Assert.Equal(
            StreamQualityLevel.Connecting,
            ConsoleExperience.EvaluateStreamQuality(false, isPaused: false, isReconnecting: false, 5, 0, 0));

        Assert.Equal(
            StreamQualityLevel.Sharp,
            ConsoleExperience.EvaluateStreamQuality(true, isPaused: false, isReconnecting: false, 12, 0.2, 0));

        Assert.Equal(
            StreamQualityLevel.Adjusting,
            ConsoleExperience.EvaluateStreamQuality(true, isPaused: false, isReconnecting: false, 12, 2.5, 0));

        Assert.Equal(
            StreamQualityLevel.Adjusting,
            ConsoleExperience.EvaluateStreamQuality(true, isPaused: false, isReconnecting: false, 95, 0.0, 0));

        Assert.Equal(
            StreamQualityLevel.Adjusting,
            ConsoleExperience.EvaluateStreamQuality(true, isPaused: false, isReconnecting: false, 10, 0.0, 1));
    }

    [Fact]
    public void Format_session_status_hides_protocol_jargon_unless_details_enabled()
    {
        const string technical = "2560×1440 · 60 fps · HEVC · TLS + UDP · 12 ms · 0.0% loss · 60 fps presented";

        var plain = ConsoleExperience.FormatSessionStatusLine(
            "Aziza's MacBook",
            StreamQualityLevel.Sharp,
            technical,
            showTechnicalDetails: false,
            language: Strings.LangEnglish);

        Assert.Equal("Aziza's MacBook · Sharp", plain);
        Assert.DoesNotContain("HEVC", plain, StringComparison.OrdinalIgnoreCase);
        Assert.DoesNotContain("UDP", plain, StringComparison.OrdinalIgnoreCase);
        Assert.DoesNotContain("ms", plain, StringComparison.OrdinalIgnoreCase);
        Assert.DoesNotContain("loss", plain, StringComparison.OrdinalIgnoreCase);

        var detailed = ConsoleExperience.FormatSessionStatusLine(
            "Aziza's MacBook",
            StreamQualityLevel.Sharp,
            technical,
            showTechnicalDetails: true,
            language: Strings.LangEnglish);

        Assert.Equal($"Sharp · {technical}", detailed);
    }

    [Fact]
    public void Classify_device_glyph_detects_login_phone_tablet_laptop_and_desktop()
    {
        Assert.Equal("\uE72E", ConsoleExperience.ClassifyDeviceGlyph("Studio Mac", "loginwindow"));
        Assert.Equal("\uE8EA", ConsoleExperience.ClassifyDeviceGlyph("Ali's iPhone", "host"));
        Assert.Equal("\uE8EA", ConsoleExperience.ClassifyDeviceGlyph("Galaxy S24", "host"));
        Assert.Equal("\uE70A", ConsoleExperience.ClassifyDeviceGlyph("Aziza's iPad", "host"));
        Assert.Equal("\uE70A", ConsoleExperience.ClassifyDeviceGlyph("Galaxy Tab S9", "host"));
        Assert.Equal("\uE7F8", ConsoleExperience.ClassifyDeviceGlyph("Work MacBook Pro", "host"));
        Assert.Equal("\uE7F8", ConsoleExperience.ClassifyDeviceGlyph("ThinkPad X1", "host"));
        Assert.Equal("\uE7F4", ConsoleExperience.ClassifyDeviceGlyph("Living-room PC", "host"));
    }

    [Fact]
    public void Matches_device_filter_respects_name_status_and_details_toggle()
    {
        Assert.True(ConsoleExperience.MatchesDeviceFilter(null, "Mac mini", "Mac-mini", "Ready", "192.168.1.3", false));
        Assert.True(ConsoleExperience.MatchesDeviceFilter("mac", "Mac mini", "Mac-mini", "Ready", "192.168.1.3", false));
        Assert.True(ConsoleExperience.MatchesDeviceFilter("ready", "Mac mini", "Mac-mini", "Ready", "192.168.1.3", false));
        Assert.False(ConsoleExperience.MatchesDeviceFilter("192.168", "Mac mini", "Mac-mini", "Ready", "192.168.1.3", showDetails: false));
        Assert.True(ConsoleExperience.MatchesDeviceFilter("192.168", "Mac mini", "Mac-mini", "Ready", "192.168.1.3", showDetails: true));
    }

    [Fact]
    public void New_console_experience_keys_exist_in_all_three_languages()
    {
        string[] keys =
        [
            "quality.connecting",
            "quality.sharp",
            "quality.adjusting",
            "quality.reconnecting",
            "quality.paused",
            "quality.disconnected",
            "devices.search_placeholder",
            "devices.qr_pair",
            "devices.qr_pair_title",
            "devices.qr_pair_body",
            "devices.send_files",
            "devices.tier_mine",
            "devices.tier_saved",
            "devices.tier_nearby",
            "devices.filter_empty",
            "session.send_files",
            "session.details_toggle",
            "session.auto_hide",
            "session.unreachable",
            "session.clipboard_synced",
        ];

        foreach (var lang in Strings.SupportedLanguages)
        {
            foreach (var key in keys)
            {
                Assert.True(Strings.HasKey(lang, key), $"Missing key {key} in {lang}");
            }
        }
    }

    [Fact]
    public void Format_unreachable_message_uses_device_name_and_fallback()
    {
        var named = ConsoleExperience.FormatUnreachableMessage("Living-room PC", Strings.LangEnglish);
        Assert.Equal("Living-room PC isn't reachable right now. Oyna will reconnect when it's back.", named);

        var fallback = ConsoleExperience.FormatUnreachableMessage("  ", Strings.LangEnglish);
        Assert.Equal("This device isn't reachable right now. Oyna will reconnect when it's back.", fallback);
    }
}
