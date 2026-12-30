package `in`.kix.laminar

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.media.MediaCodecList
import android.net.ConnectivityManager
import android.net.Network
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.text.InputType
import android.util.Log
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.PointerIcon as Arrow
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.WindowInsets as Bars
import android.view.WindowInsetsController
import android.view.WindowManager
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts.OpenMultipleDocuments
import androidx.activity.result.contract.ActivityResultContracts.PickMultipleVisualMedia
import androidx.activity.result.contract.ActivityResultContracts.PickVisualMedia
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.concurrent.Executor
import java.util.concurrent.Executors

/** src/jni.c. There is one session at a time. */
object Native {
    init { System.loadLibrary("laminar_android") }
    /** `Request` in lib.rs. */
    external fun start(request: String)
    /** See `ask` in Computers.kt. */
    external fun ask(request: String): String
    external fun window(surface: Surface?, density: Float)
    /** Begin, move, end, cancel (0..3) with each finger's x and y in dp, and the time in seconds. */
    external fun touch(kind: Int, points: FloatArray, time: Double)
    /** A typed UTF-16 unit, or an Apple key code. */
    external fun key(code: Int, special: Boolean)
    external fun hold(code: Int, down: Boolean)
    /** A hardware key by its Linux code. False if it isn't for the computer. */
    external fun press(code: Int, down: Boolean): Boolean
    /** A shortcut's keys (USB usages, modifiers first) pressed together; false when nothing can go. */
    external fun combo(keys: IntArray): Boolean
    /** The computer's own keys behind a spot of the quick menu; false as above. */
    external fun spot(id: String): Boolean
    /** The quick menu's ring: `android_ring` in lib.rs. */
    external fun ring(what: Int, numbers: FloatArray): FloatArray
    /** A mouse in dp, the buttons that are down, how far its wheel turned right and up, and the time. */
    external fun mouse(x: Float, y: Float, buttons: Int, across: Float, up: Float, time: Double)
    /** A game controller: its slot, `caps`, `kind` and `buttons` as in core/live/src/game.rs, both sticks right and down, and the triggers. */
    external fun pad(slot: Int, caps: Int, kind: Int, buttons: Int, axes: FloatArray)
    /** The pixels of the stream's top beside the camera, and of its foot under the keyboard. */
    external fun covered(top: Float, height: Float)
    /** Touch rather than trackpad, fit, the microphone, a modifier, one tapped twice, let go of hardware keys and buttons, a new network, dictation, a report (0..8). */
    external fun set(what: Int, value: Int)
    /** The four waves of the logo. */
    external fun mark(): String
    external fun state(): String
    /** Waits up to a second for something to feel: `PULSES` in lib.rs. Not for the main thread. */
    external fun pulse(): String
    /** Connect again, or take over. */
    external fun again(signedIn: Boolean = false)
    external fun stop()
}

// design/ui-v1/tokens.json
val abyss = Color(0xFF050E26)
val mist = Color(0xFFE6EEF7)
val haze = Color(0xFF93A3C2)
private val colors = darkColorScheme(
    background = abyss, surface = abyss, surfaceContainer = Color(0xFF0C1833), surfaceContainerHigh = Color(0xFF0C1833), surfaceContainerHighest = Color(0xFF0C1833), onSurface = mist, onBackground = mist,
    onSurfaceVariant = haze, outline = Color(0xFF50618C), outlineVariant = Color(0xFF50618C), primary = mist, onPrimary = abyss, error = Color(0xFFFF7A6B),
)

class Main : ComponentActivity() {
    // Here and not on the stream's page, which is gone while files are chosen:
    // the session ends when another app is in front.
    private val files = registerForActivityResult(OpenMultipleDocuments()) { Copies.send(applicationContext, it, to, photos = false) }
    fun sendFiles(address: String) { to = address; files.launch(arrayOf("*/*")) }
    private val photos = registerForActivityResult(PickMultipleVisualMedia()) { Copies.send(applicationContext, it, to, photos = true) }
    fun sendPhotos(address: String) { to = address; photos.launch(PickVisualMediaRequest(PickVisualMedia.ImageOnly)) }
    /** The computer they are being chosen for, also if Android ends the app meanwhile. */
    private var to = ""
    override fun onSaveInstanceState(out: Bundle) {
        super.onSaveInstanceState(out)
        out.putString("to", to)
    }

