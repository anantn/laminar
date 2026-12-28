package `in`.kix.laminar

import android.animation.ValueAnimator
import android.view.HapticFeedbackConstants
import android.view.KeyEvent
import androidx.compose.animation.core.*
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.*
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

/**
 * The quick menu while a session shows (core/live/src/ring.rs): a thumb pulls
 * it in from either side edge. This holds its state; `RingView` draws it,
 * `Controls` does what was chosen. All lengths in dp of the window.
 */
class QuickMenu {
    /** The ring as lib.rs tells it (android_ring). */
    class Now(a: FloatArray) {
        val step = a[0].toInt()
        val phase = a[1].toInt()
        val whole = a[2] != 0f
        val left = a[3] != 0f
        val closes = a[4] != 0f
        val count = a[5].toInt()
        val lit = a[6].toInt()
        val middle = Offset(a[7], a[8])
        val out = a[9]
        val scale = a[10]
        val icons = List(count) { Offset(a[11 + 2 * it], a[12 + 2 * it]) }
        val shown get() = phase >= PULLED
        /** Its lines from the middle, x and y in turn: the band's (none for a
         *  whole ring), the hairlines' ends, the lit wedge's. */
        var band = FloatArray(0); var borders = FloatArray(0); var wedge: FloatArray? = null
        /** In the editor: the middles of the names. */
        var names = listOf<Offset>()
        fun like(o: Now) = o.shown && whole == o.whole && left == o.left && count == o.count && scale == o.scale
    }
    enum class Told { Opened, Waits, Took, Closed }

    private fun ask(what: Int, vararg a: Float): Now {
        val was = if (what == 0) null else now
        return Now(Native.ring(what, a)).apply {
            if (!shown) return@apply
            val same = was != null && like(was)
            band = if (same) was.band else Native.ring(20, FloatArray(0))
            borders = if (same) was.borders else Native.ring(22, FloatArray(0))
            wedge = if (lit < 0) null else if (same && was.lit == lit) was.wedge else Native.ring(21, floatArrayOf(lit.toFloat()))
        }
    }
    var now by mutableStateOf(ask(0, 1f)); private set
    /** On its way out: drawn a moment longer. */
    var going by mutableStateOf<Now?>(null)
    /** How often it opened. */
    var turn by mutableIntStateOf(0); private set
    /** More, the panel behind the logo. */
    var more by mutableStateOf(false)
    var spots by mutableStateOf(listOf<String>())
    /** The window, and where the ring may lie in it. */
    var width = 0f; var height = 0f; var top = 0f; var bottom = 1f
    /** What a spot does, what happened, a buzz, and a letter of a keyboard while it is open. */
    var act: (String) -> Unit = {}
    var told: (Told) -> Unit = {}
    var feel: (Int) -> Unit = {}
    var letter: (Int) -> Boolean = { false }

    val shown get() = now.shown
    val waiting get() = now.phase == WAITING

    /** A finger down there. True when it may be a pull. */
    fun down(x: Float, y: Float): Boolean {
        if (now.phase != 0 || more) return false
        val r = ask(1, x, y, width, top, bottom, spots.size.toFloat())
        if (r.step == OPENED) now = r
        return r.step == OPENED
    }
    /** These two are false when the finger was no pull after all. */
    fun moved(x: Float, y: Float) = aimed(x, y).let { step(ask(2, it.x, it.y)) }
    fun up(x: Float, y: Float) = aimed(x, y).let { step(ask(3, it.x, it.y)) }
    fun point(x: Float, y: Float) { if (waiting) aimed(x, y).let { step(ask(4, it.x, it.y)) } }
    /** Where the waiting ring's names lie, in the order of its spots: each counts as its spot. */
    var named = listOf<Rect>()
    private fun aimed(x: Float, y: Float): Offset {
        // On the band the icon counts, also under a name that had no room beside it.
        val beside = (Offset(x, y) - now.middle).getDistance() > 100 * now.scale
        val i = if (waiting && beside) named.indexOfFirst { it.contains(Offset(x, y)) } else -1
        return now.icons.getOrNull(i)?.let { now.middle + it } ?: Offset(x, y)
    }
    /** All round, in the middle: from a keyboard. */
    fun open() = opened(ask(5, width / 2, height / 2, width, height, spots.size.toFloat()))
    /** At a side without a pull. */
    fun openSide(left: Boolean) = opened(ask(6, if (left) 1f else 0f, (top + bottom) / 2, width, top, bottom, spots.size.toFloat()))
    private fun opened(r: Now) {
        going = null
        turn++
        now = r
        told(Told.Opened)
        told(Told.Waits)
    }
    fun close() {
        if (now.phase == 0) return
        if (shown) going = now
        now = ask(10)
    }
    fun closeAll() {
        if (shown) told(Told.Closed)
        close()
        more = false
    }

