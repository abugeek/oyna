package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class UniversalClipboardTest {
    @Test fun onlyOnePublicPlainTextCopy() {
        assertFalse(shareableText("secret", true, false, false))
        assertFalse(shareableText("link", false, true, false))
        assertFalse(shareableText("echo", false, false, true))
        for (text in listOf("", "a\u0000b", "é".repeat(32768) + "x")) {
            assertFalse(shareableText(text, false, false, false))
        }
        assertTrue(shareableText("é".repeat(32768), false, false, false))
        assertTrue(shareableText("x", false, false, false))
    }

    @Test fun originSurvivesFocusButNewLocalCopyCanRepeatText() {
        assertFalse(ownCopy(false, 1uL, null))
        assertTrue(ownCopy(false, 2uL, 2uL))
        assertTrue(ownCopy(true, 3uL, 2uL))
        assertFalse(ownCopy(false, 4uL, 2uL))
    }

    @Test fun liveNoticeAge() {
        assertEquals(R.string.copy_now, clipboardAge(59999uL))
        assertEquals(R.string.copy_minute, clipboardAge(60000uL))
        assertEquals(R.string.copy_minute, clipboardAge(119999uL))
    }
}
