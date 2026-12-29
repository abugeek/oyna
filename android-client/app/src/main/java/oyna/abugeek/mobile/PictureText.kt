package oyna.abugeek.mobile

import android.app.Activity
import android.app.AlertDialog
import android.content.ClipData
import android.content.ClipboardManager
import android.graphics.Bitmap
import android.os.Handler
import android.os.Looper
import android.view.PixelCopy
import android.view.SurfaceView
import android.view.TextureView
import android.view.View
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import com.google.mlkit.vision.common.InputImage
import com.google.mlkit.vision.text.TextRecognition
import com.google.mlkit.vision.text.latin.TextRecognizerOptions

/** Read one local frame. Never ask the sender to take a screenshot. */
internal fun Activity.readPicture(view: View, rememberLocalCopy: (String) -> Unit) {
    val picture = ImageView(this).apply { adjustViewBounds = true }
    val result = object : TextView(this) {
        override fun onTextContextMenuItem(id: Int): Boolean {
            if (id == android.R.id.copy && hasSelection()) {
                rememberLocalCopy(text.substring(minOf(selectionStart, selectionEnd), maxOf(selectionStart, selectionEnd)))
            }
            return super.onTextContextMenuItem(id)
        }
    }.apply {
        setPadding(32, 20, 32, 20)
        setText(R.string.picture_reading)
    }
    val content = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        addView(picture, -1, resources.displayMetrics.heightPixels / 4)
        addView(ScrollView(context).apply { addView(result) })
    }
    val dialog = AlertDialog.Builder(this)
        .setTitle(R.string.picture_text)
        .setView(content)
        .setNegativeButton(android.R.string.cancel, null)
        .setPositiveButton(android.R.string.copy) { _, _ ->
            val text = result.text.toString()
            rememberLocalCopy(text)
            getSystemService(ClipboardManager::class.java)?.setPrimaryClip(ClipData.newPlainText("Oyna", text))
        }.show()
    val copy = dialog.getButton(AlertDialog.BUTTON_POSITIVE)
    copy.isEnabled = false
    fun recognize(bitmap: Bitmap?) {
        if (!dialog.isShowing || isDestroyed || isFinishing) return
        if (bitmap == null) {
            result.setText(R.string.picture_error)
            return
        }
        picture.setImageBitmap(bitmap)
        val reader = TextRecognition.getClient(TextRecognizerOptions.DEFAULT_OPTIONS)
        reader.process(InputImage.fromBitmap(bitmap, 0)).addOnCompleteListener { task ->
            reader.close()
            if (!dialog.isShowing || isDestroyed || isFinishing) return@addOnCompleteListener
            val text = if (task.isSuccessful) task.result.text else null
            when {
                text == null -> result.setText(R.string.picture_error)
                text.isBlank() -> result.setText(R.string.picture_empty)
                else -> {
                    result.text = text
                    result.setTextIsSelectable(true)
                    copy.isEnabled = true
                }
            }
        }
    }
    capturePicture(view, ::recognize)
}

private fun capturePicture(view: View, recognize: (Bitmap?) -> Unit) {
    if (view.width <= 0 || view.height <= 0) return recognize(null)
    val scale = minOf(1.0, 2560.0 / maxOf(view.width, view.height))
    val width = (view.width * scale).toInt().coerceAtLeast(1)
    val height = (view.height * scale).toInt().coerceAtLeast(1)
    when (view) {
        is TextureView -> recognize(view.getBitmap(width, height))
        is SurfaceView -> {
            val frame = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
            try {
                PixelCopy.request(view, frame, { recognize(if (it == PixelCopy.SUCCESS) frame else null) },
                    Handler(Looper.getMainLooper()))
            } catch (_: IllegalArgumentException) {
                recognize(null) // The surface was destroyed during the request.
            }
        }
        else -> recognize(null)
    }
}

internal fun Activity.markPicture(view: View) {
    capturePicture(view) { frame ->
        if (isFinishing || isDestroyed) return@capturePicture
        fun error() = android.widget.Toast.makeText(this, R.string.picture_error, android.widget.Toast.LENGTH_SHORT).show()
        if (frame == null) return@capturePicture error()
        val marked = frame.copy(Bitmap.Config.ARGB_8888, true) ?: return@capturePicture error()
        val canvas = android.graphics.Canvas(marked)
        val pen = android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply {
            color = 0xffff6845.toInt()
            strokeCap = android.graphics.Paint.Cap.ROUND
            strokeWidth = maxOf(frame.width, frame.height) / 130f
        }
        val picture = ImageView(this).apply {
            adjustViewBounds = true
            maxHeight = resources.displayMetrics.heightPixels / 2
            setImageBitmap(marked)
        }
        val dialog = AlertDialog.Builder(this).setTitle(R.string.quick_still)
            .setView(picture).setPositiveButton(R.string.quick_share, null)
            .setNeutralButton(R.string.quick_clear, null)
            .setNegativeButton(android.R.string.cancel, null).show()
        val share = dialog.getButton(AlertDialog.BUTTON_POSITIVE)
        share.isEnabled = false
        val inverse = android.graphics.Matrix()
        var x = 0f
        var y = 0f
        picture.setOnTouchListener { _, event ->
            if (!picture.imageMatrix.invert(inverse)) return@setOnTouchListener true
            val p = floatArrayOf(event.x, event.y)
            inverse.mapPoints(p)
            when (event.actionMasked) {
                android.view.MotionEvent.ACTION_DOWN -> canvas.drawPoint(p[0], p[1], pen)
                android.view.MotionEvent.ACTION_MOVE -> canvas.drawLine(x, y, p[0], p[1], pen)
                else -> return@setOnTouchListener true
            }
            x = p[0]
            y = p[1]
            picture.invalidate()
            share.isEnabled = true
            true
        }
        dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener {
            canvas.drawBitmap(frame, 0f, 0f, null)
            picture.invalidate()
            share.isEnabled = false
        }
        share.setOnClickListener {
            dialog.dismiss()
            Thread {
                val uri = runCatching {
                    val folder = java.io.File(cacheDir, "requested-photo").apply { mkdirs() }
                    folder.listFiles()?.filter { it.name.startsWith("marked-") &&
                        it.lastModified() < System.currentTimeMillis() - 3600000 }?.forEach { it.delete() }
                    val file = java.io.File.createTempFile("marked-", ".png", folder)
                    file.outputStream().use { check(marked.compress(Bitmap.CompressFormat.PNG, 100, it)) }
                    Handler(Looper.getMainLooper()).postDelayed({ file.delete() }, 3600000)
                    androidx.core.content.FileProvider.getUriForFile(this, packageName + ".camera", file)
                }.getOrNull()
                runOnUiThread {
                    if (isFinishing || isDestroyed) return@runOnUiThread
                    if (uri == null) return@runOnUiThread error()
                    val intent = android.content.Intent(android.content.Intent.ACTION_SEND).apply {
                        type = "image/png"
                        putExtra(android.content.Intent.EXTRA_STREAM, uri)
                        addFlags(android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    }
                    runCatching { startActivity(android.content.Intent.createChooser(intent, null)) }.onFailure { error() }
                }
            }.start()
        }
    }
}
