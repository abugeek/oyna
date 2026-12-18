package oyna.abugeek.mobile

import android.app.Activity
import android.content.Context
import android.content.res.ColorStateList
import android.view.View
import com.google.android.material.button.MaterialButton as Button
import android.widget.TextView
import androidx.core.widget.TextViewCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowCompat

/** Shared semantic palette. Native widgets retain their press, focus, and accessibility behavior. */
object ConsoleStyle {
    fun canvas(context: Context) = context.getColor(R.color.console_canvas)
    fun surface(context: Context) = context.getColor(R.color.console_surface)
    fun text(context: Context) = context.getColor(R.color.console_text)
    fun muted(context: Context) = context.getColor(R.color.console_muted)
    fun accent(context: Context) = context.getColor(R.color.console_accent)
    fun error(context: Context) = context.getColor(R.color.m3_error)
    /** Ganch ivory: onboarding and empty screens only. */
    fun ivory(context: Context) = context.getColor(R.color.brand_ivory)
    /** Corner radius of device cards and sheets, in dp (radius.card in the shared tokens). */
    const val CARD_RADIUS_DP = 20f
    /** Corner radius of smaller panels inside a screen, in dp (radius.panel in the shared tokens). */
    const val PANEL_RADIUS_DP = 12f
    fun cardRadius(context: Context) = CARD_RADIUS_DP * context.resources.displayMetrics.density
    fun panelRadius(context: Context) = PANEL_RADIUS_DP * context.resources.displayMetrics.density
    fun button(button: Button, primary: Boolean = false) {
        button.isAllCaps = false
        button.minHeight = (48 * button.resources.displayMetrics.density).toInt()
        button.minWidth = (48 * button.resources.displayMetrics.density).toInt()
        TextViewCompat.setTextAppearance(button, com.google.android.material.R.style.TextAppearance_Material3_LabelLarge)
        button.backgroundTintList = ColorStateList.valueOf(if (primary) accent(button.context) else surface(button.context))
        button.setTextColor(button.context.getColor(if (primary) R.color.console_on_accent else R.color.console_text))
    }
    fun type(view: TextView, heading: Boolean = false) {
        TextViewCompat.setTextAppearance(view, if (heading) R.style.TextAppearance_Oyna_HeadlineSmall else com.google.android.material.R.style.TextAppearance_Material3_BodyLarge)
    }
    fun insets(activity: Activity, view: View) {
        WindowCompat.setDecorFitsSystemWindows(activity.window, false)
        ViewCompat.setOnApplyWindowInsetsListener(view) { target, insets ->
            val safe = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout() or WindowInsetsCompat.Type.ime())
            target.setPadding(safe.left, safe.top, safe.right, safe.bottom)
            insets
        }
        ViewCompat.requestApplyInsets(view)
    }
}

