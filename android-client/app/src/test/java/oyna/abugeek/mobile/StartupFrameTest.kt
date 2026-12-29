package oyna.abugeek.mobile

import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Test

class StartupFrameTest {
    @Test fun onlyTheLatestUnchangedKeyframeCanStartADeltaChain() {
        val cache = StartupFrame<ByteArray>()
        cache.delta()
        assertNull(cache.current)
        val first = byteArrayOf(1)
        cache.keyframe(first)
        assertSame(first, cache.current)
        repeat(300) { cache.delta() }
        assertNull(cache.current)
        assertSame(first, cache.preview)
        val next = byteArrayOf(2)
        cache.keyframe(next)
        assertSame(next, cache.preview)
        assertSame(next, cache.current)
        cache.clear()
        assertNull(cache.current)
        assertNull(cache.preview)
    }
}
