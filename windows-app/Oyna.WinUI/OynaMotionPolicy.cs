namespace Oyna.WinUI;

internal enum MotionProfile
{
    Snap,
    Glide,
    Bloom,
}

internal readonly record struct MotionSpec(
    TimeSpan Duration,
    float DampingRatio,
    float InitialScale,
    bool UseSpring);

/// <summary>
/// Pure-C# motion profile definitions shared by WinUI animation helpers and unit tests.
/// Encodes Oyna's Snap/Glide/Bloom timing and reduced-motion crossfade fallback in types
/// instead of unstructured prose.
/// </summary>
internal static class OynaMotionPolicy
{
    internal static readonly TimeSpan ReducedMotionDuration = TimeSpan.FromMilliseconds(150);

    internal static MotionSpec Resolve(MotionProfile profile, bool animationsEnabled)
    {
        if (!animationsEnabled)
        {
            return new MotionSpec(ReducedMotionDuration, DampingRatio: 1.0f, InitialScale: 1.0f, UseSpring: false);
        }

        return profile switch
        {
            MotionProfile.Snap => new MotionSpec(TimeSpan.FromMilliseconds(220), 0.90f, 0.96f, true),
            MotionProfile.Glide => new MotionSpec(TimeSpan.FromMilliseconds(380), 0.86f, 0.95f, true),
            MotionProfile.Bloom => new MotionSpec(TimeSpan.FromMilliseconds(550), 0.68f, 0.92f, true),
            _ => new MotionSpec(TimeSpan.FromMilliseconds(220), 0.90f, 0.96f, true),
        };
    }
}
