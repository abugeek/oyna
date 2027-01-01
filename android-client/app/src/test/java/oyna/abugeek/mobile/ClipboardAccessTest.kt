package oyna.abugeek.mobile

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ClipboardAccessTest {
    @Test fun clipboardFollowsTheCurrentOffer() {
        val initial = StreamClient.HostFeatures()
        assertFalse(initial.canUseClipboard)
        val offered = initial.copy(clipboard = true)
        assertTrue(offered.canUseClipboard)
        assertFalse(offered.copy(viewOnly = true).canUseClipboard)
        assertFalse(offered.copy(clipboard = false).canUseClipboard)
    }
}
