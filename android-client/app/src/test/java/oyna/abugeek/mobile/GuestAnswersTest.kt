package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class GuestAnswersTest {
    @Test
    fun anAnswerCoversOneVisitAndAShortReconnect() {
        var now = 0L
        val answers = GuestAnswers(graceMs = 100) { now }
        assertNull(answers["guest"])
        answers.allow("guest", "control")
        answers.began("guest")
        now = 10_000
        assertEquals("a long visit is not cut", "control", answers["guest"])

        // The new session opens before the old one is noticed to be gone.
        answers.began("guest")
        answers.ended("guest")
        now = 20_000
        assertEquals("control", answers["guest"])

        answers.ended("guest")
        now = 20_099
        assertEquals("a short drop is not asked about", "control", answers["guest"])
        now = 20_100
        assertNull("later the owner is asked again", answers["guest"])
    }
}
