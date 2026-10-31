package oyna.abugeek.mobile

import org.junit.Assert.assertArrayEquals
import org.junit.Test

class EmblemRenderTest {
    /** Keep in step with docs/design/emblem.md and the Rust/Swift tests. */
    @Test
    fun shared_emblem_test_vector() {
        val seed = byteArrayOf(
            0x1f, 0x2e, 0x3d, 0x4c, 0x5b, 0x6a, 0x79, 0x88.toByte(),
            0xa1.toByte(), 0xb2.toByte(), 0xc3.toByte(), 0xd4.toByte(),
            0xe5.toByte(), 0xf6.toByte(), 0x07, 0x18,
        )
        val slots = EmblemRender.fromSeed(seed)
        assertArrayEquals(intArrayOf(7, 6, 5, 4), slots.shapes)
        assertArrayEquals(intArrayOf(3, 5, 7, 1), slots.colors)
    }
}
