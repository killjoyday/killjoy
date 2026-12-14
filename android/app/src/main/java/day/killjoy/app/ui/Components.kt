package day.killjoy.app.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import day.killjoy.app.platform.Apps
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

val Gutter = 24.dp
val Corner = RoundedCornerShape(12.dp)

/**
 * A page: an optional way back and title, then scrolling content inside the
 * gutters. A screen that swaps the page out for a while, and wants to come back
 * to the same place, keeps the [scrollState] itself.
 */
@Composable
fun Page(
    title: String? = null,
    onBack: (() -> Unit)? = null,
    scroll: Boolean = true,
    scrollState: ScrollState = rememberScrollState(),
    header: (@Composable ColumnScope.() -> Unit)? = null,
    footer: (@Composable ColumnScope.() -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    Column(Modifier.fillMaxSize()) {
        if (onBack != null) {
            Text(
                "Back",
                style = KilljoyType.label,
                color = colors.ink,
                textDecoration = TextDecoration.Underline,
                modifier = Modifier
                    .padding(start = Gutter - 12.dp, top = 4.dp)
                    .clip(Corner)
                    .clickable(role = Role.Button, onClick = onBack)
                    .padding(horizontal = 12.dp, vertical = 12.dp),
            )
        }
        if (header != null) {
            // Stays put while the content below scrolls under it.
            Column(Modifier.padding(horizontal = Gutter).padding(bottom = 14.dp), content = header)
            Divider()
        }
        val body = Modifier
            .weight(1f)
            .fillMaxWidth()
            .then(if (scroll) Modifier.verticalScroll(scrollState) else Modifier)
            .padding(horizontal = Gutter)
        Column(body) {
            if (title != null) {
                Text(
                    title,
                    style = KilljoyType.headline,
                    color = colors.ink,
                    modifier = Modifier.semantics { heading() }.padding(top = if (onBack != null) 4.dp else 20.dp, bottom = 20.dp),
                )
            }
            content()
            if (scroll) Spacer(Modifier.height(32.dp))
        }
        if (footer != null) {
            Column(Modifier.padding(horizontal = Gutter).padding(top = 12.dp, bottom = 16.dp), content = footer)
        }
    }
}

/** The heading over a group of rows. */
@Composable
fun Heading(text: String, modifier: Modifier = Modifier) {
    Text(text, style = KilljoyType.title, color = colors.ink, modifier = modifier.semantics { heading() }.padding(top = 28.dp, bottom = 10.dp))
}

@Composable
fun Quiet(text: String, modifier: Modifier = Modifier) {
    Text(text, style = KilljoyType.small, color = colors.soft, modifier = modifier)
}

/**
 * A rule's holding state, marked with a `sun` fill behind the state word like a
 * highlighter. Text on `sun` is always night ink (`#17102B`) in both themes.
 */
@Composable
fun HoldingTag(text: String, modifier: Modifier = Modifier, style: TextStyle = KilljoyType.small) {
    Box(
        modifier
            .background(colors.sun, RoundedCornerShape(4.dp))
            .padding(horizontal = 6.dp, vertical = 2.dp),
    ) {
        Text(text, style = style.copy(fontWeight = FontWeight(600)), color = Night)
    }
}

/** An error message on the `pink-soft` ground. */
@Composable
fun ErrorText(text: String, modifier: Modifier = Modifier) {
    Box(
        modifier.semantics { liveRegion = LiveRegionMode.Polite }
            .fillMaxWidth()
            .background(colors.pinkSoft, RoundedCornerShape(8.dp))
            .padding(horizontal = 12.dp, vertical = 8.dp),
    ) {
        Text(text, style = KilljoyType.small, color = colors.pink)
    }
}

/**
 * The Killjoy mark (the Stamp): a filled disc with a sad face, drawn from the
 * `BIG` geometry in `scripts/icons.mjs` on a 32-unit grid.
 */
@Composable
fun Stamp(size: Dp, modifier: Modifier = Modifier, disc: Color = colors.sun, face: Color = Night) {
    Canvas(modifier.size(size)) {
        val s = this.size.minDimension / 32f
        drawCircle(disc, radius = 14f * s, center = Offset(16f * s, 16f * s))
        drawCircle(face, radius = 1.95f * s, center = Offset(11.2f * s, 13.2f * s))
        drawCircle(face, radius = 1.95f * s, center = Offset(20.8f * s, 13.2f * s))
        // Arc of radius 6.6 from (10.8, 22.2) to (21.2, 22.2), centre below at (16, 26.2645).
        val mr = 6.6f
        val cy = 22.2f + kotlin.math.sqrt(mr * mr - 5.2f * 5.2f)
        drawArc(
            color = face,
            startAngle = 218.012f,
            sweepAngle = 103.976f,
            useCenter = false,
            topLeft = Offset((16f - mr) * s, (cy - mr) * s),
            size = Size(2f * mr * s, 2f * mr * s),
            style = Stroke(width = 2.6f * s, cap = StrokeCap.Round),
        )
    }
}

@Composable
fun Divider() {
    Box(Modifier.fillMaxWidth().height(1.dp).background(colors.line))
}

/** The main action on a page. */
@Composable
fun PrimaryButton(text: String, modifier: Modifier = Modifier, enabled: Boolean = true, onClick: () -> Unit) {
    Box(
        modifier
            .fillMaxWidth()
            .heightIn(min = 54.dp)
            .clip(Corner)
            .background(if (enabled) colors.ink else colors.line)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .padding(horizontal = 20.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(text, style = KilljoyType.strong, color = if (enabled) colors.page else colors.soft)
    }
}

@Composable
fun TextAction(text: String, modifier: Modifier = Modifier, color: Color = colors.ink, onClick: () -> Unit) {
    Text(
        text,
        style = KilljoyType.label,
        color = color,
        textDecoration = TextDecoration.Underline,
        modifier = modifier
            .clip(Corner)
            .clickable(role = Role.Button, onClick = onClick)
            .padding(vertical = 12.dp),
    )
}

/**
 * A button that has to be held down to work, for commitments that can't be
 * undone at once. The fill shows how far through the hold is. A screen
 * reader activates it with a plain double-tap. [text] starts "Hold to …";
 * the rest is the action TalkBack names.
 */
@Composable
fun HoldButton(text: String, modifier: Modifier = Modifier, enabled: Boolean = true, onDone: () -> Unit) {
    val progress = remember { Animatable(0f) }
    val scope = rememberCoroutineScope()
    val haptics = LocalHapticFeedback.current
    val done by rememberUpdatedState(onDone)
    val fill = colors.sun
    val base = if (enabled) colors.ink else colors.line
    Box(
        modifier
            .fillMaxWidth()
            .heightIn(min = 54.dp)
            .clip(Corner)
            .background(base)
            .drawBehind { drawRect(fill, size = Size(size.width * progress.value, size.height)) }
            // One node, so TalkBack reads it as a button with its words. A
            // double-tap does what the hold does ("Double-tap to give them
            // up"): the screen before it already asked, and a held gesture
            // is hard to make through a screen reader.
            .clearAndSetSemantics {
                role = Role.Button
                contentDescription = text
                if (enabled) {
                    onClick(label = text.removePrefix("Hold to ")) { done(); true }
                } else {
                    disabled()
                }
            }
            .pointerInput(enabled) {
                if (!enabled) return@pointerInput
                detectTapGestures(onPress = {
                    val filling = scope.launch {
                        progress.animateTo(1f, tween(HOLD_MS, easing = LinearEasing))
                        haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                        done()
                    }
                    tryAwaitRelease()
                    filling.cancel()
                    scope.launch { progress.animateTo(0f, tween(180)) }
                })
            },
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text,
            style = KilljoyType.strong,
            color = if (enabled) colors.page else colors.soft,
            modifier = Modifier.padding(horizontal = 20.dp),
        )
        if (enabled && progress.value > 0f) {
            Box(
                Modifier
                    .fillMaxWidth()
                    .drawWithContent {
                        clipRect(right = size.width * progress.value) { this@drawWithContent.drawContent() }
                    }
                    .padding(horizontal = 20.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(text, style = KilljoyType.strong, color = Night)
            }
        }
    }
}

private const val HOLD_MS = 1100

/** One choice among a few, such as a number of minutes or a day of the week. */
@Composable
fun Chip(
    text: String,
    selected: Boolean,
    modifier: Modifier = Modifier,
    compact: Boolean = false,
    // What TalkBack says, when [text] is cut short, such as "Mo" for Monday.
    spoken: String? = null,
    // One of several that can be chosen together, so TalkBack says "checkbox", not "radio button".
    multiple: Boolean = false,
    onClick: () -> Unit,
) {
    val shape = RoundedCornerShape(10.dp)
    Box(
        modifier
            .defaultMinSize(minWidth = 44.dp, minHeight = 40.dp)
            .clip(shape)
            .then(if (selected) Modifier.background(colors.ink) else Modifier.border(1.dp, colors.line, shape))
            .then(
                if (multiple) Modifier.toggleable(value = selected, role = Role.Checkbox, onValueChange = { onClick() })
                else Modifier.selectable(selected = selected, role = Role.RadioButton, onClick = onClick),
            )
            // One node with no children, so Android gives it the role's class and TalkBack names the role.
            .clearAndSetSemantics { contentDescription = spoken ?: text }
            .padding(horizontal = if (compact) 2.dp else 14.dp, vertical = 8.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text,
            style = KilljoyType.label,
            color = if (selected) colors.page else colors.ink,
            maxLines = 1,
        )
    }
}

/** A row of chips that wraps onto more lines when it runs out of width. */
@OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
@Composable
fun ChipRow(modifier: Modifier = Modifier, content: @Composable () -> Unit) {
    androidx.compose.foundation.layout.FlowRow(
        modifier = modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) { content() }
}

/** A number with minus and plus beside it. */
@Composable
fun Stepper(value: Int, range: IntRange, step: (Int) -> Int = { 1 }, label: (Int) -> String, onChange: (Int) -> Unit) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        StepButton("−", "Less", value > range.first) { onChange((value - step(value - 1)).coerceIn(range)) }
        Text(label(value), style = KilljoyType.title, color = colors.ink, textAlign = TextAlign.Center, modifier = Modifier.defaultMinSize(minWidth = 120.dp))
        StepButton("+", "More", value < range.last) { onChange((value + step(value)).coerceIn(range)) }
    }
}

