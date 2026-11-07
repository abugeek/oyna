package oyna.abugeek.mobile

import android.content.Context
import android.util.Log
import uniffi.oyna_viewer_ffi.OrientationFfi
import uniffi.oyna_viewer_ffi.RightSideModeFfi
import uniffi.oyna_viewer_ffi.TouchLayoutHandle

/**
 * Where the on-screen gamepad's layout is kept.
 *
 * The schema, the defaults and the validation are Rust; this only stores the
 * JSON the shared layout writes and hands it back. A stored layout that this
 * build cannot read falls back to the default rather than leaving the person
 * with no gamepad, which is why `fromJson` is allowed to fail here.
 */
object TouchPadLayoutStore {
    private const val TAG = "OynaPads"
    private const val PREFS = "oyna_settings"
    private const val KEY_RIGHT_SIDE = "touch_right_side"
    private const val KEY_SCALE = "touch_scale"

    private fun key(orientation: OrientationFfi): String = when (orientation) {
        OrientationFfi.LANDSCAPE -> "touch_layout_landscape"
        OrientationFfi.PORTRAIT -> "touch_layout_portrait"
    }

    /** The stored layout for an orientation, or the default when there is none. */
    fun load(context: Context, orientation: OrientationFfi): TouchLayoutHandle {
        val stored = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getString(key(orientation), null)
        if (stored != null) {
            runCatching { TouchLayoutHandle.fromJson(stored) }
                .onSuccess { return it }
                .onFailure { Log.w(TAG, "stored touch layout refused; using the default", it) }
        }
        return TouchLayoutHandle.defaultFor(orientation)
    }

    /** Stores a layout, so an edit survives the session. */
    fun save(context: Context, layout: TouchLayoutHandle) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit()
            .putString(key(layout.orientation()), layout.toJson())
            .apply()
    }

    /**
     * What the right half of the screen does.
     *
     * A right stick suits a game that reads one; relative mouse suits a
     * mouse-look game, where a stick would be a second, worse pointer. The
     * choice is stored beside the layout because it is part of it.
     */
    fun rightSide(context: Context): RightSideModeFfi {
        val stored = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getString(KEY_RIGHT_SIDE, null)
        return when (stored) {
            "mouse" -> RightSideModeFfi.RELATIVE_MOUSE
            else -> RightSideModeFfi.RIGHT_STICK
        }
    }

    /**
     * The scale every control is drawn at, which is the larger-controls preset.
     *
     * One number rather than a second layout: a person who needs bigger targets
     * should not lose the layout they arranged.
     */
    fun scale(context: Context): Int =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getInt(KEY_SCALE, 100)

    /** Stores the scale every control is drawn at. */
    fun setScale(context: Context, percent: Int) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit()
            .putInt(KEY_SCALE, percent.coerceIn(50, 200))
            .apply()
    }

    /** Stores what the right half of the screen does. */
    fun setRightSide(context: Context, mode: RightSideModeFfi) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit()
            .putString(
                KEY_RIGHT_SIDE,
                if (mode == RightSideModeFfi.RELATIVE_MOUSE) "mouse" else "stick",
            )
            .apply()
    }
}

/**
 * Whether the on-screen gamepad appears when no physical pad is attached.
 *
 * On by default: a phone with no controller is exactly the case the overlay
 * exists for. Turning it off is for a person who plays with a pad and does not
 * want the controls flashing up in the moment between detaching one and
 * attaching another.
 */
object TouchPadSetting {
    private const val PREFS = "oyna_settings"
    private const val KEY = "touch_pad"

    fun isOn(context: Context) = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(KEY, true)

    fun set(context: Context, on: Boolean) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putBoolean(KEY, on).apply()
    }
}
