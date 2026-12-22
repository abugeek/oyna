package oyna.abugeek.mobile

import android.content.ContentResolver
import android.content.ContentValues
import android.content.Context
import android.os.Environment
import android.provider.MediaStore
import android.util.Log
import android.webkit.MimeTypeMap
import java.io.File

/** "Share clipboard with my devices" (on unless the person turns it off). */
object ClipboardSyncSetting {
    private const val PREFS = "oyna_settings"
    private const val KEY = "clipboard_sync"

    fun isOn(context: Context) =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(KEY, true)

    fun set(context: Context, on: Boolean) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putBoolean(KEY, on).apply()
    }
}

/**
 * Files the computer sends to this phone.
 *
 * The shared Rust receiver writes into an app folder ([folder]), because it
 * needs a real directory to write, sync and rename in. Once a transfer
 * finishes, each file is copied into Downloads/Oyna through MediaStore, where
 * the Files app and every other app find it, and the app copy is removed.
 * Android 11 and later need no storage permission for this.
 */
object IncomingFiles {
    private const val TAG = "OynaIncomingFiles"
    private const val SUBFOLDER = "Oyna"

    fun folder(context: Context): File =
        File(context.getExternalFilesDir(null) ?: context.filesDir, "Received")

    /** Moves the saved files into Downloads/Oyna; returns how many made it. */
    fun publish(context: Context, names: List<String>): Int {
        val resolver = context.contentResolver
        val folder = folder(context)
        var moved = 0
        for (name in names) {
            val source = File(folder, name)
            if (!source.isFile) continue
            if (copyToDownloads(resolver, source)) {
                moved += 1
                source.delete()
            }
        }
        return moved
    }

    private fun copyToDownloads(resolver: ContentResolver, source: File): Boolean {
        val extension = source.extension.lowercase()
        val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension)
            ?: "application/octet-stream"
        val values = ContentValues().apply {
            put(MediaStore.Downloads.DISPLAY_NAME, source.name)
            put(MediaStore.Downloads.MIME_TYPE, mime)
            put(MediaStore.Downloads.RELATIVE_PATH, "${Environment.DIRECTORY_DOWNLOADS}/$SUBFOLDER")
            put(MediaStore.Downloads.IS_PENDING, 1)
        }
        val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values) ?: return false
        return runCatching {
            resolver.openOutputStream(uri)?.use { output ->
                source.inputStream().use { input -> input.copyTo(output) }
            } ?: error("no output stream")
            resolver.update(
                uri,
                ContentValues().apply { put(MediaStore.Downloads.IS_PENDING, 0) },
                null,
                null,
            )
            true
        }.getOrElse { error ->
            // Never a name in the log: files are the person's.
            Log.w(TAG, "could not copy a received file to Downloads", error)
            resolver.delete(uri, null, null)
            false
        }
    }
}
