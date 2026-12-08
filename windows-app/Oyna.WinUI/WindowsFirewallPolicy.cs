namespace Oyna.WinUI;

/// <summary>
/// Locale-independent Windows Firewall rule evaluation for Oyna.
/// Kept free of WinUI/COM types so `Oyna.WinUI.Tests` can unit-test every
/// Private/Public/Domain, TCP/UDP, and explicit Block-rule edge case.
/// </summary>
internal static class WindowsFirewallPolicy
{
    internal const int ProfileDomain = 1;
    internal const int ProfilePrivate = 2;
    internal const int ProfilePublic = 4;
    internal const int AllProfiles = ProfileDomain | ProfilePrivate | ProfilePublic;

    internal const int ProtocolTcp = 6;
    internal const int ProtocolUdp = 17;
    internal const int ProtocolAny = 256;

    internal sealed record FirewallRuleSnapshot(
        bool Enabled,
        bool Inbound,
        bool Allow,
        int Protocol,
        int Profiles,
        string? ApplicationPath);

    internal sealed record FirewallStatus(
        bool Probed,
        int ActiveBlockingProfiles,
        int AllowedProfiles,
        int BlockedActiveProfiles,
        bool HasExplicitBlock)
    {
        /// <summary>
        /// True when every currently active Windows Firewall profile that blocks
        /// inbound connections allows both TCP and UDP for this executable.
        /// </summary>
        internal bool IsActiveNetworkAllowed => BlockedActiveProfiles == 0;

        /// <summary>
        /// True when Domain, Private, and Public profiles are all covered so
        /// switching Wi-Fi/Ethernet networks later will not silently break sharing.
        /// </summary>
        internal bool CoversAllProfiles => (AllowedProfiles & AllProfiles) == AllProfiles;

        /// <summary>
        /// True when the active network includes a blocking Public profile that
        /// does not currently allow Oyna inbound.
        /// </summary>
        internal bool IsBlockedOnPublic => (BlockedActiveProfiles & ProfilePublic) != 0;
    }

    internal static FirewallStatus Evaluate(
        string? exePath,
        int activeBlockingProfiles,
        IEnumerable<FirewallRuleSnapshot> rules)
    {
        var normalizedExe = NormalizePath(exePath);
        if (normalizedExe.Length == 0)
        {
            return new FirewallStatus(
                Probed: true,
                ActiveBlockingProfiles: activeBlockingProfiles,
                AllowedProfiles: 0,
                BlockedActiveProfiles: activeBlockingProfiles,
                HasExplicitBlock: false);
        }

        var tcpAllow = 0;
        var udpAllow = 0;
        var tcpBlock = 0;
        var udpBlock = 0;

        foreach (var rule in rules)
        {
            if (!rule.Enabled || !rule.Inbound)
            {
                continue;
            }
            if (!string.Equals(NormalizePath(rule.ApplicationPath), normalizedExe, StringComparison.OrdinalIgnoreCase))
            {
                continue;
            }

            var profiles = rule.Profiles & AllProfiles;
            if (profiles == 0)
            {
                continue;
            }

            var coversTcp = rule.Protocol is ProtocolAny or ProtocolTcp;
            var coversUdp = rule.Protocol is ProtocolAny or ProtocolUdp;
            if (!coversTcp && !coversUdp)
            {
                continue;
            }

            if (rule.Allow)
            {
                if (coversTcp) tcpAllow |= profiles;
                if (coversUdp) udpAllow |= profiles;
            }
            else
            {
                if (coversTcp) tcpBlock |= profiles;
                if (coversUdp) udpBlock |= profiles;
            }
        }

        // In Windows Firewall, an explicit inbound Block rule takes precedence over Allow.
        var effectiveTcp = tcpAllow & ~tcpBlock;
        var effectiveUdp = udpAllow & ~udpBlock;
        var allowed = effectiveTcp & effectiveUdp;
        var blockedActive = activeBlockingProfiles & ~allowed;
        var hasExplicitBlock = ((tcpBlock | udpBlock) & AllProfiles) != 0;

        return new FirewallStatus(
            Probed: true,
            ActiveBlockingProfiles: activeBlockingProfiles,
            AllowedProfiles: allowed,
            BlockedActiveProfiles: blockedActive,
            HasExplicitBlock: hasExplicitBlock);
    }

    /// <summary>
    /// Builds the elevated <c>netsh</c> command that removes stale or blocking
    /// inbound rules for this executable and allows Oyna across Private, Domain,
    /// and Public profiles (safe because Oyna authenticates every peer with
    /// mutual TLS 1.3 + Ed25519 identity and explicit consent).
    /// </summary>
    internal static string BuildAllowAllProfilesCommand(string exePath)
    {
        var sanitized = exePath.Replace("\"", string.Empty, StringComparison.Ordinal).Trim();
        return $"netsh advfirewall firewall delete rule name=\"Oyna\" >nul 2>&1 & " +
               $"netsh advfirewall firewall delete rule name=all dir=in program=\"{sanitized}\" >nul 2>&1 & " +
               $"netsh advfirewall firewall add rule name=\"Oyna\" dir=in action=allow program=\"{sanitized}\" enable=yes profile=any";
    }

    internal static string FormatBlockedMessage(FirewallStatus status, string? profileName = null)
    {
        var label = string.IsNullOrWhiteSpace(profileName) ? "this network" : profileName;
        if (status.IsBlockedOnPublic)
        {
            return $"Windows Firewall is blocking nearby devices because {label} is set to Public. Click Allow in Firewall so Oyna works on both Private and Public networks.";
        }
        return $"Windows Firewall is blocking nearby devices on {label}. Click Allow in Firewall so your other devices can connect.";
    }

    internal static string NormalizePath(string? path)
    {
        if (string.IsNullOrWhiteSpace(path))
        {
            return string.Empty;
        }
        var trimmed = path.Trim().Trim('"');
        if (trimmed.Length == 0)
        {
            return string.Empty;
        }
        try
        {
            var expanded = Environment.ExpandEnvironmentVariables(trimmed);
            return Path.GetFullPath(expanded).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        }
        catch (Exception)
        {
            return trimmed;
        }
    }
}
