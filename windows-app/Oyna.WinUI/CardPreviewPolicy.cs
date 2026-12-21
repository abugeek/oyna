namespace Oyna.WinUI;

/// <summary>
/// Which device cards get a live picture, and how often. Kept apart from the
/// WinUI code so the rules are tested on any machine.
/// </summary>
/// <remarks>
/// A picture goes only to cards in "My devices": a device you added as your
/// own, that is nearby now, is up to date and is not at its sign-in screen,
/// and that you are not already using. Hosts enforce the same rule on their
/// side, so a Saved device (someone else's) is never sent one even if asked.
/// Pictures are fetched only while the Devices page is on screen, at most
/// once every <see cref="RefreshInterval"/> per device, so a sleeping laptop
/// is not kept awake by its own card.
/// </remarks>
internal static class CardPreviewPolicy
{
    /// <summary>Trust tier of "My devices" (<c>Native.DeviceKindPersonal</c>).</summary>
    internal const byte KindMine = 0;

    /// <summary>The size asked for; the host may answer with a nearby size.</summary>
    internal const int Width = 480;

    internal const int Height = 270;

    /// <summary>Largest picture the app accepts back, per side.</summary>
    internal const int MaxSide = 1280;

    internal static readonly TimeSpan RefreshInterval = TimeSpan.FromSeconds(30);

    internal static bool IsEligible(
        bool isKnown,
        byte? kind,
        bool hasKey,
        bool isNearby,
        bool needsUpdate,
        bool isLoginScreen,
        bool sessionOpen) =>
        isKnown && kind == KindMine && hasKey && isNearby && !needsUpdate && !isLoginScreen && !sessionOpen;

    internal static bool IsDue(DateTimeOffset? lastAsked, DateTimeOffset now) =>
        lastAsked is not { } last || now - last >= RefreshInterval || now < last;

    /// <summary>Whether a picture of this size is accepted.</summary>
    internal static bool AcceptsSize(uint width, uint height) =>
        width is > 0 and <= MaxSide && height is > 0 and <= MaxSide;
}