    override fun onCreate(saved: Bundle?) {
        super.onCreate(saved)
        to = saved?.getString("to") ?: ""
        Say.set(Native.ask("""{"op":"texts"}"""))
        SystemBarStyle.dark(0).let { enableEdgeToEdge(it, it) }
        history(filesDir.path)
        if (saved == null) Copies.clear(this)
        setContent { MaterialTheme(colors) { Surface(Modifier.fillMaxSize()) { App() } } }
    }

    private val locked = LockedLink(this)
    override fun onStop() {
        locked.stopDesk()
        super.onStop()
    }

    // Never types unseen.
    override fun onTopResumedActivityChanged(top: Boolean) {
        super.onTopResumedActivityChanged(top)
        if (!top) Native.set(7, 0)
    }

    /**
     * Whether this phone's decoders take the desktop at 2x, both ways up, at the rate it asks for.
     * Some stop near 1080p, and a picture that is too large for them would never show.
     */
    private fun sharp(width: Int, height: Int, density: Float, larger: Boolean, av1: Boolean): Boolean {
        val request = mapOf("op" to "desktop", "width" to width, "height" to height, "density" to density, "larger" to larger)
        val sizes = JSONObject(Native.ask(JSONObject(request).toString())).getJSONArray("sizes")
        val chosen = settings.getInt("rate", 0)
        val rate = if (chosen > 0) chosen.toDouble() else 60.0  // what hosts send for Automatic
        val codecs = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.filter { !it.isEncoder }
        return listOfNotNull("video/hevc", "video/av01".takeIf { av1 }).all { type ->
            // The first is the one that Android opens for a type.
            val video = codecs.firstOrNull { type in it.supportedTypes }?.getCapabilitiesForType(type)?.videoCapabilities
            (0 until sizes.length()).all { i ->
                val size = sizes.getJSONArray(i)
                video?.areSizeAndRateSupported(size.getInt(0), size.getInt(1), rate) == true
            }
        }.also { Log.i("Laminar", "desktop at 2x: $it, $sizes at $rate") }
    }

    /** Pairs with or opens a computer, asking for a screen of this phone's shape. */
    private fun start(to: Target, code: String) {
        val screen = windowManager.maximumWindowMetrics.bounds
        val av1 = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.any {
            !it.isEncoder && it.isHardwareAccelerated && "video/av01" in it.supportedTypes
        }
        val density = resources.displayMetrics.density
        val larger = settings.getBoolean("larger", false)
        val request = mapOf(
            "dir" to filesDir.path, "address" to to.address, "routes" to JSONArray(to.routes), "name" to to.name, "code" to code, "width" to screen.width(), "height" to screen.height(),
            "density" to density, "larger" to larger, "sharp" to sharp(screen.width(), screen.height(), density, larger, av1),
            "device" to device, "person_key" to if (to.windows != false || code.isNotEmpty()) Access.offer(this, to.address) else null,
            "rate" to settings.getInt("rate", 0), "logs" to settings.getBoolean("logs", true), "av1" to av1,
        )
        Native.start(JSONObject(request).toString())
    }

