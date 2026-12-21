using System.Diagnostics;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.Graphics;
using Windows.Networking.Connectivity;

namespace Oyna.WinUI;

/// <summary>
/// Native onboarding flow driven by <c>docs/onboarding/steps.json</c>
/// (<c>welcome</c>, <c>name</c>, <c>role</c>, <c>permissions</c>,
/// <c>pair_first</c>). The connections panel shows only if the script lists it.
/// </summary>
public sealed partial class OnboardingWindow : Window
{
    private readonly OnboardingScript _script;
    private readonly IReadOnlyList<OnboardingStepDefinition> _steps;
    private readonly OnboardingState _state;
    private readonly Action<string, bool> _onCompleted;
    private int _stepIndex;
    private bool _completed;
    private bool _updatingLanguage;
    private bool _updatingRole;

    internal OnboardingWindow(
        OnboardingState state,
        bool isReplay,
        Action<string, bool> onCompleted)
    {
        _script = OnboardingScript.Load(log: message => Log.Write("onboarding", message));
        _steps = _script.StepsForWindows();
        _state = state;
        _onCompleted = onCompleted;

        InitializeComponent();
        Title = "Oyna";
        WindowIcon.Apply(AppWindow);
        AppWindow.Resize(new SizeInt32(720, 560));

        _updatingLanguage = true;
        var currentLang = Strings.Language;
        foreach (var item in LanguageCombo.Items.OfType<ComboBoxItem>())
        {
            if (string.Equals(item.Tag as string, currentLang, StringComparison.Ordinal))
            {
                LanguageCombo.SelectedItem = item;
                break;
            }
        }
        _updatingLanguage = false;

        NameInputBox.Text = App.BaseDeviceName;
        UpdateNamePreview(NameInputBox.Text);

        _updatingRole = true;
        SelectRoleRadio(_state.Role);
        _updatingRole = false;

        StepProgress.Maximum = Math.Max(1, _steps.Count);
        ApplyLocalizedCopy();
        ShowStep(0);

        Closed += (_, _) =>
        {
            if (!_completed && !isReplay)
            {
                Log.Write("onboarding", "onboarding closed before completion");
            }
        };
    }

    private string CurrentStepId =>
        _stepIndex >= 0 && _stepIndex < _steps.Count ? _steps[_stepIndex].Id : "welcome";

    private void SelectRoleRadio(string role)
    {
        var index = role switch
        {
            "share" => 0,
            "view" => 1,
            _ => 2,
        };
        if (index >= 0 && index < RoleRadioButtons.Items.Count)
        {
            RoleRadioButtons.SelectedIndex = index;
        }
    }

    private void ApplyLocalizedCopy()
    {
        WelcomeTitleText.Text = Strings.Get("onboarding.step.welcome.title");
        WelcomeBodyText.Text = Strings.Get("onboarding.step.welcome.body");

        NameTitleText.Text = Strings.Get("onboarding.step.name.title");
        NameBodyText.Text = Strings.Get("onboarding.step.name.body");
        NamePreviewCaptionText.Text = Strings.Get("onboarding.step.name.preview");

        RoleTitleText.Text = Strings.Get("onboarding.step.role.title");
        RoleBodyText.Text = Strings.Get("onboarding.step.role.body");
        RoleShareTitle.Text = Strings.Get("onboarding.step.role.share");
        RoleShareDesc.Text = Strings.Get("onboarding.step.role.share_desc");
        RoleViewTitle.Text = Strings.Get("onboarding.step.role.view");
        RoleViewDesc.Text = Strings.Get("onboarding.step.role.view_desc");
        RoleBothTitle.Text = Strings.Get("onboarding.step.role.both");
        RoleBothDesc.Text = Strings.Get("onboarding.step.role.both_desc");

        ConnectionsTitleText.Text = Strings.Get("onboarding.step.connections.title");
        ConnectionsBodyText.Text = Strings.Get("onboarding.step.connections.body");
        ConnOnceTitle.Text = Strings.Get("pairing.just_once");
        ConnOnceDesc.Text = Strings.Get("onboarding.step.connections.once_desc");
        ConnSavedTitle.Text = Strings.Get("devices.saved");
        ConnSavedDesc.Text = Strings.Get("onboarding.step.connections.saved_desc");
        ConnMineTitle.Text = Strings.Get("devices.my_devices");
        ConnMineDesc.Text = Strings.Get("onboarding.step.connections.mine_desc");

        PermissionsTitleText.Text = Strings.Get("onboarding.step.permissions.title");
        PermissionsBodyText.Text = Strings.Get("onboarding.step.permissions.body");
        PermNetworkTitleText.Text = Strings.Get("onboarding.step.permissions.network_title");
        PermNetworkReasonText.Text = Strings.Get("onboarding.step.permissions.network_reason");
        OpenNetworkSettingsButton.Content = Strings.Get("onboarding.step.permissions.network_action");
        PermHostNoteText.Text = Strings.Get("onboarding.step.permissions.host_note");

        PairFirstTitleText.Text = Strings.Get("onboarding.step.pair_first.title");
        PairFirstBodyText.Text = Strings.Get("onboarding.step.pair_first.body");
        FindNearbyButton.Content = Strings.Get("onboarding.step.pair_first.find_nearby");

        BackButton.Content = Strings.Get("onboarding.back");
        SkipButton.Content = Strings.Get("onboarding.skip");
        UpdateFooterButtons();
        RefreshPermissionStatus();
    }

