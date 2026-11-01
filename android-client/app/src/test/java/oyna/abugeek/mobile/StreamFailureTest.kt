package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * SEC1: a viewer must never fall back to plaintext. The transport choice is
 * pure Kotlin so it runs on the JVM without a device, a socket or JNI.
 */
class StreamFailureTest {
    @Test
    fun theRefusalMessageIsTheOneEveryViewerShows() {
        assertEquals(
            "This host is running an old, insecure version. Update it.",
            StreamFailure.HostTooOld.message,
        )
    }

    @Test
    fun noIdentityAndNoLongCodeIsRefusedRatherThanDowngraded() {
        assertEquals(
            ViewerTransport.REFUSED_HOST_TOO_OLD,
            selectViewerTransport(oneOff = false, hasPairingCode = false, hasDeviceIdentity = false),
        )
    }

    @Test
    fun aDeviceIdentityKeepsTheDeviceTlsPath() {
        assertEquals(
            ViewerTransport.DEVICE_TLS,
            selectViewerTransport(oneOff = false, hasPairingCode = false, hasDeviceIdentity = true),
        )
    }

    @Test
    fun aLongCodeKeepsThePinnedTlsPath() {
        assertEquals(
            ViewerTransport.PINNED_TLS,
            selectViewerTransport(oneOff = false, hasPairingCode = true, hasDeviceIdentity = false),
        )
        assertEquals(
            ViewerTransport.PINNED_TLS,
            selectViewerTransport(oneOff = false, hasPairingCode = true, hasDeviceIdentity = true),
        )
    }

    @Test
    fun oneOffStaysOnItsOwnTlsPath() {
        assertEquals(
            ViewerTransport.ONE_OFF_TLS,
            selectViewerTransport(oneOff = true, hasPairingCode = false, hasDeviceIdentity = true),
        )
    }
}
