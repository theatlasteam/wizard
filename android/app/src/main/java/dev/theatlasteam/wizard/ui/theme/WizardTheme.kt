package dev.theatlasteam.wizard.ui.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp

object WizardColors {
    val Page = Color(0xFF0D0E12)
    val Surface = Color(0xFF13151B)
    val SurfaceVariant = Color(0xFF1A1D26)
    val SurfaceElevated = Color(0xFF212531)
    val Border = Color(0xFF252A36)
    val BorderSubtle = Color(0xFF1D212C)
    val AccentFill = Color(0xFF1B74D8)
    val Accent = Color(0xFF3898F5)
    val AccentTint = Color(0x293898F5)
    val BezelPebble = Color(0xFF1E2A3C)
    val BezelRim = Color(0xFF8A99AC)
    val TextPrimary = Color(0xFFE8ECF4)
    val TextMuted = Color(0xFF9BA5B8)
    val TextFaint = Color(0xFF687387)
    val Success = Color(0xFF3FD07A)
    val Warning = Color(0xFFF5B73B)
    val Danger = Color(0xFFF25C66)
}

val WizardMono: FontFamily = FontFamily.Monospace

private val WizardDarkColorScheme = darkColorScheme(
    primary = WizardColors.Accent,
    onPrimary = Color.White,
    primaryContainer = WizardColors.AccentFill,
    onPrimaryContainer = Color.White,
    secondary = WizardColors.TextMuted,
    onSecondary = WizardColors.Page,
    secondaryContainer = WizardColors.SurfaceElevated,
    onSecondaryContainer = WizardColors.TextPrimary,
    tertiary = WizardColors.Success,
    onTertiary = WizardColors.Page,
    background = WizardColors.Page,
    onBackground = WizardColors.TextPrimary,
    surface = WizardColors.Surface,
    onSurface = WizardColors.TextPrimary,
    surfaceVariant = WizardColors.SurfaceVariant,
    onSurfaceVariant = WizardColors.TextMuted,
    surfaceContainerLowest = WizardColors.Page,
    surfaceContainerLow = WizardColors.Surface,
    surfaceContainer = WizardColors.Surface,
    surfaceContainerHigh = WizardColors.SurfaceVariant,
    surfaceContainerHighest = WizardColors.SurfaceElevated,
    outline = WizardColors.Border,
    outlineVariant = WizardColors.BorderSubtle,
    error = WizardColors.Danger,
    onError = Color.White,
)

private val WizardTypography = Typography(
    headlineSmall = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.SemiBold,
        fontSize = 20.sp,
        lineHeight = 26.sp,
        letterSpacing = (-0.2).sp,
        color = WizardColors.TextPrimary,
    ),
    titleMedium = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.SemiBold,
        fontSize = 15.sp,
        lineHeight = 20.sp,
        letterSpacing = (-0.1).sp,
        color = WizardColors.TextPrimary,
    ),
    titleSmall = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.SemiBold,
        fontSize = 13.sp,
        lineHeight = 18.sp,
        color = WizardColors.TextPrimary,
    ),
    bodyMedium = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Normal,
        fontSize = 13.sp,
        lineHeight = 18.sp,
        color = WizardColors.TextPrimary,
    ),
    bodySmall = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Normal,
        fontSize = 12.sp,
        lineHeight = 16.sp,
        color = WizardColors.TextMuted,
    ),
    labelLarge = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Medium,
        fontSize = 13.sp,
        lineHeight = 18.sp,
        color = WizardColors.TextPrimary,
    ),
    labelMedium = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Medium,
        fontSize = 11.sp,
        lineHeight = 14.sp,
        letterSpacing = 0.2.sp,
        color = WizardColors.TextMuted,
    ),
    labelSmall = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Medium,
        fontSize = 10.sp,
        lineHeight = 13.sp,
        letterSpacing = 0.4.sp,
        color = WizardColors.TextFaint,
    ),
)

@Composable
fun WizardTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = WizardDarkColorScheme,
        typography = WizardTypography,
        content = content,
    )
}
