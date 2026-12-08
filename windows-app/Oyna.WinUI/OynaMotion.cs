using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Hosting;
using Windows.UI.ViewManagement;

namespace Oyna.WinUI;

/// <summary>
/// GPU-composited WinUI overlay motion helpers backed by <see cref="OynaMotionPolicy"/>.
/// Automatically respects Windows reduced-motion (<see cref="UISettings.AnimationsEnabled"/>)
/// and animates only GPU-composited properties (Opacity).
/// </summary>
internal static class OynaMotion
{
    internal static void FadeIn(UIElement target, MotionProfile profile = MotionProfile.Snap)
    {
        var enabled = new UISettings().AnimationsEnabled;
        var spec = OynaMotionPolicy.Resolve(profile, enabled);
        target.Visibility = Visibility.Visible;

        var visual = ElementCompositionPreview.GetElementVisual(target);
        if (!enabled)
        {
            visual.Opacity = 1f;
            return;
        }

        var fade = visual.Compositor.CreateScalarKeyFrameAnimation();
        fade.InsertKeyFrame(0f, 0f);
        fade.InsertKeyFrame(1f, 1f);
        fade.Duration = spec.Duration;
        visual.StartAnimation("Opacity", fade);
    }

    internal static void FadeOut(UIElement target, MotionProfile profile = MotionProfile.Snap, Action? onCompleted = null)
    {
        if (target.Visibility != Visibility.Visible)
        {
            onCompleted?.Invoke();
            return;
        }

        var enabled = new UISettings().AnimationsEnabled;
        var visual = ElementCompositionPreview.GetElementVisual(target);
        if (!enabled)
        {
            visual.Opacity = 0f;
            target.Visibility = Visibility.Collapsed;
            onCompleted?.Invoke();
            return;
        }

        var spec = OynaMotionPolicy.Resolve(profile, true);
        var compositor = visual.Compositor;
        var batch = compositor.CreateScopedBatch(CompositionBatchTypes.Animation);
        var fade = compositor.CreateScalarKeyFrameAnimation();
        fade.InsertKeyFrame(1f, 0f);
        fade.Duration = TimeSpan.FromMilliseconds(Math.Min(180, spec.Duration.TotalMilliseconds));
        visual.StartAnimation("Opacity", fade);
        batch.End();
        batch.Completed += (_, _) =>
        {
            target.Visibility = Visibility.Collapsed;
            onCompleted?.Invoke();
        };
    }
}
