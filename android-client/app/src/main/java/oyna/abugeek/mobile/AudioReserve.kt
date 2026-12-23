package oyna.abugeek.mobile

/**
 * Tells when the sound waiting to play holds more than the link needs: the
 * least that was left over [WINDOW_NS] is what no gap in that time used up.
 */
internal class AudioReserve {
    private var windowStartNs = 0L
    private var leastNs = Long.MAX_VALUE

    /** [waitingNs] is the sound left just before the next packet is added. */
    fun isSpare(waitingNs: Long, nowNs: Long): Boolean {
        if (windowStartNs == 0L) windowStartNs = nowNs
        leastNs = minOf(leastNs, waitingNs)
        if (nowNs - windowStartNs < WINDOW_NS) return false
        val spare = leastNs > SPARE_NS
        windowStartNs = nowNs
        leastNs = Long.MAX_VALUE
        return spare
    }

    fun reset() {
        windowStartNs = 0L
        leastNs = Long.MAX_VALUE
    }

    companion object {
        const val WINDOW_NS = 10_000_000_000L
        /** One 20 ms packet can go and still leave 10 ms. */
        const val SPARE_NS = 30_000_000L
    }
}
