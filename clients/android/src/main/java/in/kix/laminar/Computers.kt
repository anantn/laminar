package `in`.kix.laminar

import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.net.Uri
import android.os.Build
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.foundation.Canvas
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.*
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream

/** A question for `android_ask` in lib.rs. The reply holds `error` if it failed. */
suspend fun ask(vararg about: Pair<String, Any>): JSONObject =
    withContext(Dispatchers.IO) { JSONObject(Native.ask(JSONObject(mapOf(*about)).toString())) }

/** A Screen choice, as Rust lists them (monitors::choices), and the line that says what it does. */
class ScreenChoice(val value: Int, val name: String, val short: String, val line: String)
fun screens(all: JSONArray?) = List(all?.length() ?: 0) { all!!.getJSONArray(it).run { ScreenChoice(getInt(1), getString(0), getString(2), getString(3)) } }

/** The monitors share one line: it stands once above them. The index of the first, or null. */
fun List<ScreenChoice>.shared() = zipWithNext().indexOfFirst { (a, b) -> a.line.isNotEmpty() && a.line == b.line }.takeIf { it >= 0 }

/** What other devices call this phone. */
val Context.device: String get() = android.provider.Settings.Global.getString(contentResolver, android.provider.Settings.Global.DEVICE_NAME) ?: Build.MODEL

val Context.settings get() = getSharedPreferences("settings", Context.MODE_PRIVATE)!!

/** The computers in computers.json, which lib.rs writes too, though never while a page is open. */
private class Saved(private val dir: File) {
    val all = mutableStateListOf<JSONObject>()
    init {
        val file = File(dir, "computers.json")
        // A phone that lost power may leave half a file. Without its pairings the app still has to open.
        val list = runCatching { JSONArray(file.readText()) }.getOrElse {
            file.renameTo(File(dir, "computers.bad"))
            JSONArray()
        }
        for (i in 0 until list.length()) all += list.getJSONObject(i)
    }
    private fun store() {
        val new = File(dir, "computers.new")
        FileOutputStream(new).use {
            it.write(JSONArray(all.toList()).toString().toByteArray())
            it.fd.sync() // or the new name may stand on an empty file after a crash
        }
        new.renameTo(File(dir, "computers.json"))
    }
    fun set(address: String, key: String, value: Any) {
        val i = all.indexOfFirst { it.getString("address") == address }
        all[i] = JSONObject(all[i].toString()).put(key, value)
        store()
    }
    fun forget(address: String) {
        all.removeAll { it.getString("address") == address }
        store()
    }
}

/** What the person calls a computer, or its own name. */
private fun title(c: JSONObject) = c.optString("nickname").ifEmpty { c.getString("name") }

/** A computer to connect to: its address in the list, where to try it, best first, and its name. */
data class Target(val address: String, val routes: List<String>, val name: String = "")

/** A page over the list. */
sealed interface Page {
    data object Settings : Page
    data class Computer(val address: String) : Page
    data class Pair(val target: Target) : Page
    data class Sessions(val address: String) : Page
    data object Scan : Page
    data class One(val address: String, val session: Past) : Page
}

