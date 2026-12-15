package oyna.abugeek.mobile

import android.content.Context
import uniffi.oyna_core_ffi.SessionHistoryHandle
import uniffi.oyna_core_ffi.SessionKindFfi
import uniffi.oyna_core_ffi.SessionRecord

/**
 * Who was on this phone's screen, and when. The banner and notification say
 * who is watching now; this answers the question afterwards. The rules (a
 * bounded list, rows left open by a crash are closed, control is sticky) are
 * the shared Rust ones, so the Mac and Windows hosts keep the same list.
 */
object HostSessionHistory {
    private const val PREFS = "oyna_host_history"
    private const val KEY = "sessions"

    private val lock = Any()
    private var handle: SessionHistoryHandle? = null

    private fun open(context: Context): SessionHistoryHandle = synchronized(lock) {
        handle ?: SessionHistoryHandle.load(
            context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(KEY, "") ?: "",
        ).also { handle = it }
    }

    private fun save(context: Context, history: SessionHistoryHandle) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit()
            .putString(KEY, history.toJson())
            .apply()
    }

    /** Opens a row and returns its id, for [end]. */
    fun start(context: Context, peer: String, kind: SessionKindFfi, control: Boolean): ULong = synchronized(lock) {
        val history = open(context)
        history.start(peer, kind, control).also { save(context, history) }
    }

    fun end(context: Context, id: ULong) = synchronized(lock) {
        val history = open(context)
        history.end(id)
        save(context, history)
    }

    fun entries(context: Context): List<SessionRecord> = synchronized(lock) { open(context).entries() }

    fun clear(context: Context) = synchronized(lock) {
        val history = open(context)
        history.clear()
        save(context, history)
    }
}