    private void ShowStep(int index)
    {
        _stepIndex = Math.Clamp(index, 0, Math.Max(0, _steps.Count - 1));
        var step = _steps[_stepIndex];
        StepProgress.Value = _stepIndex + 1;
        StepCounterText.Text = $"{_stepIndex + 1} / {_steps.Count}";

        WelcomePanel.Visibility = step.Id == "welcome" ? Visibility.Visible : Visibility.Collapsed;
        NamePanel.Visibility = step.Id == "name" ? Visibility.Visible : Visibility.Collapsed;
        RolePanel.Visibility = step.Id == "role" ? Visibility.Visible : Visibility.Collapsed;
        ConnectionsPanel.Visibility = step.Id == "connections" ? Visibility.Visible : Visibility.Collapsed;
        PermissionsPanel.Visibility = step.Id == "permissions" ? Visibility.Visible : Visibility.Collapsed;
        PairFirstPanel.Visibility = step.Id == "pair_first" ? Visibility.Visible : Visibility.Collapsed;

        if (step.Id == "permissions")
        {
            PermHostCard.Visibility = _state.Role is "share" or "both"
                ? Visibility.Visible
                : Visibility.Collapsed;
            RefreshPermissionStatus();
        }
        if (step.Id == "name")
        {
            NameInputBox.Focus(FocusState.Programmatic);
        }

        UpdateFooterButtons();
    }

    private void UpdateFooterButtons()
    {
        var step = _steps[_stepIndex];
        BackButton.Visibility = _stepIndex > 0 ? Visibility.Visible : Visibility.Collapsed;
        SkipButton.Visibility = step.Skippable ? Visibility.Visible : Visibility.Collapsed;
        NextButton.Content = _stepIndex == _steps.Count - 1
            ? Strings.Get("onboarding.finish")
            : Strings.Get("onboarding.continue");

        // The last step has its own accent button, Find nearby. A second
        // accent Finish beside it did the same thing, so it steps aside and
        // Skip reads as "Later".
        var pairFirst = step.Id == "pair_first";
        NextButton.Visibility = pairFirst ? Visibility.Collapsed : Visibility.Visible;
        SkipButton.Content = Strings.Get(pairFirst ? "onboarding.later" : "onboarding.skip");
        if (pairFirst)
        {
            SkipButton.Visibility = Visibility.Visible;
        }

        if (step.Id == "name" && step.Required)
        {
            NextButton.IsEnabled = !string.IsNullOrWhiteSpace(NameInputBox.Text);
        }
        else
        {
            NextButton.IsEnabled = true;
        }
    }