    @Composable
    private fun App() {
        var open by remember { mutableStateOf(false) }
        var state by remember { mutableStateOf(JSONObject()) }
        var failure by remember { mutableStateOf("") }
        var target by remember { mutableStateOf(Target("", listOf())) }
        val pages = remember { mutableStateListOf<Page>() }  // a session ends on the page it began on
        // Without a page here, the PC would keep this phone's place from others.
        DisposableEffect(Unit) { onDispose { locked.stop() } }
        val close = { locked.stop(); Native.stop(); open = false }
        val answer = { then: () -> Unit ->
            val greeter = state.optBoolean("greeter", state.optBoolean("mac"))
            val phase = state.optString("phase")
            if (phase == "lost" || phase == "streaming" && state.optBoolean("windows")) {
                val prompt = state.optString("why") == "asking"
                val session = if (phase == "lost") { if (prompt) 2 else -1 } else state.optInt("locked")
                locked.show(target.address, state.getString("text"), target.routes, greeter, session, then,
                    away = phase == "lost" && prompt, hint = state.optBoolean("desk") && !state.optBoolean("desk_refused") &&
                        (phase == "lost" || state.optBoolean("controlling")), id = state.optLong("stream"))
            }
        }
        DisposableEffect(open) {
            val networks = getSystemService(ConnectivityManager::class.java)
            val moved = object : ConnectivityManager.NetworkCallback() {
                var known = false  // the first is the one in use
                override fun onAvailable(network: Network) {
                    if (known) Native.set(6, 0)
                    known = true
                }
            }
            val watching = open
            if (watching) networks.registerDefaultNetworkCallback(moved)
            onDispose { if (watching) networks.unregisterNetworkCallback(moved) }
        }
        LaunchedEffect(open) {
            var was = ""
            while (open) {
                val now = Native.state()
                if (now != was) {
                    state = JSONObject(now)
                    locked.told(state)
                }
                was = now
                state.optString("notice").let { if (it.isNotEmpty()) Toast.makeText(this@Main, it, Toast.LENGTH_SHORT).show() }
                if (state.getString("phase") == "ended" && !locked.answering) {
                    failure = state.getString("text")
                    close()
                }
                delay(50)
            }
        }
        LaunchedEffect(pages.toList()) { failure = "" }
        // One look beside each redial. A slow one can span several turns.
        val seek = state.optLong("seek")
        if (open && seek != 0L && !locked.open && !locked.refused) LaunchedEffect(target, seek) {
            val route = login(this@Main, target.address, state.optBoolean("greeter", state.optBoolean("mac")), state.optString("why") == "asking")
            if (route != Login.Paired) return@LaunchedEffect
            snapshotFlow { state.optInt("turn") }.first {
                loginAnswers(target.routes)
            }
            ask("op" to "login-seen", "dir" to filesDir.path, "address" to target.address, "seek" to seek)
        }
        // Back from the code leaves the pairing page too, or it would ask again.
        val stop = { close(); if (pages.lastOrNull() is Page.Pair) pages.removeAt(pages.lastIndex) }
        val streaming = open && state.optBoolean("streamed")
        LaunchedEffect(streaming) { if (streaming && pages.lastOrNull() is Page.Pair) pages.removeAt(pages.lastIndex) }
        val lost = open && state.optString("phase") == "lost"
        LaunchedEffect(streaming) {
            window.insetsController?.run {
                systemBarsBehavior = WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                if (streaming) hide(Bars.Type.systemBars()) else show(Bars.Type.systemBars())
            }
            val on = WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON
            if (streaming) window.addFlags(on) else window.clearFlags(on)
            // From Android 16.1, shortcuts such as Alt+Tab go to the computer too.
            runCatching {
                window.attributes = window.attributes.also {
                    it.javaClass.getMethod("setKeyboardCaptureEnabled", Boolean::class.java).invoke(it, streaming)
                }
            }
        }
        // Its Wi-Fi sleeps between pictures otherwise, which holds some of them back.
        DisposableEffect(streaming) {
            val lock = getSystemService(WifiManager::class.java)?.createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "Laminar")
            if (streaming) lock?.acquire()
            onDispose { if (lock?.isHeld == true) lock.release() }
        }
        BackHandler(open && !streaming) { stop() }
        val pair = { close(); pages += Page.Pair(target.copy(name = state.getString("text"))) }
        when {
            streaming -> Stream(state, target, locked, answer, close, pair)
            lost -> Lost(state, target, locked, answer, close, pair)
            open -> Connecting(state, target.name, stop)
            else -> Computers(pages, failure) { to, code ->
                failure = ""
                target = to
                state = JSONObject()
                start(to, code)
                open = true
            }
        }
        if (locked.open) LockedPage(locked)
    }

    private var screen by mutableStateOf<Screen?>(null)
    // Compose drops keys, or takes them for its own focus, before the stream's view.
    override fun dispatchGenericMotionEvent(e: MotionEvent) = screen?.run { live && pads.move(e) } == true || super.dispatchGenericMotionEvent(e)
    override fun dispatchKeyEvent(e: KeyEvent) = backFromMouse(e) || screen?.take(e) == true || super.dispatchKeyEvent(e)
    // A mouse's side buttons go to the computer as buttons (in its motion
    // events): the Back and Forward keys Android makes from them must not
    // also leave the session.
    private fun backFromMouse(e: KeyEvent) = screen?.live == true && e.isFromSource(InputDevice.SOURCE_MOUSE) &&
        (e.keyCode == KeyEvent.KEYCODE_BACK || e.keyCode == KeyEvent.KEYCODE_FORWARD)

    @Composable
    private fun Stream(state: JSONObject, target: Target, locked: LockedLink, answer: (() -> Unit) -> Unit, end: () -> Unit, pair: () -> Unit) = BoxWithConstraints(Modifier.fillMaxSize().background(Color.Black)) {
        val density = LocalDensity.current
        val covered = WindowInsets.ime.getBottom(density)
        // The computer's own pointer is in the picture.
        val none = PointerIcon(Arrow.getSystemIcon(LocalContext.current, Arrow.TYPE_NULL))
        val quick = remember { QuickMenu() }
        AndroidView({ Screen(it, locked, quick) }, Modifier.fillMaxSize().pointerHoverIcon(none)) { screen = it }
        // The keyboard brings back Android's own buttons.
        val safe = WindowInsets.displayCutout.union(WindowInsets.navigationBars).asPaddingValues()
        // The keyboard covers the picture's foot, with the modifier keys above it.
        val camera = with(density) { safe.calculateTopPadding().toPx() }
        LaunchedEffect(covered, camera) { Native.covered(camera, if (covered > 0) covered + with(density) { KEYS.dp.toPx() } else 0f) }
        val sides = LocalLayoutDirection.current
        val foot = maxOf(safe.calculateBottomPadding(), with(density) { covered.toDp() })
        val window = Rect(
            safe.calculateLeftPadding(sides).value, safe.calculateTopPadding().value,
            (maxWidth - safe.calculateRightPadding(sides)).value, (maxHeight - foot).value,
        )
        when (state.getString("phase")) {
            "streaming" -> {
                Rings({ screen?.keyboard(covered == 0) }) { slot, strength, ms -> screen?.pads?.rumble(slot, strength, ms) }
                if (!state.optBoolean("mac")) LockedSays(state, target.address, state.getString("text"), locked, window, take = {
                    locked.show(target.address, state.getString("text"), target.routes, false, 0, {},
                        hint = state.optBoolean("desk"), id = state.optLong("stream"), take = true)
                }) { answer {} }
                Controls(state, quick, window, Size(maxWidth.value, maxHeight.value), covered > 0, { screen?.keyboard(it) }, end)
                Copies(state, if (state.optString("administrator").isEmpty()) window else window.copy(top = window.top + 54))
            }
            "lost" -> Lost(state, target, locked, answer, end, pair)
            else -> {
                BackHandler { end() }
                Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.45f)), Alignment.Center) {
                    Row(Modifier.glass(CircleShape).padding(18.dp, 11.dp), Arrangement.spacedBy(10.dp), Alignment.CenterVertically) {
                        Mark(1)
                        val host = state.getString("text")
                        if (state.optString("why") == "asking") {
                            Text(F("{name} is asking for permission", host) + "\n" + F("Someone needs to respond at {name}.", host))
                        } else Text(F("Reconnecting to {name}…", host))
                    }
                }
            }
        }
        // Keys are for the locked screen's page while that is open.
        val live = state.getString("phase") == "streaming" && !locked.open
        val now by rememberUpdatedState(state)
        // After locking, Windows first shows its clock, on the ordinary desktop, where
        // the service sees nothing. A key takes it away, and then the password is there.
        // F15 does nothing in a program, should the PC have been unlocked just now.
        LaunchedEffect(locked.open) {
            while (locked.open) {
                delay(200)
                if (!now.optBoolean("mac") && locked.waits && now.getString("phase") == "streaming" && now.optInt("locked") == 1) {
                    Native.combo(intArrayOf(106))
                    delay(3000)
                }
            }
        }
        // Also when the locked screen's page closes: the rest of a password mustn't go to the session.
        LaunchedEffect(live) { screen?.keyboard(false) }
        DisposableEffect(screen, live) {
            screen?.live = live
            onDispose { screen?.live = false }
        }
    }

    // LostSheet in clients/apple/Controls.swift.
    @Composable
    private fun Lost(state: JSONObject, target: Target, locked: LockedLink, answer: (() -> Unit) -> Unit, back: () -> Unit, pair: () -> Unit) = Column(
        Modifier.fillMaxSize().background(abyss.copy(alpha = 0.94f)).clickable(null, null) {}.safeDrawingPadding().padding(24.dp),
        Arrangement.spacedBy(10.dp, Alignment.CenterVertically), Alignment.CenterHorizontally,
    ) {
        val host = state.getString("text")
        // It may be there with nobody signed in. Looks for as long as this shows.
        val greeter = state.optBoolean("greeter", state.optBoolean("mac"))
        var changed by remember(target.address, state.getString("why")) { mutableStateOf(false) }
        val asking = state.getString("why") == "asking"
        var found by remember(target.address, state.getString("why")) { mutableStateOf(state.optBoolean("offer") || state.getString("why") == "signedOut") }
        val away = found && !(asking && locked.refused)
        LaunchedEffect(target.address, state.getString("why"), locked.refused, locked.open) {
            if (locked.open || asking && locked.refused) return@LaunchedEffect
            if (!greeter && !state.optBoolean("windows")) return@LaunchedEffect
            if (state.getString("why") in listOf("taken", "ended", "removed", "busy")) return@LaunchedEffect
            while (!found) {
                val route = login(this@Main, target.address, greeter, state.optString("why") == "asking")
                changed = route == Login.Changed
                if (changed || route == Login.Off) return@LaunchedEffect
                found = loginAnswers(target.routes)
                delay(4000)
            }
        }
        val (title, text) = if (asking) {
            F("{name} is asking for permission", host) to (if (away) "" else F("Someone needs to respond at {name}.", host))
        } else if (away) {
            if (greeter) F("No one is signed in to {name}", host) to T("Sign in from here to continue.")
            else F("{name} is locked", host) to T("No one is signed in. Sign in from here to continue.")
        } else when (state.getString("why")) {
            "taken" -> T("Another device took over") to F("Reconnect to use {name} here again.", host)
            "ended" -> F("{name} ended the session", host) to T("Reconnect to start a new session.")
            "removed" -> F("Removed from {name}", host) to T("Pair again to connect.")
            "busy" -> F("{name} is in use", host) to T("Another device is using this computer. Take over to control it here.")
            "unreachable" -> F("Can’t reach {name}", host) to T("Make sure Laminar is open on that computer and that both devices are on the same network or Tailscale.")
            else -> F("Lost connection to {name}", host) to F("Couldn’t reconnect to {name} within a minute.", host)
        }
        BackHandler { back() }
        Mark(0, 36f)
        Text(title, style = MaterialTheme.typography.titleLarge, textAlign = TextAlign.Center)
        val line = if (changed) loginChanged(host) else text
        if (locked.says.isNotEmpty()) LockedNotice(locked.says, null, {}) { locked.says = "" }
        else if (line.isNotEmpty()) Text(line, Modifier.widthIn(max = 420.dp), color = haze, textAlign = TextAlign.Center)
        val again = when {
            away && asking -> T("Answer here")
            away -> if (greeter) T("Sign in") else T("Unlock here")
            state.getString("why") == "removed" -> T("Pair again")
            state.getString("why") == "busy" -> T("Take over")
            else -> T("Reconnect")
        }
        Button({ if (away) answer { Native.again(signedIn = true) } else if (state.getString("why") == "removed") pair() else Native.again() }, Modifier.padding(top = 12.dp).widthIn(min = 260.dp)) { Text(again) }
        TextButton(back) { Text(T("Back to computers")) }
    }

    /** The code typed over SSH, for a computer that nobody sits at. A tap copies a command. */
    @Composable
    private fun Commands(code: String) = Column(Modifier.widthIn(max = 480.dp), Arrangement.spacedBy(12.dp)) {
        Text(T(OverSSH.note), color = haze)
        for ((on, run) in OverSSH.commands(code)) Column(Modifier.fillMaxWidth().clickable(onClickLabel = T("Copy")) {
            getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText(on, run))
            Toast.makeText(this@Main, T("Copied"), Toast.LENGTH_SHORT).show()
        }) {
            Text(on, color = haze, fontSize = 12.sp)
            Text(run, fontFamily = FontFamily.Monospace, fontSize = 14.sp)
        }
    }

    @Composable
    private fun Connecting(state: JSONObject, name: String, stop: () -> Unit) = Column(
        Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(24.dp), Arrangement.spacedBy(16.dp, Alignment.CenterVertically), Alignment.CenterHorizontally,
    ) {
        if (state.optString("phase") == "code") {
            // The first code, and a later one after that was typed wrong.
            val code = state.getString("text")
            val first = remember { code }
            Text(F("Pair with {name}", name), style = MaterialTheme.typography.titleLarge, textAlign = TextAlign.Center)
            Text(
                if (code == first) F("Type this code in Laminar on {name}.", name) else T("That code didn’t match. Type this new code."),
                color = if (code == first) haze else MaterialTheme.colorScheme.error, textAlign = TextAlign.Center,
            )
            Text(code, style = MaterialTheme.typography.displayLarge, fontFamily = FontFamily.Monospace, letterSpacing = 12.sp)
            // Counted down as on every viewer; a new code starts again.
            var left by remember(code) { mutableIntStateOf(180) }
            LaunchedEffect(code) { while (left > 0) { kotlinx.coroutines.delay(1000); left-- } }
            Text(if (left == 0) T("Code expired") else F("Code expires in {time}", "%d:%02d".format(left / 60, left % 60)), color = haze)
            var ssh by remember { mutableStateOf(false) }
            TextButton({ ssh = !ssh }) { Text(T(OverSSH.title)) }
            if (ssh) Commands(code)
            TextButton(stop) { Text(T("Cancel")) }
            KeepOn()
        } else if (state.optString("phase") == "waking") {
            Text(F("Waking {name}…", state.getString("text")), style = MaterialTheme.typography.headlineMedium, textAlign = TextAlign.Center)
            Text(T("This may take a minute."), color = haze)
            TextButton(stop) { Text(T("Stop")) }
        } else {
            Text(F("Connecting to {name}…", name), style = MaterialTheme.typography.headlineMedium, textAlign = TextAlign.Center)
        }
    }
}

