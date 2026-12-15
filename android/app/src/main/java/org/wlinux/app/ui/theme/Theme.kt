package org.wlinux.app.ui.theme

import android.content.Context
import android.content.res.Configuration
import android.graphics.drawable.ColorDrawable
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import org.wlinux.app.Native
import kotlin.concurrent.thread

/** The colours (docs/ARCHITECTURE.md, "Look"): dark or light. The compositor has the same. */
object Wl {
    var light by mutableStateOf(false)
        private set

    private fun of(dark: Long, light: Long) = Color(if (this.light) light else dark)

    val background get() = of(0xFF0C0C12, 0xFFF4F5F9)
    val surface get() = of(0xFF171A22, 0xFFFFFFFF)
    val surface2 get() = of(0xFF22252F, 0xFFE8EAF1)
    val outline get() = of(0xFF23262F, 0xFFE2E5EC)
    val text get() = of(0xFFF2F3F7, 0xFF12131A)
    val muted get() = of(0xFFA3ADC2, 0xFF5B6478)
    val accent get() = of(0xFF5AD4FC, 0xFF0369A1)
    val danger get() = of(0xFFFF6166, 0xFFC4161C)
    /** The main button of a screen, with white text. */
    val button = Color(0xFF4152CC)
    /** Icons in cards and rows. */
    val icon get() = of(0xFF8EA2F0, 0xFF4F63D6)
    val ok get() = of(0xFF22D53C, 0xFF15803D)
    val switchOn get() = of(0xFF368AEA, 0xFF2F7FE0)
    val scrim = Color(0x99000000)

    private fun prefs(context: Context) = context.getSharedPreferences("look", Context.MODE_PRIVATE)

    /** What the user chose, or else as the phone is. */
    fun load(context: Context) {
        val night = context.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK
        light = prefs(context).getBoolean("light", night == Configuration.UI_MODE_NIGHT_NO)
    }

    fun choose(context: Context, light: Boolean) {
        prefs(context).edit().putBoolean("light", light).apply()
        this.light = light
    }
}

/** For the window itself, the clock and buttons that Android draws over it, and Terminal. */
fun ComponentActivity.applyLook() {
    val clear = android.graphics.Color.TRANSPARENT
    // The second colour is for old Androids, whose buttons are always white.
    val bars = if (Wl.light) SystemBarStyle.light(clear, 0x80000000.toInt()) else SystemBarStyle.dark(clear)
    enableEdgeToEdge(bars, bars)
    window.setBackgroundDrawable(ColorDrawable(Wl.background.toArgb()))
    thread { Native.setLight(Wl.light) }
}

@Composable
private fun colors() = (if (Wl.light) lightColorScheme() else darkColorScheme()).copy(
    primary = Wl.accent,
    onPrimary = Wl.background,
    primaryContainer = Wl.surface2,
    onPrimaryContainer = Wl.text,
    secondary = Wl.accent,
    onSecondary = Wl.background,
    secondaryContainer = Wl.surface2,
    onSecondaryContainer = Wl.text,
    tertiary = Wl.accent,
    onTertiary = Wl.background,
    background = Wl.background,
    onBackground = Wl.text,
    surface = Wl.surface,
    onSurface = Wl.text,
    surfaceVariant = Wl.surface2,
    onSurfaceVariant = Wl.muted,
    surfaceContainerLowest = Wl.background,
    surfaceContainerLow = Wl.surface,
    surfaceContainer = Wl.surface,
    surfaceContainerHigh = Wl.surface,
    surfaceContainerHighest = Wl.surface2,
    outline = Wl.muted,
    outlineVariant = Wl.outline,
    error = Wl.danger,
    onError = Wl.background,
)

/** Text and icons outside a Surface default to black: give them the palette's text colour. */
@Composable
fun WlinuxTheme(content: @Composable () -> Unit) = MaterialTheme(colorScheme = colors()) {
    CompositionLocalProvider(LocalContentColor provides Wl.text, content = content)
}
