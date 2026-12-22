package `in`.kix.laminar

import android.text.format.DateFormat
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.*
import androidx.compose.foundation.gestures.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.*
import androidx.compose.ui.graphics.drawscope.*
import androidx.compose.ui.input.pointer.*
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalViewConfiguration
import androidx.compose.ui.platform.ViewConfiguration
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.temporal.ChronoUnit
import java.util.Locale
import kotlin.math.*

// For a phone, the same parts, order and words as every
// viewer. The numbers and words come from core/live/src/history.rs.

private val panel = Color(0xFF0C1833)
private val lines = Color(0xFF22325A)
private val well = Color(0xFF3FB27F)
private val rough = Color(0xFFE0A33A)
private val trouble = Color(0xFFE5605A)
/** 2 is well, 1 rough, 0 in trouble, 3 neither. */
private fun health(n: Int) = when (n) { 0 -> trouble; 1 -> rough; 2 -> well; else -> haze }

data class Span(val from: Double, val to: Double) {
    val length get() = to - from
    operator fun contains(t: Double) = t in from..to
}
private fun JSONArray.each() = List(length()) { getJSONObject(it) }
/** How it went, in the reader's own words. */
class Verdict(j: JSONObject) {
    class Rough(j: JSONObject) { val span = Span(j.getDouble("from"), j.getDouble("to")); val rank = j.getInt("rank"); val why: String = j.getString("why") }
    val word: String = j.getString("word")
    val line: String = j.getString("line")
    val colour = j.getInt("colour")
    /** Each value and its name. */
    val figures = j.getJSONArray("figures").let { all -> List(all.length()) { all.getJSONArray(it).run { getString(0) to getString(1) } } }
    val rough = j.getJSONArray("rough").each().map(::Rough)
}
class Past(j: JSONObject) {
    class Gap(j: JSONObject) { val span = Span(j.getDouble("from"), j.getDouble("to")); val why: String = j.getString("why") }
    val id = j.getLong("id")
    val start = j.getDouble("start")
    val end = j.getDouble("end")
    /** What is still kept of it. */
    val range = Span(j.getDouble("kept"), max(j.getDouble("kept") + 1, end))
    val bytes = j.getDouble("bytes")
    val live = j.getBoolean("live")
    val breaks = j.getJSONObject("about").getJSONArray("breaks").each().map(::Gap)
    val changes = j.getJSONObject("about").getJSONArray("changes").each().map { it.getDouble("at") to it.getString("text") }
    val marks = numbers(j.getJSONArray("marks"))
    val verdict = Verdict(j.getJSONObject("verdict"))
    /** What it ran on: names and values. */
    val sides = listOf("host", "viewer").map { side ->
        val facts = j.getJSONObject("about").getJSONArray(side)
        List(facts.length()) { facts.getJSONArray(it).run { getString(0) to getString(1) } }
    }
}
private fun numbers(a: JSONArray) = FloatArray(a.length()) { a.optDouble(it, 0.0).toFloat() }
/** A stretch as columns. */
private class Columns(val span: Span, private val j: JSONObject) {
    private val known = HashMap<String, FloatArray>()
    operator fun get(name: String) = known.getOrPut(name) { numbers(j.optJSONArray(name) ?: JSONArray()) }
    val indices get() = this["seconds"].indices
}

private suspend fun question(address: String, dir: String, op: String, vararg more: Pair<String, Any>) =
    ask("op" to op, "address" to address, "dir" to dir, *more)
private lateinit var folder: String
/** Each computer's list as last read, to show it at once and where it was. */
private val lists = HashMap<String, List<Past>>()
/** Newest first. */
suspend fun pasts(address: String, dir: String = folder): List<Past> =
    question(address, dir, "history").optJSONArray("sessions")?.each()?.map(::Past).orEmpty().also { lists[address] = it }
fun history(dir: String) { folder = dir }

// Words.

