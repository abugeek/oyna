package oyna.abugeek.mobile

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.os.Build
import android.os.VibrationAttributes
import android.os.VibrationEffect
import android.os.VibrationEffect.Composition
import android.os.VibratorManager
import android.os.Vibrator
import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.oyna_core_ffi.DropCue
import uniffi.oyna_core_ffi.DropSide
import uniffi.oyna_core_ffi.dropHum
import uniffi.oyna_core_ffi.dropSound

/**
 * What a Drop sounds and feels like. The sounds are made in Rust, so every
 * device plays the same ones.
 */
internal class DropFeel(context: Context, side: DropSide, scope: CoroutineScope) {
    private val vibrator: Vibrator? =
        if (Build.VERSION.SDK_INT >= 31) context.getSystemService(VibratorManager::class.java)?.defaultVibrator
        else @Suppress("DEPRECATION") context.getSystemService(Vibrator::class.java)
    private val primitives = vibrator?.areAllPrimitivesSupported(
        Composition.PRIMITIVE_TICK, Composition.PRIMITIVE_CLICK, Composition.PRIMITIVE_QUICK_RISE,
    ) == true
    private var sounds = emptyMap<DropCue, AudioTrack>()
    private var hum: AudioTrack? = null
    private var over = false

    init {
        scope.launch {
            val (made, humming) = withContext(Dispatchers.Default) {
                val cues = listOf(DropCue.MEET, DropCue.PART, DropCue.SEND, DropCue.LAND, DropCue.SAVED, DropCue.BACK)
                cues.mapNotNull { cue -> dropSound(cue, side)?.let(::track)?.let { cue to it } }.toMap() to track(dropHum())
            }
            sounds = made
            hum = humming
            if (over) return@launch release()
            humming?.run {
                setLoopPoints(0, bufferSizeInFrames, -1)
                setVolume(0f)
                play()
            }
        }
    }

    /** Quiet when the phone is, like its other small sounds. */
    private fun track(samples: ByteArray): AudioTrack? = runCatching {
        AudioTrack.Builder()
            .setAudioAttributes(sonification)
            .setAudioFormat(
                AudioFormat.Builder().setSampleRate(RATE).setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                    .setChannelMask(AudioFormat.CHANNEL_OUT_MONO).build(),
            )
            .setTransferMode(AudioTrack.MODE_STATIC)
            .setBufferSizeInBytes(samples.size)
            .build().also { it.write(samples, 0, samples.size) }
    }.onFailure { Log.w("OynaDrop", "no sound", it) }.getOrNull()

    fun humming(volume: Float, rate: Float) {
        val hum = hum ?: return
        hum.setVolume(volume)
        hum.playbackRate = (RATE * rate).toInt()
    }

    fun play(cue: DropCue) {
        touch(cue)
        sounds[cue]?.run {
            stop()
            reloadStaticData()
            play()
        }
    }

    fun stop() {
        over = true
        release()
    }

    private fun release() {
        (sounds.values + listOfNotNull(hum)).forEach { it.release() }
        sounds = emptyMap()
        hum = null
    }

    private fun touch(cue: DropCue) {
        val effect = if (primitives) composed(cue) else plain(cue)
        if (Build.VERSION.SDK_INT >= 33) {
            vibrator?.vibrate(effect, VibrationAttributes.createForUsage(VibrationAttributes.USAGE_TOUCH))
        } else {
            @Suppress("DEPRECATION") vibrator?.vibrate(effect, sonification)
        }
    }

    /** The same beats as on the iPhone: what, how strong, and how long after the one before. */
    private fun composed(cue: DropCue): VibrationEffect {
        val tick = Composition.PRIMITIVE_TICK
        val click = Composition.PRIMITIVE_CLICK
        val rise = Composition.PRIMITIVE_QUICK_RISE
        val beats = when (cue) {
            DropCue.TICK -> listOf(Triple(tick, 0.5f, 0))
            DropCue.MEET -> listOf(Triple(tick, 0.7f, 0), Triple(rise, 0.4f, 0), Triple(click, 0.9f, 0))
            DropCue.PART -> listOf(Triple(tick, 0.4f, 0))
            DropCue.GRAB -> listOf(Triple(tick, 0.7f, 0))
            DropCue.SEND -> listOf(Triple(click, 0.8f, 0), Triple(rise, 0.4f, 0))
            DropCue.LAND -> listOf(Triple(click, 1f, 0), Triple(click, 0.5f, 70), Triple(tick, 0.4f, 60))
            DropCue.SAVED -> listOf(Triple(tick, 0.6f, 0))
            DropCue.BACK -> listOf(Triple(click, 0.5f, 0), Triple(tick, 0.5f, 70))
        }
        val composition = VibrationEffect.startComposition()
        beats.forEach { (what, strength, after) -> composition.addPrimitive(what, strength, after) }
        return composition.compose()
    }

    /** For a motor that only knows on, off and the system's own taps. */
    private fun plain(cue: DropCue): VibrationEffect = when (cue) {
        DropCue.TICK, DropCue.PART, DropCue.GRAB, DropCue.SAVED -> VibrationEffect.createPredefined(VibrationEffect.EFFECT_TICK)
        DropCue.SEND -> VibrationEffect.createPredefined(VibrationEffect.EFFECT_CLICK)
        DropCue.MEET -> VibrationEffect.createWaveform(longArrayOf(0, 12, 50, 28), -1)
        DropCue.LAND -> VibrationEffect.createWaveform(longArrayOf(0, 35, 70, 14, 60, 8), -1)
        DropCue.BACK -> VibrationEffect.createPredefined(VibrationEffect.EFFECT_DOUBLE_CLICK)
    }

    private companion object {
        const val RATE = 48_000
        val sonification: AudioAttributes = AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_ASSISTANCE_SONIFICATION)
            .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION).build()
    }
}
