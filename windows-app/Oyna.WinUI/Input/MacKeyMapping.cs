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

/// <summary>
/// The shortcuts Windows keeps for itself (the Windows key, Alt+Tab, Alt+Esc,
/// Ctrl+Esc). During a session they belong to the computer on screen, so the
/// session window's keyboard hook asks this which presses to take and what
/// keysym each one sends.
/// </summary>
/// <remarks>Free of Windows SDK types so the rule is checked in CI.</remarks>
public static class SystemKeys
{
    public const uint VkTab = 0x09;
    public const uint VkEscape = 0x1B;
    public const uint VkLeftWindows = 0x5B;
    public const uint VkRightWindows = 0x5C;
    public const uint Tab = 0xFF09;
    public const uint Escape = 0xFF1B;

    /// <summary>
    /// The keysym to send in place of Windows acting on the press, or 0 to
    /// let it through as usual (the session window then gets it normally).
    /// </summary>
    public static uint Intercept(uint virtualKey, bool altDown, bool controlDown) => virtualKey switch
    {
        VkLeftWindows => MacKeyMapping.CommandLeft,
        VkRightWindows => MacKeyMapping.CommandRight,
        VkTab when altDown => Tab,
        VkEscape when altDown || controlDown => Escape,
        _ => 0,
    };
}

/// <summary>
/// Turns each key press on this PC into what the host should get. For a Mac,
/// Ctrl and the Windows key trade places (<see cref="MacKeyMapping"/>), and
/// Alt+Tab becomes Command+Tab so the Mac's app switcher opens and stays open
/// while Alt is held, as the Windows one would.
/// </summary>
public sealed class HostKeyTranslator
{
    private const uint AltLeft = 0xFFE9;
    private const uint AltRight = 0xFFEA;
    private bool _altDown;
    private bool _switching;

    public bool HostIsMac { get; set; }

    public (uint Keysym, bool Down)[] Translate(uint keysym, bool down)
    {
        if (!HostIsMac)
        {
            return new[] { (keysym, down) };
        }
        if (keysym is AltLeft or AltRight)
        {
            _altDown = down;
            if (!down && _switching)
            {
                // Alt was already let go on the Mac when the switcher opened;
                // letting go of Command now picks the app.
                _switching = false;
                return new[] { (MacKeyMapping.CommandLeft, false) };
            }
            return _switching ? Array.Empty<(uint, bool)>() : new[] { (keysym, down) };
        }
        if (keysym == SystemKeys.Tab && _altDown)
        {
            if (!down)
            {
                return new[] { (keysym, false) };
            }
            if (_switching)
            {
                return new[] { (keysym, true) };
            }
            _switching = true;
            // Option is let go first so the Mac sees a clean Command+Tab.
            return new[] { (AltLeft, false), (MacKeyMapping.CommandLeft, true), (keysym, true) };
        }
        return new[] { (MacKeyMapping.ForHost(keysym, true), down) };
    }

    /// <summary>Forgets held keys, for when the window loses the keyboard.</summary>
    public (uint Keysym, bool Down)[] Reset()
    {
        var release = _switching
            ? new[] { (MacKeyMapping.CommandLeft, false) }
            : Array.Empty<(uint, bool)>();
        _altDown = false;
        _switching = false;
        return release;
    }
}
