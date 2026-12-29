using Xunit;

namespace Oyna.WinUI.Tests;

public sealed class OnboardingAndDeviceNameTests
{
    [Theory]
    [InlineData(1, 255, 255, 255)]
    [InlineData(1, 128, 255, 0x1ff)]
    [InlineData(0, 1, 33, 0x221)]
    [InlineData(1, 8, 50, 0x332)]
    [InlineData(1, 1, 100, 0x464)]
    [InlineData(1, 1, 85, 0x555)]
    public void Battery_keeps_unknown_absent_and_plugged_distinct(byte ac, byte flags, byte level, int expected)
    {
        Assert.Equal(expected, (int)DeviceNameHelper.Battery(ac, flags, level));
    }

    [Fact]
    public void Friendly_guess_uses_first_name_and_chassis_never_raw_desktop_id()
    {
        Assert.Equal("Ali's Laptop", DeviceNameHelper.FormatFriendlyGuess("Ali Karimov", "akarimov", "Laptop", "DESKTOP-7F3K2QJ"));
        Assert.Equal("Ali's PC", DeviceNameHelper.FormatFriendlyGuess("Karimov, Ali", "akarimov", "PC", "DESKTOP-7F3K2QJ"));
        Assert.Equal("Windows Laptop", DeviceNameHelper.FormatFriendlyGuess("", "SYSTEM", "Laptop", "DESKTOP-7F3K2QJ"));
        Assert.Equal("Windows PC", DeviceNameHelper.FormatFriendlyGuess(null, null, "PC", "DESKTOP-7F3K2QJ"));
    }

    [Fact]
    public void Multi_instance_suffix_is_applied_at_display_time_only()
    {
        Assert.Equal("Ali's Laptop", DeviceNameHelper.FormatDisplayName("Ali's Laptop", null));
        Assert.Equal("Ali's Laptop (host)", DeviceNameHelper.FormatDisplayName("Ali's Laptop", "host"));
    }

    [Fact]
    public void Every_step_in_steps_json_has_localized_strings_in_all_three_languages()
    {
        var stepsPath = Path.GetFullPath(
            Path.Combine(AppContext.BaseDirectory, "..", "..", "..", "..", "..", "docs", "onboarding", "steps.json"));
        Assert.True(File.Exists(stepsPath), $"Missing {stepsPath}");

        var script = OnboardingScript.Load(stepsPath);
        var windowsSteps = script.StepsForWindows();
        Assert.Equal(
            ["welcome", "name", "permissions", "pair_first"],
            windowsSteps.Select(step => step.Id).ToArray());

        foreach (var lang in Strings.SupportedLanguages)
        {
            foreach (var step in windowsSteps)
            {
                Assert.True(Strings.HasKey(lang, $"onboarding.step.{step.Id}.title"), $"Missing title for {step.Id} in {lang}");
                Assert.True(Strings.HasKey(lang, $"onboarding.step.{step.Id}.body"), $"Missing body for {step.Id} in {lang}");
            }
            Assert.True(Strings.HasKey(lang, "pairing.just_once"));
            Assert.True(Strings.HasKey(lang, "pairing.save_device"));
            Assert.True(Strings.HasKey(lang, "pairing.add_my_devices"));
            Assert.True(Strings.HasKey(lang, "pairing.own_device"));
            Assert.True(Strings.HasKey(lang, "pairing.downgraded_saved"));
            Assert.True(Strings.HasKey(lang, "devices.my_devices"));
            Assert.True(Strings.HasKey(lang, "devices.saved"));
            Assert.True(Strings.HasKey(lang, "devices.stale_banner"));
        }
    }

    [Fact]
    public void Onboarding_state_persists_hints_and_stale_dismissals()
    {
        var tempDir = Path.Combine(Path.GetTempPath(), $"oyna-winui-test-{Guid.NewGuid():N}");
        try
        {
            var state = OnboardingState.Load(tempDir);
            state.OnboardingVersionDone = 1;
            state.Language = "uz";
            Assert.True(state.MarkHintSeen("connections"));
            Assert.False(state.MarkHintSeen("connections"));
            state.DismissStale(["AABB"], 1_700_000_000);

            var reloaded = OnboardingState.Load(tempDir);
            Assert.Equal(1, reloaded.OnboardingVersionDone);
            Assert.Equal("uz", reloaded.Language);
            Assert.Contains("connections", reloaded.HintsSeen);
            Assert.True(reloaded.IsStaleDismissed("AABB", 1_700_001_000, 90UL * 24 * 60 * 60));
            Assert.False(reloaded.IsStaleDismissed("AABB", 1_700_000_000 + 91UL * 24 * 60 * 60, 90UL * 24 * 60 * 60));
        }
        finally
        {
            if (Directory.Exists(tempDir))
            {
                Directory.Delete(tempDir, recursive: true);
            }
        }
    }

