package dev.mast.app.ui

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.ExperimentalTextApi
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontVariation
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import dev.mast.app.R

/**
 * Mast's colours, named for what they are used for. Sea colours: the page is
 * sailcloth, usage is the tide, a rule that is holding is brass, and
 * something stopped is a flare.
 */
@Immutable
data class MastColors(
    val page: Color,
    val ink: Color,
    val fog: Color,
    val line: Color,
    val tide: Color,
    val tideSoft: Color,
    val brass: Color,
    val brassSoft: Color,
    val flare: Color,
)

private val LightColors = MastColors(
    page = Color(0xFFEEF2F0),
    ink = Color(0xFF10262D),
    fog = Color(0xFF586C72),
    line = Color(0xFFD0D9D6),
    tide = Color(0xFF0C6B76),
    tideSoft = Color(0xFFBFDCDD),
    brass = Color(0xFF94680F),
    brassSoft = Color(0xFFE9DDBD),
    flare = Color(0xFFB03A2A),
)

private val DarkColors = MastColors(
    page = Color(0xFF0E2128),
    ink = Color(0xFFE3ECEA),
    fog = Color(0xFF8DA2A6),
    line = Color(0xFF24393F),
    tide = Color(0xFF5CC3CB),
    tideSoft = Color(0xFF1D4A52),
    brass = Color(0xFFE3B556),
    brassSoft = Color(0xFF4A3D1C),
    flare = Color(0xFFF18E7B),
)

private val LocalMastColors = staticCompositionLocalOf { LightColors }

val colors: MastColors
    @Composable get() = LocalMastColors.current

/**
 * One typeface throughout, Bricolage Grotesque, using its width axis for the
 * two voices: full width for reading, condensed for the large figures, which
 * are drawn like the draught marks on a hull.
 */
@OptIn(ExperimentalTextApi::class)
private fun bricolage(weight: Int, width: Float, opticalSize: Float) = Font(
    R.font.bricolage_grotesque,
    weight = FontWeight(weight),
    variationSettings = FontVariation.Settings(
        FontVariation.weight(weight),
        FontVariation.width(width),
        FontVariation.Setting("opsz", opticalSize),
    ),
)

private val Reading = FontFamily(listOf(400, 500, 600, 700).map { bricolage(it, 100f, 14f) })
private val Heading = FontFamily(listOf(500, 600, 700).map { bricolage(it, 88f, 36f) })
private val Figures = FontFamily(listOf(600, 700).map { bricolage(it, 75f, 96f) })

private const val TABULAR = "tnum"

object MastType {
    /** The day's total and the block screen's countdown. */
    val figure = TextStyle(
        fontFamily = Figures, fontWeight = FontWeight(700), fontSize = 84.sp, lineHeight = 84.sp,
        letterSpacing = (-0.02).em, fontFeatureSettings = TABULAR,
    )
    val figureUnit = TextStyle(
        fontFamily = Figures, fontWeight = FontWeight(600), fontSize = 34.sp, lineHeight = 84.sp,
    )
    val headline = TextStyle(
        fontFamily = Heading, fontWeight = FontWeight(600), fontSize = 32.sp, lineHeight = 38.sp,
        letterSpacing = (-0.01).em,
    )
    val title = TextStyle(fontFamily = Heading, fontWeight = FontWeight(600), fontSize = 22.sp, lineHeight = 28.sp)

    /** A rule read out as a sentence. */
    val sentence = TextStyle(fontFamily = Reading, fontWeight = FontWeight(500), fontSize = 20.sp, lineHeight = 29.sp)
    val body = TextStyle(fontFamily = Reading, fontWeight = FontWeight(400), fontSize = 16.sp, lineHeight = 24.sp)
    val strong = body.copy(fontWeight = FontWeight(600))
    val small = TextStyle(fontFamily = Reading, fontWeight = FontWeight(400), fontSize = 14.sp, lineHeight = 20.sp)
    val label = TextStyle(fontFamily = Reading, fontWeight = FontWeight(600), fontSize = 14.sp, lineHeight = 20.sp)
    val number = body.copy(fontFeatureSettings = TABULAR)
    val tick = TextStyle(fontFamily = Reading, fontWeight = FontWeight(500), fontSize = 11.sp, fontFeatureSettings = TABULAR)
}

@Composable
fun MastTheme(dark: Boolean = isSystemInDarkTheme(), content: @Composable () -> Unit) {
    val mast = if (dark) DarkColors else LightColors
    // Material components (text fields, switches, the time picker) take their colours from here.
    val scheme = if (dark) {
        darkColorScheme(
            primary = mast.tide, onPrimary = mast.page, primaryContainer = mast.tideSoft, onPrimaryContainer = mast.ink,
            secondary = mast.brass, onSecondary = mast.page, secondaryContainer = mast.tideSoft, onSecondaryContainer = mast.ink,
            tertiary = mast.brass, tertiaryContainer = mast.brassSoft, onTertiaryContainer = mast.ink,
            background = mast.page, onBackground = mast.ink, surface = mast.page, onSurface = mast.ink,
            surfaceVariant = mast.line, onSurfaceVariant = mast.fog, outline = mast.fog, outlineVariant = mast.line,
            surfaceContainer = Color(0xFF142B33), surfaceContainerHigh = Color(0xFF183139), surfaceContainerHighest = Color(0xFF1D3840),
            surfaceContainerLow = Color(0xFF11262D), error = mast.flare,
        )
    } else {
        lightColorScheme(
            primary = mast.tide, onPrimary = Color.White, primaryContainer = mast.tideSoft, onPrimaryContainer = mast.ink,
            secondary = mast.brass, onSecondary = Color.White, secondaryContainer = mast.tideSoft, onSecondaryContainer = mast.ink,
            tertiary = mast.brass, tertiaryContainer = mast.brassSoft, onTertiaryContainer = mast.ink,
            background = mast.page, onBackground = mast.ink, surface = mast.page, onSurface = mast.ink,
            surfaceVariant = mast.line, onSurfaceVariant = mast.fog, outline = mast.fog, outlineVariant = mast.line,
            surfaceContainer = Color(0xFFE4EAE8), surfaceContainerHigh = Color(0xFFDEE5E3), surfaceContainerHighest = Color(0xFFD8E0DD),
            surfaceContainerLow = Color(0xFFE9EEEC), error = mast.flare,
        )
    }
    val typography = Typography().run {
        copy(
            bodyLarge = MastType.body, bodyMedium = MastType.small, bodySmall = MastType.small,
            titleLarge = MastType.title, titleMedium = MastType.strong, titleSmall = MastType.label,
            labelLarge = MastType.label, labelMedium = MastType.label, labelSmall = MastType.tick,
            headlineSmall = MastType.title, headlineMedium = MastType.headline,
            displayLarge = displayLarge.copy(fontFamily = Figures), displayMedium = displayMedium.copy(fontFamily = Figures),
            displaySmall = displaySmall.copy(fontFamily = Figures),
        )
    }
    CompositionLocalProvider(LocalMastColors provides mast) {
        MaterialTheme(colorScheme = scheme, typography = typography, content = content)
    }
}
