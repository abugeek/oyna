package oyna.abugeek.mobile

import android.os.Trace

/** All times are local System.nanoTime values, including MediaCodec render times. */
class FirstFrameTrace(tapNs: Long, createdNs: Long, linkTapNs: Long = 0L) {
    private fun recent(time: Long, now: Long) = time > 0 && time <= now && now - time <= 30_000_000_000L
    private val action = when {
        recent(tapNs, createdNs) -> "card" to tapNs
        recent(linkTapNs, createdNs) -> "link" to linkTapNs
        else -> "activity" to createdNs
    }
    private val created = createdNs
    private var content = 0L
    private var resumed = 0L
    private var surface = 0L
    private var open = 0L
    private var stream = 0L
    private var video = 0L
    private var decoded = 0L
    @Volatile var pending = true
        private set

    @Synchronized fun contentReady(now: Long) { if (content == 0L) content = now }
    @Synchronized fun resumed(now: Long) { if (resumed == 0L) resumed = now }

    @Synchronized fun activityTimings(): String? {
        if (content < created || resumed < content || surface < resumed) return null
        return "oyna_activity launch_us=${(created - action.second) / 1000} content_us=${(content - created) / 1000} " +
            "resume_us=${(resumed - content) / 1000} layout_us=${(surface - resumed) / 1000}"
    }

    @Synchronized fun surfaceReady(now: Long) {
        if (surface == 0L) surface = now
    }

    @Synchronized fun surfaceUs(): Long = if (surface == 0L) 0 else (surface - action.second) / 1000L

    /** Separate dispatch after the ACK from time waiting on the two prerequisites. */
    @Synchronized fun codecTimings(
        requested: Long, acquired: Long, ready: Long, staged: Boolean = false,
    ): String? {
        // A staged decoder already owns the component at surface creation.
        // Binding the view after start() is setup time, not an allocation wait.
        val available = if (staged) maxOf(acquired, surface) else acquired
        if (stream == 0L || surface == 0L || requested < stream ||
            acquired < requested || available < surface || ready < available
        ) return null
        return "oyna_codec_ready dispatch_us=${(requested - stream) / 1000} " +
            "acquire_us=${(available - maxOf(surface, stream)) / 1000} ready_us=${(ready - action.second) / 1000}"
    }

    @Synchronized fun opening(now: Long) { if (open == 0L) open = now }
    @Synchronized fun negotiated(now: Long) { if (stream == 0L) stream = now }
    @Synchronized fun received(now: Long) { if (video == 0L) video = now }
    @Synchronized fun waitingForVideo(): Boolean = pending && video == 0L
    @Synchronized fun ready(now: Long) { if (decoded == 0L) decoded = now }

    /** The controls timeout can coincide with the first decode on a busy link. */
    @Synchronized fun pictureInFlight(now: Long): Boolean =
        pending && video != 0L && now - video in 0L until 100_000_000L

    @Synchronized fun presented(now: Long, texture: Boolean): String? {
        if (!pending || decoded == 0L || now < decoded) return null
        pending = false
        val (origin, start) = action
        val endpoint = if (texture) "texture" else "surface"
        fun us(at: Long) = (at - start) / 1000L
        return "oyna_startup platform=android origin=$origin endpoint=$endpoint " +
            "open_us=${us(open)} stream_us=${us(stream)} video_us=${us(video)} " +
            "decoded_us=${us(decoded)} first_us=${us(now)}"
    }

    companion object {
        const val EXTRA_LINK_TAP_NS = "oyna.linkTapNs"
        const val EXTRA_TAP_NS = "oyna.cardTapNs"
    }
}

// Fixed section names only. No peer, media or session identifiers in Perfetto.
internal inline fun traceStartup(section: String, action: () -> Unit) {
    if (!Trace.isEnabled()) return action()
    Trace.beginSection(section)
    try {
        action()
    } finally {
        Trace.endSection()
    }
}
