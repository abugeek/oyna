package oyna.abugeek.mobile

/**
 * The owner's answers to "may this device see the phone?", kept so that a
 * visitor whose connection drops is not asked about again.
 *
 * An answer covers one visit: it holds while the visitor is connected and for
 * [graceMs] after they leave. Later the owner is asked again, the same rule as
 * the one-time pairing in the shared core.
 */
internal class GuestAnswers(private val graceMs: Long, private val now: () -> Long) {
    private class Visit(val answer: String, var openSessions: Int, var validUntil: Long)

    private val visits = HashMap<String, Visit>()

    @Synchronized
    operator fun get(visitor: String): String? {
        visits.values.removeAll { it.openSessions == 0 && now() >= it.validUntil }
        return visits[visitor]?.answer
    }

    @Synchronized
    fun allow(visitor: String, answer: String) {
        visits[visitor] = Visit(answer, visits[visitor]?.openSessions ?: 0, now() + graceMs)
    }

    @Synchronized
    fun began(visitor: String) {
        visits[visitor]?.let { it.openSessions += 1 }
    }

    /** Sessions of one visitor can overlap while it reconnects; the last one to end starts the wait. */
    @Synchronized
    fun ended(visitor: String) {
        val visit = visits[visitor] ?: return
        visit.openSessions = (visit.openSessions - 1).coerceAtLeast(0)
        visit.validUntil = now() + graceMs
    }
}
