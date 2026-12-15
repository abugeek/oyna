package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class StickyModifiersTest {
    private val sent = mutableListOf<Pair<Boolean, Int>>()
    private val send: (Boolean, Int) -> Unit = { down, keysym -> sent += down to keysym }

    @Test
    fun aPlainKeyIsOnePressAndRelease() {
        val modifiers = StickyModifiers()
        assertFalse(modifiers.press('a'.code, send))
        assertEquals(listOf(true to 'a'.code, false to 'a'.code), sent)
    }

    @Test
    fun ctrlWrapsTheNextKeyOnceThenLetsGo() {
        val modifiers = StickyModifiers()
        assertTrue(modifiers.toggle(StickyModifiers.Modifier.CTRL))
        assertTrue(modifiers.press('c'.code, send))
        assertEquals(
            listOf(true to 0xFFE3, true to 'c'.code, false to 'c'.code, false to 0xFFE3),
            sent,
        )
        assertFalse(modifiers.isHeld(StickyModifiers.Modifier.CTRL))
        sent.clear()
        modifiers.press('v'.code, send)
        assertEquals(listOf(true to 'v'.code, false to 'v'.code), sent)
    }

    @Test
    fun twoModifiersReleaseInReverseOrder() {
        val modifiers = StickyModifiers()
        modifiers.toggle(StickyModifiers.Modifier.CTRL)
        modifiers.toggle(StickyModifiers.Modifier.ALT)
        modifiers.press(0xFFFF, send)
        assertEquals(
            listOf(true to 0xFFE3, true to 0xFFE9, true to 0xFFFF, false to 0xFFFF, false to 0xFFE9, false to 0xFFE3),
            sent,
        )
    }

    @Test
    fun tappingAToggleTwiceTurnsItOff() {
        val modifiers = StickyModifiers()
        modifiers.toggle(StickyModifiers.Modifier.SHIFT)
        assertFalse(modifiers.toggle(StickyModifiers.Modifier.SHIFT))
        assertFalse(modifiers.press(0xFF09, send))
    }
}
