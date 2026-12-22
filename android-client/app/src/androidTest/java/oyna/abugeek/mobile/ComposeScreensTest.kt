package oyna.abugeek.mobile

import androidx.activity.compose.setContent
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performSemanticsAction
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

    private fun card(id: String, known: Boolean, mine: Boolean = false, paired: Boolean = known) = DeviceCardUi(
        id = id, name = id, status = "status", known = known, mine = mine, paired = paired, handheld = false,
        busy = false, online = true, loginWindow = false, canWake = false, removable = known,
    )

    private fun showDevices(cards: List<DeviceCardUi>, onAction: (String, DeviceAction) -> Unit) {
        ui.runOnUiThread {
            ui.activity.setContent { DevicesScreen(DevicesUi(cards), {}, {}, {}, {}, onAction) }
        }
        ui.waitForIdle()
    }

    /** §4: My Devices, then Saved, then Nearby, and a paired card offers access and removal. */
    @Test
    fun devicesAreGroupedAndCarryTheirOptions() {
        val actions = mutableListOf<Pair<String, DeviceAction>>()
        showDevices(listOf(card("Stranger", known = false), card("Friend", known = true), card("Mac", known = true, mine = true))) {
            id, action -> actions.add(id to action)
        }
        val tops = listOf(R.string.my_devices_title, R.string.saved_devices_title, R.string.devices_nearby).map {
            ui.onNodeWithText(ui.activity.getString(it)).fetchSemanticsNode().positionInRoot.y
        }
        assertEquals(tops.sorted(), tops)
        ui.onNodeWithText("Friend").performSemanticsAction(androidx.compose.ui.semantics.SemanticsActions.OnLongClick)
        ui.onNodeWithText(ui.activity.getString(R.string.card_access)).performClick()
        ui.onNodeWithText("Stranger").performClick()
        ui.runOnIdle { assertEquals(listOf("Friend" to DeviceAction.Access, "Stranger" to DeviceAction.Open), actions) }
    }

    /** An address that was only opened before has no trust record, so nothing about access is offered. */
    @Test
    fun anUnpairedCardOffersNoAccess() {
        showDevices(listOf(card("Address", known = true, paired = false))) { _, _ -> }
        ui.onNodeWithText("Address").performSemanticsAction(androidx.compose.ui.semantics.SemanticsActions.OnLongClick)
        ui.onNodeWithText(ui.activity.getString(R.string.card_remove)).assertIsDisplayed()
        ui.onNodeWithText(ui.activity.getString(R.string.card_access)).assertDoesNotExist()
        ui.onNodeWithText(ui.activity.getString(R.string.files_send)).assertDoesNotExist()
    }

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

    @Test
    fun typedKeysUseTheCodesHostsKnow() {
        fun code(key: Int, meta: Int = 0) =
            keysymFor(android.view.KeyEvent(0, 0, android.view.KeyEvent.ACTION_DOWN, key, 0, meta))
        val ctrl = android.view.KeyEvent.META_CTRL_ON or android.view.KeyEvent.META_CTRL_LEFT_ON
        val shift = android.view.KeyEvent.META_SHIFT_ON or android.view.KeyEvent.META_SHIFT_LEFT_ON
        assertEquals(0xFF0D, code(android.view.KeyEvent.KEYCODE_ENTER))
        assertEquals(0xFF0D, code(android.view.KeyEvent.KEYCODE_NUMPAD_ENTER))
        assertEquals(0xFF09, code(android.view.KeyEvent.KEYCODE_TAB))
        assertEquals(' '.code, code(android.view.KeyEvent.KEYCODE_SPACE))
        assertEquals('a'.code, code(android.view.KeyEvent.KEYCODE_A))
        assertEquals('A'.code, code(android.view.KeyEvent.KEYCODE_A, shift))
        assertEquals('c'.code, code(android.view.KeyEvent.KEYCODE_C, ctrl))
    }
}
