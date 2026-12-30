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
    val previousSize: Pair<Int, Int>?,
    create: () -> T?,
    private val release: (T) -> Unit,
    private val supportsSize: (T, Int, Int) -> Boolean = { _, _, _ -> false },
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
        if (codec != this.codec || (previousSize != null && previousSize != (width to height))) {
            cancel()
            return null
        }
        val component = handoff.receiveCatching().getOrNull() ?: return null
        // A cold component has no proven geometry. Check the actual ACK on
        // the decoder worker before handing ownership to the input loop.
        if (previousSize != null || supportsSize(component, width, height)) return component
        release(component)
        return null
    }

    fun cancel() {
        handoff.cancel()
        worker.cancel()
    }
}

internal fun canSizeOpeningSurface(width: Int, height: Int): Boolean =
    minOf(width, height) in 1..1080 && maxOf(width, height) <= 1920