@Composable
fun Computers(pages: MutableList<Page>, failure: String, own: Boolean, open: (Target, String) -> Unit) {
    val context = LocalContext.current
    val saved = remember { Saved(context.filesDir) }
    // A page is where it was after one opened from it is closed.
    val places = rememberSaveableStateHolder()
    val back = { places.removeState("${pages.removeAt(pages.lastIndex)}") }
    BackHandler(pages.isNotEmpty(), back)
    fun computer(address: String) = saved.all.first { it.getString("address") == address }
    val dir = context.filesDir.path
    val ids by produceState(JSONObject(), saved.all.map { it.getString("address") }) { value = ask("op" to "ids", "dir" to dir) }
    val near = watched(listOf<Nearby>()) { context.nearby().collect { value = it } }
    /** Where it, or an impostor, announces itself now, then where it was paired, then where else it has worked. */
    fun addresses(c: JSONObject): List<String> {
        val own = c.getString("address")
        val worked = c.optJSONArray("worked") ?: JSONArray()
        return (near.filter { it.id == ids.optString(own) }.map { it.address } + own + List(worked.length(), worked::getString)).distinct()
    }
    val known = ids.keys().asSequence().map(ids::getString).toSet()
    val page = pages.lastOrNull()
    places.SaveableStateProvider("$page") {
        when (page) {
            null -> List(saved.all, near.filter { it.id !in known }, ::addresses, failure, open) { pages += it }
            is Page.Pair -> Screen("", back) { Pair(page.target, failure, own, open) }
            Page.Scan -> Scan(remember { saved.all.map { Given(it.getString("address"), addresses(it), title(it)) } }, back)
            Page.Settings -> Screen(T("Settings"), back) { Settings() }
            is Page.Computer -> Screen("", back) {
                Computer(computer(page.address), addresses(computer(page.address)), failure, { open(Target(page.address, it, title(computer(page.address))), "") }, { key, value -> saved.set(page.address, key, value) }, {
                    pages += Page.Sessions(page.address)
                }) { back(); saved.forget(page.address); Access.forget(context, page.address) }
            }
            is Page.Sessions -> Sessions(page.address, title(computer(page.address)), back) { pages += Page.One(page.address, it) }
            is Page.One -> One(page.address, title(computer(page.address)), page.session, back)
        }
    }
}

/** On a tablet a page is a column in the middle. */
private val middle = Modifier.fillMaxWidth().wrapContentWidth().widthIn(max = 640.dp).fillMaxWidth()

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun Screen(title: String, back: (() -> Unit)?, actions: @Composable RowScope.() -> Unit = {}, part: String? = null, content: @Composable ColumnScope.() -> Unit) =
    Scaffold(topBar = {
        // A part of something has its name first: "studio / Sessions".
        val words = buildAnnotatedString {
            append(title)
            if (part != null) {
                addStyle(SpanStyle(fontWeight = FontWeight.SemiBold), 0, title.length)
                withStyle(SpanStyle(haze)) { append(" / $part") }
            }
        }
        TopAppBar({ Text(words, maxLines = 1, overflow = TextOverflow.Ellipsis, fontSize = if (back == null) 22.sp else 18.sp) }, navigationIcon = {
            if (back != null) IconButton(back, Modifier.semantics { contentDescription = T("Back") }) { Text("←", fontSize = 22.sp) }
        }, modifier = Modifier.windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal)).then(middle), actions = actions,
            windowInsets = WindowInsets.safeDrawing.only(WindowInsetsSides.Top))
    }) { inside ->
        Column(
            Modifier.padding(inside).imePadding().fillMaxSize().verticalScroll(rememberScrollState())
                .then(middle).padding(horizontal = 16.dp).padding(bottom = 24.dp),
            Arrangement.spacedBy(12.dp), content = content,
        )
    }

/** What `about` finds out while the app is on screen. */
@Composable
private fun <T> watched(first: T, vararg about: Any?, watch: suspend ProduceStateScope<T>.() -> Unit): T {
    val owner = LocalLifecycleOwner.current
    return produceState(first, *about) { owner.repeatOnLifecycle(Lifecycle.State.STARTED) { watch() } }.value
}

/** How a computer is: what its picture and the words beside it say. */
enum class Status {
    /** Unknown: not answered yet. No word: only a session says Connecting. */
    Unpaired, Unknown, Ready, Unreachable;

    fun says(): String? = when (this) { Unpaired -> T("Not paired"); Unknown -> null; Ready -> T("Ready"); Unreachable -> T("Unreachable") }
}
/** Unknown until the first answer, and the addresses, with one that answers first. */
@Composable
private fun status(addresses: List<String>) = watched(Status.Unknown to addresses, addresses) {
    while (true) {
        val up = answers(addresses)
        value = if (up != null) Status.Ready to (listOf(up) + addresses).distinct() else Status.Unreachable to addresses
        delay(5000)
    }
}

