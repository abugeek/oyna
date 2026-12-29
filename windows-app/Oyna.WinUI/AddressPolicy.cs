namespace Oyna.WinUI;

/// <summary>
/// Which of a nearby device's addresses its card uses. A device answers on every
/// network adapter it has, so the answers in one scan can name several.
/// </summary>
internal static class AddressPolicy
{
    internal enum Answer
    {
        /// <summary>Use the address just heard.</summary>
        Take,

        /// <summary>Stay with the known one.</summary>
        Keep,

        /// <summary>Remember it, and use it only if the known one stays silent this scan.</summary>
        Wait,
    }

    internal static Answer Decide(string known, bool knownAnswered, string heard)
    {
        if (string.Equals(known, heard, StringComparison.OrdinalIgnoreCase))
        {
            return Answer.Take;
        }
        var knownIsV6 = known.Contains(':');
        var heardIsV6 = heard.Contains(':');
        if (knownIsV6 && !heardIsV6)
        {
            return Answer.Take;
        }
        return knownAnswered ? Answer.Keep : Answer.Wait;
    }
}
