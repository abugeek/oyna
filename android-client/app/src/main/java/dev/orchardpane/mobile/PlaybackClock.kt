package dev.orchardpane.mobile

/**
 * Maps host presentation timestamps onto the local monotonic clock.
 *
 * Video and audio share one instance so both are scheduled against the same
 * playout anchor. The first timestamp (from either stream) starts a short
 * startup delay; later timestamps keep that anchor. A large backwards jump or
 * an impossible future timestamp re-anchors after a host encoder restart.
 */
class PlaybackClock(
    private val startupDelayNs: Long = 35_000_000L,
) {
    private val lock = Any()
    private var anchored = false
    private var basePtsUs = 0L
    private var baseAtNs = 0L
    private var maxPtsUs = Long.MIN_VALUE

    fun targetNanos(ptsUs: Long): Long = synchronized(lock) {
        val now = System.nanoTime()
        if (!anchored || ptsUs < maxPtsUs - BACKWARD_LIMIT_US) {
            anchor(ptsUs, now)
        }
        val projected = baseAtNs + (ptsUs - basePtsUs) * 1_000L
        if (projected - now > FUTURE_LIMIT_NS) {
            anchor(ptsUs, now)
        }
        maxPtsUs = maxOf(maxPtsUs, ptsUs)
        baseAtNs + (ptsUs - basePtsUs) * 1_000L
    }

    private fun anchor(ptsUs: Long, now: Long) {
        anchored = true
        basePtsUs = ptsUs
        baseAtNs = now + startupDelayNs
        maxPtsUs = ptsUs
    }

    private companion object {
        const val BACKWARD_LIMIT_US = 1_000_000L
        const val FUTURE_LIMIT_NS = 5_000_000_000L
    }
}