@Composable
private fun StepButton(sign: String, description: String, enabled: Boolean, onClick: () -> Unit) {
    val shape = RoundedCornerShape(10.dp)
    Box(
        Modifier
            .size(48.dp)
            .clip(shape)
            .border(1.dp, colors.line, shape)
            .clickable(enabled = enabled, onClickLabel = description, role = Role.Button, onClick = onClick)
            // TalkBack says "Less" or "More", not the sign.
            .semantics { contentDescription = description },
        contentAlignment = Alignment.Center,
    ) {
        Text(sign, style = KilljoyType.title, color = if (enabled) colors.ink else colors.line, modifier = Modifier.clearAndSetSemantics {})
    }
}

/** One of a set of exclusive options, with a line saying what it means. */
@Composable
fun Option(title: String, detail: String, selected: Boolean, onClick: () -> Unit, extra: (@Composable () -> Unit)? = null) {
    // Only the title row is the radio button. The option's own controls sit
    // outside it, so TalkBack doesn't read their text as part of its label.
    Column(Modifier.fillMaxWidth().padding(vertical = 10.dp)) {
        Row(
            Modifier
                .fillMaxWidth()
                .clip(Corner)
                .selectable(selected = selected, role = Role.RadioButton, onClick = onClick)
                // A node with no children gets the radio button's class, so TalkBack names the role.
                .clearAndSetSemantics { contentDescription = "$title, $detail" },
            horizontalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            val ring = if (selected) colors.ink else colors.soft
            Box(Modifier.padding(top = 3.dp).size(18.dp).border(2.dp, ring, CircleShape), contentAlignment = Alignment.Center) {
                if (selected) Box(Modifier.size(8.dp).background(colors.ink, CircleShape))
            }
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(title, style = KilljoyType.strong, color = colors.ink)
                Quiet(detail)
            }
        }
        if (selected && extra != null) Box(Modifier.padding(start = 32.dp, top = 12.dp)) { extra() }
    }
}

