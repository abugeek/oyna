package oyna.abugeek.mobile

/**
 * When the Android viewer holds the pointer, and when it lets go (plan 07 M5).
 *
 * Pointer capture is what makes a mouse feel local in a game: the cursor stops
 * at the window edge, the system's acceleration is out of the path, and the
 * deltas are the mouse's own. It is also easy to get stuck in, so the rules for
 * leaving are as much a part of this as the rules for entering.
 *
 * The state machine is here rather than in the activity so it can be tested
 * without a window: the activity only asks the view to capture and reports what
 * happened.
 */
class PointerCapture {
    /** Where the capture is. */
    enum class State {
        /** Not captured, and not asking. */
        Idle,

        /** Asked the window for the pointer; waiting for the answer. */
        Requested,

        /** The window holds the pointer. */
        Captured,

        /** The window refused, or the system took it back. */
        Denied,
    }

    var state: State = State.Idle
        private set

    /** Why the last release or refusal happened, for the message. */
    var reason: String? = null
        private set

    /** When the Escape key went down, or `null` when it is not held. */
    private var escapeDownAt: Long? = null

    /** Whether the window holds the pointer. */
    val isCaptured: Boolean get() = state == State.Captured

    /** Whether a request is in flight. */
    val isRequested: Boolean get() = state == State.Requested

    /**
     * Asks for the pointer. Returns whether the caller should call
     * `requestPointerCapture`.
     *
     * A request already in flight is not repeated: the window answers once, and
     * a second request would only race the first.
     */
    fun request(): Boolean {
        if (state == State.Requested || state == State.Captured) return false
        state = State.Requested
        reason = null
        return true
    }

    /** The window granted the request. */
    fun captured(): Boolean {
        if (state == State.Captured) return false
        state = State.Captured
        reason = null
        return true
    }

    /**
     * The window refused, or the system took the pointer back.
     *
     * A refusal is not retried automatically: the plan asks for a message with
     * the reason and the absolute mouse left in place, because a viewer that
     * kept asking would fight the person using the desktop.
     */
    fun denied(why: String): Boolean {
        if (state == State.Denied && reason == why) return false
        state = State.Denied
        reason = why
        escapeDownAt = null
        return true
    }

    /** Lets go. Returns whether anything changed. */
    fun release(why: String): Boolean {
        escapeDownAt = null
        if (state == State.Idle) return false
        state = State.Idle
        reason = why
        return true
    }

    /**
     * The window lost focus.
     *
     * A capture that outlives focus would keep the pointer away from whatever
     * the person switched to, so this always releases.
     */
    fun focusLost(): Boolean = release("focus lost")

    /**
     * Escape went down. Returns whether the hold has now passed the release
     * threshold.
     *
     * Held rather than tapped: a game uses Escape for its own menus, so a tap
     * must reach the game and only a deliberate hold takes the pointer back.
     */
    fun escapeDown(nowMs: Long): Boolean {
        if (!isCaptured) return false
        val started = escapeDownAt
        if (started == null) {
            escapeDownAt = nowMs
            return false
        }
        return nowMs - started >= ESCAPE_HOLD_MS
    }

    /** Escape came up before the threshold, so the game gets the tap. */
    fun escapeUp() {
        escapeDownAt = null
    }

    /** Whether Escape is being held. */
    val escapeHeld: Boolean get() = escapeDownAt != null

    companion object {
        /** How long Escape must be held to take the pointer back. */
        const val ESCAPE_HOLD_MS = 1_000L
    }
}
