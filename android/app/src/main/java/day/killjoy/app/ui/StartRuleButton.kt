package day.killjoy.app.ui

import android.provider.Settings
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.neverEqualPolicy
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathMeasure
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import kotlin.math.PI
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.sqrt
import kotlin.random.Random

/**
 * The hold that starts a rule. While it is held the button fills with smiling
 * faces that bounce about, and a ring traced round its edge shows how far
 * through the hold is. In the last quarter the label says "Keep holding", the
 * faces crowd and the phone ticks faster. When the ring closes the rule starts:
 * everything stops, every face frowns at once and they drain out of the
 * bottom. Letting go early drops the faces still smiling, and nothing happens.
 *
 * [start] runs when the ring closes. It starts the rule and returns what to do
 * once the faces have drained, usually opening the rule, or null if the rule
 * was refused, which drops the faces as if the hold had been let go. A screen
 * reader's double-tap runs [start] and its result straight away.
 *
 * `docs/brand.md` allows this one piece of decoration in the apps; the other
 * holds (passes, removals) use the plain [HoldButton].
 */
@Composable
fun StartRuleButton(modifier: Modifier = Modifier, enabled: Boolean = true, start: () -> (() -> Unit)?) {
    val context = LocalContext.current
    // With animations turned off in the system settings, keep the ring and drop the faces.
    val faceless = remember {
        Settings.Global.getFloat(context.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f
    }
    // Reassigned every frame so that drawing, which reads it, runs again.
    var joy by remember { mutableStateOf(Joy(HOLD_MS, faceless), neverEqualPolicy()) }
    var words by remember { mutableStateOf(READY) }
    val ring = remember { Ring() }
    val mouth = remember { Path() }
    val scope = rememberCoroutineScope()
    val haptics = LocalHapticFeedback.current
    val currentStart by rememberUpdatedState(start)
    val outline = with(LocalDensity.current) { 5.dp.toPx() }
    val ringWidth = with(LocalDensity.current) { 3.dp.toPx() }
    val dark = colors.page.luminance() < 0.5f
    val disabledBase = colors.line
    val edge = colors.line

    fun run() {
        if (joy.running) return
        joy.running = true
        scope.launch {
            var then: (() -> Unit)? = null
            var last = withFrameNanos { it }
            try {
                while (joy.stage != Joy.Stage.Idle) {
                    val events = withFrameNanos { now ->
                        val dt = min(1f / 30f, (now - last) / 1e9f)
                        last = now
                        List(STEPS) { joy.step(dt / STEPS) }.filterNotNull()
                    }
                    for (event in events) when (event) {
                        Joy.Event.Tick -> haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                        Joy.Event.Closed -> {
                            then = currentStart()
                            if (then == null) {
                                joy.refuse()
                                haptics.performHapticFeedback(HapticFeedbackType.Reject)
                            } else {
                                haptics.performHapticFeedback(HapticFeedbackType.Confirm)
                            }
                        }
                        Joy.Event.Finished -> then?.invoke()
                    }
                    words = joy.words()
                    joy = joy
                }
            } finally {
                joy.running = false
            }
        }
    }

    Box(
        modifier
            .fillMaxWidth()
            .height(64.dp)
            .clip(Corner)
            .then(if (dark && enabled) Modifier.border(1.dp, edge, Corner) else Modifier)
            .onSizeChanged { joy.resize(it.width.toFloat(), it.height.toFloat()) }
            .drawBehind {
                drawRect(if (enabled) NIGHT else disabledBase)
                drawJoy(joy, ring, mouth, ringWidth)
            }
            // One node, so TalkBack reads it as a button with its words, and a
            // double-tap starts the rule: a held gesture is hard to make
            // through a screen reader.
            .clearAndSetSemantics {
                role = Role.Button
                contentDescription = READY
                if (enabled) {
                    onClick(label = "start the rule") { currentStart()?.invoke(); true }
                } else {
                    disabled()
                }
            }
            .pointerInput(enabled) {
                if (!enabled) return@pointerInput
                detectTapGestures(onPress = { at ->
                    joy.press(at)
                    run()
                    try {
                        tryAwaitRelease()
                    } finally {
                        joy.release()
                    }
                })
            },
        contentAlignment = Alignment.Center,
    ) {
        // The label sits over the faces, so it gets a night outline to stay readable.
        if (enabled) {
            Text(
                words,
                style = KilljoyType.strong.copy(drawStyle = Stroke(width = outline, join = StrokeJoin.Round)),
                color = NIGHT,
            )
        }
        Text(words, style = KilljoyType.strong, color = if (enabled) PAPER else colors.soft)
    }
}

private const val HOLD_MS = 3000
private const val STEPS = 3
private const val READY = "Hold to start"

// The brand's colours, fixed rather than themed: the button is night in both
// themes, and the faces are the loud set from the site, each with the feature
// colour that reads on it.
private val NIGHT = Color(0xFF17102B)
private val PAPER = Color(0xFFF3EAD3)
private val SUN = Color(0xFFFFD60A)
private val LOUD = listOf(
    SUN to NIGHT,
    Color(0xFFFF7A1A) to NIGHT,
    Color(0xFFFF3D8B) to NIGHT,
    Color(0xFF6A2CFF) to PAPER,
    Color(0xFF19C8FF) to NIGHT,
    Color(0xFFB6F000) to NIGHT,
)

/**
 * The faces, the ring's progress and the stage the hold is at, stepped a few
 * times a frame. Positions are pixels; speeds are scaled by the button's
 * height (they were tuned on one 76 pixels tall) so the motion looks the same
 * at any density.
 */
private class Joy(private val holdMs: Int, private val faceless: Boolean) {
    /**
     * Idle, then Holding. Letting go early goes to Dropping and back to Idle.
     * Holding to the end goes through Hush (everything stops), Frowning and
     * Draining, then back to Idle.
     */
    enum class Stage { Idle, Holding, Dropping, Hush, Frowning, Draining }

    /** Something the button does outside the drawing: a haptic, starting the rule, moving on. */
    enum class Event { Tick, Closed, Finished }

    class Face(
        var x: Float, var y: Float, var vx: Float, var vy: Float, val r: Float,
        var angle: Float, var spin: Float, val disc: Color, val features: Color,
    ) {
        var age = 0f
    }

    var stage = Stage.Idle
        private set
    val faces = ArrayList<Face>()
    var progress = 0f
        private set
    var mood = 1f
        private set
    var flash = 0f
        private set
    var running = false

    private var w = 0f
    private var h = 0f
    private var px = 0f
    private var py = 0f
    private var clock = 0f
    private var nextTick = 0

    private val charged get() = stage == Stage.Holding && progress > CHARGED
    private val scale get() = h / 76f

    fun resize(width: Float, height: Float) {
        w = width
        h = height
    }

    fun press(at: Offset) {
        if (stage != Stage.Idle && stage != Stage.Dropping) return
        px = at.x
        py = at.y
        stage = Stage.Holding
        progress = 0f
        mood = 1f
        nextTick = 0
    }

    /** Letting go before the ring closes undoes the hold; after, the rule has started and it changes nothing. */
    fun release() {
        if (stage == Stage.Holding) stage = Stage.Dropping
    }

    /** The rule was refused: the faces fall as if the hold had been let go. */
    fun refuse() {
        stage = Stage.Dropping
        flash = 0f
    }

    fun words(): String = when (stage) {
        Stage.Holding -> if (charged) "Keep holding" else READY
        Stage.Hush, Stage.Frowning, Stage.Draining -> "Rule started"
        Stage.Idle, Stage.Dropping -> READY
    }

    fun step(dt: Float): Event? {
        var event: Event? = null
        clock += dt
        for (f in faces) f.age += dt
        flash = max(0f, flash - dt / 0.35f)
        when (stage) {
            Stage.Holding -> {
                progress = min(1f, progress + dt * 1000f / holdMs)
                // The pile follows the clock, so it is full exactly when the ring closes.
                if (!faceless) while (faces.size < (progress * capacity()).roundToInt()) spawn()
                if (nextTick < TICKS.size && progress >= TICKS[nextTick]) {
                    nextTick++
                    event = Event.Tick
                }
                if (progress >= 1f) {
                    stage = Stage.Hush
                    clock = 0f
                    flash = 1f
                    for (f in faces) {
                        f.vx = 0f
                        f.vy = 0f
                        f.spin = 0f
                    }
                    event = Event.Closed
                }
            }
            Stage.Dropping -> progress = max(0f, progress - dt / 0.18f)
            Stage.Hush -> if (clock > 0.22f) {
                stage = Stage.Frowning
                clock = 0f
            }
            Stage.Frowning -> {
                mood = max(-1f, mood - dt / 0.18f)
                if (clock > 0.45f) {
                    stage = Stage.Draining
                    clock = 0f
                }
            }
            Stage.Draining, Stage.Idle -> Unit
        }

        val open = stage == Stage.Draining || stage == Stage.Dropping
        if (stage != Stage.Hush && stage != Stage.Frowning) move(dt, open)
        if (open) faces.removeAll { it.y - it.r > h + 4f }

        if (stage == Stage.Draining && (faces.isEmpty() || clock > 0.8f)) {
            faces.clear()
            stage = Stage.Idle
            progress = 0f
            mood = 1f
            event = Event.Finished
        }
        if (stage == Stage.Dropping && faces.isEmpty() && progress == 0f) {
            stage = Stage.Idle
            mood = 1f
        }
        return event
    }

    private fun capacity(): Int = (FULL * w * h / (PI * (h * 0.125) * (h * 0.125))).toInt()

    private fun spawn() {
        val r = h * (0.1f + Random.nextFloat() * 0.05f)
        val (disc, features) = LOUD.random()
        faces += Face(
            x = (px + (Random.nextFloat() - 0.5f) * 10f * scale).coerceIn(r, w - r),
            y = py.coerceIn(r, h - r),
            vx = (Random.nextFloat() - 0.5f) * 700f * scale,
            vy = (-150f - Random.nextFloat() * 350f) * scale,
            r = r,
            angle = Random.nextFloat() * 2f * PI.toFloat(),
            spin = (Random.nextFloat() - 0.5f) * 10f,
            disc = disc,
            features = features,
        )
    }

    private fun move(dt: Float, open: Boolean) {
        val k = scale
        val holding = stage == Stage.Holding
        val charged = charged
        val gravity = (if (open) 2600f else 1100f) * k
        for (f in faces) {
            f.vy += gravity * dt
            if (charged) {
                f.vx += (Random.nextFloat() - 0.5f) * 9000f * k * dt
                f.vy += (Random.nextFloat() - 0.5f) * 9000f * k * dt
            }
            f.x += f.vx * dt
            f.y += f.vy * dt
            f.angle += f.spin * dt
            if (f.x < f.r) {
                f.x = f.r; f.vx = -f.vx * BOUNCE; f.spin *= -0.8f
            }
            if (f.x > w - f.r) {
                f.x = w - f.r; f.vx = -f.vx * BOUNCE; f.spin *= -0.8f
            }
            if (f.y < f.r) {
                f.y = f.r; f.vy = -f.vy * BOUNCE
            }
            if (!open && f.y > h - f.r) {
                f.y = h - f.r
                f.vy = -f.vy * BOUNCE
                f.vx *= 0.985f
                f.spin = f.spin * 0.8f + f.vx / f.r * 0.2f // roll along the floor
                // While held the floor stays springy, so the pile never settles.
                if (holding && Random.nextFloat() < dt * (if (charged) 30f else 9f)) {
                    f.vy -= (150f + Random.nextFloat() * 300f) * k
                    f.vx += (Random.nextFloat() - 0.5f) * 300f * k
                }
            }
        }
        // Face against face, all the same mass.
        for (i in faces.indices) {
            val a = faces[i]
            for (j in i + 1 until faces.size) {
                val b = faces[j]
                val dx = b.x - a.x
                val dy = b.y - a.y
                val reach = a.r + b.r
                val d2 = dx * dx + dy * dy
                if (d2 >= reach * reach || d2 == 0f) continue
                val d = sqrt(d2)
                val nx = dx / d
                val ny = dy / d
                val push = (reach - d) / 2f
                a.x -= nx * push; a.y -= ny * push
                b.x += nx * push; b.y += ny * push
                val closing = (b.vx - a.vx) * nx + (b.vy - a.vy) * ny
                if (closing < 0f) {
                    val impulse = -(1f + BOUNCE) * closing / 2f
                    a.vx -= impulse * nx; a.vy -= impulse * ny
                    b.vx += impulse * nx; b.vy += impulse * ny
                }
            }
        }
    }

    private companion object {
        /** The share of the button the faces cover when the ring closes. */
        const val FULL = 0.45
        /** From here the button says it is about to go. */
        const val CHARGED = 0.75f
        const val BOUNCE = 0.84f
        /** Haptic ticks through the last quarter, closer together as the end nears. */
        val TICKS = floatArrayOf(0.75f, 0.83f, 0.89f, 0.93f, 0.96f, 0.98f)
    }
}

/**
 * The ring round the button's edge: a rounded rectangle traced clockwise from
 * the top centre, so it finishes where it started and the gap shows what is left.
 */
private class Ring {
    val path = Path()
    private val part = Path()
    private val measure = PathMeasure()
    private var length = 0f
    private var built = Size.Zero

    fun build(size: Size, inset: Float, radius: Float) {
        if (size == built) return
        built = size
        val x0 = inset
        val y0 = inset
        val x1 = size.width - inset
        val y1 = size.height - inset
        val d = radius * 2f
        path.rewind()
        path.moveTo(size.width / 2f, y0)
        path.lineTo(x1 - radius, y0)
        path.arcTo(Rect(x1 - d, y0, x1, y0 + d), -90f, 90f, false)
        path.lineTo(x1, y1 - radius)
        path.arcTo(Rect(x1 - d, y1 - d, x1, y1), 0f, 90f, false)
        path.lineTo(x0 + radius, y1)
        path.arcTo(Rect(x0, y1 - d, x0 + d, y1), 90f, 90f, false)
        path.lineTo(x0, y0 + radius)
        path.arcTo(Rect(x0, y0, x0 + d, y0 + d), 180f, 90f, false)
        path.close()
        measure.setPath(path, false)
        length = measure.length
    }

    fun upTo(fraction: Float): Path {
        part.rewind()
        measure.getSegment(0f, length * fraction, part, true)
        return part
    }
}

private fun DrawScope.drawJoy(joy: Joy, ring: Ring, mouth: Path, ringWidth: Float) {
    if (joy.flash > 0f) drawRect(SUN.copy(alpha = 0.55f * joy.flash))
    for (face in joy.faces) drawFace(face, joy.mood, mouth)
    if (joy.stage == Joy.Stage.Idle) return
    ring.build(size, inset = ringWidth, radius = 12.dp.toPx() - ringWidth)
    val stroke = Stroke(width = ringWidth, cap = StrokeCap.Round)
    drawPath(ring.path, PAPER.copy(alpha = 0.3f), style = stroke)
    if (joy.progress > 0f) drawPath(ring.upTo(joy.progress), SUN, style = stroke)
}

/** A face like the Stamp's, whose mouth bends from a smile (mood 1) to its frown (mood -1). */
private fun DrawScope.drawFace(f: Joy.Face, mood: Float, mouth: Path) {
    val r = f.r
    val grow = min(1f, f.age / 0.1f)
    withTransform({
        translate(f.x, f.y)
        rotate(f.angle * 180f / PI.toFloat(), Offset.Zero)
        scale(grow, grow, Offset.Zero)
    }) {
        drawCircle(f.disc, r, Offset.Zero)
        val eye = Size(0.24f * r, 0.34f * r)
        drawOval(f.features, Offset(-0.34f * r - eye.width / 2f, -0.2f * r - eye.height / 2f), eye)
        drawOval(f.features, Offset(0.34f * r - eye.width / 2f, -0.2f * r - eye.height / 2f), eye)
        val ends = 0.32f * r - mood * 0.1f * r
        val dip = 0.32f * r + mood * 0.42f * r
        mouth.rewind()
        mouth.moveTo(-0.42f * r, ends)
        mouth.quadraticTo(0f, dip, 0.42f * r, ends)
        drawPath(mouth, f.features, style = Stroke(width = 0.17f * r, cap = StrokeCap.Round))
    }
}
