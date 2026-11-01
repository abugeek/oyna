package oyna.abugeek.mobile

/**
 * Why a viewer refused to open a session. Typed so the UI can pick a
 * translated string instead of parsing text; [message] is the exact English
 * fallback every viewer shows (plan 13 SEC1).
 */
sealed class StreamFailure {
    abstract val message: String

    data object HostTooOld : StreamFailure() {
        override val message: String get() = HOST_TOO_OLD_MESSAGE
    }

    companion object {
        const val HOST_TOO_OLD_MESSAGE = "This host is running an old, insecure version. Update it."
    }
}

/**
 * The transports a viewer may use to reach a host. There is deliberately no
 * plaintext case: a host that offers neither a device session nor a long code
 * is refused ([ViewerTransport.REFUSED_HOST_TOO_OLD]) instead of downgraded.
 */
enum class ViewerTransport {
    ONE_OFF_TLS,
    PINNED_TLS,
    DEVICE_TLS,
    REFUSED_HOST_TOO_OLD,
}

/**
 * Pure policy so the JVM unit tests can prove the decision without a device,
 * a socket or JNI.
 */
fun selectViewerTransport(
    oneOff: Boolean,
    hasPairingCode: Boolean,
    hasDeviceIdentity: Boolean,
): ViewerTransport = when {
    oneOff -> ViewerTransport.ONE_OFF_TLS
    hasPairingCode -> ViewerTransport.PINNED_TLS
    hasDeviceIdentity -> ViewerTransport.DEVICE_TLS
    else -> ViewerTransport.REFUSED_HOST_TOO_OLD
}