/** The screen stays on while a code shows: typing it takes a walk to the computer. */
@Composable
private fun KeepOn() {
    val view = LocalView.current
    DisposableEffect(view) {
        view.keepScreenOn = true
        onDispose { view.keepScreenOn = false }
    }
}

private const val LABEL = "Laminar"

/** The stream. Fingers and the keyboard go to the computer as they are. */
class Screen(context: Context, private val locked: LockedLink, private val menu: QuickMenu) : SurfaceView(context), SurfaceHolder.Callback {
    private val density = resources.displayMetrics.density
    private var lifted = false
    /** A finger from a side edge, kept from the picture while it may be a pull
     *  of the quick menu: where and when it came down. */
    private var pull: Triple<Float, Float, Double>? = null
    // Held still it is no pull: the picture gets it, for a hold there.
    private val still = Runnable { if (!menu.shown) giveBack() }
    /** The pull was none: the picture gets the finger from where it came down. */
    private fun giveBack() {
        val (x, y, time) = pull ?: return
        pull = null
        removeCallbacks(still)
        menu.close()
        Native.touch(0, floatArrayOf(x, y), time)
    }
    val pads = Pads(context)
    // Out of touch with the computer, nothing stays down there.
    var live = false
        set(on) {
            if (field && !on) rest()
            field = on
            // Compose doesn't leave the focus here. Without it the first keys go
            // through the phone's keyboard, and later ones overtake them.
            if (on) requestFocus()
            // What was copied before the session began.
            if (on) give()
        }

