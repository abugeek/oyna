package oyna.abugeek.mobile

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.oyna_core_ffi.PairingChoice as Tier

@RunWith(AndroidJUnit4::class)
class ComposeScreensTest {
    @get:Rule val ui = createAndroidComposeRule<OnboardingActivity>()

    @Test
    fun welcomeAndNameNavigateWithoutSaving() {
        ui.onNodeWithText(ui.activity.getString(R.string.onboarding_continue)).performScrollTo().performClick()
        ui.onNodeWithText(ui.activity.getString(R.string.onboarding_name_title)).assertIsDisplayed()
        ui.onNodeWithText(ui.activity.getString(R.string.pair_back)).performScrollTo().performClick()
        ui.onNodeWithText(ui.activity.getString(R.string.onboarding_welcome_title)).performScrollTo().assertIsDisplayed()
    }

    @Test
    fun onceDoesNotSaveThePeer() = choose(R.string.pair_once_visit, PairingChoice.Accept(Tier.ONCE))

    @Test
    fun differentCodesRejectPairing() = choose(R.string.pair_codes_differ, PairingChoice.Reject)

    private fun choose(label: Int, expected: PairingChoice) {
        val choices = mutableListOf<PairingChoice>()
        val comparison = PairingComparison("012345", byteArrayOf(1, 2, 3, 4), byteArrayOf(0, 1, 2, 3), "Test device")
        val sheet = PairingSheet(ui.activity, comparison, null) { choices.add(it) }
        sheet.show()
        try {
            val spoken = ui.activity.getString(R.string.add_code_description, "0 1 2 3 4 5")
            ui.onNodeWithContentDescription(spoken).performScrollTo().assertIsDisplayed()
            ui.onNodeWithText(ui.activity.getString(label)).performScrollTo().performClick()
            ui.runOnIdle { assertEquals(listOf(expected), choices) }
        } finally {
            sheet.finish(added = false)
            ui.waitForIdle()
        }
    }
}
