package oyna.abugeek.mobile

import android.content.Context
import android.util.Log
import uniffi.oyna_viewer_ffi.DecodeBudgetHandle
import uniffi.oyna_viewer_ffi.DecodeCodecFfi

/**
 * Where the decoder's measured rates are kept (plan 08 M6).
 *
 * A decoder's advertised frame rate is a capability range, not a measurement: a
 * phone that says it does 120 fps at 1080p may do 90 with a game's bitrate and
 * its own thermal budget. The measurement is a property of the hardware, so it
 * is cached per device rather than re-measured every session.
 *
 * The schema and the clamping are Rust; this only stores the JSON the shared
 * budget writes and hands it back. A stored budget this build cannot read falls
 * back to an empty one, which allows everything until the next warm-up.
 */
object DecodeBudgetStore {
    private const val TAG = "OynaDecode"
    private const val PREFS = "oyna_settings"
    // Bumped from `decode_budget` to invalidate stale source-limited ceilings
    // measured on idle desktops or 30 fps content before saturation gating.
    private const val KEY = "decode_budget_v2"

    /** The stored budget, or an empty one when there is none. */
    fun load(context: Context): DecodeBudgetHandle {
        val stored = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getString(KEY, null)
        if (stored != null) {
            runCatching { DecodeBudgetHandle.fromJson(stored) }
                .onSuccess { return it }
                .onFailure { Log.w(TAG, "stored decode budget refused; measuring again", it) }
        }
        return DecodeBudgetHandle()
    }

    /** Stores a budget, so a measurement survives the session. */
    fun save(context: Context, budget: DecodeBudgetHandle) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit()
            .putString(KEY, budget.toJson())
            .apply()
    }

    /** The codec's name in the shared budget. */
    fun codecOf(codec: VideoCodec): DecodeCodecFfi = when (codec) {
        VideoCodec.H264 -> DecodeCodecFfi.H264
        VideoCodec.HEVC -> DecodeCodecFfi.HEVC
        VideoCodec.AV1 -> DecodeCodecFfi.AV1
    }
}

/**
 * Which frame rates a measured decoder can be asked for.
 *
 * The policy asks for a rate the decoder has shown it can keep up with, so a
 * phone that measured 90 fps at 1080p is not offered 120. An unmeasured decoder
 * is offered everything: a device we have not measured must not be blocked from
 * streaming at all, and the first session is how it gets measured.
 */
object DecodeRate {
    /** The rates a decoder can be asked for. */
    fun offered(rates: List<Int>, ceiling: Int?): List<Int> {
        if (ceiling == null) return rates
        val allowed = rates.filter { it <= ceiling }
        // Never offer nothing: a decoder that measured below every rung still
        // has to stream, at the lowest rung.
        return allowed.ifEmpty { listOfNotNull(rates.minOrNull()) }
    }

    /** The highest rate at or below the ceiling, or `null` when there are none. */
    fun best(rates: List<Int>, ceiling: Int?): Int? = offered(rates, ceiling).maxOrNull()
}