    private fun rest() {
        Native.set(5, 0)
        pads.rest()
    }

    // Text and images copied on either side. Android lets only the app in front read the
    // clipboard, and shows each read and write on the screen: so each copy is
    // read once, and the computer's comes to the phone when the app is left.
    private val board = context.getSystemService(ClipboardManager::class.java)
    private val copied = ClipboardManager.OnPrimaryClipChangedListener { give() }
    private companion object {
        /** The copy that was read last. The core keeps it for the sessions that follow. */
        var given = 0L
        /** A large picture may take long, and the next copy must not overtake it. */
        val inOrder: Executor = Executors.newSingleThreadExecutor()
    }
    @Volatile private var theirs: ClipData? = null
    @Volatile private var listening: Thread? = null
    private fun give() {
        val about = (if (live && hasWindowFocus()) board.primaryClipDescription else null) ?: return
        if (about.timestamp == given) return
        given = about.timestamp
        if (about.label != LABEL) give(about)
    }
    private fun give(about: ClipDescription) {
        // Passwords and the like stay here.
        val secret = about.extras?.getBoolean(ClipDescription.EXTRA_IS_SENSITIVE) == true
        val item = if (secret) null else board.primaryClip?.getItemAt(0)
        val text = if (about.hasMimeType("text/*")) item?.text else null
        val image = if (about.hasMimeType("image/*")) item?.uri else null
        theirs = null
        inOrder.execute {
            val png = image?.let { Copies.png(context, it) }
            Native.ask(JSONObject(mapOf("op" to "copied", "text" to text?.toString(), "image" to png)).toString())
        }
    }
    private fun take() {
        theirs?.let { board.setPrimaryClip(it) }
        theirs = null
    }

