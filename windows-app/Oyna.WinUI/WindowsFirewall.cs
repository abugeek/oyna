using System.Collections;
using System.Diagnostics;
using System.Runtime.InteropServices;

namespace Oyna.WinUI;

/// <summary>
/// Queries Windows Firewall via the locale-independent <c>HNetCfg.FwPolicy2</c>
/// COM API and applies an all-profile inbound allow rule in-app with one UAC
/// prompt so users never have to hunt through Windows Network settings when
/// switching between Private and Public networks.
/// </summary>
internal static class WindowsFirewall
{
    private const int NetFwRuleDirIn = 1;
    private const int NetFwActionBlock = 0;
    private const int NetFwActionAllow = 1;

    internal static WindowsFirewallPolicy.FirewallStatus ProbeCurrentExe() =>
        Probe(Environment.ProcessPath);

    internal static WindowsFirewallPolicy.FirewallStatus Probe(string? exePath)
    {
        if (string.IsNullOrWhiteSpace(exePath))
        {
            return new WindowsFirewallPolicy.FirewallStatus(false, 0, 0, 0, false);
        }

        object? policyObj = null;
        try
        {
            var policyType = Type.GetTypeFromProgID("HNetCfg.FwPolicy2");
            if (policyType is null)
            {
                return new WindowsFirewallPolicy.FirewallStatus(false, 0, 0, 0, false);
            }
            policyObj = Activator.CreateInstance(policyType);
            if (policyObj is null)
            {
                return new WindowsFirewallPolicy.FirewallStatus(false, 0, 0, 0, false);
            }

            dynamic policy = policyObj;
            int currentProfiles = (int)policy.CurrentProfileTypes;
            int activeBlockingProfiles = 0;
            int[] profiles =
            [
                WindowsFirewallPolicy.ProfileDomain,
                WindowsFirewallPolicy.ProfilePrivate,
                WindowsFirewallPolicy.ProfilePublic,
            ];
            foreach (var profile in profiles)
            {
                if ((currentProfiles & profile) == 0)
                {
                    continue;
                }
                bool enabled = (bool)policy.FirewallEnabled(profile);
                int defaultInbound = (int)policy.DefaultInboundAction(profile);
                if (enabled && defaultInbound == NetFwActionBlock)
                {
                    activeBlockingProfiles |= profile;
                }
            }

            var snapshots = new List<WindowsFirewallPolicy.FirewallRuleSnapshot>();
            var rules = policy.Rules as IEnumerable;
            if (rules is not null)
            {
                foreach (var item in rules)
                {
                    if (item is null)
                    {
                        continue;
                    }
                    try
                    {
                        dynamic rule = item;
                        string? appPath = rule.ApplicationName as string;
                        if (string.IsNullOrWhiteSpace(appPath))
                        {
                            continue;
                        }
                        bool enabled = (bool)rule.Enabled;
                        int direction = (int)rule.Direction;
                        int action = (int)rule.Action;
                        int protocol = (int)rule.Protocol;
                        int ruleProfiles = (int)rule.Profiles;
                        snapshots.Add(new WindowsFirewallPolicy.FirewallRuleSnapshot(
                            Enabled: enabled,
                            Inbound: direction == NetFwRuleDirIn,
                            Allow: action == NetFwActionAllow,
                            Protocol: protocol,
                            Profiles: ruleProfiles,
                            ApplicationPath: appPath));
                    }
                    catch (COMException)
                    {
                        // Skip malformed or transient store entries.
                    }
                }
            }

            return WindowsFirewallPolicy.Evaluate(exePath, activeBlockingProfiles, snapshots);
        }
        catch (Exception ex)
        {
            Log.Write("firewall", $"Windows Firewall COM probe failed: {ex.Message}");
            return new WindowsFirewallPolicy.FirewallStatus(false, 0, 0, 0, false);
        }
        finally
        {
            if (policyObj is not null && Marshal.IsComObject(policyObj))
            {
                _ = Marshal.FinalReleaseComObject(policyObj);
            }
        }
    }

    /// <summary>
    /// Prompts UAC once to add an inbound allow rule for the running Oyna
    /// executable across Private, Domain, and Public profiles, then re-probes.
    /// </summary>
    internal static async Task<(bool Allowed, bool UserCancelled, WindowsFirewallPolicy.FirewallStatus Status)> AllowCurrentExeAsync()
    {
        var exePath = Environment.ProcessPath;
        if (string.IsNullOrWhiteSpace(exePath))
        {
            var empty = new WindowsFirewallPolicy.FirewallStatus(false, 0, 0, 0, false);
            return (false, false, empty);
        }

        var cancelled = false;
        try
        {
            var cmd = WindowsFirewallPolicy.BuildAllowAllProfilesCommand(exePath);
            using var process = Process.Start(new ProcessStartInfo
            {
                FileName = "cmd.exe",
                Arguments = $"/c \"{cmd}\"",
                Verb = "runas",
                UseShellExecute = true,
                WindowStyle = ProcessWindowStyle.Hidden,
            });
            if (process is not null)
            {
                await process.WaitForExitAsync();
            }
        }
        catch (System.ComponentModel.Win32Exception ex) when (ex.NativeErrorCode == 1223)
        {
            cancelled = true;
            Log.Write("firewall", "user cancelled Windows Firewall UAC prompt");
        }
        catch (Exception ex)
        {
            Log.Write("firewall", $"could not add Windows Firewall rule: {ex.Message}");
        }

        var status = await Task.Run(() => Probe(exePath));
        Log.Write(
            "firewall",
            $"probe after allow: activeBlocking={status.ActiveBlockingProfiles} allowed={status.AllowedProfiles} ok={status.IsActiveNetworkAllowed} allProfiles={status.CoversAllProfiles}");
        return (status.IsActiveNetworkAllowed, cancelled, status);
    }
}
