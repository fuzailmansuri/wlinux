package org.wlinux.app.ui.theme

import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.graphics.Color

/** The "Look" palette (docs/ARCHITECTURE.md), shared with the compositor. */
object Wl {
    val background = Color(0xFF15171C)
    val surface = Color(0xFF20232B)
    val surface2 = Color(0xFF2A2E38)
    val text = Color(0xFFE8EAF0)
    val muted = Color(0xFF9AA0AE)
    val accent = Color(0xFF4FB3A9)
    val danger = Color(0xFFE06C75)
    val scrim = Color(0x99000000)
}

private val colors = darkColorScheme(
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
    surfaceContainerHigh = Wl.surface2,
    surfaceContainerHighest = Wl.surface2,
    outline = Wl.muted,
    outlineVariant = Wl.surface2,
    error = Wl.danger,
    onError = Wl.background,
)

/** Text and icons outside a Surface default to black: give them the palette's text colour. */
@Composable
fun WlinuxTheme(content: @Composable () -> Unit) = MaterialTheme(colorScheme = colors) {
    CompositionLocalProvider(LocalContentColor provides Wl.text, content = content)
}
