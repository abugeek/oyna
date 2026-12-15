package oyna.abugeek.mobile

import android.content.ContentResolver
import android.net.Uri
import android.provider.OpenableColumns
import android.util.Log
import java.io.InputStream
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import uniffi.oyna_viewer_ffi.PhoneFileSender
import uniffi.oyna_viewer_ffi.PhoneFilesEvent
import uniffi.oyna_viewer_ffi.PhoneFilesLimits
import uniffi.oyna_viewer_ffi.PhoneFilesRefusal
import uniffi.oyna_viewer_ffi.PickedFile

/**
 * Sending files from this phone to the host it is connected to.
 *
 * The rules (offer, credit window, chunk order, names) are Rust, in
 * [PhoneFileSender]; this reads the picked documents and writes packets on the
 * session's own connection. The send button only appears when the host
 * advertised `files` for this device.
 */
class PhoneFileTransfer(
    private val resolver: ContentResolver,
    private val scope: CoroutineScope,
    private val words: (Int, Array<out Any>) -> String,
) {
    sealed interface Phase {
        data object Idle : Phase
        data class Waiting(val title: String) : Phase
        data class Sending(val title: String, val fraction: Float) : Phase
        data class Done(val saved: Int) : Phase
        data class Failed(val message: String) : Phase
    }

    private val _phase = MutableStateFlow<Phase>(Phase.Idle)
    val phase: StateFlow<Phase> = _phase.asStateFlow()

    private var sender: PhoneFileSender? = null
    private var client: StreamClient? = null
    private var uris: List<Uri> = emptyList()
    private var title = ""
    private var pump: Job? = null
    private var nextId = (System.nanoTime() and 0x3FFF_FFFF).toUInt()

    val isBusy: Boolean
        get() = _phase.value is Phase.Waiting || _phase.value is Phase.Sending

    /** Starts a transfer; [limits] is null when the host takes no files from this device. */
    fun send(picked: List<Uri>, limits: PhoneFilesLimits?, stream: StreamClient?) {
        if (isBusy || picked.isEmpty()) return
        if (limits == null || stream == null) {
            _phase.value = Phase.Failed(words(R.string.files_not_allowed, emptyArray()))
            return
        }
        val files = picked.map { uri -> describe(uri) }
        if (files.any { it == null }) {
            // A document whose size the provider will not say cannot be
            // offered: the host checks every byte against the declared size.
            _phase.value = Phase.Failed(words(R.string.files_cannot_send, emptyArray()))
            return
        }
        val known = files.filterNotNull()
        nextId += 1u
        val created = runCatching { PhoneFileSender(nextId, known, limits) }
        val next = created.getOrNull()
        if (next == null) {
            Log.w(TAG, "files refused before sending", created.exceptionOrNull())
            _phase.value = Phase.Failed(words(R.string.files_cannot_send, emptyArray()))
            return
        }
        sender = next
        client = stream
        uris = picked
        title = if (known.size == 1) known[0].name else words(R.string.files_count, arrayOf(known.size))
        _phase.value = Phase.Waiting(title)
        stream.onFilePacket = { kind, payload -> scope.launch(Dispatchers.Main) { receive(kind, payload) } }
        val offer = next.offerPacket()
        scope.launch(Dispatchers.IO) {
            if (!stream.writeFileFrame(offer)) {
                launch(Dispatchers.Main) { finish(Phase.Failed(words(R.string.files_connection_ended, emptyArray()))) }
            }
        }
    }

    /** Must run on the main thread. */
    fun receive(kind: Int, payload: ByteArray) {
        val active = sender ?: return
        when (val event = active.onPacket(kind.toUByte(), payload)) {
            PhoneFilesEvent.Accepted, PhoneFilesEvent.Credit -> {
                if (_phase.value is Phase.Waiting) _phase.value = Phase.Sending(title, 0f)
                startPump()
            }
            is PhoneFilesEvent.Refused -> finish(Phase.Failed(refusal(event.reason)))
            PhoneFilesEvent.HostCancelled ->
                finish(Phase.Failed(words(R.string.files_host_stopped, emptyArray())))
            is PhoneFilesEvent.Done -> finish(
                if (event.complete) {
                    Phase.Done(event.saved.toInt())
                } else {
                    Phase.Failed(words(R.string.files_partial, arrayOf(event.saved.toInt())))
                },
            )
            PhoneFilesEvent.Malformed -> {
                val cancel = active.cancelPacket(true)
                client?.let { stream -> scope.launch(Dispatchers.IO) { stream.writeFileFrame(cancel) } }
                finish(Phase.Failed(words(R.string.files_stopped, emptyArray())))
            }
            PhoneFilesEvent.Ignored -> Unit
        }
    }

    fun cancel() {
        val active = sender ?: return
        if (active.isFinished()) return
        val cancel = active.cancelPacket(false)
        client?.let { stream -> scope.launch(Dispatchers.IO) { stream.writeFileFrame(cancel) } }
        finish(Phase.Idle)
    }

    /** The session ended; nothing more can be sent on this connection. */
    fun connectionEnded() {
        if (sender != null) finish(Phase.Failed(words(R.string.files_connection_ended, emptyArray())))
    }

    fun dismiss() {
        if (!isBusy) _phase.value = Phase.Idle
    }

    private fun startPump() {
        if (pump?.isActive == true) return
        val active = sender ?: return
        val stream = client ?: return
        val picked = uris
        pump = scope.launch(Dispatchers.IO) {
            var openIndex = -1
            var input: InputStream? = null
            var position = 0L
            try {
                while (isActive) {
                    val chunk = active.nextChunk() ?: break
                    val index = chunk.fileIndex.toInt()
                    if (index != openIndex) {
                        input?.close()
                        input = resolver.openInputStream(picked[index]) ?: error("unreadable")
                        openIndex = index
                        position = 0L
                    }
                    val offset = chunk.offset.toLong()
                    // The sender asks for consecutive offsets; a gap means a bug.
                    check(offset == position) { "offset $offset != $position" }
                    val buffer = ByteArray(chunk.maxLen.toInt())
                    val read = input!!.read(buffer)
                    if (read <= 0) error("file shrank")
                    val frame = active.dataPacket(chunk.fileIndex, chunk.offset, buffer.copyOf(read))
                    if (!stream.writeFileFrame(frame)) error("connection ended")
                    position += read
                    val total = active.totalBytes().toFloat().coerceAtLeast(1f)
                    val fraction = active.sentBytes().toFloat() / total
                    launch(Dispatchers.Main) {
                        if (_phase.value is Phase.Sending) _phase.value = Phase.Sending(title, fraction)
                    }
                }
            } catch (error: Exception) {
                Log.w(TAG, "file send failed", error)
                stream.writeFileFrame(active.cancelPacket(true))
                launch(Dispatchers.Main) { finish(Phase.Failed(words(R.string.files_read_failed, emptyArray()))) }
            } finally {
                runCatching { input?.close() }
            }
            launch(Dispatchers.Main) {
                pump = null
                // Credit that came in while this loop was ending starts it again.
                if (sender === active && active.nextChunk() != null) startPump()
            }
        }
    }

    private fun finish(next: Phase) {
        pump?.cancel()
        pump = null
        client?.onFilePacket = null
        client = null
        sender = null
        uris = emptyList()
        _phase.value = next
    }

    private fun describe(uri: Uri): PickedFile? {
        var name = uri.lastPathSegment ?: "file"
        var size = -1L
        resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)
            ?.use { cursor ->
                if (cursor.moveToFirst()) {
                    cursor.getString(0)?.let { name = it }
                    if (!cursor.isNull(1)) size = cursor.getLong(1)
                }
            }
        if (size < 0) {
            size = runCatching { resolver.openAssetFileDescriptor(uri, "r")?.use { it.length } }
                .getOrNull() ?: -1L
        }
        if (size < 0) return null
        return PickedFile(name = name, size = size.toULong())
    }

    private fun refusal(reason: PhoneFilesRefusal): String = words(
        when (reason) {
            PhoneFilesRefusal.DECLINED -> R.string.files_declined
            PhoneFilesRefusal.NO_PERMISSION -> R.string.files_not_allowed
            PhoneFilesRefusal.TOO_LARGE -> R.string.files_too_large
            PhoneFilesRefusal.NO_SPACE -> R.string.files_no_space
            PhoneFilesRefusal.BAD_NAME -> R.string.files_bad_name
            PhoneFilesRefusal.BUSY -> R.string.files_busy
            PhoneFilesRefusal.OTHER -> R.string.files_cannot_send
        },
        emptyArray(),
    )

    private companion object {
        const val TAG = "OynaFiles"
    }
}
