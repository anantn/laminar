package `in`.kix.laminar

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.*
import androidx.compose.foundation.gestures.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.*
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import java.util.UUID

// EditBar and ShortcutPage in clients/apple/OwnBar.swift, with their words.
private val well = abyss
private val tile = Color(0xFF16233F)
private val line = Color(0xFF2A3A5E)

/** The keys a shortcut can end in: the named ones first, then as a keyboard has them. */
private val NAMED = listOf(44, 40, 41, 43, 42)
private val LETTERS = listOf("QWERTYUIOP", "ASDFGHJKL", "ZXCVBNM")
private val OTHERS = (30..39) + (58..69) + listOf(80, 79, 82, 81)

/** Edit quick menu: the ring itself is what you edit. Hold and drag a spot to move it
 *  or out of the ring to take it off; tap one below to put it on. */
@Composable
fun EditMenu(menu: Menu, mac: Boolean, first: Menu, change: (Menu) -> Unit, steps: () -> Unit, close: () -> Unit) {
    var page by remember { mutableStateOf<Shortcut?>(null) }
    BackHandler { if (page != null) page = null else close() }
    Surface(Modifier.fillMaxSize(), color = Color(0xFF0C1833)) {
        val shown = page
        if (shown != null) ShortcutPage(shown, menu.shortcut(shown.id) == null, mac, { page = null }, { change(menu.without(shown.id)); page = null }) { change(menu.with(it)); page = null }
        else Column(Modifier.safeDrawingPadding()) {
            Head(T("Edit quick menu"), T("Reset") to { change(first) }, T("Done") to close)
            Column(Modifier.verticalScroll(rememberScrollState()).padding(horizontal = 18.dp).align(Alignment.CenterHorizontally).widthIn(max = 560.dp), Arrangement.spacedBy(14.dp)) {
                Example(menu, mac, change) { page = it }
                Note(if (menu.full) T("The menu is full. Remove a spot to add another.") else T("Add to the menu"))
                val all = menu.tray + ""
                for (three in all.chunked(3)) Row(Modifier.height(IntrinsicSize.Min), Arrangement.spacedBy(8.dp)) {
                    for (id in three) Tile(menu, id, mac, Modifier.weight(1f).fillMaxHeight()) {
                        val own = menu.shortcut(id)
                        if (id.isEmpty()) page = Shortcut(UUID.randomUUID().toString(), "", emptyList())
                        else if (menu.full) { if (own != null) page = own } else change(menu.place(id, null))
                    }
                    repeat(3 - three.size) { Spacer(Modifier.weight(1f)) }
                }
                Note(T("Tap a shortcut on the menu to change it. Drag it off the menu to remove it."))
                TextButton(steps, Modifier.align(Alignment.CenterHorizontally)) { Text(T("Show tutorial again"), color = flow) }
                Spacer(Modifier.height(12.dp))
            }
        }
    }
}

