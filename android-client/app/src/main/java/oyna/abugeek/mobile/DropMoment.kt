package oyna.abugeek.mobile

import android.app.Activity
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.view.PixelCopy
import android.view.ViewGroup
import android.view.WindowManager
import androidx.activity.ComponentDialog
import androidx.activity.addCallback
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilledTonalIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.min
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.view.WindowCompat
import kotlinx.coroutines.CoroutineScope
import uniffi.oyna_core_ffi.DropCue
import uniffi.oyna_core_ffi.DropFrame
import uniffi.oyna_core_ffi.DropMovement
import uniffi.oyna_core_ffi.DropPhase
import uniffi.oyna_core_ffi.DropScene
import uniffi.oyna_core_ffi.DropSide

/** One Drop on this screen, over [activity], from the first light to the last word. */
internal class DropMoment(val activity: Activity, val side: DropSide, peer: String, scope: CoroutineScope) {
    var peer by mutableStateOf(peer)
    var title by mutableStateOf("")
    var detail by mutableStateOf("")
    /** The person has to say yes first. */
    var asks by mutableStateOf(false)
    /** Nothing more will happen, except that it goes away. */
    var isOver by mutableStateOf(false)
    var phase by mutableStateOf(DropPhase.APART)
        private set
    private var letGoSends by mutableStateOf(false)

    var onCue: (DropCue) -> Unit = {}
    var onMotion: (DropMovement) -> Unit = {}

    // The real size arrives with the first layout.
    private val scene = DropScene(side, 400f, 800f, 400f, calm(activity))
    private val stage = DropStage(activity, scene, ::follow)
    private val feel = DropFeel(activity, side, scope)
    private val window = ComponentDialog(activity, android.R.style.Theme_Translucent_NoTitleBar)

    private fun follow(frame: DropFrame) {
        phase = frame.phase
        letGoSends = frame.wouldSend
        feel.humming(frame.hum * 0.5f, frame.humRate)
        frame.motion?.let(onMotion)
        for (cue in frame.cues) {
            feel.play(cue)
            onCue(cue)
        }
    }