/** A thin line showing how much of a limit is used. */
@Composable
fun Meter(fraction: Float, modifier: Modifier = Modifier, color: Color = colors.ink) {
    val track = colors.line
    Box(
        modifier.fillMaxWidth().height(4.dp).drawBehind {
            val radius = androidx.compose.ui.geometry.CornerRadius(size.height / 2)
            drawRoundRect(track, cornerRadius = radius)
            drawRoundRect(color, size = Size(size.width * fraction.coerceIn(0f, 1f), size.height), cornerRadius = radius)
        },
    )
}

@Composable
fun AppIcon(app: String, size: Dp = 36.dp, modifier: Modifier = Modifier) {
    val context = LocalContext.current
    val bitmap by produceState<androidx.compose.ui.graphics.ImageBitmap?>(null, app) {
        value = withContext(Dispatchers.Default) { Apps.icon(context, app)?.asImageBitmap() }
    }
    val image = bitmap
    if (image != null) {
        Image(image, contentDescription = null, modifier = modifier.size(size))
    } else {
        Box(modifier.size(size).background(colors.line, CircleShape), contentAlignment = Alignment.Center) {
            Text(
                Apps.label(context, app).take(1).uppercase(),
                style = KilljoyType.label,
                color = colors.soft,
                modifier = Modifier.clearAndSetSemantics {},
            )
        }
    }
}