    private fun step(r: Now): Boolean {
        if (r.step == TAKE || r.step == CLOSED) going = now
        now = r
        when (r.step) {
            OPENED -> { going = null; turn++; feel(HapticFeedbackConstants.GESTURE_START); told(Told.Opened) }
            LIT -> if (r.lit >= 0) feel(HapticFeedbackConstants.CLOCK_TICK)
            WAITS -> told(Told.Waits)
            CLOSED -> told(Told.Closed)
            TAKE -> {
                feel(HapticFeedbackConstants.CONFIRM)
                told(Told.Took)
                spots.getOrNull(r.lit)?.let(act)
            }
            GIVE_BACK -> return false
        }
        return true
    }

    // DoubleTap in clients/apple/Client.swift: Ctrl twice with nothing between.
    private var ctrl = -1L
    private var last = -1L
    private var escaped = false
    var dictating = false
    var hush: () -> Unit = {}
    private var seen = Triple(0L, 0, 0)
    /** A key of a hardware keyboard: whether it was for the menu. */
    fun key(e: KeyEvent): Boolean {
        val this_ = Triple(e.eventTime, e.action, e.keyCode)
        if (this_ == seen) return false  // Android asks twice about one nobody took.
        seen = this_
        val down = e.action == KeyEvent.ACTION_DOWN
        if (e.keyCode == KeyEvent.KEYCODE_CTRL_LEFT || e.keyCode == KeyEvent.KEYCODE_CTRL_RIGHT) {
            if (down) { if (e.repeatCount == 0) ctrl = e.eventTime; return false }
            val quick = ctrl >= 0 && e.eventTime - ctrl < 300
            val twice = quick && last >= 0 && e.eventTime - last < 300
            last = if (quick && !twice) e.eventTime else -1
            ctrl = -1
            if (twice) { if (shown || more) closeAll() else open() }
            return false
        }
        if (down) { ctrl = -1; last = -1 }
        if (!waiting && !more) {
            if (e.keyCode != KeyEvent.KEYCODE_ESCAPE) return false
            // It ends dictation. That press stays here, also while it is held down.
            if (down && e.repeatCount == 0) { escaped = dictating && e.hasNoModifiers(); if (escaped) hush() }
            return escaped
        }
        when (e.keyCode) {
            KeyEvent.KEYCODE_ESCAPE -> if (down) closeAll()
            KeyEvent.KEYCODE_DPAD_LEFT -> if (down) step(ask(7, -1f, 0f))
            KeyEvent.KEYCODE_DPAD_RIGHT -> if (down) step(ask(7, 1f, 0f))
            KeyEvent.KEYCODE_DPAD_UP -> if (down) step(ask(7, 0f, -1f))
            KeyEvent.KEYCODE_DPAD_DOWN -> if (down) step(ask(7, 0f, 1f))
            KeyEvent.KEYCODE_TAB -> if (down) step(ask(8, if (e.isShiftPressed) -1f else 1f))
            KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_SPACE -> if (down && waiting) step(ask(9))
            else -> {
                if (down && letter(e.keyCode)) return true
                if (down && !KeyEvent.isModifierKey(e.keyCode)) closeAll()
                return false
            }
        }
        return true
    }