    fun open() {
        copyScreen()
        window.setCancelable(false)
        window.onBackPressedDispatcher.addCallback(window) {
            when {
                asks -> PhoneDrop.answer(false)
                side == DropSide.SENDER || isOver || phase == DropPhase.LANDED -> PhoneDrop.leave()
            }
        }
        window.window?.run {
            setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
            setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
            setWindowAnimations(android.R.style.Animation_Toast)
            WindowCompat.setDecorFitsSystemWindows(this, false)
            clearFlags(WindowManager.LayoutParams.FLAG_DIM_BEHIND)
            // Clear bars: the light reaches every edge.
            @Suppress("DEPRECATION")
            run { statusBarColor = Color.TRANSPARENT; navigationBarColor = Color.TRANSPARENT }
            isNavigationBarContrastEnforced = false
            addFlags(WindowManager.LayoutParams.FLAG_DRAWS_SYSTEM_BAR_BACKGROUNDS or WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            attributes = attributes.apply {
                layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
            }
        }
        window.setContentView(ComposeView(activity).apply { setContent { OynaComposeTheme { Moment() } } })
        window.show()
    }

    /**
     * The screen behind, for the light to bend.
     * ponytail: a running video is a surface of its own and stays black here;
     * copy that surface too if Drops during a session look wrong.
     */
    private fun copyScreen() {
        val behind = activity.window ?: return
        val view = behind.decorView
        if (view.width == 0 || view.height == 0) return
        val picture = Bitmap.createBitmap(view.width / 2, view.height / 2, Bitmap.Config.ARGB_8888)
        runCatching {
            PixelCopy.request(behind, picture, { if (it == PixelCopy.SUCCESS) stage.showBackdrop(picture) }, Handler(Looper.getMainLooper()))
        }
    }

    fun show(photo: Bitmap) = stage.show(photo)

    /** Changes the scene and lets it move again. */
    fun change(change: DropScene.() -> Unit) {
        scene.change()
        stage.wake()
    }

    fun close() {
        stage.stop()
        feel.stop()
        if (window.isShowing && !activity.isDestroyed) window.dismiss()
    }

    @Composable
    private fun Moment() = BoxWithConstraints(Modifier.fillMaxSize()) {
        AndroidView({ stage }, Modifier.fillMaxSize())
        // Under the photo, wherever it is on this side.
        val unit = min(min(stage.unit.dp, maxWidth), maxHeight * 0.6f)
        val top = when {
            side == DropSide.SENDER -> min(unit * 1.42f, maxHeight * 0.72f)
            phase != DropPhase.LANDED && !asks -> maxHeight * 0.12f
            maxWidth > maxHeight -> maxHeight * 0.83f + 20.dp
            else -> maxHeight * 0.53f + unit * 0.5f + 24.dp
        }
        Column(
            Modifier.align(Alignment.TopCenter).padding(start = 24.dp, end = 24.dp, top = top).widthIn(max = 420.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            if (title.isNotEmpty()) Words()
            if (asks) Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                FilledTonalButton({ PhoneDrop.answer(false) }, tall) { Text(stringResource(R.string.drop_decline)) }
                Button({ PhoneDrop.answer(true) }, tall) { Text(stringResource(R.string.drop_accept)) }
            }
            if (side == DropSide.SENDER && !isOver && phase != DropPhase.FLYING && phase != DropPhase.LANDED) Choice()
        }
        if (side == DropSide.SENDER) FilledTonalButton(
            PhoneDrop::leave,
            Modifier.align(Alignment.BottomCenter).navigationBarsPadding().padding(bottom = 24.dp).heightIn(min = 48.dp).testTag("dropLeave"),
        ) {
            Text(stringResource(if (isOver || phase == DropPhase.LANDED) R.string.drop_done else android.R.string.cancel))
        }
    }

    private val tall = Modifier.heightIn(min = 48.dp)

    @Composable
    private fun Words() = Surface(
        // On its own the light can pass behind the words.
        color = androidx.compose.ui.graphics.Color(0xB3141C26),
        contentColor = androidx.compose.ui.graphics.Color.White,
        shape = RoundedCornerShape(22.dp),
        modifier = Modifier.semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite },
    ) {
        Column(Modifier.padding(horizontal = 20.dp, vertical = 12.dp), horizontalAlignment = Alignment.CenterHorizontally) {
            Text(
                if (letGoSends && phase == DropPhase.HELD) stringResource(R.string.drop_let_go) else title,
                style = MaterialTheme.typography.titleLarge, textAlign = TextAlign.Center,
            )
            if (detail.isNotEmpty()) Text(detail, style = MaterialTheme.typography.bodyMedium, textAlign = TextAlign.Center)
        }
    }

    /** The same as the gesture, for TalkBack, a keyboard or one hand. */
    @Composable
    private fun Choice() = Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
        // No name yet: the nearest device is still looked for.
        if (peer.isNotEmpty()) Button({ change { send() } }, tall.weight(1f, fill = false).testTag("dropSend"), enabled = phase != DropPhase.APART) {
            Text(stringResource(R.string.drop_send_to, peer))
        }
        if (PhoneDrop.nearby.size > 1) Box {
            var open by remember { mutableStateOf(false) }
            if (peer.isEmpty()) FilledTonalButton({ open = true }, tall) { Text(stringResource(R.string.drop_choose_device)) }
            else FilledTonalIconButton({ open = true }) {
                Icon(painterResource(R.drawable.ic_sym_more_horiz), stringResource(R.string.drop_another))
            }
            DropdownMenu(open, { open = false }) {
                PhoneDrop.nearby.forEach { device ->
                    DropdownMenuItem({ Text(device.name) }, { open = false; PhoneDrop.choose(device) })
                }
            }
        }
    }

    private companion object {
        fun calm(activity: Activity) =
            Settings.Global.getFloat(activity.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f
    }
}
