package `in`.kix.laminar

import android.Manifest.permission.RECORD_AUDIO
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Bitmap
import android.view.HapticFeedbackConstants
import android.view.KeyEvent
import android.widget.Toast
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.animation.*
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.EaseInOut
import androidx.compose.animation.core.EaseOut
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.animateOffsetAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.*
import androidx.compose.foundation.gestures.*
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.*
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.input.pointer.AwaitPointerEventScope
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.nio.ByteBuffer
import kotlin.math.max
import kotlin.math.min
import kotlin.math.sign

val flow = Color(0xFF3EE6DA)
val coral = Color(0xFFFF7A6B)
val amber = Color(0xFFF5B94A)

const val KEYS = 52f
private const val HEAD = 48f
/** An icon of clients/icons, a mask of 256 by 256. */
@Composable
fun Icon(name: String, tint: Color, size: Float = 20f) {
    val context = LocalContext.current
    val icon = remember(name) {
        val mask = ByteBuffer.wrap(context.assets.open("$name.a8").use { it.readBytes() })
        Bitmap.createBitmap(256, 256, Bitmap.Config.ALPHA_8).apply { copyPixelsFromBuffer(mask); setHasMipMap(true) }.asImageBitmap()
    }
    Image(icon, null, Modifier.size(size.dp), colorFilter = ColorFilter.tint(tint))
}

/** A shortcut's one icon; the key cap has its last key written in it. */
@Composable
fun ShortcutIcon(s: Shortcut, tint: Color, size: Float = 20f) = Box(Modifier.size(size.dp), Alignment.Center) {
    Icon("sc.${if (s.icon in Shortcut.ICONS) s.icon else "command"}", tint, size)
    if (s.icon == "key") {
        val cap = s.keys.lastOrNull()?.let(Shortcut::capName) ?: ""
        Text(cap, color = tint, fontSize = (size * if (cap.length > 1) 0.32f else 0.46f).sp, fontWeight = FontWeight.Bold, maxLines = 1, softWrap = false)
    }
}

@Composable
fun Mark(health: Int, height: Float = 11f) {
    val waves = remember {
        val all = JSONArray(Native.mark())
        List(all.length()) { i ->
            val points = all.getJSONArray(i)
            Path().apply {
                for (k in 0 until points.length()) {
                    val p = points.getJSONArray(k)
                    val (x, y) = List(2) { p.getDouble(it).toFloat() }
                    if (k == 0) moveTo(x, y) else lineTo(x, y)
                }
                close()
            }
        }
    }
    Canvas(Modifier.size((height * 4 / 3).dp, height.dp)) {
        scale(size.width / 40, Offset.Zero) {
            waves.forEachIndexed { i, wave -> drawPath(wave, listOf(coral, amber, flow)[health], if (health == 1 && i == 3) 0.35f else 1f) }
        }
    }
}

/** A stream's window can't be blurred from here, so the glass is darker than
 *  the Duo's; not black, as most of a phone's screen is that beside the picture. */
val smoke = Color(0xFF25282B)
fun Modifier.glass(shape: Shape, faint: Float = 0f, fill: Float = 0.55f): Modifier {
    val edge = listOf(0.18f - 0.06f * faint, 0.12f * faint).map { Color.White.copy(alpha = it) }
    return background(smoke.copy(alpha = min(1f, fill + 0.17f + 0.05f * faint)), shape).border(1.dp, Brush.verticalGradient(edge), shape).clip(shape)
}

/** The quick menu, More and the modifier keys, over a stream in a window of
 *  `full` dp whose free part is `window`. ViewerControls in clients/apple/Controls.swift. */