@Composable
private fun Note(text: String) = Text(text, color = haze, fontSize = 13.sp, lineHeight = 17.sp)
@Composable
private fun Head(title: String, left: Pair<String, () -> Unit>, right: Pair<String, () -> Unit>?) = Box(Modifier.fillMaxWidth().padding(horizontal = 6.dp).heightIn(min = 56.dp)) {
    TextButton(left.second, Modifier.align(Alignment.CenterStart)) { Text(left.first, color = flow) }
    Text(title, Modifier.align(Alignment.Center).widthIn(max = 200.dp), fontSize = 17.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
    if (right != null) TextButton(right.second, Modifier.align(Alignment.CenterEnd)) { Text(right.first, color = flow, fontWeight = FontWeight.Bold) }
}

@Composable
private fun SpotIcon(menu: Menu, id: String, tint: Color, size: Float) {
    val own = menu.shortcut(id)
    if (id == Menu.STAYS) Mark(2, size * 0.8f) else if (own != null) ShortcutIcon(own, tint, size) else Icon(Menu.icon(id), tint, size)
}

/** The menu as it will look, with its names. */
@Composable
private fun Example(menu: Menu, mac: Boolean, change: (Menu) -> Unit, open: (Shortcut) -> Unit) {
    val density = LocalDensity.current.density
    val feel = LocalHapticFeedback.current
    // The spot under the finger, and where it is from the ring's middle, in dp.
    var held by remember { mutableStateOf<String?>(null) }
    var at by remember { mutableStateOf(Offset.Zero) }
    val now by rememberUpdatedState(menu)
    val set by rememberUpdatedState(change)
    val high = 24f
    val names = menu.shown.map { menu.title(it, mac) }
    val measure = rememberTextMeasurer()
    val style = with(LocalDensity.current) { LocalTextStyle.current.copy(color = haze, fontSize = 12.dp.toSp(), fontWeight = FontWeight.Medium, letterSpacing = 0.sp) }
    val r = remember(names) { QuickMenu.example(names.map { measure.measure(it, style, maxLines = 1).size.width / density + 6 }, high) }
    // The pulled ring faces right, its names beside it: both together in the middle.
    val left = -70f
    fun near(p: Offset) = r.icons.indices.minByOrNull { (r.icons[it] - p).getDistance() }
    Column(Modifier.fillMaxWidth().background(well, RoundedCornerShape(12.dp)).border(1.dp, line, RoundedCornerShape(12.dp)).padding(vertical = 10.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Box(
            Modifier.size(300.dp, 290.dp).pointerInput(r) {
                fun from(p: Offset) = Offset(p.x / density - size.width / density / 2 - left, p.y / density - size.height / density / 2)
                detectDragGesturesAfterLongPress(
                    onDragStart = { p ->
                        near(from(p))?.takeIf { (r.icons[it] - from(p)).getDistance() < 30 }?.let { held = now.shown.getOrNull(it); at = r.icons[it]; feel.performHapticFeedback(HapticFeedbackType.LongPress) }
                    },
                    onDragEnd = {
                        held?.let { id ->
                            if (at.getDistance() > 130 || at.x < -20) set(now.off(id)) else near(at)?.let { set(now.move(id, it)) }
                        }
                        held = null
                    },
                    onDragCancel = { held = null },
                ) { change, by -> if (held != null) { change.consume(); at += by / density } }
            },
            Alignment.Center,
        ) {
            val band = remember(r) { band(r.band, r.scale, density) }
            Canvas(Modifier.fillMaxSize()) {
                translate(center.x + left * density, center.y) {
                    drawPath(band, Color(0xFF171717).copy(alpha = 0.92f))
                    drawPath(band, Color.White.copy(alpha = 0.12f), style = Stroke(1.dp.toPx()))
                    for (i in 0 until r.borders.size / 4) drawLine(
                        Color.White.copy(alpha = 0.13f), Offset(r.borders[4 * i], r.borders[4 * i + 1]) * density, Offset(r.borders[4 * i + 2], r.borders[4 * i + 3]) * density, 1.dp.toPx(),
                    )
                }
            }
            menu.shown.forEachIndexed { i, id ->
                val p = r.icons.getOrNull(i) ?: return@forEachIndexed
                var asks by remember { mutableStateOf(false) }
                val own = menu.shortcut(id)
                val off = T("Remove from menu")
                Box(
                    Modifier.offset((left + p.x).dp, p.y.dp).size(44.dp).clip(CircleShape)
                        .clickable { if (own != null) open(own) else if (id != Menu.STAYS) asks = true }
                        .semantics {
                            contentDescription = names[i]
                            role = Role.Button
                            customActions = buildList {
                                if (id != Menu.STAYS) add(CustomAccessibilityAction(off) { set(now.off(id)); true })
                                if (i > 0) add(CustomAccessibilityAction(T("Move up")) { set(now.move(id, i - 1)); true })
                                if (i < menu.shown.lastIndex) add(CustomAccessibilityAction(T("Move down")) { set(now.move(id, i + 1)); true })
                            }
                        },
                    Alignment.Center,
                ) {
                    if (held != id) SpotIcon(menu, id, mist, 20f)
                    DropdownMenu(asks, { asks = false }) { DropdownMenuItem({ Text(off) }, { asks = false; set(now.off(id)) }) }
                }
                val name = r.names[i]
                Text(names[i], Modifier.offset((left + name.x).dp, name.y.dp).wrapContentSize(unbounded = true), style = style, maxLines = 1, softWrap = false)
            }
            held?.let { Box(Modifier.offset((left + at.x).dp, at.y.dp).size(48.dp).background(tile, CircleShape), Alignment.Center) { SpotIcon(menu, it, mist, 22f) } }
        }
        Note(T("Hold and drag to change the order."))
    }
}

/** Something to put on the menu; `id` empty: New shortcut. */
@Composable
private fun Tile(menu: Menu, id: String, mac: Boolean, modifier: Modifier, act: () -> Unit) = Column(
    modifier.heightIn(min = 64.dp).clip(RoundedCornerShape(10.dp)).background(if (id.isEmpty()) Color.Transparent else tile).border(1.dp, if (id.isEmpty()) line else Color.Transparent, RoundedCornerShape(10.dp)).clickable { act() }.padding(4.dp),
    Arrangement.spacedBy(4.dp, Alignment.CenterVertically), Alignment.CenterHorizontally,
) {
    if (id.isEmpty()) Icon("plus", flow) else SpotIcon(menu, id, mist, 20f)
    Text(if (id.isEmpty()) T("New shortcut") else menu.title(id, mac), color = if (id.isEmpty()) flow else mist, fontSize = 12.sp, lineHeight = 15.sp, textAlign = TextAlign.Center, maxLines = 2, overflow = TextOverflow.Ellipsis)
    menu.shortcut(id)?.let { Text(Shortcut.spell(it.keys, !mac), color = haze, fontSize = 11.sp, maxLines = 1) }
}

/** A shortcut's name, keys and icon: a new one, or one to change. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ShortcutPage(first: Shortcut, new: Boolean, mac: Boolean, cancel: () -> Unit, delete: () -> Unit, done: (Shortcut) -> Unit) {
    var s by remember { mutableStateOf(first) }
    var more by remember { mutableStateOf(first.keys.any { it in OTHERS }) }
    val mods = s.keys.filter(Shortcut::isModifier).toSet()
    val key = s.keys.firstOrNull { !Shortcut.isModifier(it) }
    val keys = { m: Set<Int>, k: Int? -> s = s.copy(keys = Shortcut.MODIFIERS.map { it.first }.filter { it in m } + listOfNotNull(k)) }
    @Composable
    fun Cap(text: String, on: Boolean, modifier: Modifier, act: () -> Unit) = Box(
        modifier.height(40.dp).clip(RoundedCornerShape(8.dp)).background(if (on) flow else well).border(1.dp, if (on) flow else line, RoundedCornerShape(8.dp)).clickable { act() }.semantics { selected = on; role = Role.Button },
        Alignment.Center,
    ) { Text(text, color = if (on) abyss else mist, fontSize = 15.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, softWrap = false) }
    Column(Modifier.safeDrawingPadding()) {
        val named = s.copy(name = s.name.ifBlank { Shortcut.spell(s.keys, !mac) })
        Head(if (new) T("New shortcut") else first.title(!mac), T("Cancel") to cancel, if (s.keys.isEmpty()) null else (if (new) T("Add") else T("Done")) to { done(named) })
        Column(Modifier.verticalScroll(rememberScrollState()).padding(18.dp).align(Alignment.CenterHorizontally).widthIn(max = 560.dp), Arrangement.spacedBy(12.dp)) {
            Column(Modifier.fillMaxWidth(), Arrangement.spacedBy(10.dp), Alignment.CenterHorizontally) {
                Box(Modifier.size(56.dp).background(Color(0xFF171717), CircleShape).border(1.dp, line, CircleShape), Alignment.Center) { ShortcutIcon(s, mist, 26f) }
                BasicTextField(
                    s.name, { s = s.copy(name = it) }, Modifier.fillMaxWidth().background(well, RoundedCornerShape(9.dp)).border(1.dp, line, RoundedCornerShape(9.dp)).padding(horizontal = 10.dp, vertical = 10.dp).semantics { contentDescription = T("Name") },
                    textStyle = LocalTextStyle.current.copy(color = mist, fontSize = 16.sp, textAlign = TextAlign.Center), singleLine = true, cursorBrush = SolidColor(flow),
                    decorationBox = { inner -> Box(contentAlignment = Alignment.Center) { if (s.name.isEmpty()) Text(Shortcut.spell(s.keys, !mac).ifEmpty { T("Name") }, color = haze, fontSize = 16.sp); inner() } },
                )
            }
            Note(T("Keys"))
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                for ((u, onMac, onPC) in Shortcut.MODIFIERS) Cap(if (mac) onMac else onPC, u in mods, Modifier.weight(1f)) { keys(if (u in mods) mods - u else mods + u, key) }
            }
            // The named keys, then letters as on a keyboard; the rest one tap further.
            Row(horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                for (u in NAMED) Cap(Shortcut.keyName(u), key == u, Modifier.weight(if (u == 44) 1.5f else 1.1f)) { keys(mods, u) }
            }
            for (row in LETTERS) Row(Modifier.padding(horizontal = ((10 - row.length) * 16).dp), Arrangement.spacedBy(5.dp)) {
                for (c in row) { val u = 4 + (c - 'A'); Cap(c.toString(), key == u, Modifier.weight(1f)) { keys(mods, u) } }
            }
            Text(T("Numbers, function keys, and arrows") + if (more) "  ⌃" else "  ⌄", Modifier.fillMaxWidth().clickable { more = !more }.padding(vertical = 8.dp), color = haze, fontSize = 13.sp)
            if (more) for (row in OTHERS.chunked(8)) Row(horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                for (u in row) Cap(Shortcut.keyName(u), key == u, Modifier.weight(1f)) { keys(mods, u) }
                repeat(8 - row.size) { Spacer(Modifier.weight(1f)) }
            }
            Note(T("Icon"))
            for (row in Shortcut.ICONS.chunked(8)) Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                for (name in row) {
                    val on = s.icon == name
                    Box(
                        Modifier.weight(1f).height(40.dp).clip(RoundedCornerShape(8.dp)).background(if (on) well else Color.Transparent).border(1.5.dp, if (on) flow else Color.Transparent, RoundedCornerShape(8.dp))
                            .clickable { s = s.copy(icon = name) }.semantics { contentDescription = name; selected = on; role = Role.Button },
                        Alignment.Center,
                    ) { ShortcutIcon(s.copy(icon = name), if (on) flow else haze, 18f) }
                }
            }
            if (!new) TextButton(delete, Modifier.align(Alignment.CenterHorizontally)) { Text(T("Delete shortcut"), color = coral) }
        }
    }
}
