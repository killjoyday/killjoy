package day.killjoy.app.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import java.time.Instant
import java.time.ZoneId
import java.time.format.TextStyle
import java.util.Locale
import uniffi.killjoy_ffi.DayStats
import uniffi.killjoy_ffi.DayTotal
import uniffi.killjoy_ffi.RuleView

/** A stretch of the day a rule covers, as fractions of the day from its start. */
data class Band(val from: Float, val to: Float)

private const val DAY_MINUTES = 1440

/**
 * Where scheduled and timed blocks fall in the day that starts at
 * [dayStart]. This only draws what a rule's hours are; whether a rule
 * holds is always the core's answer.
 */
fun bands(rules: List<RuleView>, dayStart: Long, dayEnd: Long): List<Band> {
    val zone = ZoneId.systemDefault()
    val start = Instant.ofEpochMilli(dayStart).atZone(zone)
    val date = start.toLocalDate()
    // The day's first minute, counted from midnight of its date (04:00 is 240).
    val first = start.hour * 60 + start.minute
    val out = mutableListOf<Band>()
    fun add(fromMinute: Int, toMinute: Int) {
        val from = maxOf(fromMinute, first)
        val to = minOf(toMinute, first + DAY_MINUTES)
        if (to > from) out += Band((from - first) / DAY_MINUTES.toFloat(), (to - first) / DAY_MINUTES.toFloat())
    }
    for (rule in rules) {
        val draft = rule.draft
        // A rule waiting to be accepted doesn't count, so it has no hours to show.
        if (draft.allow || rule.awaitingAcceptance || rule.retiringAt?.let { it <= dayStart } == true) continue
        val until = draft.until
        if (until != null) {
            val length = (dayEnd - dayStart).toFloat()
            val from = (maxOf(rule.addedAt, dayStart) - dayStart) / length
            val to = (minOf(until, dayEnd) - dayStart) / length
            if (to > from) out += Band(from, to)
            continue
        }
        for (schedule in draft.schedules) {
            val startMinute = schedule.start.toInt()
            val endMinute = schedule.end.toInt().let { if (it > startMinute) it else it + DAY_MINUTES }
            // A window that started yesterday can run into this day, and one that starts after midnight belongs to tomorrow's date.
            for (offset in -1..1) {
                val weekday = date.plusDays(offset.toLong()).dayOfWeek.value
                if (schedule.days.isNotEmpty() && weekday.toByte() !in schedule.days) continue
                add(offset * DAY_MINUTES + startMinute, offset * DAY_MINUTES + endMinute)
            }
        }
    }
    return out
}

/**
 * The day as a line from 04:00 to 04:00. Bars show how much of each hour
 * was spent on the phone (a full bar is the whole hour), the sun strip
 * under the ruler shows when rules hold, and the mark is now (pink unless
 * something else on the screen already carries pink).
 */