    private void LanguageCombo_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_updatingLanguage)
        {
            return;
        }
        if (LanguageCombo.SelectedItem is ComboBoxItem item && item.Tag is string lang)
        {
            Strings.Language = lang;
            _state.Language = lang;
            _state.Save();
            ApplyLocalizedCopy();
        }
    }

    private void NameInputBox_TextChanged(object sender, TextChangedEventArgs e)
    {
        NameErrorText.Visibility = Visibility.Collapsed;
        UpdateNamePreview(NameInputBox.Text);
        if (CurrentStepId == "name")
        {
            UpdateFooterButtons();
        }
    }

    private void UpdateNamePreview(string text)
    {
        var trimmed = string.IsNullOrWhiteSpace(text) ? App.BaseDeviceName : text.Trim();
        NamePreviewText.Text = DeviceNameHelper.FormatDisplayName(trimmed, App.InstanceId);
        NamePreviewIcon.Glyph = DeviceNameHelper.DetectChassisType() == "Laptop" ? "\uE7F8" : "\uE7F4";
    }

    private void RoleRadioButtons_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_updatingRole)
        {
            return;
        }
        if (RoleRadioButtons.SelectedItem is RadioButton button && button.Tag is string role)
        {
            _state.Role = role;
            _state.Save();
        }
    }

    private void RefreshPermissionStatus()
    {
        var (ok, detail, needsRuleUpdate) = CheckNetworkPermissionDetailed();
        PermNetworkStatusText.Text = detail;
        PermNetworkStatusText.Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources[
            ok ? "SystemFillColorSuccessBrush" : "SystemFillColorCautionBrush"];
        OpenNetworkSettingsButton.Content = Strings.Get(
            !needsRuleUpdate
                ? "onboarding.step.permissions.network_allowed"
                : "onboarding.step.permissions.network_action");
        OpenNetworkSettingsButton.IsEnabled = needsRuleUpdate;
    }

    internal static bool IsFirewallRuleAllowed(string? exePath)
    {
        var status = WindowsFirewall.Probe(exePath);
        return status.Probed && status.IsActiveNetworkAllowed && status.CoversAllProfiles;
    }

    internal static (bool PrivateOrReady, string StatusText) CheckNetworkPermission()
    {
        var (ok, detail, _) = CheckNetworkPermissionDetailed();
        return (ok, detail);
    }

    internal static (bool Ready, string StatusText, bool NeedsRuleUpdate) CheckNetworkPermissionDetailed()
    {
        try
        {
            var profile = NetworkInformation.GetInternetConnectionProfile();
            if (profile is null)
            {
                var profiles = NetworkInformation.GetConnectionProfiles();
                if (profiles.Count == 0)
                {
                    return (false, Strings.Get("network.none"), false);
                }
                profile = profiles[0];
            }
            var level = profile.GetNetworkConnectivityLevel();
            var isLocalOrInternet = level is NetworkConnectivityLevel.LocalAccess
                or NetworkConnectivityLevel.ConstrainedInternetAccess
                or NetworkConnectivityLevel.InternetAccess;
            if (!isLocalOrInternet)
            {
                return (false, Strings.Get("network.limited"), false);
            }
            var firewall = WindowsFirewall.ProbeCurrentExe();
            if (!firewall.Probed)
            {
                return (true, Strings.Format("network.connected", profile.ProfileName), true);
            }
            if (!firewall.IsActiveNetworkAllowed)
            {
                return (false, WindowsFirewallPolicy.FormatBlockedMessage(firewall, profile.ProfileName), true);
            }
            if (!firewall.CoversAllProfiles)
            {
                return (
                    true,
                    Strings.Format("network.allowed_private", profile.ProfileName),
                    true);
            }
            return (true, Strings.Format("network.allowed_all", profile.ProfileName), false);
        }
        catch (Exception ex)
        {
            Log.Write("onboarding", $"network status probe failed: {ex.Message}");
            return (true, Strings.Get("network.check_firewall"), true);
        }
    }

    private async void OpenNetworkSettings_Click(object sender, RoutedEventArgs e)
    {
        OpenNetworkSettingsButton.IsEnabled = false;
        try
        {
            await WindowsFirewall.AllowCurrentExeAsync();
        }
        finally
        {
            RefreshPermissionStatus();
        }
    }

    private void Back_Click(object sender, RoutedEventArgs e)
    {
        if (_stepIndex > 0)
        {
            ShowStep(_stepIndex - 1);
        }
    }

    private void Skip_Click(object sender, RoutedEventArgs e)
    {
        CompleteOnboarding(startDiscovery: false);
    }

    private void FindNearby_Click(object sender, RoutedEventArgs e)
    {
        CompleteOnboarding(startDiscovery: true);
    }

    private void Next_Click(object sender, RoutedEventArgs e)
    {
        var step = _steps[_stepIndex];
        if (step.Id == "name")
        {
            var candidate = NameInputBox.Text.Trim();
            if (string.IsNullOrEmpty(candidate))
            {
                NameErrorText.Text = Strings.Get("onboarding.step.name.required");
                NameErrorText.Visibility = Visibility.Visible;
                return;
            }
            if (App.Identity != IntPtr.Zero)
            {
                var res = Native.oyna_identity_set_device_name(App.Identity, candidate);
                if (res != Native.Ok)
                {
                    Log.Write("onboarding", $"set device name failed: {Native.LastError()}");
                    NameErrorText.Text = Strings.Get("onboarding.step.name.failed");
                    NameErrorText.Visibility = Visibility.Visible;
                    return;
                }
                App.RefreshDeviceName();
            }
        }

        if (_stepIndex + 1 < _steps.Count)
        {
            ShowStep(_stepIndex + 1);
        }
        else
        {
            CompleteOnboarding(startDiscovery: true);
        }
    }

    private void CompleteOnboarding(bool startDiscovery)
    {
        if (_completed)
        {
            return;
        }
        _completed = true;
        _state.OnboardingVersionDone = Math.Max(_state.OnboardingVersionDone, _script.Version);
        _state.Save();
        _onCompleted(_state.Role, startDiscovery);
        Close();
    }
}
