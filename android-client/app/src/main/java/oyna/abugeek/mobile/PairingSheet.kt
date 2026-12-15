package oyna.abugeek.mobile

import android.app.Activity
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.text.InputFilter
import android.text.InputType
import android.util.TypedValue
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.View
import android.view.ViewGroup
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import androidx.core.view.doOnLayout
import androidx.core.widget.TextViewCompat
import com.google.android.material.R as MaterialR
import com.google.android.material.bottomsheet.BottomSheetBehavior
import com.google.android.material.bottomsheet.BottomSheetDialog
import com.google.android.material.button.MaterialButton
import com.google.android.material.card.MaterialCardView
import com.google.android.material.checkbox.MaterialCheckBox
import com.google.android.material.progressindicator.CircularProgressIndicator
import com.google.android.material.textfield.TextInputEditText
import uniffi.oyna_core_ffi.PairingChoice as FfiPairingChoice
import kotlin.math.roundToInt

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
    private val onChoice: (PairingChoice) -> Unit,
) {
    private val Int.dp: Int
        get() = (this * activity.resources.displayMetrics.density).roundToInt()

    private val main = Handler(Looper.getMainLooper())
    /** Null when the other device has not said its name yet (it does once pairing finishes). */
    private val name: String? = comparison.peerName.ifBlank { fallbackName.orEmpty() }.takeIf { it.isNotBlank() }

    private fun named(withName: Int, unknown: Int): String =
        name?.let { activity.getString(withName, it) } ?: activity.getString(unknown)
    // Views are made on the main thread in show(); the host asks from a network thread.
    private lateinit var dialog: BottomSheetDialog
    private lateinit var column: LinearLayout
    private var codeCard: View? = null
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
        dialog = BottomSheetDialog(activity)
        column = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(24.dp, 16.dp, 24.dp, 28.dp)
        }
        dialog.setCancelable(false)
        dialog.setCanceledOnTouchOutside(false)
        dialog.behavior.state = BottomSheetBehavior.STATE_EXPANDED
        dialog.behavior.skipCollapsed = true
        dialog.behavior.isDraggable = false
        val scroll = androidx.core.widget.NestedScrollView(activity).apply {
            addView(column, ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
        }
        dialog.setContentView(scroll)
        compare()
        dialog.show()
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
        column.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
        when {
            once -> header(
                named(R.string.pair_once_done, R.string.pair_once_done_unknown),
                activity.getString(R.string.add_once_hint),
            )
            downgradedFromMine -> header(
                named(R.string.pair_added, R.string.pair_added_unknown),
                activity.getString(R.string.pair_downgraded_from_mine),
            )
            else -> header(named(R.string.pair_added, R.string.pair_added_unknown), null)
        }
        // Only the header and the code stay for the bloom.
        val card = codeCard
        for (index in column.childCount - 1 downTo 0) {
            val child = column.getChildAt(index)
            if (child !== card && child.tag != HEADER) column.removeViewAt(index)
        }
        val lingerMs = if (downgradedFromMine) 1400L else 350L
        if (reduceMotion() || card == null) {
            // Reduce motion: a 150 ms crossfade instead of the spring (§6 motion).
            column.animate().alpha(0f).setDuration(150).setStartDelay(if (downgradedFromMine) 1400L else 500L).withEndAction { dismiss() }.start()
            return@post
        }
        // Bloom: the code card swells and settles, then the sheet fades.
        card.animate().scaleX(1.08f).scaleY(1.08f).setDuration(160).withEndAction {
            card.animate().scaleX(1f).scaleY(1f).setDuration(220).withEndAction {
                column.animate().alpha(0f).setDuration(200).setStartDelay(lingerMs).withEndAction { dismiss() }.start()
            }.start()
        }.start()
    }

    private fun dismiss() {
        if (::dialog.isInitialized && dialog.isShowing && !activity.isDestroyed) dialog.dismiss()
    }

    private fun answer(choice: PairingChoice) {
        if (answered) return
        answered = true
        onChoice(choice)
    }

    private fun reduceMotion(): Boolean =
        Settings.Global.getFloat(activity.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f

    // MARK: States

    /** Compare: the code, the emblems, tier choices, No and Yes. */
    private fun compare() {
        column.removeAllViews()
        header(named(R.string.add_title, R.string.pair_title_unknown), activity.getString(R.string.add_message))
        column.addView(code())
        column.addView(text(activity.getString(R.string.add_same), MaterialR.style.TextAppearance_Material3_TitleMedium, ConsoleStyle.text(activity)).apply {
            setPadding(0, 20.dp, 0, 12.dp)
        })
        lateinit var primaryButton: MaterialButton
        val ownDeviceCheck = MaterialCheckBox(activity).apply {
            text = activity.getString(R.string.pair_my_own_device)
            setTextColor(ConsoleStyle.text(activity))
            setOnCheckedChangeListener { _, checked ->
                primaryButton.text = activity.getString(
                    if (checked) R.string.pair_add_to_mine else R.string.pair_save_device,
                )
            }
        }
        // Stacked, with primary action on top: side by side, each button got half
        // the width and long translations wrapped mid-word.
        column.addView(LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            primaryButton = MaterialButton(activity).apply {
                text = activity.getString(R.string.pair_save_device)
                ConsoleStyle.button(this, true)
                minHeight = 56.dp
                setOnClickListener {
                    performHapticFeedback(HapticFeedbackConstants.CONFIRM)
                    val tier = if (ownDeviceCheck.isChecked) FfiPairingChoice.MINE else FfiPairingChoice.SAVE
                    answer(PairingChoice.Accept(tier))
                    waiting(named(R.string.add_waiting, R.string.pair_waiting_unknown))
                }
            }
            addView(primaryButton, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
            addView(MaterialButton(activity, null, MaterialR.attr.materialButtonOutlinedStyle).apply {
                text = activity.getString(R.string.add_once)
                isAllCaps = false
                minHeight = 56.dp
                setOnClickListener {
                    performHapticFeedback(HapticFeedbackConstants.CONFIRM)
                    answer(PairingChoice.Accept(FfiPairingChoice.ONCE))
                    waiting(named(R.string.add_waiting, R.string.pair_waiting_unknown))
                }
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = 10.dp })
            addView(ownDeviceCheck, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = 8.dp })
            addView(TextView(activity).apply {
                text = activity.getString(R.string.pair_my_own_device_hint)
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodySmall)
                setTextColor(ConsoleStyle.muted(activity))
                setPadding(32.dp, 0, 8.dp, 4.dp)
            })
            if (comparison.myDevicesCount >= comparison.myDevicesSoftCap) {
                addView(TextView(activity).apply {
                    text = activity.getString(R.string.pair_my_devices_soft_cap, comparison.myDevicesCount)
                    TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodySmall)
                    setTextColor(0xFFE08A00.toInt())
                    setPadding(32.dp, 4.dp, 8.dp, 4.dp)
                })
            }
            addView(MaterialButton(activity, null, MaterialR.attr.materialButtonOutlinedStyle).apply {
                text = activity.getString(R.string.add_no)
                isAllCaps = false
                minHeight = 56.dp
                setOnClickListener {
                    answer(PairingChoice.Reject)
                    finished = true
                    dismiss()
                }
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = 10.dp })
        }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
        column.addView(text(activity.getString(R.string.add_once_hint), MaterialR.style.TextAppearance_Material3_BodyMedium, ConsoleStyle.muted(activity)).apply {
            gravity = Gravity.CENTER
            setPadding(0, 12.dp, 0, 0)
        })
        column.addView(MaterialButton(activity, null, androidx.appcompat.R.attr.borderlessButtonStyle).apply {
            text = activity.getString(R.string.pair_cant_see)
            isAllCaps = false
            setOnClickListener { cantSee() }
        })
    }

    /** "Can't see the other screen?": type the other code here, or show this one to type there. */
    private fun cantSee() {
        column.removeAllViews()
        header(activity.getString(R.string.pair_cant_see), named(R.string.pair_cant_see_message, R.string.pair_cant_see_unknown))
        fun option(label: Int, onClick: () -> Unit) = MaterialButton(activity, null, MaterialR.attr.materialButtonOutlinedStyle).apply {
            text = activity.getString(label)
            isAllCaps = false
            minHeight = 56.dp
            setOnClickListener { onClick() }
        }
        column.addView(option(R.string.pair_type_option) { typeCode() }, wide(8.dp))
        column.addView(option(R.string.pair_show_option) {
            answer(PairingChoice.ShowOnly)
            showing()
        }, wide(8.dp))
        column.addView(MaterialButton(activity, null, androidx.appcompat.R.attr.borderlessButtonStyle).apply {
            text = activity.getString(R.string.pair_back)
            isAllCaps = false
            setOnClickListener { compare() }
        })
    }

    private fun typeCode() {
        column.removeAllViews()
        header(activity.getString(R.string.add_type_title), named(R.string.add_type_message, R.string.pair_type_unknown))
        val field = TextInputEditText(activity).apply {
            inputType = InputType.TYPE_CLASS_NUMBER
            filters = arrayOf(InputFilter.LengthFilter(6))
            textSize = 40f
            gravity = Gravity.CENTER
            letterSpacing = 0.2f
            contentDescription = activity.getString(R.string.add_type_title)
        }
        column.addView(field, wide(16.dp))
        column.addView(MaterialButton(activity).apply {
            text = activity.getString(R.string.add_type_confirm)
            ConsoleStyle.button(this, true)
            minHeight = 56.dp
            setOnClickListener {
                val typed = field.text.toString().trim()
                if (typed.length != 6) {
                    field.error = named(R.string.add_type_message, R.string.pair_type_unknown)
                    return@setOnClickListener
                }
                answer(PairingChoice.EnterCode(typed))
                waiting(named(R.string.add_waiting, R.string.pair_waiting_unknown))
            }
        }, wide(16.dp))
        column.addView(MaterialButton(activity, null, androidx.appcompat.R.attr.borderlessButtonStyle).apply {
            text = activity.getString(R.string.pair_back)
            isAllCaps = false
            setOnClickListener { compare() }
        })
        field.requestFocus()
    }

    /** Show only: the code stays up until it is typed on the other device. */
    private fun showing() {
        column.removeAllViews()
        header(named(R.string.pair_show_title, R.string.pair_show_unknown), null)
        column.addView(code())
        column.addView(progress(named(R.string.add_waiting, R.string.pair_waiting_unknown)))
    }

    private fun waiting(message: String) {
        column.removeAllViews()
        header(named(R.string.add_title, R.string.pair_title_unknown), null)
        column.addView(code())
        column.addView(progress(message))
    }

    // MARK: Pieces

    private fun header(title: String, subtitle: String?) {
        val existing = column.findViewWithTag<LinearLayout>(HEADER)
        val block = existing ?: LinearLayout(activity).apply {
            tag = HEADER
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            column.addView(this, 0)
        }
        block.removeAllViews()
        block.addView(ImageView(activity).apply {
            setImageResource(R.drawable.ic_console_mark)
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        }, LinearLayout.LayoutParams(40.dp, 40.dp))
        block.addView(text(title, MaterialR.style.TextAppearance_Material3_HeadlineSmall, ConsoleStyle.text(activity)).apply {
            setPadding(0, 12.dp, 0, 4.dp)
            isAccessibilityHeading = true
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        })
        if (subtitle != null) block.addView(text(subtitle, MaterialR.style.TextAppearance_Material3_BodyLarge, ConsoleStyle.muted(activity)))
    }

    private fun code(): View = MaterialCardView(activity).apply {
        radius = 28f * activity.resources.displayMetrics.density
        cardElevation = 0f
        strokeWidth = 0
        setCardBackgroundColor(ConsoleStyle.surface(activity))
        // Full width so the code TextView has a bounded box: inside a
        // WRAP_CONTENT card the text view measures without a width limit and
        // maxLines=1 then silently clips the tail digits on high-density
        // screens (density 540 showed only "714 0" of "714 054").
        layoutParams = LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.MATCH_PARENT,
            LinearLayout.LayoutParams.WRAP_CONTENT,
        ).apply { topMargin = 20.dp }
        addView(LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            setPadding(28.dp, 20.dp, 28.dp, 20.dp)
            addView(TextView(activity).apply {
                text = digits
                maxLines = 1
                // 52 sp semibold on every platform (native-experience.md type table).
                textSize = 52f
                typeface = android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL)
                letterSpacing = 0.08f
                fontFeatureSettings = "tnum"
                setTextColor(ConsoleStyle.accent(activity))
                gravity = Gravity.CENTER
                // One-line fit measured with the view's own paint after
                // layout: with fontScale 1.3 at density 540 the fixed 46 sp
                // code ran past the card and maxLines=1 clipped the tail
                // digits ("279 205" showed as "279 20"). Shrink to fit
                // instead; 24 sp floor keeps the code readable.
                doOnLayout { view ->
                    val codeView = view as TextView
                    val available = (codeView.width - codeView.paddingLeft - codeView.paddingRight)
                        .coerceAtLeast(1)
                        .toFloat()
                    val raw = codeView.paint.measureText(digits)
                    if (raw > available) {
                        val floorPx = 24f * activity.resources.displayMetrics.scaledDensity
                        val shrunkPx = codeView.textSize * available / raw * 0.98f
                        codeView.setTextSize(TypedValue.COMPLEX_UNIT_PX, maxOf(floorPx, shrunkPx))
                    }
                }
                contentDescription = activity.getString(R.string.add_code_description, comparison.digits.toCharArray().joinToString(" "))
            }, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT))
            // Vector shapes, not Unicode: the same seed looks the same on every platform.
            addView(EmblemSlotsView(activity, comparison.shapes.map { it.toInt() }, comparison.colors.map { it.toInt() }).apply {
                layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply {
                    gravity = Gravity.CENTER
                    topMargin = 8.dp
                }
            })
        })
        codeCard = this
    }

    private fun progress(message: String): View = LinearLayout(activity).apply {
        gravity = Gravity.CENTER
        setPadding(0, 24.dp, 0, 8.dp)
        accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        addView(CircularProgressIndicator(activity).apply {
            isIndeterminate = true
            indicatorSize = 20.dp
            setIndicatorColor(ConsoleStyle.accent(activity))
        })
        addView(text(message, MaterialR.style.TextAppearance_Material3_BodyLarge, ConsoleStyle.muted(activity)).apply { setPadding(10.dp, 0, 0, 0) })
    }

    private fun text(value: String, appearance: Int, color: Int) = TextView(activity).apply {
        text = value
        gravity = Gravity.CENTER
        TextViewCompat.setTextAppearance(this, appearance)
        setTextColor(color)
    }

    private fun wide(top: Int) = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = top }

    private companion object {
        const val HEADER = "header"
    }
}
