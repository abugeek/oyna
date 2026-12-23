package oyna.abugeek.mobile

import android.graphics.Bitmap
import android.graphics.ColorSpace
import android.graphics.ImageDecoder
import java.io.ByteArrayOutputStream
import java.io.File
import java.nio.ByteBuffer
import kotlin.math.max
import kotlin.math.roundToInt

/** The photo as Drop shows it: on this screen, and early on the other one. */
internal class DropPicture(file: File) {
    val image: Bitmap = load(ImageDecoder.createSource(file), 1600)
    /** 16×16 RGB, row by row. */
    val grid: ByteArray = gridOf(image)
    /** At most 64 KiB. */
    val preview: ByteArray = jpegOf(image)

    companion object {
        const val GRID_SIDE = 16
        private const val PREVIEW_LIMIT = 64 * 1024

        fun load(file: File, side: Int): Bitmap = load(ImageDecoder.createSource(file), side)
        fun load(jpeg: ByteArray, side: Int): Bitmap = load(ImageDecoder.createSource(ByteBuffer.wrap(jpeg)), side)

        /** Keeps no more pixels than are shown, whatever the file claims to be. */
        private fun load(source: ImageDecoder.Source, side: Int): Bitmap = ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            decoder.setTargetColorSpace(ColorSpace.get(ColorSpace.Named.SRGB))
            val scale = side.toFloat() / max(info.size.width, info.size.height)
            if (scale < 1) {
                decoder.setTargetSize(max(1, (info.size.width * scale).roundToInt()), max(1, (info.size.height * scale).roundToInt()))
            }
        }

        fun fromGrid(grid: ByteArray): Bitmap? {
            if (grid.size != GRID_SIDE * GRID_SIDE * 3) return null
            fun at(index: Int) = grid[index].toInt() and 0xFF
            val colors = IntArray(GRID_SIDE * GRID_SIDE) {
                (0xFF shl 24) or (at(it * 3) shl 16) or (at(it * 3 + 1) shl 8) or at(it * 3 + 2)
            }
            return Bitmap.createBitmap(colors, GRID_SIDE, GRID_SIDE, Bitmap.Config.ARGB_8888)
        }

        fun gridOf(image: Bitmap): ByteArray {
            val small = shrink(image, GRID_SIDE, GRID_SIDE)
            val colors = IntArray(GRID_SIDE * GRID_SIDE)
            small.getPixels(colors, 0, GRID_SIDE, 0, 0, GRID_SIDE, GRID_SIDE)
            return ByteArray(colors.size * 3) { (colors[it / 3] shr (16 - 8 * (it % 3))).toByte() }
        }

        private fun jpegOf(image: Bitmap): ByteArray {
            for ((side, quality) in listOf(640 to 75, 640 to 50, 480 to 50, 320 to 40)) {
                val scale = minOf(1f, side.toFloat() / max(image.width, image.height))
                val small = shrink(image, max(1, (image.width * scale).toInt()), max(1, (image.height * scale).toInt()))
                val out = ByteArrayOutputStream()
                small.compress(Bitmap.CompressFormat.JPEG, quality, out)
                if (out.size() <= PREVIEW_LIMIT) return out.toByteArray()
            }
            error("no preview small enough")
        }

        /** Half by half: one long jump would skip most of the pixels. */
        private fun shrink(image: Bitmap, width: Int, height: Int): Bitmap {
            var small = image
            while (small.width > width * 2 && small.height > height * 2) {
                small = Bitmap.createScaledBitmap(small, small.width / 2, small.height / 2, true)
            }
            return Bitmap.createScaledBitmap(small, width, height, true)
        }

        /** A blurred copy: made tiny, then doubled smoothly a few times. */
        fun soften(image: Bitmap): Bitmap {
            val longest = max(image.width, image.height)
            val width = max(8, 28 * image.width / longest)
            val height = max(8, 28 * image.height / longest)
            var soft = shrink(image, width, height)
            repeat(3) { soft = Bitmap.createScaledBitmap(soft, soft.width * 2, soft.height * 2, true) }
            return soft
        }
    }
}