/** An app's icon and name, with something trailing: a time, a tick, nothing. */
@Composable
fun AppRow(
    app: String,
    modifier: Modifier = Modifier,
    detail: String? = null,
    onClick: (() -> Unit)? = null,
    trailing: @Composable () -> Unit = {},
) {
    val context = LocalContext.current
    Row(
        modifier
            .fillMaxWidth()
            .then(if (onClick != null) Modifier.clip(Corner).clickable(role = Role.Button, onClick = onClick) else Modifier)
            .padding(vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        AppIcon(app)
        Column(Modifier.weight(1f)) {
            Text(Apps.label(context, app), style = KilljoyType.body, color = colors.ink, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (detail != null) Quiet(detail)
        }
        trailing()
    }
}

/** A label and its value on one line, read out together by TalkBack. */
@Composable
fun Fact(label: String, value: String, valueColor: Color = colors.soft) {
    Row(
        Modifier.fillMaxWidth().semantics(mergeDescendants = true) {}.padding(vertical = 7.dp),
        horizontalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Text(label, style = KilljoyType.body, color = colors.ink, modifier = Modifier.weight(1f))
        Text(value, style = KilljoyType.number, color = valueColor, textAlign = TextAlign.End, modifier = Modifier.weight(1.4f))
    }
}

/** The current time, updated every [periodMs], for screens that show live state. */
@Composable
fun rememberNow(periodMs: Long = 1_000): Long {
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(periodMs) {
        while (true) {
            delay(periodMs)
            now = System.currentTimeMillis()
        }
    }
    return now
}

/**
 * Something read from the core off the main thread, and read again every
 * [periodMs] and whenever a key changes.
 */
@Composable
fun <T> rememberPolled(periodMs: Long, vararg keys: Any?, read: (now: Long) -> T): T? {
    val reader by rememberUpdatedState(read)
    val state = produceState<T?>(null, *keys) {
        while (true) {
            value = withContext(Dispatchers.Default) { reader(System.currentTimeMillis()) }
            delay(periodMs)
        }
    }
    return state.value
}

@Composable
fun Gap(height: Dp) = Spacer(Modifier.height(height))
