package oyna.abugeek.mobile

import android.content.Context
import kotlin.math.max
import kotlin.math.roundToInt

/**
 * Where remote audio plays during a session (parity with iOS `AudioOutputRoute`).
 *
 * Wire invariant: send `CONTROL_SPEAKER_MUTE` (26) BEFORE `CONTROL_AUDIO` (21)
 * on connect so `BOTH` never momentarily mutes the host's speakers.
 */
enum class AudioOutputRoute(
    val prefValue: String,
    val playsOnClient: Boolean,
    val mutesHost: Boolean,
) {
    THIS_DEVICE("client", playsOnClient = true, mutesHost = true),
    HOST("host", playsOnClient = false, mutesHost = false),
    BOTH("both", playsOnClient = true, mutesHost = false);

    companion object {
        private const val PREFS = "session_controls"
        private const val KEY_AUDIO_ROUTE = "audio_output_route"

        fun fromPref(value: String?): AudioOutputRoute =
            entries.firstOrNull { it.prefValue == value } ?: THIS_DEVICE

        fun load(context: Context): AudioOutputRoute =
            fromPref(
                context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
                    .getString(KEY_AUDIO_ROUTE, null),
            )

        fun save(context: Context, route: AudioOutputRoute) {
            context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                .putString(KEY_AUDIO_ROUTE, route.prefValue)
                .apply()
        }
    }
}

/** What one finger does on the picture. */
enum class TouchMode(val prefValue: String) {
    /** A tap clicks where it lands. */
    DIRECT("direct"),
    /** One finger moves the pointer. */
    TRACKPAD("trackpad"),
    /** Dragging looks around, for games. */
    LOOK("look");

    companion object {
        private const val PREFS = "session_controls"
        private const val KEY_TOUCH_MODE = "touch_mode"

        fun fromPref(value: String?): TouchMode = entries.firstOrNull { it.prefValue == value } ?: DIRECT

        fun load(context: Context): TouchMode =
            fromPref(context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(KEY_TOUCH_MODE, null))

        fun save(context: Context, mode: TouchMode) {
            context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                .putString(KEY_TOUCH_MODE, mode.prefValue)
                .apply()
        }
    }
}

/** How the remote desktop fills the phone/tablet viewport (parity with iOS). */
enum class DisplayScaleMode(val prefValue: String) {
    /** Show the entire remote frame with black bars if aspect ratios differ. */
    FIT("fit"),
    /** Fill the entire display edge-to-edge, cropping narrow excess edges. */
    FILL("fill");

    companion object {
        private const val PREFS = "session_controls"
        private const val KEY_SCALE_MODE = "display_scale_mode"

        fun fromPref(value: String?): DisplayScaleMode =
            entries.firstOrNull { it.prefValue == value } ?: FIT

        fun load(context: Context): DisplayScaleMode =
            fromPref(
                context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
                    .getString(KEY_SCALE_MODE, null),
            )

        fun save(context: Context, mode: DisplayScaleMode) {
            context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                .putString(KEY_SCALE_MODE, mode.prefValue)
                .apply()
        }
    }
}

/**
 * Pure viewport transform & inverse touch-mapping math for Fit/Fill and pinch zoom/pan.
 *
 * The video view (`surfaceView`) is always measured at its `FIT` dimensions and
 * centered inside `videoContainer`. Both `FILL` and pinch zoom apply a uniform
 * hardware `scaleX`/`scaleY` + `translationX`/`translationY` on `surfaceView`,
 * which avoids destroying or resizing the `Surface` (no MediaCodec reset) while
 * allowing exact inverse mapping of touches and mouse clicks to host coordinates.
 */
object SessionViewport {
    const val MIN_ZOOM = 1.0f
    const val MAX_ZOOM = 4.0f
    const val ZOOM_EPSILON = 1.02f

    data class Transform(
        val baseScale: Float,
        val zoomScale: Float,
        val totalScale: Float,
        val panX: Float,
        val panY: Float,
        val maxPanX: Float,
        val maxPanY: Float,
    )

    fun computeTransform(
        containerWidth: Int,
        containerHeight: Int,
        surfaceWidth: Int,
        surfaceHeight: Int,
        scaleMode: DisplayScaleMode,
        requestedZoom: Float,
        requestedPanX: Float,
        requestedPanY: Float,
    ): Transform {
        val cw = max(1, containerWidth).toFloat()
        val ch = max(1, containerHeight).toFloat()
        val sw = max(1, surfaceWidth).toFloat()
        val sh = max(1, surfaceHeight).toFloat()

        val baseScale = when (scaleMode) {
            DisplayScaleMode.FIT -> 1.0f
            DisplayScaleMode.FILL -> max(cw / sw, ch / sh).coerceAtLeast(1.0f)
        }
        val zoom = requestedZoom.coerceIn(MIN_ZOOM, MAX_ZOOM)
        val totalScale = baseScale * zoom
        val renderedW = sw * totalScale
        val renderedH = sh * totalScale
        val maxPanX = max(0f, (renderedW - cw) / 2f)
        val maxPanY = max(0f, (renderedH - ch) / 2f)
        val panX = requestedPanX.coerceIn(-maxPanX, maxPanX)
        val panY = requestedPanY.coerceIn(-maxPanY, maxPanY)
        return Transform(
            baseScale = baseScale,
            zoomScale = zoom,
            totalScale = totalScale,
            panX = panX,
            panY = panY,
            maxPanX = maxPanX,
            maxPanY = maxPanY,
        )
    }

    /**
     * Maps a touch point `(x, y)` in `videoContainer` coordinates back to host
     * framebuffer coordinates `(fbX, fbY)` through the current Fit/Fill + zoom/pan transform.
     */
    fun mapPoint(
        x: Float,
        y: Float,
        surfaceLeft: Float,
        surfaceTop: Float,
        surfaceWidth: Int,
        surfaceHeight: Int,
        totalScale: Float,
        panX: Float,
        panY: Float,
        inputWidth: Int,
        inputHeight: Int,
    ): Pair<Int, Int> {
        val sw = max(1, surfaceWidth).toFloat()
        val sh = max(1, surfaceHeight).toFloat()
        val scale = totalScale.coerceAtLeast(0.01f)
        val inputW = max(1, inputWidth)
        val inputH = max(1, inputHeight)

        val renderedW = sw * scale
        val renderedH = sh * scale
        val centerX = surfaceLeft + sw / 2f + panX
        val centerY = surfaceTop + sh / 2f + panY
        val left = centerX - renderedW / 2f
        val top = centerY - renderedH / 2f

        val u = ((x - left) / renderedW).coerceIn(0f, 1f)
        val v = ((y - top) / renderedH).coerceIn(0f, 1f)
        val fbX = (u * (inputW - 1)).roundToInt().coerceIn(0, inputW - 1)
        val fbY = (v * (inputH - 1)).roundToInt().coerceIn(0, inputH - 1)
        return fbX to fbY
    }
}
