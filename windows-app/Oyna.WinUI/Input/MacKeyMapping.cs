namespace Oyna.WinUI.Input;

/// <summary>
/// Turns this PC's keys into the keys a Mac expects. On a Mac, copy, paste,
/// undo and the like use Command, which sits where Ctrl is on a PC keyboard,
/// so a person pressing Ctrl+C on the PC means Command+C on the Mac. The two
/// keys trade places, as in other remote desktop apps; the Windows key then
/// sends Control for the shortcuts that need it.
/// </summary>
/// <remarks>Free of Windows SDK types so the rule is checked in CI.</remarks>
public static class MacKeyMapping
{
    public const uint ControlLeft = 0xFFE3;
    public const uint ControlRight = 0xFFE4;
    public const uint CommandLeft = 0xFFE7;
    public const uint CommandRight = 0xFFE8;

    /// <summary>The keysym to send; unchanged when the host is not a Mac.</summary>
    public static uint ForHost(uint keysym, bool hostIsMac)
    {
        if (!hostIsMac)
        {
            return keysym;
        }
        return keysym switch
        {
            ControlLeft => CommandLeft,
            ControlRight => CommandRight,
            CommandLeft => ControlLeft,
            CommandRight => ControlRight,
            _ => keysym,
        };
    }
}