    [Fact]
    public void Firewall_policy_flags_private_only_rule_when_public_profile_is_active()
    {
        const string exe = @"C:\Users\demo\AppData\Local\Oyna\current\Oyna.exe";
        var privateOnly = new[]
        {
            new WindowsFirewallPolicy.FirewallRuleSnapshot(
                Enabled: true,
                Inbound: true,
                Allow: true,
                Protocol: WindowsFirewallPolicy.ProtocolAny,
                Profiles: WindowsFirewallPolicy.ProfileDomain | WindowsFirewallPolicy.ProfilePrivate,
                ApplicationPath: exe),
        };

        var status = WindowsFirewallPolicy.Evaluate(
            exe,
            WindowsFirewallPolicy.ProfilePrivate | WindowsFirewallPolicy.ProfilePublic,
            privateOnly);

        Assert.False(status.IsActiveNetworkAllowed);
        Assert.True(status.IsBlockedOnPublic);
        Assert.False(status.CoversAllProfiles);
        Assert.Contains("Public", WindowsFirewallPolicy.FormatBlockedMessage(status, "Ethernet"), StringComparison.Ordinal);
    }

    [Fact]
    public void Firewall_policy_requires_both_tcp_and_udp_and_honors_explicit_block_rules()
    {
        const string exe = @"C:\Users\demo\AppData\Local\Oyna\current\Oyna.exe";
        var tcpOnly = new[]
        {
            new WindowsFirewallPolicy.FirewallRuleSnapshot(
                Enabled: true,
                Inbound: true,
                Allow: true,
                Protocol: WindowsFirewallPolicy.ProtocolTcp,
                Profiles: WindowsFirewallPolicy.AllProfiles,
                ApplicationPath: exe),
        };
        var tcpStatus = WindowsFirewallPolicy.Evaluate(exe, WindowsFirewallPolicy.ProfilePublic, tcpOnly);
        Assert.False(tcpStatus.IsActiveNetworkAllowed);

        var allowAndBlock = new[]
        {
            new WindowsFirewallPolicy.FirewallRuleSnapshot(
                Enabled: true,
                Inbound: true,
                Allow: true,
                Protocol: WindowsFirewallPolicy.ProtocolAny,
                Profiles: WindowsFirewallPolicy.AllProfiles,
                ApplicationPath: exe),
            new WindowsFirewallPolicy.FirewallRuleSnapshot(
                Enabled: true,
                Inbound: true,
                Allow: false,
                Protocol: WindowsFirewallPolicy.ProtocolAny,
                Profiles: WindowsFirewallPolicy.ProfilePublic,
                ApplicationPath: exe),
        };
        var blockedStatus = WindowsFirewallPolicy.Evaluate(exe, WindowsFirewallPolicy.ProfilePublic, allowAndBlock);
        Assert.False(blockedStatus.IsActiveNetworkAllowed);
        Assert.True(blockedStatus.HasExplicitBlock);
        Assert.True(blockedStatus.IsBlockedOnPublic);

        var allAllowed = new[]
        {
            new WindowsFirewallPolicy.FirewallRuleSnapshot(
                Enabled: true,
                Inbound: true,
                Allow: true,
                Protocol: WindowsFirewallPolicy.ProtocolAny,
                Profiles: WindowsFirewallPolicy.AllProfiles,
                ApplicationPath: exe),
        };
        var okStatus = WindowsFirewallPolicy.Evaluate(
            exe,
            WindowsFirewallPolicy.ProfilePrivate | WindowsFirewallPolicy.ProfilePublic,
            allAllowed);
        Assert.True(okStatus.IsActiveNetworkAllowed);
        Assert.True(okStatus.CoversAllProfiles);
        Assert.Contains("profile=any", WindowsFirewallPolicy.BuildAllowAllProfilesCommand(exe), StringComparison.Ordinal);
    }
}
