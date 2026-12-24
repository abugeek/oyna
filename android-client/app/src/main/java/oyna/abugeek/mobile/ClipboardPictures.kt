package oyna.abugeek.mobile

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.net.Uri
import android.util.Log
import androidx.core.content.FileProvider
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.io.InputStream
import kotlin.math.max
import uniffi.oyna_viewer_ffi.phoneClipboardPictureOk

/**
 * Pictures on this phone's clipboard, shared with the computer.
 *
 * Android's clipboard holds an address, not the picture: reading one opens what
 * the other app offers, and putting one there means keeping a file and letting
 * whoever pastes read it (`FileProvider`; the system grants that by itself). A
 * picture travels as one PNG or JPEG file, and the shared Rust core says which
 * ones both sides accept.
 */
object ClipboardPictures {
    private const val TAG = "OynaClipboard"
    private const val FOLDER = "clipboard"

    /** The protocol's limit; one byte more says "too big" without reading on. */
    private const val LIMIT = 4 * 1024 * 1024

    /** Longest side of a picture that has to be made again to send it. */
    private const val LONGEST_SIDE = 4_096

    private fun authority(context: Context) = "${context.packageName}.clipboard"

    /** The picture on the clipboard, or null when it holds text or nothing. */
    fun find(clip: ClipData?): Uri? {
        if (clip == null || clip.itemCount == 0 || !clip.description.hasMimeType("image/*")) return null
        return clip.getItemAt(0).takeIf { it.text.isNullOrEmpty() }?.uri
    }

    /** Whether Oyna put it there itself, so it came from the computer. */
    fun isOurs(context: Context, picture: Uri): Boolean = picture.authority == authority(context)

    /**
     * The file to send: a PNG as it is, anything else made again, upright and
     * without the place a photo was taken. Null when it can't be read or made
     * small enough. Slow; call it off the main thread.
     */
    fun fileToSend(context: Context, picture: Uri): ByteArray? = try {
        val resolver = context.contentResolver
        val file = resolver.openInputStream(picture)?.use(::readUpToLimit)
        if (file != null && isPng(file) && phoneClipboardPictureOk(file)) {
            file
        } else {
            encode(ImageDecoder.decodeBitmap(ImageDecoder.createSource(resolver, picture)) { decoder, info, _ ->
                decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                val longest = max(info.size.width, info.size.height)
                if (longest > LONGEST_SIDE) {
                    decoder.setTargetSize(
                        max(1, info.size.width * LONGEST_SIDE / longest),
                        max(1, info.size.height * LONGEST_SIDE / longest),
                    )
                }
            })
        }
    } catch (error: IOException) {
        Log.w(TAG, "the picture on the clipboard could not be read", error)
        null
    } catch (error: SecurityException) {
        Log.w(TAG, "the app that copied the picture no longer shares it", error)
        null
    }

    /**
     * Puts a picture from the computer on the clipboard. False when it isn't
     * one or there is no room to keep it. Writes a file; call it off the main
     * thread.
     */
    fun put(context: Context, picture: ByteArray): Boolean {
        val manager = context.getSystemService(ClipboardManager::class.java) ?: return false
        if (!phoneClipboardPictureOk(picture)) return false
        return try {
            val folder = File(context.cacheDir, FOLDER).apply { mkdirs() }
            val old = folder.listFiles().orEmpty()
            // A new name each time: an app may remember what an address showed.
            val file = File(folder, "${System.currentTimeMillis()}.${if (isPng(picture)) "png" else "jpg"}")
            file.writeBytes(picture)
            val uri = FileProvider.getUriForFile(context, authority(context), file)
            manager.setPrimaryClip(ClipData.newUri(context.contentResolver, context.getString(R.string.app_name), uri))
            old.forEach { if (!it.delete()) Log.w(TAG, "an old clipboard picture stayed behind") }
            true
        } catch (error: IOException) {
            Log.w(TAG, "a picture could not be put on the clipboard", error)
            false
        }
    }

    private fun encode(bitmap: Bitmap): ByteArray? {
        val tries = buildList {
            if (bitmap.hasAlpha()) add(Bitmap.CompressFormat.PNG to 100)
            for (quality in listOf(90, 70, 50)) add(Bitmap.CompressFormat.JPEG to quality)
        }
        return tries.firstNotNullOfOrNull { (format, quality) ->
            val out = ByteArrayOutputStream()
            out.takeIf { bitmap.compress(format, quality, it) }?.toByteArray()?.takeIf(::phoneClipboardPictureOk)
        }
    }

    private fun readUpToLimit(input: InputStream): ByteArray? =
        input.readNBytesCompat(LIMIT + 1).takeIf { it.size <= LIMIT }

    /** `InputStream.readNBytes` came with Android 13. */
    private fun InputStream.readNBytesCompat(most: Int): ByteArray {
        val out = ByteArrayOutputStream()
        val part = ByteArray(64 * 1024)
        while (out.size() < most) {
            val read = read(part, 0, minOf(part.size, most - out.size()))
            if (read < 0) break
            out.write(part, 0, read)
        }
        return out.toByteArray()
    }

    private fun isPng(file: ByteArray) =
        file.size > 4 && file[0] == 0x89.toByte() && file[1] == 'P'.code.toByte() &&
            file[2] == 'N'.code.toByte() && file[3] == 'G'.code.toByte()
}
