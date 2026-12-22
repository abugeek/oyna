package oyna.abugeek.mobile

import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.activity.compose.setContent
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.unit.dp

/**
 * F5: someone asks to see this phone's screen (§6 "Consent sheet"). A full
 * screen, never a small toast. "Allow control too" is a second, separate
 * choice that appears after ten seconds. The answer goes back to
 * [ScreenHostService], which keeps its own timeout.
 */
class ConsentActivity : ComponentActivity() {
    private val main = Handler(Looper.getMainLooper())
    private var id = 0
    private var controlReady by mutableStateOf(false)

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

        setContent {
            OynaComposeTheme {
                Box(Modifier.safeDrawingPadding()) {
                    Form {
                        Image(painterResource(R.drawable.ic_console_mark), null, Modifier.size(56.dp).align(Alignment.CenterHorizontally))
                        Heading(getString(R.string.consent_title, name))
                        Card {
                            Text(getString(R.string.consent_warning), Modifier.padding(16.dp), color = MaterialTheme.colorScheme.error)
                        }
                        Action(R.string.consent_watch, true) { answer(ScreenHostService.ANSWER_WATCH) }
                        if (controlReady) {
                            Action(R.string.consent_control) { answer(ScreenHostService.ANSWER_CONTROL) }
                            if (isOneOff) Action(R.string.consent_save_device) { answer(ScreenHostService.ANSWER_REMEMBER) }
                        } else Text(getString(R.string.consent_control_wait))
                        Action(R.string.consent_refuse) { answer(ScreenHostService.ANSWER_REFUSE) }
                    }
                }
            }
        }
        // Back means no: leaving the sheet never lets anyone in.
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() = answer(ScreenHostService.ANSWER_REFUSE)
        })
        val wait = (askedAt + ScreenHostService.CONTROL_DELAY_MS - SystemClock.elapsedRealtime()).coerceAtLeast(0)
        main.postDelayed({ controlReady = true }, wait)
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
    }
}
