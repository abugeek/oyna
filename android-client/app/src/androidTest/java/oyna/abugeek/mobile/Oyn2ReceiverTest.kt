package oyna.abugeek.mobile

import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import org.junit.Assert.*
import org.junit.Test

class Oyn2ReceiverTest {
    @Test fun shutdownAndWorkerExitCannotReopenOrReleaseTheSameReceiverTwice() {
        assertTrue(Oyn2Receiver.available)
        val workers = Executors.newFixedThreadPool(2)
        try {
            repeat(100) { index ->
                val receiver = Oyn2Receiver(index + 1)
                val poll = workers.submit {
                    repeat(10) {
                        receiver.poll()
                        receiver.setFrameIntervalUs(33_333)
                    }
                    receiver.close()
                }
                val stop = workers.submit { receiver.close() }
                poll.get(2, TimeUnit.SECONDS)
                stop.get(2, TimeUnit.SECONDS)
                assertFalse(receiver.useSessionKeys(ByteArray(32), ByteArray(16)))
                assertEquals(-1, receiver.ingest(ByteArray(1)))
                assertNull(receiver.pop())
            }
        } finally {
            workers.shutdownNow()
        }
    }
}