@Composable
private fun List(saved: List<JSONObject>, near: List<Nearby>, addresses: (JSONObject) -> List<String>, failure: String, open: (Target, String) -> Unit, show: (Page) -> Unit) =
    Screen(T("Computers"), null, { TextButton({ show(Page.Settings) }) { Text(T("Settings")) } }) {
        if (failure.isNotEmpty()) Text(failure, color = MaterialTheme.colorScheme.error)
        Updates.Note()
        if (saved.isEmpty() && near.isEmpty()) {
            Text(T("No computers yet"), style = MaterialTheme.typography.titleMedium)
            Text(T("Open Laminar on a computer on this network, or add one by its address."), color = haze)
        }
        if (saved.isNotEmpty()) Heading(T("Paired"))
        for (c in saved) key(c.getString("address")) {
            val (status, routes) = status(addresses(c))
            Row({ show(Page.Computer(c.getString("address"))) }, title(c), status.says(), start = { Device(status) }) {
                Button({ open(Target(c.getString("address"), routes, title(c)), "") }) { Text(T("Connect")) }
            }
        }
        if (near.isNotEmpty()) Heading(T("On this network"))
        for (n in near) {
            // A different computer may now live at a saved address.
            val taken = saved.any { it.getString("address") == n.address }
            val pair = { show(Page.Pair(Target(if (taken) "lan-${n.id}" else n.address, listOf(n.address), n.name))) }
            Row(pair, n.name, Status.Unpaired.says(), start = { Device(Status.Unpaired) }) { OutlinedButton(pair) { Text(T("Pair")) } }
        }
        Heading(T("Add computer"))
        var typed by remember { mutableStateOf("") }
        // Without a port, the ones a host may have are tried.
        val scope = rememberCoroutineScope()
        var finding by remember { mutableStateOf(false) }
        val go: () -> Unit = {
            if (typed.isNotBlank() && !finding) scope.launch {
                finding = true
                val address = ask("op" to "find", "address" to typed.trim()).optString("address")
                finding = false
                show(Page.Pair(Target(address, listOf(address), typed.trim())))
            }
        }
        OutlinedTextField(
            typed, { typed = it }, Modifier.fillMaxWidth(), label = { Text(T("Address")) }, placeholder = { Text("my-pc.local or 192.168.1.20") },
            singleLine = true, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Go), keyboardActions = KeyboardActions { go() },
        )
        Button(go, enabled = typed.isNotBlank() && !finding) { Text(if (finding) T("Looking…") else T("Continue")) }
        if (saved.isNotEmpty()) Row({ show(Page.Scan) }, T("Scan a new device’s code")) {}
    }
@Composable
private fun Heading(text: String) = Text(text, Modifier.padding(top = 12.dp), style = MaterialTheme.typography.titleMedium)

// PairSheet and requestCode in clients/apple/Computers.swift.
@Composable
private fun Pair(target: Target, failure: String, own: Boolean, open: (Target, String) -> Unit) = Column(
    Modifier.fillMaxWidth(), Arrangement.spacedBy(12.dp), Alignment.CenterHorizontally,
) {
    if (own) Typed(target, "", open)
    else {
        var tries by remember { mutableIntStateOf(if (failure.isEmpty()) 1 else 0) }
        LaunchedEffect(tries) {
            if (tries > 0) open(target.copy(routes = listOf(answers(target.routes) ?: target.routes.last())), "new")
        }
        Mark(2, 36f)
        Text(F("Pair with {name}", target.name), style = MaterialTheme.typography.titleLarge, textAlign = TextAlign.Center)
        if (failure.isEmpty() || tries > 0) Text(F("Reaching {name}…", target.name), color = haze)
        else {
            Text(failure, color = MaterialTheme.colorScheme.error, textAlign = TextAlign.Center)
            Button({ tries++ }) { Text(T("Show a new code")) }
        }
    }
}

