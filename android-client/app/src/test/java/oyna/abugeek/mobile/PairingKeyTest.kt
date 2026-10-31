package oyna.abugeek.mobile

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class PairingKeyTest {
    @Test
    fun sixDigitPinsAreRecognisedAsRemoved() {
        assertTrue(PairingKey.isRemovedPin("123456"))
        assertTrue(PairingKey.isRemovedPin("000000"))
    }

    @Test
    fun otherInputIsNotMistakenForAPin() {
        assertFalse(PairingKey.isRemovedPin("12345"))
        assertFalse(PairingKey.isRemovedPin("1234567"))
        assertFalse(PairingKey.isRemovedPin("12a456"))
        assertFalse(PairingKey.isRemovedPin(""))
    }

    @Test
    fun aPinNeverParsesIntoACredential() {
        // Checked before any Base64 decoding, so this runs on the plain JVM.
        assertTrue(PairingKey.parse("123456") == null)
        assertTrue(PairingKey.parse("  482190\n") == null)
    }
}
