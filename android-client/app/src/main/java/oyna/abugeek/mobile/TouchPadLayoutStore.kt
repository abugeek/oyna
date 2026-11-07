package oyna.abugeek.mobile

import android.content.Context
import android.util.Log
import uniffi.oyna_viewer_ffi.OrientationFfi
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
