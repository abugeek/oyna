package oyna.abugeek.mobile

import uniffi.oyna_viewer_ffi.LinkSampleFfi

/**
 * One ping a second to the host, and the sample the shared grader judges.
 *
 * A host sends frames only when its screen changes, so few frames says nothing
 * about the link. What does: frames lost or never shown, a slow round trip, and
 * a ping that is still unanswered. The iPhone's `LinkSampling.swift` is the twin.
 */
class LinkPing {
    private var sentUs = 0L
    private var answered = true
    private var rttMs = 0.0

    /** Starts a ping; the returned stamp is its 8-byte big-endian payload. */
    @Synchronized
    fun send(nowUs: Long): Long {
        sentUs = nowUs
        answered = false
        return nowUs
    }

    /** An answer to an older ping is ignored: that one is already counted late. */
    @Synchronized
    fun onReply(stampUs: Long, nowUs: Long) {
        if (answered || stampUs != sentUs) return
        answered = true
        rttMs = (nowUs - sentUs).coerceAtLeast(1L) / 1_000.0
    }

    /** One second of numbers. [missed] is frames lost or dropped before display. */
    @Synchronized
    fun sample(presented: Int, missed: Int, nowUs: Long) = LinkSampleFfi(
        rttMs = if (rttMs > 0) rttMs else -1.0,
        targetFps = (presented + missed).toDouble(),
        presentedFps = presented.toDouble(),
        // Only a host that has answered before is late; an old one may never answer.
        longestGapMs = if (answered || rttMs == 0.0) 0.0 else (nowUs - sentUs) / 1_000.0,
    )
}
