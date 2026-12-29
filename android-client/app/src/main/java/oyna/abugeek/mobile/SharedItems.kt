package oyna.abugeek.mobile

import android.app.AlertDialog
import android.graphics.Bitmap
import android.net.Uri
import android.provider.OpenableColumns
import android.provider.DocumentsContract
import android.view.View
import android.widget.*
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.repeatOnLifecycle
import java.nio.ByteBuffer
import kotlinx.coroutines.*
import kotlinx.coroutines.channels.Channel
import org.json.JSONObject

/** A local document picker grants only the files selected in this panel. */
internal class SharedItems(private val activity: ComponentActivity) {
    private var panel: AlertDialog? = null
    private var target: DropDevice? = null
    private var pending: ByteArray? = null
    private var generation = 0
    private val names = mutableListOf<String>()
    private lateinit var published: TextView
    private val open = activity.registerForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        PhoneDrop.picking = false
        val peer = target ?: return@registerForActivityResult
        val version = generation
        activity.lifecycleScope.launch {
            for (uri in uris.take(32)) {
                val picked = withContext(Dispatchers.IO) { runCatching { read(uri) }.getOrNull() }
                if (target != peer || version != generation) break
                if (picked == null || !PhoneDrop.publish(peer, 1, picked.first, picked.second)) {
                    errorMessage()
                    break
                }
                names.add(picked.first)
                published.text = names.joinToString("\n")
            }
        }
    }
    private val folder = activity.registerForActivityResult(ActivityResultContracts.OpenDocumentTree()) { tree ->
        PhoneDrop.picking = false
        val peer = target ?: return@registerForActivityResult
        val version = generation
        if (tree != null) activity.lifecycleScope.launch {
            val items = withContext(Dispatchers.IO) { runCatching { loadTree(tree) }.getOrNull() }
            if (version != generation || target != peer) return@launch
            if (items.isNullOrEmpty()) return@launch errorMessage()
            for ((name, data) in items) {
                if (!PhoneDrop.publish(peer, 1, name, data)) {
                    errorMessage()
                    break
                }
                names.add(name)
            }
            published.text = names.joinToString("\n")
        }
    }

    // Only direct documents from the system-granted tree. Never resolve a raw filesystem path.
    private fun loadTree(tree: Uri): List<Pair<String, ByteArray>> {
        val rootId = DocumentsContract.getTreeDocumentId(tree)
        val root = DocumentsContract.buildDocumentUriUsingTree(tree, rootId)
        val children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, rootId)
        val resolver = activity.contentResolver
        val columns = arrayOf(DocumentsContract.Document.COLUMN_DOCUMENT_ID,
            DocumentsContract.Document.COLUMN_MIME_TYPE, DocumentsContract.Document.COLUMN_DISPLAY_NAME)
        var total = 0
        val result = mutableListOf<Pair<String, ByteArray>>()
        checkNotNull(resolver.query(children, columns, null, null, null)).use { cursor ->
            while (cursor.moveToNext()) {
                check(cursor.position < 1024)
                val name = cursor.getString(2) ?: continue
                if (name.startsWith(".") || cursor.getString(1) == DocumentsContract.Document.MIME_TYPE_DIR) continue
                check(result.size < 32)
                val uri = DocumentsContract.buildDocumentUriUsingTree(tree, cursor.getString(0))
                check(DocumentsContract.isChildDocument(resolver, root, uri))
                val file = read(uri)
                check(file.first == name)
                total += file.second.size
                check(total <= 16777216)
                result.add(file)
            }
        }
        return result
    }

    private val save = activity.registerForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { uri ->
        PhoneDrop.picking = false
        val bytes = pending
        pending = null
        if (uri != null && bytes != null) activity.lifecycleScope.launch {
            if (!withContext(Dispatchers.IO) {
                    runCatching { checkNotNull(activity.contentResolver.openOutputStream(uri, "wt")).use { it.write(bytes) } }.isSuccess
                }) errorMessage()
        }
    }
    private fun errorMessage() = Toast.makeText(activity, R.string.sharebox_error, Toast.LENGTH_LONG).show()

    private fun read(uri: Uri): Pair<String, ByteArray> {
        val resolver = activity.contentResolver
        val name = checkNotNull(resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null))
            .use { check(it.moveToFirst()); it.getString(0) }
        val bytes = checkNotNull(resolver.openInputStream(uri)).use { stream ->
            val output = java.io.ByteArrayOutputStream()
            val chunk = ByteArray(32768)
            while (true) {
                val n = stream.read(chunk)
                if (n < 0) break
                check(output.size() + n <= 8388608)
                output.write(chunk, 0, n)
            }
            output.toByteArray()
        }
        return name to bytes
    }

    fun show(peer: DropDevice) {
        if (!peer.mine || panel != null) return
        target = peer
        val body = LinearLayout(activity).apply { orientation = LinearLayout.VERTICAL; setPadding(40, 12, 40, 12) }
        fun label() = TextView(activity).also { body.addView(it) }
        fun button(title: Int, onClick: () -> Unit) = Button(activity).also {
            it.setText(title); it.setOnClickListener { onClick() }; body.addView(it)
        }
        val status = label()
        val alert = label()
        val files = LinearLayout(activity).apply { orientation = LinearLayout.VERTICAL }
        body.addView(files)
        val refresh = Channel<Unit>(Channel.CONFLATED)
        var viewing = false
        var viewVersion = 0
        val image = ImageView(activity).apply { adjustViewBounds = true }
        val toggle = button(R.string.sharebox_view) {
            viewing = !viewing
            viewVersion++
            image.setImageDrawable(null)
            refresh.trySend(Unit)
        }
        toggle.visibility = View.GONE
        body.addView(image)
        label().setText(R.string.sharebox_limit)
        published = label()
        button(R.string.sharebox_add) {
            PhoneDrop.picking = true
            open.launch(arrayOf("*/*"))
        }
        button(R.string.sharebox_folder) {
            PhoneDrop.picking = true
            folder.launch(null)
        }
        label().setText(R.string.sharebox_folderhint)
        button(R.string.sharebox_stop) {
            generation++
            PhoneDrop.publish(peer, 0)
            names.clear()
            published.text = ""
        }
        val dialog = AlertDialog.Builder(activity).setTitle(peer.name)
            .setView(ScrollView(activity).apply { addView(body) })
            .setNegativeButton(R.string.sharebox_close, null).create()
        panel = dialog
        dialog.show()
        var last = ""
        var event = ""
        suspend fun CoroutineScope.pollVisible() {
            var displayed: String? = null
            // createBitmap copies ARGB values. Reuse the conversion buffer.
            val packed by lazy { IntArray(640 * 360) }
            while (isActive) {
                val raw = PhoneDrop.shared(peer, "index")
                val index = raw?.let { JSONObject(String(it, Charsets.UTF_8)) }
                val list = index?.getJSONArray("files")
                status.text = when {
                    list == null -> activity.getString(R.string.sharebox_offline)
                    list.length() == 0 -> activity.getString(R.string.sharebox_empty)
                    else -> ""
                }
                val current = index?.getString("event").orEmpty()
                if (current.isNotEmpty() && event != current) {
                    event = current
                    alert.setText(if (index?.getBoolean("idle") == true) R.string.sharebox_still else R.string.sharebox_changed)
                    Toast.makeText(activity, alert.text, Toast.LENGTH_LONG).show()
                }
                if (last != list.toString()) {
                    files.removeAllViews()
                    last = list.toString()
                    for (i in 0 until (list?.length() ?: 0)) {
                        val file = list!!.getJSONObject(i)
                        val name = file.getString("name")
                        files.addView(Button(activity).apply {
                            text = "↓ $name · " + android.text.format.Formatter.formatFileSize(activity, file.getLong("size"))
                            setOnClickListener {
                                if (pending != null) return@setOnClickListener
                                isEnabled = false
                                launch {
                                    val data = PhoneDrop.shared(peer, file.getString("id"))
                                    isEnabled = true
                                    if (data == null || data.size != file.getInt("size")) errorMessage()
                                    else if (pending == null) {
                                        pending = data
                                        PhoneDrop.picking = true
                                        save.launch(name)
                                    }
                                }
                            }
                        })
                    }
                }
                val available = index?.getBoolean("window") == true
                toggle.visibility = if (available) View.VISIBLE else View.GONE
                if (!available) viewing = false
                toggle.setText(if (viewing) R.string.sharebox_hide else R.string.sharebox_view)
                val revision = index?.optString("frameId")?.takeIf { it.isNotEmpty() }
                if (!viewing) {
                    displayed = null
                    image.setImageDrawable(null)
                } else if (revision == null || displayed != revision || image.drawable == null) {
                    val version = viewVersion
                    val pixels = PhoneDrop.shared(peer, "frame")
                    val picture = if (pixels?.size == 640 * 360 * 4) withContext(Dispatchers.Default) {
                        ByteBuffer.wrap(pixels).order(java.nio.ByteOrder.LITTLE_ENDIAN).asIntBuffer().get(packed)
                        Bitmap.createBitmap(packed, 640, 360, Bitmap.Config.ARGB_8888)
                    } else null
                    if (version == viewVersion) {
                        image.setImageBitmap(picture)
                        displayed = if (picture != null) revision else null
                    }
                }
                withTimeoutOrNull(if (viewing) 700L else 3000L) { refresh.receive() }
            }
        }
        val poll = activity.lifecycleScope.launch {
            activity.repeatOnLifecycle(Lifecycle.State.STARTED) {
                try { pollVisible() } finally { image.setImageDrawable(null) }
            }
        }
        dialog.setOnDismissListener {
            poll.cancel()
            generation++
            PhoneDrop.publish(peer, 7)
            names.clear()
            target = null
            panel = null
        }
    }
}
