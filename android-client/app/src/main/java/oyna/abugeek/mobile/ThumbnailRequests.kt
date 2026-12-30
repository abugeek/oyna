package oyna.abugeek.mobile

import android.os.SystemClock
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * A thumbnail starts a host capture and can use a decoder. Give an immediate
 * card tap priority over both. All scheduling and cancellation happen on Main.
 */
internal class ThumbnailRequests(
    private val nowMs: () -> Long = SystemClock::elapsedRealtime,
    private val settleMs: Long = 700,
) {
    private val askedAt = mutableMapOf<List<Byte>, Long>()
    private val pending = mutableMapOf<List<Byte>, Job>()

    fun <T : Any> schedule(
        scope: CoroutineScope,
        key: List<Byte>,
        current: () -> T?,
        load: suspend (T) -> Unit,
    ) {
        if (key in pending) return
        val last = askedAt[key]
        if (last != null && nowMs() - last < ThumbnailWire.REFRESH_INTERVAL_MS) return
        // Enter try/finally before returning so even an immediate cancellation
        // releases this key.
        val job = scope.launch(start = CoroutineStart.UNDISPATCHED) {
            try {
                delay(settleMs)
                val target = current() ?: return@launch
                // A cancelled wait must not consume the next refresh.
                askedAt[key] = nowMs()
                load(target)
            } finally {
                pending.remove(key)
            }
        }
        if (job.isActive) pending[key] = job
    }

    fun cancel() {
        // Cancelling the delay can immediately remove its job from the map.
        pending.values.toList().forEach { it.cancel() }
    }
}