@Composable
fun Controls(state: JSONObject, quick: QuickMenu, window: Rect, full: Size, typing: Boolean, keyboard: (Boolean) -> Unit, end: () -> Unit) {
    val context = LocalContext.current
    val view = LocalView.current
    val scope = rememberCoroutineScope()
    var keys by remember { mutableStateOf(false) }
    var hints by remember { mutableStateOf(false) }
    var editing by remember { mutableStateOf(false) }
    val of = state.getString("menu")
    val without = state.getJSONArray("without").let { a -> List(a.length()) { a.getString(it) } }
    var menu by remember(of, without) { mutableStateOf(Menu.load(context, of, state.getBoolean("mac"), without)) }
    val lesson = remember { Lesson({ context.settings.edit().putBoolean("menu.taught", true).apply() }, context.settings.getBoolean("menu.taught", false)) }
    LaunchedEffect(Unit) { Native.set(0, if (context.settings.getBoolean("direct", true)) 1 else 0) }

    val zoomed = state.getBoolean("zoomed")
    val mac = state.getBoolean("mac")
    val health = state.getInt("health")
    // Not on the menu where the computer has no dictation (lib.rs `without`).
    val offered = !state.isNull("dictating")
    val dictating = offered && state.getBoolean("dictating")
    val row = typing || keys
    val bottom = window.bottom - if (row) KEYS + 4 else 0f
    val direct = state.getBoolean("direct")
    val hears = state.getJSONArray("mic").getBoolean(0)
    val on = state.getJSONArray("mic").getBoolean(1)
    // Open. Switched on without it: it waits for an app there to listen.
    val live = state.getJSONArray("mic").getBoolean(2)
    // Turns on the microphone (2) or dictation (7), once the phone allows it.
    var wants by remember { mutableIntStateOf(2) }
    val ask = rememberLauncherForActivityResult(RequestPermission()) { if (it) Native.set(wants, 1) }
    fun listen(what: Int, value: Boolean) {
        wants = what
        if (value && context.checkSelfPermission(RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) ask.launch(RECORD_AUDIO)
        else Native.set(what, if (value) 1 else 0)
    }
    fun say(text: String) = Toast.makeText(context, text, Toast.LENGTH_SHORT).show()

    /** How a spot looks now: on the ring and, for one that was taken off it, in More. */
    fun face(id: String): SpotFace {
        val spot = RingSpot.entries.firstOrNull { it.id == id } ?: return menu.shortcut(id).let { SpotFace(it?.title(!mac) ?: "", "", own = it) }
        val title = T(if (mac) spot.mac ?: spot.title else spot.title)
        val then = T(spot.then ?: spot.title)
        return when (spot) {
            RingSpot.Pointer -> SpotFace(if (direct) title else then, if (direct) spot.icon else spot.thenIcon ?: spot.icon)
            RingSpot.Keyboard -> SpotFace(if (typing) then else title, if (typing) "keyboard.down" else spot.icon, if (typing) flow else mist)
            RingSpot.Dictate -> SpotFace(if (dictating) then else title, spot.icon, if (dictating) coral else mist, !offered)
            else -> SpotFace(title, spot.icon)
        }
    }
    /** What a spot does. */
    fun act(id: String) {
        val no = T("The computer can’t accept these keys")
        when (RingSpot.entries.firstOrNull { it.id == id }) {
            null -> menu.shortcut(id)?.let { if (!Native.combo(it.keys.toIntArray())) say(no) }
            RingSpot.Laminar -> { if (typing) keyboard(false); quick.more = true }
            RingSpot.Pointer -> {
                context.settings.edit().putBoolean("direct", !direct).apply()
                Native.set(0, if (direct) 0 else 1)
                say(if (direct) T("Pointer: slide to move, tap to click") else T("Touch: tap to click, swipe to scroll"))
            }
            RingSpot.Dictate -> if (offered) listen(7, !dictating) else say(T("Dictation isn’t available on the computer"))
            RingSpot.Keyboard -> keyboard(!typing)
            RingSpot.Search -> {
                if (!Native.spot(id)) say(no)
                // What is searched for has to be typed.
                else if (!typing && context.resources.configuration.keyboard == Configuration.KEYBOARD_NOKEYS) scope.launch { delay(150); keyboard(true) }
            }
            else -> if (!Native.spot(id)) say(no)
        }
    }
    SideEffect {
        quick.spots = menu.shown
        quick.width = full.width
        quick.height = full.height
        quick.top = window.top
        quick.bottom = max(window.top + 1, bottom)
        quick.act = ::act
        quick.dictating = dictating
        quick.hush = { listen(7, false) }
        quick.told = lesson::told
        quick.feel = { view.performHapticFeedback(it) }
        quick.letter = { code ->
            when (code) {
                KeyEvent.KEYCODE_D -> { quick.closeAll(); act("dictate"); true }
                KeyEvent.KEYCODE_Q -> { quick.closeAll(); end(); true }
                else -> false
            }
        }
    }
    DisposableEffect(quick) { onDispose { quick.closeAll() } }
    LaunchedEffect(typing) { if (typing) quick.more = false }
    BackHandler { if (quick.shown || quick.more) quick.closeAll() else quick.openSide(false) }

    if (health < 2 || live) EdgeSigns(full, window.center.y, health, live)
    // The menu for those who can't pull: a screen reader's button for it.
    Box(Modifier.absoluteOffset((window.right - 44).dp, (window.center.y - 22).dp).size(44.dp).semantics {
        contentDescription = T("Quick menu")
        role = Role.Button
        onClick { quick.openSide(false); true }
        customActions = menu.shown.map { id -> CustomAccessibilityAction(face(id).title) { act(id); true } }
    })
    // Everywhere outside closes; a finger may also slide to a spot, a mouse point at it.
    if (quick.waiting || quick.more) Box(
        Modifier.fillMaxSize().pointerInput(quick) {
            awaitPointerEventScope {
                while (true) {
                    val e = awaitPointerEvent()
                    val p = e.changes.first()
                    val (x, y) = p.position / density
                    e.changes.forEach { it.consume() }
                    when (e.type) {
                        PointerEventType.Press, PointerEventType.Move -> if (p.pressed) { if (quick.waiting) quick.moved(x, y) } else quick.point(x, y)
                        PointerEventType.Release -> if (quick.waiting) quick.up(x, y) else quick.more = false
                    }
                }
            }
        },
    )
    RingView(quick, health, live, ::face)
    val reader = context.getSystemService(android.view.accessibility.AccessibilityManager::class.java).isTouchExplorationEnabled
    if (quick.waiting && reader) SpotButtons(quick, ::face)
    AnimatedVisibility(
        quick.more && !typing, Modifier.absoluteOffset(window.left.dp, window.top.dp).size(window.width.dp, (bottom - window.top).dp),
        enter = fadeIn(tween(140, easing = EaseOut)) + scaleIn(tween(140, easing = EaseOut), 0.96f), exit = fadeOut(tween(120)),
    ) {
        More(state, quick.now, window, bottom, zoomed, live = on, hears = hears, spare = RingSpot.entries.filter { s ->
            "android" in s.on && s.id !in without && s.id !in menu.shown && PanelItem.entries.none { it.name == s.id }
        }.map { it.id to face(it.id).title }, shown = menu.shown, keys = keys, close = { quick.more = false }, spot = ::act, help = { hints = true }) { item ->
            when (item) {
                PanelItem.keyboard -> keyboard(true)
                PanelItem.keys -> keys = !keys
                PanelItem.fit -> Native.set(1, 0)
                PanelItem.bringHere -> Native.set(11, 0)
                PanelItem.editBar -> editing = true
                // The computer's microphone for its apps: why it can't be had, or that it waits.
                PanelItem.microphone -> if (hears) listen(2, !on) else say(T("Virtual microphone isn’t set up on the computer"))
                // At once: nobody gets here by accident.
                PanelItem.end -> end()
                else -> {}
            }
        }
    }

    if (hints) Gestures(direct) { hints = false }
    Column(
        Modifier.absoluteOffset(window.left.dp, window.top.dp).size(window.width.dp, window.height.dp).padding(6.dp),
        Arrangement.Bottom, Alignment.CenterHorizontally,
    ) {
        // DictationCaption in clients/apple/Dictation.swift. The newest words matter most.
        if (dictating && !quick.more) Row(
            Modifier.padding(bottom = 10.dp).glass(CircleShape).height(44.dp).padding(start = 16.dp), Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
        ) {
            Icon("dictate", flow)
            Text(state.getString("caption"), Modifier.weight(1f, false), overflow = TextOverflow.StartEllipsis, maxLines = 1)
            IconButton({ listen(7, false) }, Modifier.semantics { contentDescription = T("Stop dictation") }) { Icon("xmark", mist) }
        }
        if (row) Keys(state.getJSONArray("modifiers"), mac, if (typing) { { keyboard(false) } } else null)
    }
    if (lesson.step in 1..3 && !lesson.out && !hints && !quick.more && !editing) PullSigns(full, window.center.y)
    if (lesson.step > 0 && !hints && !quick.more && !editing) Box(Modifier.absoluteOffset(window.left.dp, window.top.dp).size(window.width.dp, window.height.dp).padding(12.dp), Alignment.TopCenter) { LessonCard(lesson, Modifier) }
    val app = state.optString("administrator")
    if (app.isNotEmpty()) Box(
        Modifier.absoluteOffset(window.left.dp, window.top.dp).width(window.width.dp).padding(horizontal = 24.dp, vertical = 12.dp),
        Alignment.TopCenter,
    ) {
        // Only the app name can be shortened. TalkBack gets the full line.
        val words = F("Administrator control: {app}", "\uFFFC").split('\uFFFC')
        Row(Modifier.glass(CircleShape, fill = 0.88f).padding(16.dp, 9.dp).clearAndSetSemantics {
            contentDescription = words.joinToString(app)
            liveRegion = LiveRegionMode.Polite
        }, verticalAlignment = Alignment.CenterVertically) {
            ProvideTextStyle(LocalTextStyle.current.copy(color = mist, fontSize = 14.sp, fontWeight = FontWeight.Medium)) {
                Text(words.first())
                Text(app, Modifier.weight(1f, false), maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (words.size > 1) Text(words.last())
            }
        }
    }
    if (editing) Dialog({ editing = false }, DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false)) {
        EditMenu(menu, mac, Menu.first(of, without), { menu = it; Menu.save(context, of, it) }, { editing = false; lesson.again() }) { editing = false }
    }
}

/** With the bar gone, what it showed at a glance: a line at each edge where
 *  the menu comes from, amber or coral while the link is slow or lost, and
 *  a coral dot while the computer listens to the microphone. */
@Composable
private fun EdgeSigns(full: Size, y: Float, health: Int, live: Boolean) {
    for (left in listOf(true, false)) {
        val x = if (left) 6f else full.width - 10
        if (health < 2) Box(Modifier.absoluteOffset(x.dp, (y - 22).dp).size(4.dp, 44.dp).background(if (health == 1) amber else coral, CircleShape)
            .semantics { contentDescription = if (health == 1) T("Quick menu, slow connection") else T("Quick menu, poor connection") })
        if (live && !left) MicDot(Modifier.absoluteOffset((x - 1.5f).dp, (y - 36).dp).semantics { contentDescription = T("Microphone on") })
    }
}

/** The spots of a waiting ring for a screen reader, which reads what it can touch. */
@Composable
private fun SpotButtons(quick: QuickMenu, face: (String) -> SpotFace) {
    val r = quick.now
    quick.spots.forEachIndexed { i, id ->
        val at = r.middle + (r.icons.getOrNull(i) ?: return@forEachIndexed)
        Box(Modifier.absoluteOffset((at.x - 24).dp, (at.y - 24).dp).size(48.dp).semantics {
            contentDescription = face(id).title
            role = Role.Button
            onClick { quick.up(at.x, at.y); true }
        })
    }
}

/** More, where the ring was: the computer and its numbers, then the choices
 *  that aren't on the ring as rows, End last in coral. */
@Composable
private fun More(
    state: JSONObject, ring: QuickMenu.Now, window: Rect, bottom: Float, zoomed: Boolean, live: Boolean, hears: Boolean,
    spare: List<Pair<String, String>>, shown: List<String>, keys: Boolean, close: () -> Unit, spot: (String) -> Unit, help: () -> Unit, act: (PanelItem) -> Unit,
) {
    val screens = screens(state.optJSONArray("screens"))
    // In the order and with the names every viewer has (PanelItem, from
    // clients/icons/icons.json "panel"): those it can do now.
    val items = PanelItem.entries.filter {
        "android" in it.on && it.name !in shown && (it != PanelItem.fit || zoomed) && (it != PanelItem.bringHere || state.optBoolean("here")) && (it != PanelItem.screen || screens.size > 1) &&
            (it != PanelItem.sendFiles || state.optBoolean("copies"))
    }
    // Its rows get lower, then scroll, to fit. End session stays in sight under them.
    val room = bottom - window.top - 8
    val high = ((room - 16 - HEAD - 9) / (items.size + spare.size)).coerceIn(30f, 44f)
    // Wider with larger text, as far as there is room.
    val wide = min(280 * with(LocalDensity.current) { 15.sp.toDp().value } / 15, window.width - 16)
    val side = if (ring.whole) Alignment.CenterHorizontally else if (ring.left) Alignment.Start else Alignment.End
    Column(
        // At the ring's side, its middle where the ring's was.
        Modifier.fillMaxSize().padding(horizontal = 8.dp).layout { inner, box ->
            val p = inner.measure(box.copy(minHeight = 0, maxHeight = (box.maxHeight - 8.dp.roundToPx()).coerceAtLeast(0)))
            val y = ((ring.middle.y - window.top).dp.roundToPx() - p.height / 2).coerceIn(4.dp.roundToPx(), max(4.dp.roundToPx(), box.maxHeight - 4.dp.roundToPx() - p.height))
            layout(box.maxWidth, box.maxHeight) { p.place(0, y) }
        }, horizontalAlignment = side,
    ) {
        // Dark enough to read its rows over a page of text. A touch between two rows does nothing.
        Column(Modifier.width(wide.dp).pointerInput(Unit) { detectTapGestures {} }.glass(RoundedCornerShape(24.dp), fill = 0.88f).padding(8.dp)) {
            @Composable
            fun Item(text: String, value: String = "", ink: Color = mist, on: Boolean? = null, enabled: Boolean = true, act: () -> Unit) = Row(
                Modifier.fillMaxWidth().heightIn(min = high.dp).clip(RoundedCornerShape(16.dp)).clickable { act() }.padding(horizontal = 16.dp),
                Arrangement.SpaceBetween, Alignment.CenterVertically,
            ) {
                Text(text, color = ink, fontSize = 15.sp)
                // Two monitors of a kind differ at the end, so that stays.
                if (value.isNotEmpty()) Text(
                    "$value  ›", Modifier.padding(start = 12.dp), mist.copy(alpha = 0.6f), fontSize = 14.sp,
                    overflow = TextOverflow.MiddleEllipsis, maxLines = 1,
                )
                if (on != null) Switch(on, { act() }, Modifier.height(24.dp).scale(0.75f), enabled = enabled)
            }
            // A row whose value is one of `choices`: a tap lists them.
            @Composable
            fun Choose(text: String, choices: List<ScreenChoice>, now: Int, set: (Int) -> Unit) {
                var listed by remember { mutableStateOf(false) }
                Box {
                    Item(text, choices.firstOrNull { it.value == now }?.short ?: "") { listed = true }
                    DropdownMenu(listed, { listed = false }) {
                        val shared = choices.shared()
                        choices.forEachIndexed { i, c ->
                            if (i == shared) Text(c.line, Modifier.padding(start = 12.dp, top = 8.dp, end = 12.dp), mist.copy(alpha = 0.6f), fontSize = 12.sp)
                            DropdownMenuItem({
                                Column(if (c.line.isEmpty()) Modifier else Modifier.padding(vertical = 8.dp)) {
                                    Text(c.name, color = if (c.value == now) flow else mist)
                                    if (c.line.isNotEmpty() && (shared == null || i < shared)) Text(c.line, color = mist.copy(alpha = 0.6f), fontSize = 12.sp)
                                }
                            }, { listed = false; close(); set(c.value) })
                        }
                    }
                }
            }
            Column(Modifier.weight(1f, false).verticalScroll(rememberScrollState())) {
                // The computer, its numbers under it, as on every viewer: the name has the whole line.
                // The gestures: a small help button beside them, not a row.
                Row(Modifier.fillMaxWidth().heightIn(min = HEAD.dp).padding(start = 16.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f).padding(vertical = 6.dp), Arrangement.spacedBy(2.dp, Alignment.CenterVertically)) {
                        Text(state.getString("text"), fontSize = 15.sp, lineHeight = 18.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        Text(PanelItem.detail(state.getInt("rtt"), state.optInt("fps"), state.optDouble("mbps", 0.0).toFloat()), color = mist.copy(alpha = 0.6f), fontSize = 13.sp, lineHeight = 16.sp, maxLines = 1, softWrap = false)
                    }
                    Box(Modifier.size(44.dp).clickable { close(); help() }.semantics { contentDescription = T("Gestures"); role = Role.Button }, Alignment.Center) {
                        // As large as the iPhone's, whatever the phone's text size.
                        val mark = with(LocalDensity.current) { 11.5.dp.toSp() }
                        Box(Modifier.size(17.dp).border(1.4.dp, mist.copy(alpha = 0.6f), CircleShape), Alignment.Center) {
                            Text("?", color = mist.copy(alpha = 0.6f), fontSize = mark, lineHeight = mark, fontWeight = FontWeight.SemiBold,
                                style = androidx.compose.ui.text.TextStyle(lineHeightStyle = androidx.compose.ui.text.style.LineHeightStyle(androidx.compose.ui.text.style.LineHeightStyle.Alignment.Center, androidx.compose.ui.text.style.LineHeightStyle.Trim.None)))
                        }
                    }
                }
                Box(Modifier.padding(horizontal = 16.dp, vertical = 4.dp).fillMaxWidth().height(1.dp).background(Color.White.copy(alpha = 0.12f)))
                for ((id, title) in spare) Item(title) { close(); spot(id) }
                for (item in items) if (item != PanelItem.end) when (item) {
                    PanelItem.keys -> Item(T(if (keys) item.then ?: item.title else item.title)) { close(); act(item) }
                    PanelItem.bandwidth -> Choose(T(item.title), listOf(0, 50, 30, 20, 10, 5, 2).map { (if (it == 0) T("Automatic") else F("Up to {mbps} Mb/s", it)).let { name -> ScreenChoice(it, name, name, "") } }, state.optInt("limit")) { Native.set(9, it) }
                    PanelItem.screen -> Choose(T(item.title), screens, state.optInt("screen")) { Native.set(10, it) }
                    // The system has a picker for each.
                    PanelItem.sendFiles -> (LocalContext.current as Main).let { main ->
                        val address = state.optString("address")
                        Choose(T(item.title), listOf(T("Photos"), T("Files")).mapIndexed { i, name -> ScreenChoice(i, name, "", "") }, -1) { if (it == 0) main.sendPhotos(address) else main.sendFiles(address) }
                    }
                    PanelItem.sound -> state.getBoolean("quiet").let { Item(T(item.title), on = !it) { Native.set(12, if (it) 1 else 0) } }
                    PanelItem.microphone -> Item(T(item.title), on = live, enabled = hears || live) { act(item) }
                    else -> Item(T(item.title)) { close(); act(item) }
                }
            }
            if (PanelItem.end in items) Item(T(PanelItem.end.title), ink = coral) { close(); act(PanelItem.end) }
        }
    }
}

/** GestureHints in clients/apple/Controls.swift, with its words. */
@Composable
private fun Gestures(direct: Boolean, close: () -> Unit) = AlertDialog(
    close, { TextButton(close) { Text(T("Done")) } }, title = { Text(if (direct) T("Touch") else T("Pointer")) }, text = {
        Column(Modifier.verticalScroll(rememberScrollState()), Arrangement.spacedBy(14.dp)) {
            for (line in (if (direct) listOf(
                T("Tap to click where you touch."),
                T("Swipe to scroll what’s under your finger. Touch to stop."),
                T("Touch and hold, then slide, to drag or select. A steady ring means the mouse button is down."),
                T("Touch and hold, or tap with two fingers, to right-click."),
                T("Pinch to zoom. Slide two fingers to move around the screen. Double-tap with two fingers to fit."),
            ) else listOf(
                T("Slide to move the pointer. Tap to click."),
                T("To drag, tap, then touch again and slide. Or touch and hold, then slide."),
                T("To right-click, hold and release, or tap with two fingers."),
                T("Swipe two fingers to scroll. Touch to stop."),
                T("Pinch to zoom; the view follows the pointer. Double-tap with two fingers to fit."),
            )) + listOf(
                T("Slide in from either edge to open the quick menu, where you can also switch between Touch and Pointer."),
                T("Tap with three fingers to show or hide the keyboard."),
                T("Touch and hold with three fingers to middle-click."),
                T("Tap a modifier key once for the next key or click. Double-tap to lock it. Tap again to unlock."),
            )) Text(line)
        }
    },
)

/** Surface.feedback in clients/apple/TouchInput.swift: a buzz, a halo where a click lands, and a ring while a button is down. */
@Composable
fun Rings(keys: () -> Unit, rumble: (Int, Int, Int) -> Unit) {
    val toggle by rememberUpdatedState(keys)
    class Halo(val at: Offset, val color: Color) { val grown = Animatable(0f) }
    fun color(button: Int) = if (button == 1) Color(0xFF0A84FF) else Color.White
    val view = LocalView.current
    val scope = rememberCoroutineScope()
    val halos = remember { mutableStateListOf<Halo>() }
    var held by remember { mutableStateOf<Halo?>(null) }
    LaunchedEffect(Unit) {
        while (true) {
            val text = withContext(Dispatchers.IO) { Native.pulse() }
            if (text == "null") continue
            val p = JSONArray(text)
            val (feel, button) = List(2) { p.getInt(it) }
            if (feel == 6) {
                rumble(button, p.getInt(2), p.getInt(3))
                continue
            }
            val at = Offset(p.getDouble(2).toFloat(), p.getDouble(3).toFloat())
            when (feel) {
                0 -> scope.launch {
                    val halo = Halo(at, color(button)).also(halos::add)
                    halo.grown.animateTo(1f, tween(250))
                    halos -= halo
                }
                1 -> held = Halo(at, color(button))
                2 -> held = null
                9 -> toggle()
                5 -> held = held?.let { Halo(at, it.color) }
            }
            val buzz = when (feel) {
                0 -> if (button != 0) HapticFeedbackConstants.CONTEXT_CLICK else null
                1 -> HapticFeedbackConstants.LONG_PRESS
                2 -> HapticFeedbackConstants.GESTURE_END
                3, 4 -> HapticFeedbackConstants.CLOCK_TICK
                else -> null
            }
            if (buzz != null) view.performHapticFeedback(buzz)
        }
    }
    Canvas(Modifier.fillMaxSize()) {
        fun ring(halo: Halo, scale: Float, alpha: Float) {
            val at = halo.at * density
            val size = scale * density
            drawCircle(halo.color, 20 * size, at, 0.12f * alpha)
            drawCircle(Color.Black, 18.5f * size, at, 0.45f * alpha, Stroke(6 * size))
            drawCircle(halo.color, 18.5f * size, at, alpha, Stroke(3 * size))
        }
        halos.forEach { ring(it, 0.32f + 1.13f * it.grown.value, 1 - it.grown.value) }
        held?.let { ring(it, 1f, 1f) }
    }
}

private val keyFill = Color(0xFF474747)

/** True once the finger lifts, false if something else took it, null after `ms`. */
private suspend fun AwaitPointerEventScope.lifted(ms: Long = Int.MAX_VALUE.toLong()) =
    withTimeoutOrNull(ms) { waitForUpOrCancellation() != null }

/** A key that repeats acts at once and again while held. The others act when let go, or do `hold` if held. */
@Composable
private fun Key(
    name: String, modifier: Modifier, act: () -> Unit, repeats: Boolean = false, hold: (() -> Unit)? = null,
    fill: Color = keyFill, value: String = "", code: Int? = null, content: @Composable BoxScope.() -> Unit,
) {
    var down by remember { mutableStateOf(false) }
    val press by rememberUpdatedState(act)
    val held by rememberUpdatedState(hold)
    Box(
        modifier.fillMaxHeight().clip(RoundedCornerShape(8.dp)).background(if (down) Color(0xFF6B6B6B) else fill)
            .semantics { contentDescription = name; role = Role.Button; stateDescription = value; onClick { press(); true } }
            .pointerInput(repeats) {
                awaitEachGesture {
                    awaitFirstDown()
                    down = true
                    if (code != null) {
                        // A computer key: down while the finger is on it, as a
                        // keyboard's; one that repeats goes down again while held.
                        Native.hold(code, true)
                        try {
                            var wait = 450L
                            while (lifted(if (repeats) wait else Long.MAX_VALUE) == null) { Native.hold(code, true); wait = 70 }
                        } finally {
                            Native.hold(code, false)
                            down = false
                        }
                    } else if (repeats) {
                        press()
                        var wait = 450L
                        while (lifted(wait) == null) { press(); wait = 70 }
                    } else {
                        val up = if (held == null) lifted() else lifted(500)
                        if (up == true) press()
                        if (up == null) { held?.invoke(); lifted() }
                    }
                    down = false
                }
            },
        Alignment.Center, content = content,
    )
}

/**
 * ModifierRow in clients/apple/Controls.swift: ten keys over the keyboard's ten columns, and more behind the last one.
 * A modifier lasts for one key, or stays after two taps. The first one held is pressed by itself.
 */
@Composable
private fun Keys(modifiers: JSONArray, mac: Boolean, hide: (() -> Unit)?) = Row(
    // A touch between two keys is not for the picture behind them.
    Modifier.widthIn(max = 860.dp).fillMaxWidth().height(48.dp).pointerInput(Unit) {}
        .background(Color(0xFF202020), RoundedCornerShape(24.dp)).padding(5.dp),
    Arrangement.spacedBy(5.dp), Alignment.CenterVertically,
) {
    var page by remember { mutableIntStateOf(0) }
    var last by remember { mutableStateOf(-1 to 0L) }
    val column = Modifier.weight(1f)
    val view = LocalView.current
    @Composable
    fun Label(text: String, color: Color = Color.White) =
        Text(text, color = color, fontSize = if (text.length > 1) 12.sp else 18.sp, fontWeight = FontWeight.Medium, maxLines = 1, softWrap = false)
    @Composable
    fun Press(name: String, code: Int, label: String = name, repeats: Boolean = false, modifier: Modifier = column) =
        Key(name, modifier, { Native.key(code, true) }, repeats, code = code) { Label(label) }
    @Composable
    fun Arrow(name: String, code: Int, turn: Float, modifier: Modifier) = Key(name, modifier, { Native.key(code, true) }, true, code = code) {
        Canvas(Modifier.size(9.dp).rotate(turn)) {
            drawPath(Path().apply { moveTo(size.width / 2, 0f); lineTo(size.width, size.height); lineTo(0f, size.height); close() }, Color.White)
        }
    }
    @Composable
    fun Arrows() {
        Arrow(T("Left"), 123, -90f, column)
        Column(column, Arrangement.spacedBy(2.dp)) {
            Arrow(T("Up"), 126, 0f, Modifier.weight(1f).fillMaxWidth())
            Arrow(T("Down"), 125, 180f, Modifier.weight(1f).fillMaxWidth())
        }
        Arrow(T("Right"), 124, 90f, column)
    }
    @Composable
    fun Turn(name: String, to: Int, label: @Composable BoxScope.() -> Unit) =
        Key(name, column, { page = to }, fill = Color(0xFF333333), content = label)
    // Above the phone's own keyboard, which has ⇧, a key that hides it takes
    // ⇧'s place, and ⇧ (for selecting with the arrows and ⇧⌘ shortcuts) moves
    // behind More.
    val names = if (mac) listOf("⌘", "⌥", "⌃", "⇧") else listOf(T("Win"), T("Alt"), T("Ctrl"), "⇧")
    @Composable
    fun ModKey(i: Int) {
        val bit = 1 shl i
        val (on, locked) = List(2) { modifiers.getInt(it) and bit != 0 }
        val alone = {
            view.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
            Native.key(55, true)
        }
        Key(names[i], column, {
            val now = android.os.SystemClock.uptimeMillis()
            val twice = last.first == i && now - last.second < 300
            last = if (twice) -1 to 0L else i to now
            Native.set(if (twice) 4 else 3, bit)
        }, hold = alone.takeIf { i == 0 }, fill = if (on) flow else keyFill, value = if (locked) T("Locked") else if (on) T("On") else T("Off")) {
            Label(names[i], if (on) Color.Black else Color.White)
            if (locked) Box(Modifier.align(Alignment.TopEnd).padding(4.dp).size(5.dp).background(Color.Black, CircleShape))
        }
    }
    when (page) {
        0 -> {
            for (i in (if (mac) listOf(0, 1, 2, 3) else listOf(2, 1, 0, 3)).filter { hide == null || it != 3 }) {
                ModKey(i)
            }
            Press(T("Esc"), 53)
            Press(T("Tab"), 48)
            Arrows()
            Turn(T("More keys"), 1) { Icon("ellipsis", Color.White) }
            if (hide != null) Key(T("Hide keyboard"), column, hide, fill = Color(0xFF333333)) { Icon("keyboard.down", Color.White) }
        }
        1 -> {
            Turn(T("Back"), 0) { Label("‹") }
            if (hide != null) ModKey(3)
            Press("Forward Delete", 117, T("Del"), true)
            Press(T("Home"), 115)
            Press(T("End"), 119)
            if (hide != null) {
                Column(column, Arrangement.spacedBy(2.dp)) {
                    Press("Page Up", 116, "PgUp", true, Modifier.weight(1f).fillMaxWidth())
                    Press("Page Down", 121, "PgDn", true, Modifier.weight(1f).fillMaxWidth())
                }
            } else {
                Press("Page Up", 116, "PgUp", true)
                Press("Page Down", 121, "PgDn", true)
            }
            Arrows()
            Turn(T("Function keys"), 2) { Label("F1…") }
        }
        else -> {
            Turn(T("Back"), 1) { Label("‹") }
            Row(Modifier.weight(9f).horizontalScroll(rememberScrollState()), Arrangement.spacedBy(5.dp)) {
                listOf(122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111).forEachIndexed { i, code ->
                    Press("F${i + 1}", code, modifier = Modifier.width(44.dp))
                }
            }
        }
    }
}