/** The old way, for computers without the new one: they show the code. */
@Composable
private fun Typed(target: Target, failure: String, open: (Target, String) -> Unit) = Column(
    Modifier.fillMaxWidth(), Arrangement.spacedBy(12.dp), Alignment.CenterHorizontally,
) {
    var code by remember { mutableStateOf("") }
    val field = remember { FocusRequester() }
    var route by remember { mutableStateOf(target.routes.last()) }
    val notice by produceState(T("Requesting a code…")) {
        field.requestFocus()
        answers(target.routes)?.let { route = it }
        value = ask("op" to "knock", "address" to route).optString("say")
    }
    Mark(2, 36f)
    Text(F("Pair with {name}", target.name), style = MaterialTheme.typography.titleLarge, textAlign = TextAlign.Center)
    Text(F("Type the code shown in Laminar on {name}.", target.name), color = haze, textAlign = TextAlign.Center)
    OutlinedTextField(
        code, { code = it.filter(Char::isDigit).take(8); if (code.length == 8) open(target.copy(routes = listOf(route)), code) }, Modifier.focusRequester(field),
        label = { Text(T("Code")) }, singleLine = true, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
    )
    if (failure.isNotEmpty()) Text(failure, color = MaterialTheme.colorScheme.error, textAlign = TextAlign.Center)
    else Text(notice, color = haze, textAlign = TextAlign.Center)
    var help by remember { mutableStateOf(false) }
    TextButton({ help = !help }) { Text(T("Where’s the code?")) }
    if (help) Text(
        T("In Laminar on that computer. On Linux, in the terminal it runs in, or its log. A code lasts two minutes; pair again for a new one."),
        color = haze, textAlign = TextAlign.Center,
    )
}

/** One line of a page: a title, a note under it, and something at the end. */
@Composable
fun Row(act: () -> Unit, title: String, note: String? = null, color: Color = mist, start: (@Composable () -> Unit)? = null, end: @Composable () -> Unit) = ListItem(
    { Text(title, color = color) }, Modifier.clickable(onClick = act),
    leadingContent = start, supportingContent = note?.let { { Text(it) } }, trailingContent = end,
)
/** A computer, as on every viewer: its icon, with a green dot when ready. */
@Composable
fun Device(status: Status, size: Float = 24f) {
    val dot = when (status) { Status.Ready -> Color(0xFF3FB27F); else -> null }
    val under = MaterialTheme.colorScheme.surface
    Canvas(Modifier.size(size.dp)) {
        val k = this.size.width / 20f
        val line = Stroke(1.3f * k * (if (size > 30f) 0.8f else 1f))
        val ink = if (dot == null) haze.copy(alpha = 0.5f) else haze
        drawRoundRect(ink, Offset(2.5f * k, 3.5f * k), Size(15f * k, 10f * k), CornerRadius(1.5f * k), style = line)
        drawLine(ink, Offset(7f * k, 16.5f * k), Offset(13f * k, 16.5f * k), line.width)
        drawLine(ink, Offset(10f * k, 13.5f * k), Offset(10f * k, 16.5f * k), line.width)
        if (dot != null) {
            val c = Offset(16.5f * k, 14.5f * k)
            drawCircle(under, 4.2f * k, c)
            drawCircle(dot, 3f * k, c)
        }
    }
}
/** What a line is set to. The title keeps more than half of the line, also with the largest text. */
@Composable
private fun Value(text: String) = Text(text, Modifier.widthIn(max = (minOf(LocalConfiguration.current.screenWidthDp, 640) * 0.45f).dp), haze, fontSize = 14.sp, textAlign = TextAlign.End)
@Composable
fun Switch(title: String, note: String?, on: Boolean, set: (Boolean) -> Unit) = Row({ set(!on) }, title, note) { Switch(on, set) }
@Composable
private fun <T> Choice(title: String, all: List<Pair<T, String>>, now: T, heads: Map<Int, String> = emptyMap(), set: (T) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Row({ open = true }, title) {
        Value((all.firstOrNull { it.first == now } ?: all.first()).second)
        DropdownMenu(open, { open = false }) {
            all.forEachIndexed { i, (value, name) ->
                // A group's heading, not a choice (Start in: Launchers, Programs).
                heads[i]?.let { DropdownMenuItem({ Text(it, color = haze, fontSize = 12.sp, fontWeight = FontWeight.SemiBold) }, {}, enabled = false) }
                DropdownMenuItem({ Text(name, color = if (value == now) flow else mist) }, { open = false; set(value) })
            }
        }
    }
}

/** A setting of this phone, kept in `settings`. */
@Composable
private fun flag(key: String, otherwise: Boolean): MutableState<Boolean> {
    val kept = LocalContext.current.settings
    val state = remember { mutableStateOf(kept.getBoolean(key, otherwise)) }
    LaunchedEffect(state.value) { kept.edit().putBoolean(key, state.value).apply() }
    return state
}