fun length(seconds: Double): String {
    val s = seconds.roundToInt()
    return when {
        s < 60 -> F("{s} s", s)
        s < 600 && s % 60 != 0 -> F("{min} min {s} s", s / 60, s % 60)
        s < 3600 -> F("{min} min", s / 60)
        s % 3600 < 60 -> F("{h} h", s / 3600)
        else -> F("{h} h {min} min", s / 3600, s % 3600 / 60)
    }
}
private fun size(bytes: Double) = when {
    bytes < 1e6 -> F("{size} kB", "%.0f".format(bytes / 1e3))
    bytes < 1e7 -> F("{size} MB", "%.1f".format(bytes / 1e6))
    bytes < 1e9 -> F("{size} MB", "%.0f".format(bytes / 1e6))
    else -> F("{size} GB", "%.1f".format(bytes / 1e9))
}
private fun rate(kbps: Float) =
    if (kbps < 1000) F("{kbps} kb/s", "%.0f".format(kbps)) else F("{mbps} Mb/s", (if (kbps < 1e4) "%.1f" else "%.0f").format(kbps / 1000))
private fun at(t: Double) = Instant.ofEpochMilli((t * 1000).toLong()).atZone(ZoneId.systemDefault())
/** 0 for today, 1 for yesterday. */
private fun ago(t: Double) = ChronoUnit.DAYS.between(at(t).toLocalDate(), LocalDate.now())
private fun date(t: Double): String = at(t).format(DateTimeFormatter.ofPattern(DateFormat.getBestDateTimePattern(Locale.getDefault(), "EEEMMMd")))
fun day(t: Double): String = when (ago(t)) { 0L -> T("Today"); 1L -> T("Yesterday"); else -> date(t) }
/** When the last session with a computer was. */
fun last(t: Double): String = when (ago(t)) { 0L -> T("Last connected today"); 1L -> T("Last connected yesterday"); else -> F("Last connected {day}", date(t)) }
/** 3:04 PM, or 15:04 where people write it so. */
private fun clock(t: Double, seconds: Boolean = false): String =
    at(t).format(DateTimeFormatter.ofPattern(DateFormat.getBestDateTimePattern(Locale.getDefault(), if (seconds) "jmmss" else "jmm")))

/** How each step of a session went. A second in a long day still shows, and a
 *  lost connection stands out by its height, too. */
@Composable
private fun Ribbon(marks: FloatArray, high: Int, modifier: Modifier = Modifier) = Canvas(modifier.fillMaxWidth().height(high.dp)) {
    val thin = min(size.height / 5, 3.dp.toPx())
    val bar = Rect(0f, thin, size.width, size.height - thin)
    clipPath(Path().apply { addRoundRect(RoundRect(bar, CornerRadius(bar.height / 2))) }) {
        drawRect(lines)
        marks(marks, 2, 0f) { x, w -> drawRect(well, Offset(x, 0f), Size(w + 0.5f, size.height)) }
        marks(marks, 1, 2.5.dp.toPx()) { x, w -> drawRect(rough, Offset(x, 0f), Size(w, size.height)) }
    }
    marks(marks, 0, 2.5.dp.toPx()) { x, w -> drawRect(trouble, Offset(x, 0f), Size(w, size.height)) }
}
/** Every run of one kind, at least so wide. */
private fun DrawScope.marks(all: FloatArray, kind: Int, least: Float, draw: (Float, Float) -> Unit) {
    val step = size.width / max(all.size, 1)
    var i = 0
    while (i < all.size) {
        val a = i
        while (i < all.size && all[i] == all[a]) i++
        if (all[a].toInt() != kind) continue
        val w = max((i - a) * step, least)
        draw(((a + i) / 2f * step - w / 2).coerceIn(0f, max(size.width - w, 0f)), w)
    }
}
@Composable
private fun Word(verdict: Verdict, large: Boolean = false) = Row(verticalAlignment = Alignment.CenterVertically) {
    Box(Modifier.size(if (large) 10.dp else 8.dp).background(health(verdict.colour), RoundedCornerShape(5.dp)))
    Spacer(Modifier.width(8.dp))
    Text(verdict.word, fontSize = if (large) 21.sp else 16.sp, fontWeight = if (large) FontWeight.SemiBold else null)
}

