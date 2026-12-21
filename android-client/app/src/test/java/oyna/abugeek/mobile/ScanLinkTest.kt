package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ScanLinkTest {
    @Test
    fun scanLinksAreRecognised() {
        assertTrue(ScanLink.isScanLink("oyna://p#AAAA"))
        assertTrue(ScanLink.isScanLink("https://oyna.example/p#AAAA"))
        assertFalse(ScanLink.isScanLink("oyna://192.168.1.2:5901?code=abc"))
    }

    @Test
    fun ipv4AddressesKeepTheirPort() {
        assertEquals("10.0.0.2" to 5902, ScanLink.splitAddress("10.0.0.2:5902", 5901))
        assertEquals("10.0.0.2" to 5901, ScanLink.splitAddress("10.0.0.2", 5901))
    }

    @Test
    fun bracketedIpv6AddressesAreNotCutAtTheirColons() {
        assertEquals("fe80::1" to 5902, ScanLink.splitAddress("[fe80::1]:5902", 5901))
        assertEquals("fe80::1" to 5901, ScanLink.splitAddress("[fe80::1]", 5901))
        assertEquals("fe80::1" to 5901, ScanLink.splitAddress("fe80::1", 5901))
    }

    @Test
    fun brokenAddressesAreRefused() {
        assertNull(ScanLink.splitAddress("", 5901))
        assertNull(ScanLink.splitAddress(":5901", 5901))
        assertNull(ScanLink.splitAddress("host:notaport", 5901))
        assertNull(ScanLink.splitAddress("host:70000", 5901))
        assertNull(ScanLink.splitAddress("[fe80::1", 5901))
    }
}
