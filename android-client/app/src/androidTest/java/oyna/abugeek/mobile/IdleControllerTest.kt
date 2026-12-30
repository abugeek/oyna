package oyna.abugeek.mobile

import androidx.test.platform.app.InstrumentationRegistry
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assume.assumeTrue
import org.junit.Test

class IdleControllerTest {
    @Test fun touchPadCanWakeThePumpAfterTheLastPadDetaches() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val packets = LinkedBlockingQueue<ByteArray>()
        val pads = ControllerInput(send = { packets.add(it) })
        try {
            instrumentation.runOnMainSync { pads.start(instrumentation.targetContext) }
            assumeTrue("run without external pads", pads.physicalCount == 0)
            repeat(2) {
                assertNull(packets.poll(150, TimeUnit.MILLISECONDS))
                instrumentation.runOnMainSync {
                    val index = pads.attachTouchPad()
                    assertNotNull(index)
                    assertEquals(index, pads.attachTouchPad())
                    assertEquals(1, pads.attachedCount)
                    packets.clear()
                }
                // No input event follows the attach. The first state and
                // next keepalive must come from the restarted timer.
                assertNotNull(packets.poll(2, TimeUnit.SECONDS))
                assertNotNull(packets.poll(2, TimeUnit.SECONDS))
                instrumentation.runOnMainSync {
                    pads.detachTouchPad()
                    assertEquals(0, pads.attachedCount)
                    packets.clear()
                }
            }
        } finally {
            instrumentation.runOnMainSync { pads.stop() }
        }
    }
}
