package oyna.abugeek.mobile

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.*

/**
 * Ctrl, Alt and Shift as one-shot toggles, the way a phone keyboard's shift
 * works: tap Ctrl, then type C, and the computer gets Ctrl+C once. The
 * modifier lets go after that one key, so a forgotten toggle never leaves the
 * remote computer with a key stuck down.
 *
 * No Android types, so the rules are testable on the JVM.
 */
class StickyModifiers {
    enum class Modifier(val keysym: Int) {
        CTRL(0xFFE3),
        ALT(0xFFE9),
        SHIFT(0xFFE1),
    }

    private val held = linkedSetOf<Modifier>()

    fun isHeld(modifier: Modifier): Boolean = modifier in held

    /** Flips one modifier and says whether it is now held. */
    fun toggle(modifier: Modifier): Boolean {
        if (!held.remove(modifier)) {
            held.add(modifier)
        }
        return modifier in held
    }

    fun clear() = held.clear()

    /**
     * Sends one key press wrapped in whatever is held, then lets the
     * modifiers go. Returns true when a modifier was used, so the row can
     * redraw its toggles.
     */
    fun press(keysym: Int, send: (down: Boolean, keysym: Int) -> Unit): Boolean {
        val used = held.toList()
        used.forEach { send(true, it.keysym) }
        send(true, keysym)
        send(false, keysym)
        used.asReversed().forEach { send(false, it.keysym) }
        held.clear()
        return used.isNotEmpty()
    }
}

/**
 * The row of keys a phone keyboard lacks, shown above it while the keyboard
 * is up: Ctrl, Alt, Shift, Esc, Tab and the arrows.
 */
internal class RemoteKeys(private val send: (Boolean, Int) -> Unit) {
    private val modifiers = StickyModifiers()
    private var held by mutableStateOf(emptySet<StickyModifiers.Modifier>())

    fun type(keysym: Int) {
        if (modifiers.press(keysym, send)) held = emptySet()
    }

    fun anyHeld() = held.isNotEmpty()

    fun reset() {
        modifiers.clear()
        held = emptySet()
    }

    @Composable
    fun Bar() {
        val label = stringResource(R.string.key_row_label)
        Row(Modifier.fillMaxWidth().background(Glass).horizontalScroll(rememberScrollState())
            .semantics { paneTitle = label }) {
            StickyModifiers.Modifier.entries.forEach { key ->
                val title = stringResource(when (key) {
                    StickyModifiers.Modifier.CTRL -> R.string.key_row_ctrl
                    StickyModifiers.Modifier.ALT -> R.string.key_row_alt
                    StickyModifiers.Modifier.SHIFT -> R.string.key_row_shift
                })
                val active = key in held
                val description = if (active) stringResource(R.string.key_row_held, title) else title
                TextButton({
                    held = if (modifiers.toggle(key)) held + key else held - key
                }, Modifier.semantics { contentDescription = description; selected = active }) {
                    Text(title, color = if (active) MaterialTheme.colorScheme.primary else Ink)
                }
            }
            listOf(
                Triple(stringResource(R.string.key_row_esc), R.string.key_row_esc, 0xFF1B),
                Triple(stringResource(R.string.key_row_tab), R.string.key_row_tab, 0xFF09),
                Triple("←", R.string.key_row_left, 0xFF51), Triple("↑", R.string.key_row_up, 0xFF52),
                Triple("↓", R.string.key_row_down, 0xFF54), Triple("→", R.string.key_row_right, 0xFF53),
            ).forEach { (title, res, code) ->
                val description = stringResource(res)
                TextButton({ type(code) }, Modifier.semantics { contentDescription = description }) { Text(title, color = Ink) }
            }
        }
    }
}