// detail and ConnectionOptions in clients/apple/Computers.swift.
@Composable
private fun Computer(
    c: JSONObject, addresses: List<String>, failure: String, connect: (List<String>) -> Unit, set: (String, Any) -> Unit, sessions: () -> Unit, forget: () -> Unit,
) {
    val name = title(c)
    val address = c.getString("address")
    val (status, routes) = status(addresses)
    Column(Modifier.fillMaxWidth(), Arrangement.spacedBy(6.dp), Alignment.CenterHorizontally) {
        // The computer's own icon: the mark shows once, not on every page.
        Device(status, 56f)
        Text(name, style = MaterialTheme.typography.headlineMedium)
        status.says()?.let { Text(it, color = haze) }
        Button({ connect(routes) }, Modifier.padding(top = 6.dp).widthIn(min = 168.dp)) { Text(T("Connect")) }
        if (failure.isNotEmpty()) Text(failure, color = MaterialTheme.colorScheme.error)
    }
    val dir = LocalContext.current.filesDir.path
    // What is chosen, and the choices this computer offers.
    val screens by produceState(JSONObject(), c.toString()) { value = ask("op" to "screen", "dir" to dir, "address" to address) }
    val (screen, offered) = screens.optInt("screen") to screens(screens.optJSONArray("offered"))
    val launchers = c.optJSONArray("launchers") ?: JSONArray()
    LaunchedEffect(address, status) {
        if (status != Status.Ready) return@LaunchedEffect
        val now = ask("op" to "offer", "dir" to dir, "address" to address, "at" to routes.first())
        for (key in listOf("launchers", "monitors")) {
            val all = now.optJSONArray(key) ?: continue
            if (all.toString() != (c.optJSONArray(key) ?: JSONArray()).toString()) set(key, all)
        }
    }
    val speakers = c.optBoolean("speakers")
    val limit = c.optInt("limit")
    var larger by flag("larger", false)
    var asking by remember { mutableStateOf(false) }
    var naming by remember { mutableStateOf<String?>(null) }
    Column {
        if (offered.size > 1) Choice(
            T("Screen"), offered.map { it.value to it.name }, screen,
        ) {
            // 16 and up: one of its monitors (monitors::choices).
            if (it > 15) set("monitor", c.getJSONArray("monitors").getJSONObject(it - 16).getString("id"))
            set("screen", if (it > 15) 1 else it)
        }
        if (launchers.length() > 0) {
            // Desktop, the launchers, then the programs open there
            // (ids "app:…"), headed only when there are programs, as on every viewer.
            val all = listOf("" to T("Desktop")) + List(launchers.length()) { launchers.getJSONArray(it).run { getString(0) to getString(1) } }
            val firstApp = all.indexOfFirst { it.first.startsWith("app:") }
            val heads = if (firstApp < 0) emptyMap() else listOfNotNull(if (firstApp > 1) 1 to T("Launchers") else null, firstApp to T("Programs")).toMap()
            Choice(T("Start in"), all, screens.optString("start"), heads) { set("start", it) }
        }
        val quiet = c.optBoolean("quiet")
        Switch(T("Sound"), null, !quiet) { set("quiet", !it) }
        Switch(F("Mute speakers on {name}", name), null, !speakers) { set("speakers", !it) }
        // Its apps may open this phone's microphone, only while one listens;
        // More changes it during a session. The phone asks once, here.
        val context = LocalContext.current
        val may = { context.checkSelfPermission(android.Manifest.permission.RECORD_AUDIO) == android.content.pm.PackageManager.PERMISSION_GRANTED }
        var refused by remember { mutableStateOf(c.optBoolean("microphone") && !may()) }
        val owner = LocalLifecycleOwner.current
        LaunchedEffect(owner) { owner.repeatOnLifecycle(Lifecycle.State.RESUMED) { if (may()) refused = false } } // back from Android's settings
        val askMic = androidx.activity.compose.rememberLauncherForActivityResult(androidx.activity.result.contract.ActivityResultContracts.RequestPermission()) { refused = !it; set("microphone", it) }
        // A small line only when there is nothing to hear, in every viewer's words for it.
        val lacking = when {
            !context.packageManager.hasSystemFeature(android.content.pm.PackageManager.FEATURE_MICROPHONE) -> T("No microphone found.")
            refused -> T("Allow microphone access in Settings.")
            else -> null
        }
        Switch(T("Use microphone"), lacking, c.optBoolean("microphone")) {
            if (it && !may()) askMic.launch(android.Manifest.permission.RECORD_AUDIO)
            else set("microphone", it)
        }
        Choice(
            T("Bandwidth"), listOf(0 to T("Automatic")) + listOf(50, 30, 20, 10, 5, 2).map { it to F("Up to {mbps} Mb/s", it) }, limit,
        ) { set("limit", it) }
        Switch(T("Larger text"), null, larger) { larger = it }
        if (c.optBoolean("mac") && LocalConfiguration.current.keyboard == Configuration.KEYBOARD_QWERTY)
            Switch(T("Ctrl as Command"), null, !c.optBoolean("control")) { set("control", !it) }
        Row({ naming = c.optString("nickname") }, T("Name")) { Value(name) }
        Row(sessions, T("Sessions")) {
            val last by produceState("") {
                val all = pasts(address)
                if (all.isNotEmpty()) value = if (all[0].live) T("Running now") else last(all[0].start)
            }
            Value(last)
        }
        if (c.optBoolean("windows")) LockedRow(address, name, routes) { Value(it) }
        Row({ asking = true }, F("Forget {name}…", name), color = coral) {}
    }
    naming?.let { typed ->
        val save = { set("nickname", typed.trim()); naming = null }
        AlertDialog(
            { naming = null }, { TextButton(save) { Text(T("Save")) } }, dismissButton = { TextButton({ naming = null }) { Text(T("Cancel")) } }, title = { Text(T("Name")) },
            text = { OutlinedTextField(typed, { naming = it }, singleLine = true, placeholder = { Text(c.getString("name")) }, keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done), keyboardActions = KeyboardActions { save() }) },
        )
    }
    if (asking) Confirm(F("Forget {name}?", name), T("You’ll have to pair again to connect."), T("Forget"), { asking = false }, forget)
}

