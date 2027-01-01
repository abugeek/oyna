package oyna.abugeek.mobile

import org.junit.Assert.assertEquals
import org.junit.Test

class ForgetEverythingTest {
    @Test
    fun `a failed step is reported and the rest still run`() {
        val ran = mutableListOf<String>()
        fun step(name: String, result: () -> Boolean) = name to { ran += name; result() }

        val left = failedSteps(
            listOf(
                step("files") { false },
                step("key") { error("keystore is busy") },
                step("settings") { true },
            ),
        )

        assertEquals(listOf("files", "key", "settings"), ran)
        assertEquals(listOf("files", "key"), left)
    }
}