@Composable
fun Sessions(address: String, name: String, back: () -> Unit, show: (Past) -> Unit) {
    var all by remember { mutableStateOf(lists[address]) }
    var gone by remember { mutableStateOf<List<Past>?>(null) }
    var kept by remember { mutableIntStateOf(0) }
    val scope = rememberCoroutineScope()
    LaunchedEffect(Unit) {
        while (true) {
            all = pasts(address)
            // A running one grows.
            delay(if (all.orEmpty().any { it.live }) 5000 else 30000)
        }
    }
    val old = all.orEmpty().filter { !it.live }
    Screen(F("Sessions with {name}", name), back) {
        // Its row has a margin of its own.
        Box(Modifier.layout { m, c ->
            val margin = 16.dp.roundToPx()
            val row = m.measure(c.copy(minWidth = 0, maxWidth = c.maxWidth + 2 * margin))
            layout(c.maxWidth, row.height) { row.place(-margin, 0) }
        }) { Logs() }
        // Delete all beside the switch, then a clear gap before the list, as on every viewer.
        if (old.isNotEmpty()) TextButton({ gone = old }, Modifier.align(Alignment.End)) { Text(T("Delete all…")) }
        Spacer(Modifier.height(10.dp))
        if (all?.isEmpty() == true) {
            Text(T("No sessions yet"), style = MaterialTheme.typography.titleMedium)
            Text(F("Connect to {name} and it shows up here.", name), color = haze)
        }
        for (s in all.orEmpty()) Column(
            Modifier.fillMaxWidth().combinedClickable(onLongClick = { if (!s.live) gone = listOf(s) }, onLongClickLabel = T("Delete")) { show(s) }.padding(vertical = 8.dp),
            Arrangement.spacedBy(8.dp),
        ) {
            Row {
                Column(Modifier.weight(1f)) {
                    Text(if (s.live) T("Running now") else day(s.start), color = if (s.live) flow else mist, fontWeight = FontWeight.SemiBold)
                    Text("${clock(s.start)} · ${length(s.end - s.start)}", color = haze, fontSize = 14.sp)
                }
                Column(horizontalAlignment = Alignment.End) {
                    Text(size(s.bytes), color = haze, fontSize = 14.sp)
                }
            }
            Word(s.verdict)
            Ribbon(s.marks, 9)
        }
    }
    if (kept > 0) AlertDialog(
        { kept = 0 }, { TextButton({ kept = 0 }) { Text(T("OK")) } }, title = { Text(N(kept, "Couldn’t delete that session", "Couldn’t delete {n} sessions")) },
        text = { Text(if (kept == 1) T("It’s still here. Try again later.") else T("They’re still here. Try again later.")) },
    )
    gone?.let { list ->
        val title = N(list.size, "Delete this session?", "Delete all {n} sessions?")
        Confirm(title, T("This can’t be undone."), T("Delete"), { gone = null }) {
            scope.launch {
                kept = question(address, folder, "history_delete", "ids" to list.map { it.id }).optInt("kept")
                all = pasts(address)
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun One(address: String, name: String, opened: Past, back: () -> Unit) {
    var s by remember { mutableStateOf(opened) }
    var view by remember { mutableStateOf<Span?>(null) }
    var data by remember { mutableStateOf<Columns?>(null) }
    var sum by remember { mutableStateOf<Columns?>(null) }
    var verdict by remember { mutableStateOf(opened.verdict) }
    // Every rough stretch is listed, or the worst three.
    var every by remember { mutableStateOf(false) }
    val touch = remember { mutableStateOf<Offset?>(null) }
    val shown = view ?: s.range
    val scope = rememberCoroutineScope()
    suspend fun read(span: Span, n: Int) =
        Columns(span, question(address, folder, "history_range", "id" to s.id, "from" to span.from, "to" to span.to, "columns" to n))
    /** Keeps a view inside the session, and no closer than 20 seconds. */
    fun look(span: Span) {
        val length = span.length.coerceIn(min(20.0, s.range.length), s.range.length)
        val start = ((span.from + span.to - length) / 2).coerceIn(s.range.from, s.range.to - length)
        view = Span(start, start + length).takeIf { it != s.range }
        touch.value = null
    }
    LaunchedEffect(s.live) {
        while (s.live) {
            delay(5000)
            val old = s.range
            val new = pasts(address).firstOrNull { it.id == s.id } ?: continue
            // What shows follows the end while it is there.
            view = view?.let { if (it.to >= old.to - 1) Span(it.from + new.range.to - old.to, new.range.to) else it }
            s = new
        }
    }
    val part = view != null
    val today = if (s.live) T("Running now") else day(s.start)
    val fine = shown.length < 120
    BackHandler(part) { look(s.range) }
    Screen(name, back, part = T("Sessions")) {
        Column {
            Text(if (part) F("{from} to {to}", clock(shown.from, fine), clock(shown.to, fine)) else today, style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold)
            if (part) Row(verticalAlignment = Alignment.CenterVertically) {
                val time = length(shown.length)
                Text(when {
                    s.live -> F("{time} of the running session", time)
                    ago(s.start) == 0L -> F("{time} of today’s session", time)
                    ago(s.start) == 1L -> F("{time} of yesterday’s session", time)
                    else -> F("{time} of {day}", time, today)
                }, color = haze, fontSize = 14.sp)
                TextButton({ look(s.range) }, contentPadding = PaddingValues(10.dp, 0.dp)) { Text(T("Show all of it")) }
            } else {
                val times = if (s.live) F("Since {from}", clock(s.start)) else F("{from} to {to}", clock(s.start), clock(s.end))
                Text("$times · ${length(s.end - s.start)} · ${F("{size} used", size(s.bytes))}", color = haze, fontSize = 14.sp)
                if (s.range.from > s.start) Text(F("The start has dropped off. This begins {day} at {time}.", day(s.range.from), clock(s.range.from)), color = haze, fontSize = 14.sp)
            }
        }
        BoxWithConstraints(Modifier.fillMaxWidth().background(panel, RoundedCornerShape(14.dp)).padding(16.dp)) {
            val figures = @Composable {
                FlowRow(horizontalArrangement = Arrangement.spacedBy(26.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    for ((value, what) in verdict.figures) Column {
                        Text(value, fontSize = 20.sp, fontWeight = FontWeight.SemiBold)
                        Text(what, color = haze, fontSize = 14.sp)
                    }
                }
            }
            val words = @Composable {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Word(verdict, large = true)
                    Text(verdict.line, color = haze)
                }
            }
            if (maxWidth > 560.dp) Row(horizontalArrangement = Arrangement.spacedBy(24.dp)) { Box(Modifier.weight(1f)) { words() }; figures() }
            else Column(verticalArrangement = Arrangement.spacedBy(14.dp)) { words(); figures() }
        }
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val n = max(20, (maxWidth.value / 2).toInt())
            LaunchedEffect(shown, n) {
                data = read(shown, n)
                val told = question(address, folder, "history_verdict", "id" to s.id, "from" to shown.from, "to" to shown.to)
                if (told.has("word")) verdict = Verdict(told)
                sum = read(shown, 1)
            }
            Marks(s, data, shown)
        }
        Notable(s, verdict, shown, every, { every = !every }, ::look)
        Lanes(s, data, shown, touch, ::look) { look(s.range) }
        RanOn(s, name, sum)
    }
}

/** The bar, with the times below it. */
@Composable
private fun Marks(s: Past, data: Columns?, shown: Span) = Column {
    val text = rememberTextMeasurer(64)
    Ribbon(data?.get("marks") ?: s.marks.takeIf { shown == s.range } ?: FloatArray(0), 18, Modifier.semantics { contentDescription = T("How it went over time") })
    Canvas(Modifier.fillMaxWidth().height(20.dp)) {
        val (step, times) = steps(shown, size.width / density)
        for (t in times) {
            val x = shown.x(t, size.width)
            val words = text.measure(clock(t, step < 60), TextStyle(haze, 12.sp))
            if (x > words.size.width / 2 && x < size.width - words.size.width / 2) drawText(words, topLeft = Offset(x - words.size.width / 2, 4.dp.toPx()))
        }
    }
}
private fun Span.x(t: Double, width: Float) = ((t - from) / length).toFloat() * width
/** Even times for the axis, and how far apart they are. */
private fun steps(shown: Span, wide: Float): Pair<Int, List<Double>> {
    val all = listOf(5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 14400, 21600)
    val step = all.firstOrNull { shown.length / it <= max(wide / 90f, 2f) } ?: 43200
    val zone = at(shown.from).offset.totalSeconds
    val first = ceil((shown.from + zone) / step) * step - zone
    return step to generateSequence(first) { it + step }.takeWhile { it <= shown.to }.toList()
}

/** What stood out: the worst stretches in order of time, and codec changes. */
@Composable
private fun Notable(s: Past, verdict: Verdict, shown: Span, every: Boolean, toggle: () -> Unit, look: (Span) -> Unit) {
    val fine = shown.length < 1200
    fun around(span: Span, room: Double) = Span(span.from - room, span.to + room)
    val changes = s.changes.filter { it.first in shown }
    if (verdict.rough.isEmpty() && changes.isEmpty()) return
    Column {
        Row(Modifier.heightIn(min = 40.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(T("Worth a look"), Modifier.weight(1f), color = haze, fontWeight = FontWeight.SemiBold)
            if (verdict.rough.size > 3) TextButton(toggle) { Text(if (every) T("Show the worst 3") else F("Show all {n}", verdict.rough.size)) }
        }
        @Composable
        fun Item(time: String, what: String, go: () -> Unit) {
            HorizontalDivider(color = lines)
            Row(Modifier.fillMaxWidth().clickable(onClick = go).heightIn(min = 44.dp).padding(vertical = 8.dp), Arrangement.spacedBy(10.dp), Alignment.CenterVertically) {
                Text(time, Modifier.width(with(LocalDensity.current) { 15.sp.toDp() } * if (fine) 6.5f else 5.1f), fontWeight = FontWeight.Medium, fontSize = 15.sp)
                Text(what, Modifier.weight(1f), color = haze, fontSize = 15.sp)
                Text("›", color = haze)
            }
        }
        for (r in verdict.rough) if (every || r.rank < 3)
            Item(clock(r.span.from, fine), r.why) { look(around(r.span, max(30.0, r.span.length * 0.15))) }
        if (changes.isNotEmpty()) {
            val (first, last) = changes.first() to changes.last()
            val what = when (changes.size) { 1 -> first.second; 2 -> F("Codec changed twice. {codec}", last.second); else -> N(changes.size, "Codec changed once. {codec}", "Codec changed {n} times. {codec}", last.second) }
            Item(clock(first.first, fine), what) { look(around(Span(first.first, last.first), 60.0)) }
        }
    }
}

// The lanes, in dp: each has its name and scale above it.

/** Milliseconds a finished frame waited, before it counts as a stutter. */
private const val STUTTER = 250f
private const val HEAD = 22f
private const val HIGH = 40f
private const val GAP = 6f
private const val TALL = 3 * (HEAD + HIGH) + 2 * GAP
private const val CARD = 178f
private fun floor(lane: Int) = lane * (HEAD + HIGH + GAP) + HEAD + HIGH
private class Lane(val name: String, val scale: String, val top: Float, val value: (Int) -> Float) {
    fun y(lane: Int, i: Int) = floor(lane) - min(value(i) / top, 1f) * HIGH
}
private fun lanes(d: Columns): List<Lane> {
    fun most(key: String, share: Double): Float {
        val all = d[key].filter { it > 0 }.sorted()
        return if (all.isEmpty()) 0f else all[min(all.size - 1, (all.size * share).toInt())]
    }
    val delay = listOf(25, 50, 100, 200, 400, 800).firstOrNull { it >= most("delay", 0.98) * 1.1 } ?: 1600
    val frames = listOf(30, 60, 120, 240).firstOrNull { it >= most("frames", 1.0) } ?: 480
    val want = max(most("kbps", 0.98) / 1000 * 1.1, 0.01)
    val step = 10.0.pow(floor(log10(want)))
    val mbps = (listOf(1, 2, 3, 5).firstOrNull { it * step >= want } ?: 10) * step
    val top = "%.2f".format(mbps).trimEnd('0').trimEnd('.', ',')
    val rates = if (most("kbps", 1.0) / 1000 > mbps) F("0 to {mbps} Mb/s, peaks cut off", top) else F("0 to {mbps} Mb/s", top)
    // Below zero is a number nobody has.
    return listOf(
        Lane(T("Delay"), F("0 to {delay} ms", delay), delay.toFloat()) { i -> d["delay"][i].let { if (it > 0) it else -1f } },
        Lane(T("Frame rate"), F("0 to {frames} fps", frames), frames.toFloat()) { d["frames"][it] },
        Lane(T("Bitrate"), rates, mbps.toFloat()) { d["kbps"][it] / 1000 },
    )
}

/** Delay, frame rate and bitrate on the same times, with one card beside the
 *  finger or the mouse. */
@Composable
private fun Lanes(s: Past, data: Columns?, shown: Span, touch: MutableState<Offset?>, look: (Span) -> Unit, whole: () -> Unit) = BoxWithConstraints(Modifier.fillMaxWidth().height(TALL.dp)) {
    val width = maxWidth.value
    val text = rememberTextMeasurer(64)
    val now by rememberUpdatedState(shown)
    val act by rememberUpdatedState(look)
    val all by rememberUpdatedState(whole)
    val density = LocalDensity.current.density
    // Larger text, as far as there is room for it.
    val larger = min(LocalDensity.current.fontScale, 1.3f)
    val wide = CARD * larger
    fun time(px: Float) = now.from + (px / density / width).coerceIn(0f, 1f) * now.length
    fun zoom(px: Float, by: Double) = time(px).let { t -> act(Span(t - (t - now.from) * by, t + (now.to - t) * by)) }
    val gestures = Modifier.pointerInput(width) {
        // Two fingers pinch, before anything else sees them.
        awaitEachGesture {
            awaitFirstDown(false, PointerEventPass.Initial)
            do {
                val e = awaitPointerEvent(PointerEventPass.Initial)
                if (e.changes.count { it.pressed } > 1) {
                    val by = 1.0 / e.calculateZoom()
                    if (by != 1.0) zoom(e.calculateCentroid().x, by)
                    e.changes.forEach { it.consume() }
                }
            } while (e.changes.any { it.pressed })
        }
    }.pointerInput(width) {
        // A mouse shows the card as it moves, and its wheel zooms.
        awaitPointerEventScope {
            while (true) {
                val e = awaitPointerEvent()
                val p = e.changes.first()
                if (p.type != PointerType.Mouse) continue
                when (e.type) {
                    PointerEventType.Move, PointerEventType.Enter -> if (!p.pressed) touch.value = p.position
                    PointerEventType.Exit -> touch.value = null
                    PointerEventType.Scroll -> if (p.scrollDelta.y < 0 || now != s.range) {
                        zoom(p.position.x, 1.25.pow(p.scrollDelta.y.toDouble()))
                        p.consume()
                    }
                }
            }
        }
    }.pointerInput(Unit) {
        detectTapGestures(onDoubleTap = { all() }) { p -> touch.value = if (touch.value == null) p else null }
    }.pointerInput(width) {
        // Across, a finger slides a zoomed chart; up or down is the page's.
        detectHorizontalDragGestures { change, dx ->
            if (now != s.range) {
                val by = -dx / density / width * now.length
                act(Span(now.from + by, now.to + by))
                change.consume()
            }
        }
    }.pointerInput(width) {
        // The last one sees each move first, so what it takes is no drag and no tap.
        // A finger that rests shows the numbers after 0.2 s (LocalViewConfiguration below).
        detectDragGesturesAfterLongPress({ touch.value = it }) { change, _ -> touch.value = change.position }
    }
    val d = data?.takeIf { it.indices.any() }
    val lanes = remember(d) { d?.let(::lanes).orEmpty() }
    fun x(t: Double) = shown.x(t, width)
    val base = LocalViewConfiguration.current
    val quick = remember(base) { object : ViewConfiguration by base { override val longPressTimeoutMillis = 200L } }
    CompositionLocalProvider(LocalViewConfiguration provides quick) {
    Canvas(Modifier.fillMaxSize().then(gestures).semantics { contentDescription = F("Delay, frame rate and bitrate from {from} to {to}", clock(shown.from), clock(shown.to)) }) {
        scale(density, Offset.Zero) {
            if (d == null) return@scale
            val seconds = d["seconds"]
            fun at(i: Int) = x(d.span.from + (i + 0.5) / seconds.size * d.span.length)
            val times = steps(shown, width).second
            lanes.forEachIndexed { n, lane ->
                val y = floor(n)
                val name = buildAnnotatedString {
                    withStyle(SpanStyle(mist, 13.sp, FontWeight.SemiBold)) { append(lane.name) }
                    append("  ${lane.scale}")
                }
                drawText(text.measure(name, TextStyle(haze, 12.sp), density = Density(1f, larger)), topLeft = Offset(0f, y - HIGH - HEAD + 1))
                for (t in times) drawRect(lines.copy(alpha = 0.6f), Offset(x(t), y - HIGH), Size(1f, HIGH))
                drawRect(lines, Offset(0f, y), Size(width, 1f))
                clipRect(0f, y - HIGH - 2, width, y + 1) {
                    var i = 0
                    while (i < seconds.size) {
                        fun known(i: Int) = i < seconds.size && seconds[i] > 0 && lane.value(i) >= 0
                        if (!known(i)) { i++; continue }
                        // One unbroken stretch.
                        val a = i
                        val line = Path().apply { moveTo(at(i), lane.y(n, i)) }
                        while (known(i + 1)) { i++; line.lineTo(at(i), lane.y(n, i)) }
                        if (i == a) line.relativeLineTo(1.5f, 0f)
                        drawPath(Path().apply { addPath(line); lineTo(at(i), y); lineTo(at(a), y); close() }, haze.copy(alpha = 0.16f))
                        drawPath(line, mist.copy(alpha = 0.8f), style = Stroke(1.4f, join = StrokeJoin.Round))
                        i++
                    }
                }
            }
            for (i in seconds.indices) if (d["wait"][i] >= STUTTER) drawRect(rough, Offset(at(i) - 1, floor(0) - 10), Size(2f, 10f))
        }
    }
    }
    val p = touch.value?.takeIf { d != null } ?: return@BoxWithConstraints
    val line = (p.x / density).coerceIn(0f, width)
    val t = time(p.x)
    val i = ((t - d!!.span.from) / d.span.length * d.indices.count()).toInt().coerceIn(d.indices)
    val on = d["seconds"][i] > 0
    Canvas(Modifier.fillMaxSize()) {
        scale(density, Offset.Zero) {
            drawRect(mist.copy(alpha = 0.6f), Offset(line, HEAD - 4), Size(1f, TALL - HEAD + 4))
            if (on) lanes.forEachIndexed { n, lane -> if (lane.value(i) >= 0) drawCircle(mist, 3.5f, Offset(line, lane.y(n, i))) }
        }
    }
    // Every value of this moment, beside the finger and never under it.
    val left = line + 12 + wide > width && line > width / 2
    CompositionLocalProvider(LocalDensity provides Density(density, larger)) { Column(
        Modifier.layout { m, c ->
            val card = m.measure(c.copy(minWidth = 0, minHeight = 0, maxHeight = Constraints.Infinity))
            layout(c.maxWidth, c.maxHeight) {
                val room = c.maxHeight - card.height
                val y = p.y.roundToInt() - card.height / 2
                card.place(((if (left) line - 12 - wide else line + 12).coerceIn(0f, max(width - wide, 0f)) * density).roundToInt(), if (room > 0) y.coerceIn(0, room) else room / 2)
            }
        }.width(wide.dp).background(Color(0xFF13213F), RoundedCornerShape(10.dp)).border(1.dp, haze.copy(alpha = 0.5f), RoundedCornerShape(10.dp)).padding(12.dp, 8.dp),
        Arrangement.spacedBy(2.dp),
    ) {
        @Composable
        fun Value(name: String, value: String) = Row {
            Text(name, Modifier.weight(1f), color = haze, fontSize = 13.sp, lineHeight = 18.sp)
            Text(value, fontSize = 13.sp, lineHeight = 18.sp, style = LocalTextStyle.current.copy(fontFeatureSettings = "tnum"))
        }
        Text(clock(t, shown.length < 7200), fontSize = 14.sp, fontWeight = FontWeight.SemiBold)
        if (on) {
            val (delay, wait) = d["delay"][i] to d["wait"][i]
            Value(T("Delay"), if (delay > 0) F("{ms} ms", "%.0f".format(delay)) else "–")
            Value(T("Frame rate"), F("{fps} fps", "%.0f".format(d["frames"][i])))
            Value(T("Bitrate"), rate(d["kbps"][i]))
            Value(T("Longest wait"), if (delay > 0 || wait > 0) F("{ms} ms", "%.0f".format(wait)) else "–")
            Value(T("Lost"), F("{percent}%", "%.1f".format(d["loss"][i])))
        } else {
            val gap = s.breaks.firstOrNull { t >= it.span.from - 1 && t <= it.span.to }
            Value(gap?.why ?: T("Not connected"), "")
            if (gap != null && gap.span.length > 0) Value(F("Back after {time}", length(gap.span.length)), "")
        }
    } }
}

/** Hardware, codec and average load, both sides, folded away. */
@Composable
private fun RanOn(s: Past, name: String, sum: Columns?) {
    if (s.sides.all { it.isEmpty() }) return
    var open by remember { mutableStateOf(false) }
    HorizontalDivider(color = lines)
    Row(Modifier.fillMaxWidth().clickable { open = !open }.heightIn(min = 44.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(T("Computers and codec"), Modifier.weight(1f), fontWeight = FontWeight.Medium)
        Text(if (open) "−" else "+", color = haze, fontSize = 20.sp)
    }
    fun load(vararg keys: String) = keys.zip(listOf(T("Processor use"), T("Graphics use"), "Laminar")).mapNotNull { (key, what) ->
        val value = sum?.get(key)?.firstOrNull() ?: -1f
        if (value < 0 || sum?.get("seconds")?.firstOrNull() == 0f) null
        else "%.0f".format(value).let { what to if (what == "Laminar") F("{percent}% of one core", it) else F("{percent}% on average", it) }
    }
    val busy = listOf(load("hostCpu", "hostGpu", "hostApp"), load("cpu", "gpu", "app"))
    if (open) for ((i, who) in listOf(F("{name}, sending", name), T("This phone, showing")).withIndex()) Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(who, fontWeight = FontWeight.Medium)
        if (s.sides[i].isEmpty()) Text(T("Not in this log"), color = haze, fontSize = 14.sp)
        for ((key, value) in s.sides[i] + busy[i]) Row(horizontalArrangement = Arrangement.spacedBy(14.dp)) {
            Text(key, Modifier.width(100.dp), color = haze, fontSize = 14.sp)
            Text(value, fontSize = 14.sp)
        }
    }
}
