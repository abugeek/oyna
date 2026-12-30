package oyna.abugeek.mobile

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

/** One unconfigured component for a confirmed launch. No Surface, codec
 * headers or video cross the handoff. The receiver owns a successful take. */
internal class OpeningDecoder<T : Any>(
    scope: CoroutineScope,
    val codec: VideoCodec,
    val width: Int,
    val height: Int,
    create: () -> T?,
    release: (T) -> Unit,
    lifetimeMs: Long = ViewerDial.LAUNCH_LIFETIME_MS,
) {
    // A rendezvous keeps ownership with the producer even if the viewer
    // never resumes. Cancellation during send/receive returns the component.
    private val handoff = Channel<T>(Channel.RENDEZVOUS, onUndeliveredElement = release)
    private val worker = scope.launch(Dispatchers.IO) {
        val component = create() ?: return@launch
        // An immediately successful send need not suspend after cancellation.
        if (isActive) handoff.send(component) else release(component)
    }

    init {
        // Vendor allocation can block past the deadline. Expire the handoff
        // independently so a receiver can fall back before the call returns.
        val expiry = scope.launch(Dispatchers.Default) {
            delay(lifetimeMs)
            cancel()
        }
        worker.invokeOnCompletion {
            expiry.cancel()
            handoff.close()
        }
    }

    suspend fun take(codec: VideoCodec, width: Int, height: Int): T? {
        if (codec != this.codec || width != this.width || height != this.height) {
            cancel()
            return null
        }
        return handoff.receiveCatching().getOrNull()
    }

    fun cancel() {
        handoff.cancel()
        worker.cancel()
    }
}

internal fun canSizeOpeningSurface(width: Int, height: Int): Boolean =
    minOf(width, height) in 1..1080 && maxOf(width, height) <= 1920