    /** The middles of the names' boxes, from the ring's. */
    fun names(widths: List<Float>, high: Float, screen: Float): List<Offset> {
        val a = Native.ring(23, floatArrayOf(high, screen) + widths)
        return List(a.size / 2) { Offset(a[2 * it], a[2 * it + 1]) }
    }
    companion object {
        /** A pulled ring to arrange `count` spots on. It takes the place of the
         *  one in lib.rs, which is closed while the menu is edited. */
        fun example(widths: List<Float>, high: Float) = QuickMenu().run {
            ask(6, 1f, 500f, 1000f, 0f, 1000f, widths.size.toFloat()).also { it.names = names(widths, high, 1000f); ask(10) }
        }
        const val PULLED = 2
        const val WAITING = 3
        // ring.rs `Step`.
        private const val OPENED = 1
        private const val LIT = 2
        private const val WAITS = 3
        private const val TAKE = 4
        private const val CLOSED = 5
        private const val GIVE_BACK = 6
    }
}

/** How a spot looks and what it is called now. */
class SpotFace(val title: String, val icon: String, val ink: Color = mist, val dim: Boolean = false, val own: Shortcut? = null)

/** Points from lib.rs as one closed line, in pixels. */
fun FloatArray.path(k: Float) = Path().also { p ->
    for (i in indices step 2) if (i == 0) p.moveTo(this[0] * k, this[1] * k) else p.lineTo(this[i] * k, this[i + 1] * k)
    p.close()
}
/** The band of a ring `scale` large: round it all when it has no outline. */
fun band(outline: FloatArray, scale: Float, k: Float) = if (outline.isNotEmpty()) outline.path(k) else Path().apply {
    fillType = PathFillType.EvenOdd
    for (r in listOf(100f, 52f)) addOval(Rect(Offset.Zero, r * scale * k))
}

/** The ring in the bar's glass: the same band, icons and logo, bent. */
@Composable
fun RingView(menu: QuickMenu, health: Int, live: Boolean, face: (String) -> SpotFace) {
    val r = if (menu.shown) menu.now else menu.going ?: return
    val leaving = !menu.shown
    val density = LocalDensity.current.density
    val show = remember(menu.turn) { Animatable(if (r.whole) 0f else 1f) }
    LaunchedEffect(menu.turn, leaving) {
        if (leaving) { show.animateTo(0f, tween(140, easing = EaseOut)); menu.going = null }
        else show.animateTo(1f, tween(120, easing = EaseOut))
    }
    // It comes in from its edge with the thumb, easing in; a whole one grows.
    val out = if (leaving) 1f else r.out
    val away = if (r.whole) 0f else (if (r.left) -1 else 1) * 190 * r.scale * (1 - out) * (1 - out)
    val size = 200 * r.scale
    val band = remember(r.band) { band(r.band, r.scale, density) }
    val wedge = remember(r.wedge) { r.wedge?.path(density) }
    val borders = r.borders
    val faces = menu.spots.map(face)
    Box(
        Modifier.absoluteOffset((r.middle.x - size / 2 + away).dp, (r.middle.y - size / 2).dp).size(size.dp).graphicsLayer {
            alpha = if (r.whole || leaving) show.value else min(1f, out * 2.5f)
            if (r.whole) { val s = 0.92f + 0.08f * show.value; scaleX = s; scaleY = s }
            clip = false
        },
        Alignment.Center,
    ) {
        Canvas(Modifier.fillMaxSize()) {
            translate(center.x, center.y) {
                val half = center.y
                drawPath(band, smoke.copy(alpha = 0.78f))
                drawPath(band, Brush.verticalGradient(listOf(Color.White.copy(alpha = 0.22f), Color.White.copy(alpha = 0.1f)), -half, half), style = Stroke(1.dp.toPx()))
                wedge?.let { drawPath(it, Color.White.copy(alpha = 0.2f)) }
                // The hairlines beside the lit wedge go, as its own edge shows there.
                for (i in 0 until borders.size / 4) {
                    if (r.lit >= 0 && (i == r.lit || i == if (r.whole) (r.lit + r.count - 1) % r.count else r.lit - 1)) continue
                    val at = { k: Int -> Offset(borders[4 * i + k], borders[4 * i + k + 1]) * density }
                    drawLine(Color.White.copy(alpha = 0.13f), at(0), at(2), max(1f, r.scale) * density)
                }
            }
        }
        for ((i, id) in menu.spots.withIndex()) {
            val at = r.icons.getOrNull(i) ?: break
            Box(Modifier.offset(at.x.dp, at.y.dp).graphicsLayer { alpha = if (faces[i].dim) 0.4f else 1f }, Alignment.Center) {
                if (id == Menu.STAYS) Box { Mark(health, 17 * r.scale); if (live) MicDot(Modifier.align(Alignment.TopEnd).offset(5.dp, (-4).dp)) }
                else faces[i].own?.let { ShortcutIcon(it, faces[i].ink, 22 * r.scale) } ?: Icon(faces[i].icon, faces[i].ink, 22 * r.scale)
            }
        }
        // The middle closes once a spot was lit, and shows ✕ from then on; before
        // that, letting go there leaves the menu open.
        if (r.closes) Box(Modifier.size((40 * r.scale).dp).background(Color.Black.copy(alpha = 0.55f), CircleShape), Alignment.Center) { Icon("xmark", mist.copy(alpha = if (r.lit < 0) 1f else 0.8f), 17 * r.scale) }
        Names(menu, r, faces)
    }
}
/** An app there has the microphone open. */
@Composable
fun MicDot(modifier: Modifier) = Box(modifier.size(7.dp).background(coral, CircleShape).border(1.dp, Color.Black.copy(alpha = 0.55f), CircleShape))

