package oyna.abugeek.mobile

/**
 * The four-slot emblem shared by the Android, macOS and desktop screens.
 *
 * The core derives `shape = seed[i] & 7` and `color = (seed[i] >> 3) & 7`.
 * Keep this table in step with docs/design/emblem.md and its test vector.
 */
object EmblemRender {
    val shapes = listOf("●", "■", "▲", "◆", "⬟", "⬢", "★", "✚")
    val colors = listOf(
        "#f97316", "#eab308", "#22c55e", "#06b6d4",
        "#3b82f6", "#a855f7", "#ec4899", "#ef4444",
    )

    data class Slots(val shapes: IntArray, val colors: IntArray)

    fun fromSeed(seed: ByteArray): Slots {
        val shapeSlots = IntArray(4)
        val colorSlots = IntArray(4)
        for (index in 0 until 4) {
            val byte = seed.getOrElse(index) { 0 }.toInt() and 0xFF
            shapeSlots[index] = byte and 7
            colorSlots[index] = (byte shr 3) and 7
        }
        return Slots(shapeSlots, colorSlots)
    }
}
