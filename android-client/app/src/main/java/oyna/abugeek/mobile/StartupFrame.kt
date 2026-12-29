package oyna.abugeek.mobile

/**
 * Keep only one independently decodable picture per active encoder. A delta
 * makes it a preview only, since the next delta depends on pictures we skipped.
 * The sharing service serializes access under its client lock.
 */
internal class StartupFrame<T : Any> {
    var preview: T? = null
        private set
    var current: T? = null
        private set

    fun keyframe(frame: T) {
        preview = frame
        current = frame
    }

    fun delta() {
        current = null
    }

    fun clear() {
        preview = null
        current = null
    }
}
