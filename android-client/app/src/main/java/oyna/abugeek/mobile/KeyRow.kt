package oyna.abugeek.mobile

import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Color
import android.graphics.drawable.GradientDrawable
import android.view.Gravity
import android.widget.Button
import android.widget.HorizontalScrollView
import android.widget.LinearLayout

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
class KeyRowView(
    context: Context,
    private val modifiers: StickyModifiers,
    private val send: (down: Boolean, keysym: Int) -> Unit,
) : HorizontalScrollView(context) {
    private val density = context.resources.displayMetrics.density
    private val Int.dp: Int get() = (this * density).toInt()
    private val toggles = mutableMapOf<StickyModifiers.Modifier, Button>()

    init {
        isHorizontalScrollBarEnabled = false
        contentDescription = context.getString(R.string.key_row_label)
        background = GradientDrawable().apply {
            setColor(0xE61C1C1E.toInt())
        }
        val row = LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(6.dp, 4.dp, 6.dp, 4.dp)
        }
        StickyModifiers.Modifier.values().forEach { modifier ->
            val label = context.getString(
                when (modifier) {
                    StickyModifiers.Modifier.CTRL -> R.string.key_row_ctrl
                    StickyModifiers.Modifier.ALT -> R.string.key_row_alt
                    StickyModifiers.Modifier.SHIFT -> R.string.key_row_shift
                },
            )
            val button = key(label, label) {
                modifiers.toggle(modifier)
                refresh()
            }
            toggles[modifier] = button
            row.addView(button)
        }
        row.addView(key(context.getString(R.string.key_row_esc), context.getString(R.string.key_row_esc)) { tap(0xFF1B) })
        row.addView(key(context.getString(R.string.key_row_tab), context.getString(R.string.key_row_tab)) { tap(0xFF09) })
        row.addView(key("←", context.getString(R.string.key_row_left)) { tap(0xFF51) })
        row.addView(key("↑", context.getString(R.string.key_row_up)) { tap(0xFF52) })
        row.addView(key("↓", context.getString(R.string.key_row_down)) { tap(0xFF54) })
        row.addView(key("→", context.getString(R.string.key_row_right)) { tap(0xFF53) })
        addView(row)
        refresh()
    }

    /** One key from the phone keyboard, wrapped in the held modifiers. */
    fun type(keysym: Int) = tap(keysym)

    /** True when a modifier is waiting for the next key. */
    fun anyHeld(): Boolean = StickyModifiers.Modifier.values().any { modifiers.isHeld(it) }

    fun reset() {
        modifiers.clear()
        refresh()
    }

    private fun tap(keysym: Int) {
        if (modifiers.press(keysym, send)) {
            refresh()
        }
    }

    private fun refresh() {
        toggles.forEach { (modifier, button) ->
            val on = modifiers.isHeld(modifier)
            button.isSelected = on
            button.backgroundTintList = ColorStateList.valueOf(if (on) Color.WHITE else 0x33FFFFFF)
            button.setTextColor(if (on) Color.BLACK else Color.WHITE)
            val label = button.text.toString()
            button.contentDescription =
                if (on) context.getString(R.string.key_row_held, label) else label
        }
    }

    private fun key(label: String, description: String, onClick: () -> Unit): Button =
        com.google.android.material.button.MaterialButton(context).apply {
            text = label
            isAllCaps = false
            textSize = 15f
            setTextColor(Color.WHITE)
            backgroundTintList = ColorStateList.valueOf(0x33FFFFFF)
            cornerRadius = 10.dp
            insetTop = 0
            insetBottom = 0
            minWidth = 48.dp
            minimumWidth = 48.dp
            minHeight = 44.dp
            minimumHeight = 44.dp
            setPadding(10.dp, 0, 10.dp, 0)
            contentDescription = description
            // The hidden text field keeps the phone keyboard; a key here must
            // not take focus from it, or the keyboard would close.
            isFocusable = false
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                44.dp,
            ).apply { marginEnd = 6.dp }
            setOnClickListener { onClick() }
        }
}