/** Under the thumb only the lit spot has its name, above the ring where no
 *  hand is. A waiting ring has all of them. */
@Composable
private fun BoxScope.Names(menu: QuickMenu, r: QuickMenu.Now, faces: List<SpotFace>) {
    val density = LocalDensity.current
    val measure = rememberTextMeasurer()
    val type = 13 * density.fontScale.coerceIn(1f, 1.3f) * max(1f, min(1.3f, r.scale))
    val high = (type * 1.95f)
    fun style(size: Float) = with(density) { TextStyle(fontSize = size.dp.toSp(), fontWeight = FontWeight.Medium) }
    fun wide(text: String, size: Float) = with(density) { measure.measure(text, style(size), maxLines = 1).size.width.toDp().value }
    @Composable
    fun Label(text: String, size: Float, high: Float, at: Offset, lit: Boolean = false) = Box(
        Modifier.offset(at.x.dp, at.y.dp).requiredSize((wide(text, size) + high * 0.8f).dp, high.dp)
            .background(if (lit) mist else Color(0xFF1A1A1A).copy(alpha = 0.82f), CircleShape).border(0.5.dp, Color.White.copy(alpha = if (lit) 0f else 0.14f), CircleShape),
        Alignment.Center,
    ) { Text(text, color = if (lit) abyss else mist, style = style(size), maxLines = 1, softWrap = false) }
    if (r.phase == QuickMenu.WAITING) {
        val widths = faces.map { wide(it.title, type) + high * 0.8f }
        val at = remember(widths, r.band, r.middle) { menu.names(widths, high, menu.width) }
        SideEffect { menu.named = at.zip(widths) { p, w -> Rect(r.middle + p - Offset(w / 2, high / 2), Size(w, high)) } }
        faces.forEachIndexed { i, f -> at.getOrNull(i)?.let { Label(f.title, type, high, it, i == r.lit) } }
    } else if (r.phase == QuickMenu.PULLED) faces.getOrNull(r.lit)?.let { f ->
        val big = type + 3
        val half = (wide(f.title, big) + (high + 8) * 0.8f) / 2 + 8
        val x = r.middle.x.coerceIn(half, max(half, menu.width - half)) - r.middle.x
        Label(f.title, big, high + 8, Offset(x, -(100 * r.scale + 12 + (high + 8) / 2)))
    }
}

/**
 * The first session on this device: three steps that show the menu, each done by
 * doing it, however it is done. Only the last one or Skip ends them. The same as
 * `Lesson` in clients/apple/Ring.swift, with its words.
 */
