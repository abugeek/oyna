package oyna.abugeek.mobile

import android.content.Context
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.res.colorResource
import androidx.compose.ui.unit.dp

/** Semantic colors shared by the Compose screens and streaming overlays. */
object ConsoleStyle {
    /** Corner radius of device cards and sheets, in dp (radius.card in the shared tokens). */
    const val CARD_RADIUS_DP = 20f
    /** Corner radius of smaller panels inside a screen, in dp (radius.panel in the shared tokens). */
    const val PANEL_RADIUS_DP = 12f
    fun canvas(context: Context) = context.getColor(R.color.console_canvas)
    fun accent(context: Context) = context.getColor(R.color.console_accent)
    /** Ganch ivory: onboarding and empty screens only. */
    fun ivory(context: Context) = context.getColor(R.color.brand_ivory)
}

/** Use the same generated Firuza roles as the window theme in both modes. */
@Composable
internal fun OynaComposeTheme(content: @Composable () -> Unit) {
    val base = if (isSystemInDarkTheme()) darkColorScheme() else lightColorScheme()
    val scheme = base.copy(
        primary = colorResource(R.color.m3_primary),
        onPrimary = colorResource(R.color.m3_on_primary),
        primaryContainer = colorResource(R.color.m3_primary_container),
        onPrimaryContainer = colorResource(R.color.m3_on_primary_container),
        secondary = colorResource(R.color.m3_secondary),
        onSecondary = colorResource(R.color.m3_on_secondary),
        secondaryContainer = colorResource(R.color.m3_secondary_container),
        onSecondaryContainer = colorResource(R.color.m3_on_secondary_container),
        tertiary = colorResource(R.color.m3_tertiary),
        onTertiary = colorResource(R.color.m3_on_tertiary),
        tertiaryContainer = colorResource(R.color.m3_tertiary_container),
        onTertiaryContainer = colorResource(R.color.m3_on_tertiary_container),
        error = colorResource(R.color.m3_error),
        onError = colorResource(R.color.m3_on_error),
        errorContainer = colorResource(R.color.m3_error_container),
        onErrorContainer = colorResource(R.color.m3_on_error_container),
        background = colorResource(R.color.m3_background),
        onBackground = colorResource(R.color.m3_on_background),
        surface = colorResource(R.color.m3_surface),
        onSurface = colorResource(R.color.m3_on_surface),
        surfaceVariant = colorResource(R.color.m3_surface_variant),
        onSurfaceVariant = colorResource(R.color.m3_on_surface_variant),
        outline = colorResource(R.color.m3_outline),
        outlineVariant = colorResource(R.color.m3_outline_variant),
        inverseSurface = colorResource(R.color.m3_inverse_surface),
        inverseOnSurface = colorResource(R.color.m3_inverse_on_surface),
        inversePrimary = colorResource(R.color.m3_inverse_primary),
        surfaceDim = colorResource(R.color.m3_surface_dim),
        surfaceBright = colorResource(R.color.m3_surface_bright),
        surfaceContainerLowest = colorResource(R.color.m3_surface_container_lowest),
        surfaceContainerLow = colorResource(R.color.m3_surface_container_low),
        surfaceContainer = colorResource(R.color.m3_surface_container),
        surfaceContainerHigh = colorResource(R.color.m3_surface_container_high),
        surfaceContainerHighest = colorResource(R.color.m3_surface_container_highest),
    )
    val shapes = MaterialTheme.shapes.copy(
        medium = RoundedCornerShape(ConsoleStyle.PANEL_RADIUS_DP.dp),
        large = RoundedCornerShape(ConsoleStyle.CARD_RADIUS_DP.dp),
    )
    MaterialTheme(colorScheme = scheme, shapes = shapes) {
        Surface(content = content)
    }
}
