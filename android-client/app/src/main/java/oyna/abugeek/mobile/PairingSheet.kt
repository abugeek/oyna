package oyna.abugeek.mobile

import android.app.Activity
import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.ViewGroup
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import uniffi.oyna_core_ffi.PairingChoice as FfiPairingChoice

/**
 * F2: both screens show the same six digits and four emblems (§6 "Pairing
 * sheet"). The same sheet serves both directions: this phone adding a device
 * (the session) and a device adding this phone (the screen host).
 *
 * After any answer but No the sheet stays up and waits; the caller ends it
 * with [finish], which plays the bloom on success. Every method is safe to
 * call from any thread.
 */
class PairingSheet(
    private val activity: Activity,
    private val comparison: PairingComparison,
    fallbackName: String?,
    /** Set where leaving is safe (the viewer): adds Cancel while it waits for the other device. */
    private val onCancel: (() -> Unit)? = null,
    private val onChoice: (PairingChoice) -> Unit,
) {
    private val main = Handler(Looper.getMainLooper())
    /** Null when the other device has not said its name yet (it does once pairing finishes). */
    private val name: String? = comparison.peerName.ifBlank { fallbackName.orEmpty() }.takeIf { it.isNotBlank() }

    private fun named(withName: Int, unknown: Int): String =
        name?.let { activity.getString(withName, it) } ?: activity.getString(unknown)
    private lateinit var dialog: androidx.activity.ComponentDialog
    private enum class Page { Compare, Options, Type, Show, Waiting, Done }
    private var page by mutableStateOf(Page.Compare)
    private var resultTitle = ""
    private var resultHint: String? = null
    private var answered = false
    private var finished = false

    private val digits: String = comparison.digits.let {
        if (it.length == 6) "${it.substring(0, 3)}\u00A0${it.substring(3)}" else it
    }

    fun show() = main.post {
        if (activity.isFinishing || activity.isDestroyed) {
            answer(PairingChoice.Reject)
            return@post
        }
        if (finished) return@post
        dialog = androidx.activity.ComponentDialog(activity)
        dialog.requestWindowFeature(android.view.Window.FEATURE_NO_TITLE)
        dialog.setCancelable(false)
        dialog.window?.apply {
            setGravity(Gravity.BOTTOM)
            setBackgroundDrawableResource(android.R.color.transparent)
            setSoftInputMode(android.view.WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
        }
        dialog.setContentView(androidx.compose.ui.platform.ComposeView(activity).apply {
            setContent { OynaComposeTheme { Sheet() } }
        })
        dialog.show()
        dialog.window?.setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
    }

    /**
     * Ends the sheet: a bloom when the device was added (or let in just this
     * once), a plain close otherwise.
     */
    fun finish(
        added: Boolean,
        once: Boolean = false,
        downgradedFromMine: Boolean = false,
    ) = main.post {
        if (finished) return@post
        finished = true
        if (!::dialog.isInitialized || !dialog.isShowing) return@post
        if (!added && !once) {
            dismiss()
            return@post
        }
        activity.window.decorView.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
        resultTitle = if (once) named(R.string.pair_once_done, R.string.pair_once_done_unknown)
            else named(R.string.pair_added, R.string.pair_added_unknown)
        resultHint = when {
            once -> activity.getString(R.string.add_once_hint)
            downgradedFromMine -> activity.getString(R.string.pair_downgraded_from_mine)
            else -> null
        }
        page = Page.Done
        main.postDelayed({ dismiss() }, if (downgradedFromMine) 1800 else 900)
    }

    private fun dismiss() {
        if (::dialog.isInitialized && dialog.isShowing && !activity.isDestroyed) dialog.dismiss()
    }

    private fun answer(choice: PairingChoice) {
        if (answered) return
        answered = true
        onChoice(choice)
    }

    @Composable
    private fun Code() {
        val description = activity.getString(R.string.add_code_description, comparison.digits.toCharArray().joinToString(" "))
        val scale = remember { androidx.compose.animation.core.Animatable(1f) }
        LaunchedEffect(page) {
            if (page == Page.Done && android.animation.ValueAnimator.areAnimatorsEnabled()) {
                scale.animateTo(1.06f, androidx.compose.animation.core.tween(160))
                scale.animateTo(1f, androidx.compose.animation.core.tween(220))
            }
        }
        Card(Modifier.fillMaxWidth().graphicsLayer { scaleX = scale.value; scaleY = scale.value }) {
            Column(Modifier.fillMaxWidth().padding(12.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                androidx.compose.foundation.text.BasicText(
                    digits, Modifier.clearAndSetSemantics { contentDescription = description },
                    style = MaterialTheme.typography.displayLarge.copy(color = MaterialTheme.colorScheme.primary,
                        fontFamily = androidx.compose.ui.text.font.FontFamily(androidx.compose.ui.text.font.Font(R.font.onest_semibold))),
                    autoSize = androidx.compose.foundation.text.TextAutoSize.StepBased(12.sp, 52.sp),
                    maxLines = 1,
                )
                EmblemSlots(comparison.shapes.map { it.toInt() }, comparison.colors.map { it.toInt() })
            }
        }
    }

    @Composable
    private fun Sheet() {
        key(page) {
            Column(Modifier.widthIn(max = 680.dp).fillMaxWidth().imePadding()
                .verticalScroll(rememberScrollState()).padding(24.dp),
                horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(10.dp)) {
                when (page) {
                    Page.Compare -> {
                        Heading(named(R.string.add_title, R.string.pair_title_unknown))
                        Text(stringResource(R.string.add_message))
                        Code()
                        Text(stringResource(R.string.add_same), style = MaterialTheme.typography.titleMedium)
                        Text(named(R.string.pair_is_yours, R.string.pair_is_yours_unknown))
                        Text(stringResource(R.string.pair_is_yours_hint))
                        if (comparison.myDevicesCount >= comparison.myDevicesSoftCap) {
                            Text(stringResource(R.string.pair_my_devices_soft_cap, comparison.myDevicesCount))
                        }
                        fun accept(tier: FfiPairingChoice) {
                            activity.window.decorView.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
                            page = Page.Waiting
                            answer(PairingChoice.Accept(tier))
                        }
                        Action(R.string.pair_yes_mine, true) { accept(FfiPairingChoice.MINE) }
                        Action(R.string.pair_no_save) { accept(FfiPairingChoice.SAVE) }
                        Action(R.string.pair_once_visit) { accept(FfiPairingChoice.ONCE) }
                        Text(stringResource(R.string.add_once_hint), style = MaterialTheme.typography.bodySmall)
                        TextButton({
                            finished = true
                            answer(PairingChoice.Reject)
                            dismiss()
                        }) { Text(stringResource(R.string.pair_codes_differ), color = MaterialTheme.colorScheme.error) }
                        Action(R.string.pair_cant_see) { page = Page.Options }
                    }
                    Page.Options -> {
                        Heading(stringResource(R.string.pair_cant_see))
                        Text(named(R.string.pair_cant_see_message, R.string.pair_cant_see_unknown))
                        Action(R.string.pair_type_option) { page = Page.Type }
                        Action(R.string.pair_show_option) {
                            page = Page.Show
                            answer(PairingChoice.ShowOnly)
                        }
                        Action(R.string.pair_back) { page = Page.Compare }
                    }
                    Page.Type -> {
                        var code by remember { mutableStateOf("") }
                        Heading(stringResource(R.string.add_type_title))
                        Text(named(R.string.add_type_message, R.string.pair_type_unknown))
                        OutlinedTextField(code, { code = it.filter { c -> c in '0'..'9' }.take(6) },
                            label = { Text(stringResource(R.string.add_type_hint)) }, singleLine = true,
                            keyboardOptions = androidx.compose.foundation.text.KeyboardOptions(
                                keyboardType = androidx.compose.ui.text.input.KeyboardType.Number))
                        Action(R.string.add_type_confirm, true, code.length == 6) {
                            page = Page.Waiting
                            answer(PairingChoice.EnterCode(code))
                        }
                        Action(R.string.pair_back) { page = Page.Compare }
                    }
                    Page.Show, Page.Waiting -> {
                        if (page == Page.Show) {
                            Heading(named(R.string.pair_show_title, R.string.pair_show_unknown))
                            Code()
                        } else Heading(named(R.string.add_title, R.string.pair_title_unknown))
                        CircularProgressIndicator()
                        Text(named(R.string.add_waiting, R.string.pair_waiting_unknown))
                        onCancel?.let { cancel ->
                            TextButton({
                                finished = true
                                dismiss()
                                cancel()
                            }) { Text(stringResource(android.R.string.cancel)) }
                        }
                    }
                    Page.Done -> {
                        Heading(resultTitle)
                        resultHint?.let { Text(it) }
                        Code()
                    }
                }
            }
        }
    }
}