    init {
        holder.addCallback(this)
        isFocusableInTouchMode = true
        defaultFocusHighlightEnabled = false
        requestFocus()
    }
    override fun surfaceCreated(h: SurfaceHolder) {}
    override fun surfaceChanged(h: SurfaceHolder, format: Int, w: Int, height: Int) {
        // The rate chosen in Settings, or the screen's highest. Android may still
        // refuse, or slow down when nothing moves. Untested on a real 120 Hz phone.
        val chosen = context.settings.getInt("rate", 0).toFloat()
        val rate = if (chosen > 0) chosen else display.supportedModes.maxOf { it.refreshRate }
        h.surface.setFrameRate(rate, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT)
        Native.window(h.surface, density)
    }
    override fun surfaceDestroyed(h: SurfaceHolder) = Native.window(null, density)

    // Android's own Back gesture would take the pull at the sides.
    override fun onLayout(changed: Boolean, left: Int, top: Int, right: Int, bottom: Int) {
        super.onLayout(changed, left, top, right, bottom)
        val wide = (48 * density).toInt()
        systemGestureExclusionRects = listOf(android.graphics.Rect(0, 0, wide, height), android.graphics.Rect(width - wide, 0, width, height))
    }

    fun press(e: KeyEvent) = live && (menu.key(e) || pads.key(e) || rest(e) || e.scanCode != 0 && Native.press(e.scanCode, e.action == KeyEvent.ACTION_DOWN))
    fun take(e: KeyEvent) = press(e) || typed(e.keyCode, e)
    // Before the phone's keyboard sees them, so that shortcuts and Esc arrive too. Another
    // app's keys come without a scan code.
    override fun onKeyPreIme(code: Int, e: KeyEvent) = take(e) || super.onKeyPreIme(code, e)
    override fun onWindowFocusChanged(focused: Boolean) {
        super.onWindowFocusChanged(focused)
        if (!focused) rest()
        if (focused) give() else take()
    }
    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        requestFocus()
        pads.start()
        board.addPrimaryClipChangedListener(copied)
        val thread = Thread {
            while (listening == Thread.currentThread()) {
                val news = JSONObject(Native.ask(JSONObject(mapOf("op" to "copy", "dir" to context.cacheDir.path)).toString()))
                if (news.has("image")) theirs = Pictures.clip(context, LABEL)
                else if (news.has("text")) theirs = ClipData.newPlainText(LABEL, news.getString("text"))
                else if (news.has("none")) theirs = null
            }
        }
        listening = thread
        thread.start()
    }
    override fun onDetachedFromWindow() {
        listening = null
        pads.stop()
        board.removePrimaryClipChangedListener(copied)
        take()
        super.onDetachedFromWindow()
    }
    private fun mouse(e: MotionEvent): Boolean {
        fun turned(axis: Int) = if (e.actionMasked == MotionEvent.ACTION_SCROLL) e.getAxisValue(axis) else 0f
        Native.mouse(e.x / density, e.y / density, if (e.actionMasked == MotionEvent.ACTION_CANCEL) 0 else e.buttonState, turned(MotionEvent.AXIS_HSCROLL), turned(MotionEvent.AXIS_VSCROLL), e.eventTime / 1e3)
        return true
    }
    override fun onGenericMotionEvent(e: MotionEvent) =
        if (e.isFromSource(InputDevice.SOURCE_MOUSE)) mouse(e) else super.onGenericMotionEvent(e)

    // The first lift ends the gesture. Fingers still down can't start another.
    override fun onTouchEvent(e: MotionEvent): Boolean {
        if (e.getToolType(0) == MotionEvent.TOOL_TYPE_MOUSE) return mouse(e)
        fun feed(kind: Int, n: Int = 0) =
            Native.touch(kind, FloatArray(n * 2) { (if (it % 2 == 0) e.getX(it / 2) else e.getY(it / 2)) / density }, e.eventTime / 1e3)
        if (e.actionMasked == MotionEvent.ACTION_DOWN) {
            lifted = false
            requestFocus()
            requestUnbufferedDispatch(e)
            val (x, y) = e.x / density to e.y / density
            // Also a tap before the waiting menu's own layer lies over the picture.
            if (live && (menu.waiting || menu.down(x, y))) {
                pull = Triple(x, y, e.eventTime / 1e3)
                postDelayed(still, 250)
                return true
            }
        }
        if (pull != null) {
            val (x, y) = e.x / density to e.y / density
            val taken = when (e.actionMasked) {
                MotionEvent.ACTION_MOVE -> menu.moved(x, y)
                MotionEvent.ACTION_UP -> menu.up(x, y)
                MotionEvent.ACTION_CANCEL -> { menu.close(); true }
                // A second finger: no pull, unless the menu is out already.
                else -> menu.shown
            }
            if (!taken) giveBack()
            else {
                if (e.actionMasked == MotionEvent.ACTION_UP || e.actionMasked == MotionEvent.ACTION_CANCEL) {
                    pull = null
                    removeCallbacks(still)
                    lifted = true
                }
                return true
            }
        }
        // Also after a lift, as it may be an unplugged mouse's. A finger's cancel
        // during a mouse drag shows the host a press, a release and a press.
        // That corrects itself.
        if (e.actionMasked == MotionEvent.ACTION_CANCEL) feed(3)
        if (lifted) return true
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> feed(0, e.pointerCount)
            MotionEvent.ACTION_MOVE -> feed(1, e.pointerCount)
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
                if (e.pointerCount == 1) feed(1, 1)
                lifted = true
                feed(2)
            }
        }
        return true
    }

    fun keyboard(show: Boolean) {
        requestFocus()
        windowInsetsController?.run { if (show) show(Bars.Type.ime()) else hide(Bars.Type.ime()) }
    }
    /** The rest of a password, typed while the page for it closed, isn't for the session. */
    private fun rest(e: KeyEvent) = e.action == KeyEvent.ACTION_DOWN && locked.keeps()
    private fun type(text: CharSequence) = if (locked.keeps()) Unit else text.forEach { Native.key(if (it == '\n') 13 else it.code, false) }
    override fun onCheckIsTextEditor() = true
    override fun onCreateInputConnection(info: EditorInfo): InputConnection {
        info.inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        info.imeOptions = EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_ACTION_NONE
        return object : BaseInputConnection(this, true) {
            // Text the keyboard is still composing waits here, then goes whole.
            override fun commitText(text: CharSequence, position: Int): Boolean {
                editable!!.clear()
                type(text)
                return true
            }
            override fun finishComposingText(): Boolean {
                type(editable!!.toString())
                editable!!.clear()
                return true
            }
            override fun deleteSurroundingText(before: Int, after: Int): Boolean {
                if (!locked.keeps()) repeat(before) { Native.key(8, false) }
                return true
            }
        }
    }
    override fun onKeyDown(code: Int, e: KeyEvent) = typed(code, e) || super.onKeyDown(code, e)
    /** Whether this key is for the computer; types it when it goes down. */
    private fun typed(code: Int, e: KeyEvent): Boolean {
        if (!live) return false
        if (rest(e)) return true
        val special = when (code) {
            KeyEvent.KEYCODE_ESCAPE -> 53
            KeyEvent.KEYCODE_DPAD_LEFT -> 123
            KeyEvent.KEYCODE_DPAD_RIGHT -> 124
            KeyEvent.KEYCODE_DPAD_DOWN -> 125
            KeyEvent.KEYCODE_DPAD_UP -> 126
            else -> 0
        }
        val char = if (code == KeyEvent.KEYCODE_DEL) 8 else e.unicodeChar
        if (special == 0 && char !in 1..0xFFFF) return false
        if (e.action == KeyEvent.ACTION_DOWN) Native.key(if (special != 0) special else if (char == 10) 13 else char, special != 0)
        return true
    }
}
