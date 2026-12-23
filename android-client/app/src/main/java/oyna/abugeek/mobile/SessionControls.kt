package oyna.abugeek.mobile

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.unit.dp

internal val Glass = Color(0xE614171E)
internal val Ink = Color.White
internal val Pill = CircleShape

internal val AudioOutputRoute.label: Int
    get() = when (this) {
        AudioOutputRoute.THIS_DEVICE -> R.string.audio_output_client
        AudioOutputRoute.HOST -> R.string.audio_output_host
        AudioOutputRoute.BOTH -> R.string.audio_output_both
    }

internal val StreamIntent.title: Int
    get() = when (this) {
        StreamIntent.SAVER -> R.string.intent_saver
        StreamIntent.BALANCED -> R.string.intent_balanced
        StreamIntent.QUALITY -> R.string.intent_quality
        StreamIntent.LATENCY -> R.string.intent_latency
    }

internal val TouchMode.label: Int
    get() = when (this) {
        TouchMode.DIRECT -> R.string.pointer_direct
        TouchMode.TRACKPAD -> R.string.pointer_trackpad
        TouchMode.LOOK -> R.string.pointer_look
    }

@Composable
internal fun OpeningCurtain(opening: Boolean) {
    val fraction by animateFloatAsState(if (opening) 0f else 1f, tween(280))
    if (fraction >= 1f) return
    val color = Color(ConsoleStyle.canvas(LocalContext.current))
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        Row(Modifier.fillMaxSize()) {
            for (direction in listOf(-1, 1)) {
                Box(Modifier.weight(1f).fillMaxHeight().graphicsLayer {
                    translationX = direction * size.width * fraction
                }.background(color))
            }
        }
        Image(painterResource(R.drawable.ic_console_mark), null, Modifier.size(80.dp), alpha = 1f - fraction)
    }
}

@Composable
internal fun Tool(icon: Int, description: String, active: Boolean = false, danger: Boolean = false, click: () -> Unit) {
    val tint = when {
        danger -> Color(0xFFD93838)
        active -> Color(ConsoleStyle.accent(LocalContext.current))
        else -> Ink.copy(alpha = 0.12f)
    }
    IconButton(click, Modifier.focusProperties { canFocus = false }) {
        Box(Modifier.size(40.dp).background(tint, Pill), contentAlignment = Alignment.Center) {
            Icon(painterResource(icon), description, Modifier.size(23.dp), tint = Ink)
        }
    }
}

@Composable
internal fun ChipText(text: String, modifier: Modifier) {
    Text(text, modifier.background(Glass, Pill).padding(horizontal = 16.dp, vertical = 8.dp)
        .semantics { liveRegion = LiveRegionMode.Polite }, style = MaterialTheme.typography.bodySmall, color = Ink)
}

internal class QualityChoice(private val labels: List<String>, initial: Int) {
    var index by mutableIntStateOf(initial.coerceIn(0, labels.lastIndex))
        private set

    @Composable
    fun Picker(title: String, enabled: Boolean) {
        var expanded by remember { mutableStateOf(false) }
        Box {
            OutlinedButton({ expanded = true }, Modifier.fillMaxWidth(), enabled) {
                Text("$title · ${labels[index]}")
            }
            DropdownMenu(expanded, { expanded = false }) {
                labels.forEachIndexed { position, label ->
                    DropdownMenuItem({ Text(label) }, { index = position; expanded = false })
                }
            }
        }
    }
}