class Lesson(private val done: () -> Unit, taught: Boolean) {
    /** 0: none. 4: all done, and where to find them again. */
    var step by mutableIntStateOf(if (taught) 0 else 1); private set
    /** The menu is on the screen. */
    var out by mutableStateOf(false); private set
    private var waited = false
    fun again() { step = 1 }
    fun end() { if (step > 0) { step = 0; done() } }
    fun told(what: QuickMenu.Told) {
        out = what == QuickMenu.Told.Opened || what == QuickMenu.Told.Waits
        if (out) waited = what == QuickMenu.Told.Waits
        when (step) {
            1 -> if (what != QuickMenu.Told.Opened) step = 2
            2 -> if (what == QuickMenu.Told.Took) step = 3
            3 -> if (what == QuickMenu.Told.Took && !waited) { step = 4; done() }
        }
    }
}
/** At the edges, where a thumb would be: an arrow that slides in, for as long as
 *  the steps ask for a pull. The two take turns, left then right, since either one
 *  opens the menu. PullSigns in clients/apple/Ring.swift. */
@Composable
fun PullSigns(full: Size, y: Float) {
    val moving by rememberInfiniteTransition().animateFloat(0f, 2f, infiniteRepeatable(tween(2800, easing = LinearEasing)))
    // They stand still, both, on a phone that is set to show no motion.
    val still = !ValueAnimator.areAnimatorsEnabled()
    for (left in listOf(true, false)) Box(
        Modifier.absoluteOffset((if (left) -11f else full.width - 23).dp, (y - 48).dp).size(34.dp, 96.dp).graphicsLayer {
            val at = if (still) 0.5f else if (left) moving else moving - 1
            translationX = (if (left) 1 else -1) * at.coerceIn(0f, 1f) * 52.dp.toPx()
            alpha = if (at < 0 || at > 1) 0f else 1 - abs(2 * at - 1)
        }.background(Color.Black.copy(alpha = 0.55f), CircleShape).border(1.dp, flow.copy(alpha = 0.6f), CircleShape),
        Alignment.Center,
    ) {
        Canvas(Modifier.size(9.dp, 30.dp)) {
            val (near, far) = if (left) 0f to size.width else size.width to 0f
            drawPath(Path().apply { moveTo(near, 0f); lineTo(far, size.height / 2); lineTo(near, size.height) }, flow, style = Stroke(4.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round))
        }
    }
}
@Composable
fun LessonCard(lesson: Lesson, modifier: Modifier) {
    val (title, text) = when (lesson.step) {
        1 -> T("Open the quick menu") to T("Slide in from the left or right edge, then let go.")
        2 -> T("Tap a spot") to if (lesson.out) T("Tap Laminar for more controls. Tap the center or outside to close.") else T("Slide in again and let go, then tap a spot.")
        3 -> T("Or do it in one motion") to T("Slide in, keep sliding to a spot, and let go.")
        else -> T("That’s the quick menu") to T("To see these steps again, tap Laminar, then Edit quick menu.")
    }
    Column(modifier.widthIn(max = 316.dp).fillMaxWidth().glass(RoundedCornerShape(24.dp), fill = 0.88f).padding(start = 16.dp, top = 13.dp, end = 8.dp, bottom = 4.dp), Arrangement.spacedBy(4.dp)) {
        Text(title, fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
        Text(text, Modifier.padding(end = 8.dp), color = mist.copy(alpha = 0.8f), fontSize = 15.sp, lineHeight = 20.sp)
        Row(Modifier.fillMaxWidth(), Arrangement.spacedBy(6.dp), Alignment.CenterVertically) {
            for (i in 1..3) Box(Modifier.size(6.dp).background(if (i == lesson.step || lesson.step > 3) flow else Color.White.copy(alpha = 0.25f), CircleShape))
            Spacer(Modifier.weight(1f))
            TextButton({ lesson.end() }) { Text(if (lesson.step > 3) T("Done") else T("Skip"), color = flow, fontSize = 15.sp, fontWeight = FontWeight.SemiBold) }
        }
    }
}