@Composable
fun DayLine(day: DayStats, bands: List<Band>, now: Long?, modifier: Modifier = Modifier, highlightNow: Boolean = true) {
    val measurer = rememberTextMeasurer()
    val ink = colors.ink
    val wash = colors.wash
    val line = colors.line
    val soft = colors.soft
    val sun = colors.sun
    val nowColor = if (highlightNow) colors.pink else colors.ink
    val tickStyle = KilljoyType.tick.copy(color = soft)
    val firstHour = remember(day.start) { Instant.ofEpochMilli(day.start).atZone(ZoneId.systemDefault()).hour }
    val summary = "Daily usage chart, ${duration(day.totalSeconds.toLong())} total."
    // The strip for rule hours is only given room when there is something to draw in it.
    Canvas(modifier.fillMaxWidth().height(if (bands.isEmpty()) 124.dp else 142.dp).semantics { contentDescription = summary }) {
        val barsHeight = 96.dp.toPx()
        val rulerY = barsHeight + 6.dp.toPx()
        val slot = size.width / 24f
        val gap = 2.dp.toPx()
        val radius = CornerRadius(2.dp.toPx())
        val nowAt = now?.let { ((it - day.start).toFloat() / (day.end - day.start)).coerceIn(0f, 1f) }

        // Half-hour guide, so a bar's height can be read.
        drawLine(line, Offset(0f, barsHeight / 2), Offset(size.width, barsHeight / 2), 1.dp.toPx())
        val guide = measurer.measure("30 min", tickStyle)
        drawText(guide, topLeft = Offset(size.width - guide.size.width, barsHeight / 2 - guide.size.height - 2.dp.toPx()))
        day.hours.forEachIndexed { hour, seconds ->
            val left = hour * slot + gap / 2
            val width = slot - gap
            val height = barsHeight * (seconds.toFloat() / 3600f).coerceIn(0f, 1f)
            val upcoming = nowAt != null && hour / 24f >= nowAt
            if (!upcoming) drawRoundRect(wash, Offset(left, barsHeight - 2.dp.toPx()), Size(width, 2.dp.toPx()))
            if (height > 0f) {
                drawRoundRect(ink, Offset(left, barsHeight - maxOf(height, 3.dp.toPx())), Size(width, maxOf(height, 3.dp.toPx())), radius)
            }
        }

        // The ruler: a tick an hour, a longer one every four.
        drawLine(soft, Offset(0f, rulerY), Offset(size.width, rulerY), 1.dp.toPx())
        for (hour in 0..24) {
            val x = (hour * slot).coerceIn(0.5f, size.width - 0.5f)
            val long = hour % 4 == 0
            drawLine(soft, Offset(x, rulerY), Offset(x, rulerY + if (long) 7.dp.toPx() else 4.dp.toPx()), 1.dp.toPx())
            if (long && hour < 24) {
                val label = "%02d".format((firstHour + hour) % 24)
                drawText(measurer, label, Offset(x + 3.dp.toPx(), rulerY + 9.dp.toPx()), tickStyle)
            }
        }

        val bandY = rulerY + 28.dp.toPx()
        for (band in bands) {
            drawRoundRect(
                sun,
                Offset(band.from * size.width, bandY),
                Size(maxOf((band.to - band.from) * size.width, 3.dp.toPx()), 5.dp.toPx()),
                CornerRadius(2.5.dp.toPx()),
            )
        }
        if (nowAt != null) {
            val x = nowAt * size.width
            drawLine(nowColor, Offset(x, 0f), Offset(x, if (bands.isEmpty()) rulerY + 7.dp.toPx() else bandY + 5.dp.toPx()), 1.5.dp.toPx())
        }
    }
}

/** A bar a day, to compare days and to pick one. */
@Composable
fun WeekBars(
    totals: List<DayTotal>,
    selected: Long?,
    modifier: Modifier = Modifier,
    onSelect: ((DayTotal) -> Unit)? = null,
) {
    val most = maxOf(totals.maxOfOrNull { it.seconds.toLong() } ?: 0, 1800)
    val zone = ZoneId.systemDefault()
    Row(modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        for (total in totals) {
            val isSelected = total.start == selected
            val date = Instant.ofEpochMilli(total.start).atZone(zone).toLocalDate()
            val fraction = total.seconds.toFloat() / most
            val bar = if (isSelected) colors.ink else colors.wash
            val name = date.dayOfWeek.getDisplayName(TextStyle.SHORT, Locale.getDefault())
            val described = "$name, ${duration(total.seconds.toLong())}"
            Column(
                Modifier
                    .weight(1f)
                    .semantics {
                        contentDescription = described
                        this.selected = isSelected
                    }
                    .then(
                        if (onSelect != null) {
                            Modifier.clickable(remember { MutableInteractionSource() }, indication = null, role = Role.Tab) { onSelect(total) }
                        } else {
                            Modifier
                        },
                    ),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Box(
                    Modifier.fillMaxWidth().height(44.dp).drawBehind {
                        val height = maxOf(size.height * fraction, 2.dp.toPx())
                        drawRoundRect(bar, Offset(0f, size.height - height), Size(size.width, height), CornerRadius(3.dp.toPx()))
                    },
                )
                Text(
                    name.take(2),
                    style = if (isSelected) KilljoyType.tick.copy(fontWeight = androidx.compose.ui.text.font.FontWeight(700)) else KilljoyType.tick,
                    color = if (isSelected) colors.ink else colors.soft,
                    // The column's description already says the day in full.
                    modifier = Modifier.padding(top = 6.dp).clearAndSetSemantics {},
                )
            }
        }
    }
}

/** A thin bar for one row of a ranked list, as wide as [fraction] of the row. */
@Composable
fun ShareBar(fraction: Float, modifier: Modifier = Modifier) {
    val ink = colors.ink
    Box(
        modifier.fillMaxWidth().height(3.dp).drawBehind {
            drawRoundRect(ink, size = Size(maxOf(size.width * fraction.coerceIn(0f, 1f), 3.dp.toPx()), size.height), cornerRadius = CornerRadius(1.5.dp.toPx()))
        },
    )
}