@Composable
fun Confirm(title: String, text: String?, act: String, close: () -> Unit, done: () -> Unit) = AlertDialog(
    close, { TextButton({ close(); done() }) { Text(act, color = coral) } },
    dismissButton = { TextButton(close) { Text(T("Cancel")) } }, title = { Text(title) }, text = text?.let { { Text(it) } },
)

@Composable
fun Logs() {
    var logs by flag("logs", true)
    Switch(T("Keep session logs"), null, logs) { logs = it }
}

// SettingsView in clients/apple/Controls.swift.
@Composable
private fun Settings() {
    val context = LocalContext.current
    var rate by remember { mutableIntStateOf(context.settings.getInt("rate", 0)) }
    var direct by flag("direct", true)
    Column {
        Choice(T("Frame rate"), listOf(0 to T("Automatic"), 60 to F("{fps} fps", 60), 120 to F("{fps} fps", 120)), rate) {
            rate = it
            context.settings.edit().putInt("rate", it).apply()
        }
        Choice(T("Fingers"), listOf(true to T("Touch"), false to T("Pointer")), direct) { direct = it }
        Logs()
        if (Updates.here(context)) {
            // Not `flag`, which would write an answer that nobody gave (Updates.kt asks).
            var updates by remember { mutableStateOf(context.settings.getBoolean("updates", false)) }
            Switch(T("Check for updates automatically"), null, updates) {
                updates = it
                context.settings.edit().putBoolean("updates", it).apply()
            }
        }
        // Google Play wants it in the app too, not only on the app's page there. Without a browser the row does nothing.
        Row({ runCatching { context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("https://github.com/anantn/laminar/blob/main/docs/privacy.md"))) } }, T("Privacy policy")) {} // English
    }
    val app = context.packageManager.getPackageInfo(context.packageName, 0)
    Text(F("Laminar {version} (build {build}), Android {android}", app.versionName ?: "", app.longVersionCode, Build.VERSION.RELEASE), color = haze, fontSize = 13.sp)
}
