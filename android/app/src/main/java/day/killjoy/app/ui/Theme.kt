package day.killjoy.app.ui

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
import day.killjoy.app.R

/**
 * Night ink (`#17102B`): the colour of text on a `sun` fill in both themes,
 * and of the Stamp's face on a `sun` disc.
 */
val Night = Color(0xFF17102B)

/**
 * Killjoy's colours, named for what they are used for: ink on paper by day and
 * paper on night after dark, with `sun` as a fill for holding rules and `pink`
 * for now, errors, and removals.
 */
@Immutable
data class KilljoyColors(
    val page: Color,
    val ink: Color,
    val soft: Color,
    val line: Color,
    val lineStrong: Color,
    val wash: Color,
    val sun: Color,
    val sunSoft: Color,
    val pink: Color,
    val pinkSoft: Color,
)

private val LightColors = KilljoyColors(
    page = Color(0xFFF3EAD3),
    ink = Color(0xFF17102B),
    soft = Color(0xFF6F6650),
    line = Color(0xFFD3C6A2),
    lineStrong = Color(0xFFBFB18A),
    wash = Color(0xFFE9DFC3),
    sun = Color(0xFFFFD60A),
    sunSoft = Color(0xFFFBE98A),
    pink = Color(0xFFC81E64),
    pinkSoft = Color(0xFFF7D3DF),
)

private val DarkColors = KilljoyColors(
    page = Color(0xFF17102B),
    ink = Color(0xFFF3EAD3),
    soft = Color(0xFFA79FC4),
    line = Color(0xFF3A2F5E),
    lineStrong = Color(0xFF4D4178),
    wash = Color(0xFF261C44),
    sun = Color(0xFFFFD60A),
    sunSoft = Color(0xFF4D4212),
    pink = Color(0xFFFF5C9D),
    pinkSoft = Color(0xFF4A1C33),
)

private val LocalKilljoyColors = staticCompositionLocalOf { LightColors }

val colors: KilljoyColors
    @Composable get() = LocalKilljoyColors.current

/**
 * One typeface throughout, Bricolage Grotesque, using its width axis for the
 * two voices: full width for reading, condensed for headings and large figures.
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

object KilljoyType {
    /** The lowercase wordmark: Bricolage Grotesque 700, width 88%, tracking -0.035em. */
    val wordmark = TextStyle(
        fontFamily = Heading, fontWeight = FontWeight(700), fontSize = 64.sp, lineHeight = 68.sp,
        letterSpacing = (-0.035).em,
    )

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
fun KilljoyTheme(dark: Boolean = isSystemInDarkTheme(), content: @Composable () -> Unit) {
    val killjoy = if (dark) DarkColors else LightColors
    // Material components (text fields, switches, the time picker) take their colours from here.
    val scheme = if (dark) {
        darkColorScheme(
            primary = killjoy.ink, onPrimary = killjoy.page, primaryContainer = killjoy.wash, onPrimaryContainer = killjoy.ink,
            secondary = killjoy.ink, onSecondary = killjoy.page, secondaryContainer = killjoy.wash, onSecondaryContainer = killjoy.ink,
            tertiary = killjoy.sun, onTertiary = Night, tertiaryContainer = killjoy.sunSoft, onTertiaryContainer = killjoy.ink,
            background = killjoy.page, onBackground = killjoy.ink, surface = killjoy.page, onSurface = killjoy.ink,
            surfaceVariant = killjoy.wash, onSurfaceVariant = killjoy.soft, outline = killjoy.lineStrong, outlineVariant = killjoy.line,
            surfaceContainer = killjoy.wash, surfaceContainerHigh = Color(0xFF2E2350), surfaceContainerHighest = killjoy.line,
            surfaceContainerLow = Color(0xFF1E1537), error = killjoy.pink, onError = Night,
            errorContainer = killjoy.pinkSoft, onErrorContainer = killjoy.ink,
        )
    } else {
        lightColorScheme(
            primary = killjoy.ink, onPrimary = killjoy.page, primaryContainer = killjoy.wash, onPrimaryContainer = killjoy.ink,
            secondary = killjoy.ink, onSecondary = killjoy.page, secondaryContainer = killjoy.wash, onSecondaryContainer = killjoy.ink,
            tertiary = killjoy.sun, onTertiary = Night, tertiaryContainer = killjoy.sunSoft, onTertiaryContainer = killjoy.ink,
            background = killjoy.page, onBackground = killjoy.ink, surface = killjoy.page, onSurface = killjoy.ink,
            surfaceVariant = killjoy.wash, onSurfaceVariant = killjoy.soft, outline = killjoy.lineStrong, outlineVariant = killjoy.line,
            surfaceContainer = killjoy.wash, surfaceContainerHigh = Color(0xFFE2D6B6), surfaceContainerHighest = killjoy.line,
            surfaceContainerLow = Color(0xFFEEE5CB), error = killjoy.pink, onError = Color.White,
            errorContainer = killjoy.pinkSoft, onErrorContainer = killjoy.ink,
        )
    }
    val typography = Typography().run {
        copy(
            bodyLarge = KilljoyType.body, bodyMedium = KilljoyType.small, bodySmall = KilljoyType.small,
            titleLarge = KilljoyType.title, titleMedium = KilljoyType.strong, titleSmall = KilljoyType.label,
            labelLarge = KilljoyType.label, labelMedium = KilljoyType.label, labelSmall = KilljoyType.tick,
            headlineSmall = KilljoyType.title, headlineMedium = KilljoyType.headline,
            displayLarge = displayLarge.copy(fontFamily = Figures), displayMedium = displayMedium.copy(fontFamily = Figures),
            displaySmall = displaySmall.copy(fontFamily = Figures),
        )
    }
    CompositionLocalProvider(LocalKilljoyColors provides killjoy) {
        MaterialTheme(colorScheme = scheme, typography = typography, content = content)
    }
}
