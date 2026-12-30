package oyna.abugeek.mobile

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test

class ThumbnailRequestsTest {
    private val first = listOf(1.toByte())
    private val second = listOf(2.toByte())

    @Test fun leavingThePageCancelsAllWaitsWithoutChargingTheNextRefresh() = runBlocking {
        val requests = ThumbnailRequests({ 0L }, settleMs = 1)
        val loaded = mutableListOf<String>()
        coroutineScope {
            requests.schedule(this, first, { "abandoned" }) { loaded += it }
            requests.schedule(this, second, { "abandoned" }) { loaded += it }
            requests.cancel()
        }
        coroutineScope {
            requests.schedule(this, first, { "returned" }) { loaded += it }
        }
        assertEquals(listOf("returned"), loaded)
    }

    @Test fun discoveryChangesRevalidateTheTargetAndCoalesceRequests() = runBlocking {
        var time = 0L
        val requests = ThumbnailRequests({ time }, settleMs = 1)
        val loaded = mutableListOf<String>()
        var target: String? = "old"
        suspend fun refresh() = coroutineScope {
            requests.schedule(this, first, { target }) { loaded += it }
        }
        coroutineScope {
            requests.schedule(this, first, { target }) { loaded += it }
            target = null // no longer eligible before the wait ended
        }
        coroutineScope {
            target = "old"
            requests.schedule(this, first, { target }) { loaded += it }
            requests.schedule(this, first, { "duplicate" }) { loaded += it }
            target = "new"
        }
        time = ThumbnailWire.REFRESH_INTERVAL_MS - 1
        refresh()
        time++
        refresh()
        assertEquals(listOf("new", "new"), loaded)
    }

    @Test fun leavingDuringFetchCancelsTheDecode() = runBlocking {
        val requests = ThumbnailRequests({ 0L }, settleMs = 1)
        val started = CompletableDeferred<Unit>()
        val reply = CompletableDeferred<Unit>()
        var decodes = 0
        coroutineScope {
            requests.schedule(this, first, { "eligible" }) {
                started.complete(Unit)
                reply.await()
                decodes++
            }
            started.await()
            requests.cancel()
            reply.complete(Unit)
        }
        assertEquals(0, decodes)
    }
}
