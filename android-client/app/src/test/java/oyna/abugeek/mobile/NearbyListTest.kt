package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class NearbyListTest {
    private var now = 0L
    private val list = NearbyList { now }

    private fun reply(host: String, name: String, rid: Byte, loginWindow: Boolean = false) =
        NearbyHost(NearbyList.udpKey(host, 5901), host, 5901, name, byteArrayOf(rid), loginWindow)

    @Test
    fun repliesRefreshAnEntryAndSilenceExpiresIt() {
        assertTrue(list.answered(reply("10.0.0.2", "Mac", 1, loginWindow = true)))
        assertFalse("nothing changed", list.answered(reply("10.0.0.2", "Mac", 1, loginWindow = true)))
        assertTrue("only the identity changed", list.answered(reply("10.0.0.2", "Mac", 2, loginWindow = true)))
        assertTrue(list.answered(reply("10.0.0.2", "Studio", 2)))
        val refreshed = list.all().single()
        assertEquals("Studio", refreshed.advertisedName)
        assertEquals(2.toByte(), refreshed.rid!!.single())
        assertFalse(refreshed.isLoginWindow)

        // One mDNS device, which a probe reply never replaces and silence never drops.
        val service = NearbyHost("Office", "10.0.0.3", 5901, "Office", null, false)
        assertTrue(list.answered(reply("10.0.0.3", "Probe name", 3)))
        list.resolved(service)
        assertFalse(list.answered(reply("10.0.0.3", "Probe name", 3)))

        now = NearbyList.UDP_EXPIRY_MS
        assertFalse("still within the limit", list.expire())
        list.answered(reply("10.0.0.2", "Studio", 2))
        now += NearbyList.UDP_EXPIRY_MS
        assertFalse("a reply restarts the wait", list.expire())
        now += 1
        assertTrue(list.expire())
        assertEquals(listOf(service), list.all())
        assertFalse(list.expire())
    }
}
