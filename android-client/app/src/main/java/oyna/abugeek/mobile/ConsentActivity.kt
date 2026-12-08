package oyna.abugeek.mobile

import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.core.widget.TextViewCompat
import com.google.android.material.R as MaterialR
import com.google.android.material.button.MaterialButton
import kotlin.math.roundToInt

/**
 * F5: someone asks to see this phone's screen (§6 "Consent sheet"). A full
 * screen, never a small toast. "Allow control too" is a second, separate
 * choice that appears after ten seconds. The answer goes back to
 * [ScreenHostService], which keeps its own timeout.
 */
class ConsentActivity : ComponentActivity() {
    private val Int.dp: Int
        get() = (this * resources.displayMetrics.density).roundToInt()

    private val main = Handler(Looper.getMainLooper())
    private var id = 0
    private lateinit var controlButton: MaterialButton
    private var saveButton: MaterialButton? = null
    private lateinit var controlHint: TextView

    /** Closes the sheet when the request was answered elsewhere or timed out. */
    private val watch = object : Runnable {
        override fun run() {
            if (!ScreenHostService.isConsentPending(id)) {
                finish()
                return
            }
            main.postDelayed(this, 500)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        id = intent.getIntExtra(EXTRA_ID, 0)
        if (!ScreenHostService.isConsentPending(id)) {
            finish()
            return
        }
        setShowWhenLocked(true)
        setTurnScreenOn(true)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        val name = intent.getStringExtra(EXTRA_NAME)?.takeIf { it.isNotBlank() } ?: getString(R.string.consent_someone)
        val askedAt = intent.getLongExtra(EXTRA_ASKED_AT, SystemClock.elapsedRealtime())
        val isOneOff = intent.getBooleanExtra(EXTRA_ONE_OFF, false)

        fun text(value: String, appearance: Int, color: Int) = TextView(this).apply {
            text = value
            gravity = Gravity.CENTER
            TextViewCompat.setTextAppearance(this, appearance)
            setTextColor(color)
        }
        fun wide(top: Int = 0) = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = top }

        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(28.dp, 48.dp, 28.dp, 32.dp)
            addView(ImageView(context).apply {
                setImageResource(R.drawable.ic_console_mark)
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            }, LinearLayout.LayoutParams(56.dp, 56.dp))
            addView(text(getString(R.string.consent_title, name), MaterialR.style.TextAppearance_Material3_HeadlineMedium, ConsoleStyle.text(context)).apply {
                setPadding(0, 24.dp, 0, 16.dp)
                isAccessibilityHeading = true
            }, wide())
            // The warning line: the one sentence that stops a scam call.
            addView(text(getString(R.string.consent_warning), MaterialR.style.TextAppearance_Material3_BodyLarge, ConsoleStyle.text(context)).apply {
                setPadding(16.dp, 14.dp, 16.dp, 14.dp)
                background = android.graphics.drawable.GradientDrawable().apply {
                    cornerRadius = 16f * resources.displayMetrics.density
                    setColor(ConsoleStyle.surface(context))
                }
                setCompoundDrawablesRelativeWithIntrinsicBounds(android.R.drawable.ic_dialog_alert, 0, 0, 0)
                compoundDrawableTintList = android.content.res.ColorStateList.valueOf(WARNING)
                compoundDrawablePadding = 12.dp
                gravity = Gravity.CENTER_VERTICAL
            }, wide())
            addView(View(context), LinearLayout.LayoutParams(1, 0, 1f))
            addView(MaterialButton(context).apply {
                text = getString(R.string.consent_watch)
                ConsoleStyle.button(this, true)
                minHeight = 56.dp
                setOnClickListener { answer(ScreenHostService.ANSWER_WATCH) }
            }, wide(32.dp))
            controlButton = MaterialButton(context, null, MaterialR.attr.materialButtonOutlinedStyle).apply {
                text = getString(R.string.consent_control)
                isAllCaps = false
                minHeight = 56.dp
                visibility = View.GONE
                setOnClickListener { answer(ScreenHostService.ANSWER_CONTROL) }
            }
            addView(controlButton, wide(8.dp))
            if (isOneOff) {
                val save = MaterialButton(context, null, MaterialR.attr.materialButtonOutlinedStyle).apply {
                    text = getString(R.string.consent_save_device)
                    isAllCaps = false
                    minHeight = 56.dp
                    visibility = View.GONE
                    setOnClickListener { answer(ScreenHostService.ANSWER_REMEMBER) }
                }
                saveButton = save
                addView(save, wide(8.dp))
            }
            controlHint = text(getString(R.string.consent_control_wait), MaterialR.style.TextAppearance_Material3_BodySmall, ConsoleStyle.muted(context)).apply {
                setPadding(0, 8.dp, 0, 0)
            }
            addView(controlHint, wide())
            addView(MaterialButton(context, null, androidx.appcompat.R.attr.borderlessButtonStyle).apply {
                text = getString(R.string.consent_refuse)
                isAllCaps = false
                minHeight = 56.dp
                setOnClickListener { answer(ScreenHostService.ANSWER_REFUSE) }
            }, wide(8.dp))
        }
        val scroll = ScrollView(this).apply {
            isFillViewport = true
            setBackgroundColor(ConsoleStyle.canvas(context))
            addView(column, ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
        }
        setContentView(scroll)
        ConsoleStyle.insets(this, scroll)
        // Back means no: leaving the sheet never lets anyone in.
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() = answer(ScreenHostService.ANSWER_REFUSE)
        })
        val wait = (askedAt + ScreenHostService.CONTROL_DELAY_MS - SystemClock.elapsedRealtime()).coerceAtLeast(0)
        main.postDelayed({
            controlButton.visibility = View.VISIBLE
            saveButton?.visibility = View.VISIBLE
            controlHint.visibility = View.GONE
        }, wait)
        main.post(watch)
    }

    private fun answer(value: String) {
        ScreenHostService.answerConsent(this, id, value)
        finish()
    }

    override fun onDestroy() {
        main.removeCallbacksAndMessages(null)
        super.onDestroy()
    }

    companion object {
        const val EXTRA_ID = "consentId"
        const val EXTRA_NAME = "name"
        const val EXTRA_ASKED_AT = "askedAt"
        const val EXTRA_ONE_OFF = "oneOff"
        /** Amber, as on the Mac's warning glyph; readable on both palettes. */
        private const val WARNING = 0xFFE08A00.toInt()
    }
}
