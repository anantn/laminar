package `in`.kix.laminar

import android.app.KeyguardManager
import android.content.Context
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Paint
import android.hardware.biometrics.BiometricManager.Authenticators
import android.hardware.biometrics.BiometricPrompt
import android.os.Build
import android.os.CancellationSignal
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyInfo
import android.security.keystore.KeyProperties
import android.security.keystore.StrongBoxUnavailableException
import android.util.Log
import android.view.WindowManager
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.annotation.Keep
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.layout.SubcomposeLayout
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.net.InetSocketAddress
import java.net.Socket
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.PrivateKey
import java.security.Signature
import java.security.spec.ECGenParameterSpec
import java.util.concurrent.Executors
import java.util.concurrent.SynchronousQueue
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

// A Mac's login window or a Windows PC's locked screens, over a
// connection of their own (core/live/src/locked.rs), as in
// clients/apple/Locked.swift.

/** src/locked.c calls it on the thread that runs `open` or `join`. */
@Keep
interface Hears {
    /** `LockedWhat` in Live.h, then kind, x, y, width, height, last and picture. A signature goes back. */
    @Keep fun heard(what: Int, about: IntArray, bytes: ByteArray?): ByteArray?
}

/** src/locked.c, for `live_locked_…` in Live.h. Texts are UTF-8. */
object LockedCore {
    init { Native }  // loads the library
    external fun make(): Long
    external fun finish(run: Long)
    external fun stop(run: Long)
    external fun login(run: Long, dir: ByteArray, address: ByteArray, prompt: Boolean, host: ByteArray?, by: Hears?): Int
    external fun open(run: Long, kept: ByteArray, host: ByteArray, by: Hears): Int
    /** What to keep goes into `kept`. */
    external fun join(run: Long, host: ByteArray, name: ByteArray, key: ByteArray, by: Hears, kept: ByteArray): Int
    external fun shown(run: Long, picture: Int)
    external fun ready(run: Long): Boolean
    external fun answer(run: Long, yes: Boolean)
    external fun type(run: Long, text: ByteArray): Int
    external fun click(run: Long, x: Int, y: Int): Int
}

/** `LockedEnd` in Live.h. */
private enum class End { Stopped, Unreachable, Refused, Lost, Disagreed, Busy, Joined, WrongCode, Slow, Changed }

enum class Login { Off, Paired, Code, Changed }

fun loginChanged(name: String) = F("{name} looks like a different computer. Remove it here and pair again to sign in remotely.", name)
private fun loginOff(name: String) = F("Turn on “Sign in remotely” in Laminar on {name}.", name)

fun login(context: Context, computer: String, mac: Boolean, prompt: Boolean = false): Login {
    val status = LockedCore.login(0, context.filesDir.path.utf8, computer.utf8, !mac && prompt, null, null)
    return when (status) {
        1 -> Login.Paired
        -1 -> Login.Changed
        0, -3 -> if (Access.of(context, computer) != null) Login.Code else Login.Off
        else -> Login.Off
    }
}

/**
 * What this phone keeps for one PC: a key that never leaves its security chip and
 * signs only after a finger, a face or the screen lock, and what the PC gave.
 */
class Access(val key: String, val pc: String) {
    companion object {
        private fun kept(context: Context) = context.getSharedPreferences("locked", Context.MODE_PRIVATE)
        private val chip get() = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

        fun of(context: Context, computer: String) =
            kept(context).getString(computer, null)?.let { JSONObject(it) }?.let { Access(it.getString("key"), it.getString("pc")) }
        /** False if it can't be kept. The one from before stays then. */
        fun save(context: Context, computer: String, new: Access): Boolean {
            val old = of(context, computer)
            val done = put(context, computer, new)
            // What isn't on the disk is still in memory.
            if (!done) if (old == null) kept(context).edit().remove(computer).apply() else put(context, computer, old)
            (if (done) old else new)?.let { drop(it.key) }
            return done
        }
        private fun put(context: Context, computer: String, it: Access) =
            kept(context).edit().putString(computer, JSONObject(mapOf("key" to it.key, "pc" to it.pc)).toString()).commit()
        fun forget(context: Context, computer: String) {
            of(context, computer)?.let { drop(it.key) }
            kept(context).edit().remove(computer).apply()
        }
        private fun promptKeys(context: Context) = context.getSharedPreferences("promptKeys", Context.MODE_PRIVATE)
        fun promptKey(context: Context, computer: String) = promptKeys(context).getString(computer, null)
        fun unpair(context: Context, computer: String) {
            forget(context, computer)
            promptKey(context, computer)?.let { drop(it) }
            promptKeys(context).edit().remove(computer).apply()
        }
        // Only key creation and the public certificate. Signing is the one operation that asks.
        // Empty: this phone can't have a key, as it has no screen lock.
        fun offer(context: Context, computer: String): String? = runCatching {
            val old = promptKey(context, computer)
            if (old == null && !context.getSystemService(android.app.KeyguardManager::class.java).isDeviceSecure) return ""
            val public = if (old != null) chip.getCertificate(old).publicKey.encoded else {
                val (alias, bytes) = make()
                if (!promptKeys(context).edit().putString(computer, alias).commit()) {
                    drop(alias)
                    return null
                }
                bytes
            }
            android.util.Base64.encodeToString(public, android.util.Base64.NO_WRAP)
        }.getOrNull()

        fun drop(key: String) { runCatching { chip.deleteEntry(key) } }
        fun private(key: String) = chip.getKey(key, null) as? PrivateKey
        /** A new key's name and its public half. It fails without a screen lock. */
        fun make(): Pair<String, ByteArray> {
            val name = "locked ${java.util.UUID.randomUUID()}"
            fun with(own: Boolean) = KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, "AndroidKeyStore").run {
                initialize(
                    KeyGenParameterSpec.Builder(name, KeyProperties.PURPOSE_SIGN).setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
                        .setDigests(KeyProperties.DIGEST_SHA256).setUserAuthenticationRequired(true)
                        .setUserAuthenticationParameters(0, KeyProperties.AUTH_BIOMETRIC_STRONG or KeyProperties.AUTH_DEVICE_CREDENTIAL)
                        .setUnlockedDeviceRequired(true).setIsStrongBoxBacked(own).build(),
                )
                generateKeyPair().public.encoded
            }
            // A chip of its own where the phone has one, else a safe part of its processor.
            val public = try { with(true) } catch (e: StrongBoxUnavailableException) { with(false) }
            runCatching {
                val key = private(name)!!
                val info = KeyFactory.getInstance(key.algorithm, "AndroidKeyStore").getKeySpec(key, KeyInfo::class.java)
                Log.i("Laminar", "locked: key at level " + if (Build.VERSION.SDK_INT >= 31) "${info.securityLevel}" else if (@Suppress("DEPRECATION") info.isInsideSecureHardware) "hardware" else "software")
            }
            return name to public
        }
    }

}

// A socket can still be opening when the Lost page takes over from reconnecting.
private val looking = Mutex()
suspend fun loginAnswers(context: Context, computer: String, route: Login, hosts: List<String>) = looking.withLock {
    withContext(Dispatchers.IO) {
        // The port is fixed for paired Macs. Older entries carry their own.
        val code = if (route == Login.Code) Access.of(context, computer) else null
        val port = if (route == Login.Paired) 8795 else runCatching {
            JSONObject(code!!.pc).getJSONObject("pc").getInt("port")
        }.getOrNull()
        port != null && hosts.map(::bare).distinct().any { host -> runCatching { Socket().use { it.connect(InetSocketAddress(host, port), 2000) } }.isSuccess }
            && (code == null || code.key == Access.of(context, computer)?.key)
    }
}

/** An address without its port, as this connection has its own. */
private fun bare(address: String) = when {
    address.startsWith("[") -> address.drop(1).substringBefore(']')
    address.count { it == ':' } == 1 -> address.substringBefore(':')
    else -> address
}
private val String.utf8 get() = toByteArray()

/** One run of `open` or `join`, on a thread of its own. What it hears is told on the main thread, in order. */
private class Run(private val context: Context, private val reason: String) : Hears {
    var code: (String) -> Unit = {}
    var ready: () -> Unit = {}
    var begin: (kind: Int, IntSize) -> Unit = { _, _ -> }
    var picture: (Int, Bitmap, Rect?) -> Unit = { _, _, _ -> }
    var gone: () -> Unit = {}
    var nothing: (Int) -> Unit = {}
    private val main = Handler(Looper.getMainLooper())
    private val core = LockedCore.make()
    /** Held while `core` is used from other threads than its own. */
    private val gate = Any()
    private var freed = false
    @Volatile private var stopped = false
    private val input = Executors.newSingleThreadExecutor()
    private var asking: CancellationSignal? = null
    private var key = ""
    private var canvas: Bitmap? = null
    private var kind = 0

    private fun start(over: (End) -> Unit, stoppedFirst: () -> Unit = {}, body: () -> Int) = Thread {
        val end = End.entries.getOrElse(runCatching(body).getOrElse { Log.w("Laminar", "locked", it); End.Disagreed.ordinal }) { End.Stopped }
        synchronized(gate) { freed = true }
        // Nobody is inside any more: `act` holds the gate for as long as it is.
        LockedCore.finish(core)
        input.shutdown()
        main.post { if (stopped) stoppedFirst() else over(end) }
    }.start()

    /** Tries the addresses in turn until one answers. */
    fun open(computer: String, mac: Boolean, prompt: Boolean, hosts: List<String>, over: (End) -> Unit) = start(over) {
        val route = login(context, computer, mac, prompt)
        if (route == Login.Changed) return@start End.Changed.ordinal
        val access = if (route == Login.Code) Access.of(context, computer) else null
        if (route != Login.Paired && access == null) return@start End.Refused.ordinal
        var end = End.Unreachable.ordinal
        for (host in hosts) {
            if (end != End.Unreachable.ordinal || stopped) break
            if (access != null) {
                key = access.key
                val kept = access.pc.utf8
                end = try { LockedCore.open(core, kept, host.utf8, this) } finally { kept.fill(0) }
            } else {
                // None on a phone that had no screen lock when it was paired. The PC doesn't ask it to sign.
                if (prompt) key = Access.promptKey(context, computer) ?: ""
                end = LockedCore.login(core, context.filesDir.path.utf8, computer.utf8, prompt, host.utf8, this)
                if (prompt && missing) return@start End.Changed.ordinal
                if (end == -1) return@start End.Changed.ordinal
            }
        }
        end
    }
    fun join(host: String, name: String, over: (End, Access?) -> Unit) {
        val kept = ByteArray(4096)
        start({ end ->
            val made = if (end == End.Joined) Access(key, String(kept, 0, kept.indexOf(0))) else null
            if (made == null && key.isNotEmpty()) Access.drop(key)
            over(end, made)
        }, {
            // Nobody waits for it any more, also if the PC has just said yes.
            if (key.isNotEmpty()) Access.drop(key)
        }) {
            val (name0, public) = Access.make()
            key = name0
            LockedCore.join(core, host.utf8, name.utf8, public, this, kept)
        }
    }
    fun stop() {
        stopped = true
        // A question for a finger that is up goes away with it.
        asking?.cancel()
        synchronized(gate) { if (!freed) LockedCore.stop(core) }
    }
    /** Not on the main thread: a PC that stops reading holds it for a moment. */
    fun <T> act(what: (Long) -> T, then: (T) -> Unit = {}) {
        if (stopped || input.isShutdown) return
        runCatching {
            input.execute {
                synchronized(gate) { if (!freed) what(core) else null }?.let { main.post { if (!stopped) then(it) } }
            }
        }
    }

    override fun heard(what: Int, about: IntArray, bytes: ByteArray?): ByteArray? {
        fun say(it: () -> Unit) = main.post { if (!stopped) it() }
        when (what) {
            0 -> String(bytes!!).let { say { code(it) } }
            1 -> return if (key.isEmpty()) null else sign(bytes!!)
            2 -> say { ready() }
            3 -> {
                kind = about[0]
                canvas = Bitmap.createBitmap(about[3], about[4], Bitmap.Config.ARGB_8888)
                val size = IntSize(about[3], about[4])
                val it = kind
                say { begin(it, size) }
            }
            4 -> {
                val canvas = canvas ?: return null
                BitmapFactory.decodeByteArray(bytes!!, 0, bytes.size)?.let {
                    Canvas(canvas).drawBitmap(it, about[1].toFloat(), about[2].toFloat(), Paint())
                }
                if (about[5] != 0) canvas.copy(Bitmap.Config.HARDWARE, false)?.let {
                    val number = about[6]
                    val prompt = if (kind == 1) promptArea(canvas) else null
                    say { picture(number, it, prompt) }
                }
            }
            5 -> say { gone() }
            6 -> about[0].let { say { nothing(it) } }
        }
        return null
    }

    /** Android's own window for a finger, a face or the screen lock, and then the chip signs. */
    private var missing = false
    private fun sign(bytes: ByteArray): ByteArray? {
        val signature = runCatching { Signature.getInstance("SHA256withECDSA").apply { initSign(Access.private(key)) } }
            .getOrElse { Log.w("Laminar", "locked: no key", it); missing = true; return null }
        val answer = SynchronousQueue<List<Signature>>()
        main.post {
            if (stopped) return@post Thread { answer.put(listOf()) }.start()
            val asks = CancellationSignal().also { asking = it }
            val tell = { it: List<Signature> -> asking = null; Thread { answer.put(it) }.start() }
            runCatching {
                BiometricPrompt.Builder(context).setTitle(reason).setAllowedAuthenticators(Authenticators.BIOMETRIC_STRONG or Authenticators.DEVICE_CREDENTIAL)
                    .build().authenticate(BiometricPrompt.CryptoObject(signature), asks, context.mainExecutor, object : BiometricPrompt.AuthenticationCallback() {
                        override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) = tell(listOfNotNull(result.cryptoObject?.signature))
                        override fun onAuthenticationError(code: Int, words: CharSequence) = tell(listOf())
                    })
            }.onFailure { Log.w("Laminar", "locked: not asked", it); tell(listOf()) }
        }
        return runCatching { answer.take().firstOrNull()?.run { update(bytes); sign() } }.getOrNull()
    }
}

/** The connection to one PC's locked screens, and what is on it now. */
class LockedLink(private val context: Context) {
    /** Its page is on the screen, from the press on the notice until it's closed. */
    var open by mutableStateOf(false)
        private set
    /** The last page was a prompt, without a local password field. */
    private var asked = false
    /** When the page closed, or the last key after that; 0 when that's over. */
    private var closed = 0L
    private fun shut() {
        if (open && !asked) closed = SystemClock.uptimeMillis()
        open = false
    }
    /** Whether a key pressed now is not for the session: the page is open, or it closed in
     *  the middle of a password. Until the fingers have stopped for a second. */
    fun keeps(): Boolean {
        if (open) return true
        val now = SystemClock.uptimeMillis()
        val rest = closed != 0L && now - closed < 1000
        closed = if (rest) now else 0
        return rest
    }
    /** 1 a prompt, 2 the lock screen, 3 the sign-in screen. */
    var kind by mutableIntStateOf(0)
        private set
    var size by mutableStateOf(IntSize.Zero)
        private set
    var picture by mutableStateOf<Bitmap?>(null)
        private set
    var number by mutableIntStateOf(0)
        private set
    /** The part of the picture with the prompt in it. */
    internal var prompt by mutableStateOf<Rect?>(null)
        private set
    /** The picture has been up for half a second, so answers count. */
    var ready by mutableStateOf(false)
        private set
    /** Something new came after the person had already seen one. */
    var again by mutableStateOf(false)
        private set
    /** Why there is no page, or what the last press did. */
    var says by mutableStateOf("")
    private var reports = 0
    var password by mutableStateOf("")
    var name by mutableStateOf("")
        private set
    /** What the open session says of the PC: 0 its desktop, 1 locked, 2 asks for permission. -1 without a session. */
    private var session = -1
    /** The lock screen went and the PC is still locked: its clock is back. */
    private var back = false
    /** The PC let this phone in, and it stays for the prompts that follow. */
    private var seated = false
    /** It has let us in, and there is nothing to show. */
    val waits get() = open && seated && kind == 0
    private var run: Run? = null
    /** The computer `run` belongs to. Nothing seen or typed for one may reach another. */
    private var place = ""
    private var seen = false
    private var cleared = false
    private var paired = false
    private var prompting = false
    var mac = false
        private set
    /** The desktop is back or someone has signed in. */
    private var done = {}

    /** `session` as in `told`. */
    fun show(computer: String, title: String, hosts: List<String>, mac: Boolean, session: Int, then: () -> Unit) {
        if (mac && session >= 0) return
        val usePairing = login(context, computer, mac, session == 2) == Login.Paired
        if (computer != place || mac != this.mac || usePairing != paired || prompting != (session == 2)) stop()
        prompting = session == 2
        paired = usePairing
        this.mac = mac
        place = computer
        says = ""
        if (!open) asked = kind == 1
        open = true
        name = title
        done = then
        this.session = session
        if (run != null) return soon()
        run = Run(context, if (mac) T("Sign in") else F("Unlock {name} or answer its prompts", title)).also {
            it.ready = {
                seated = true
                // The desktop came back while the phone still asked for a finger.
                if (this.session == 0 && waits) leave()
                soon()
            }
            it.begin = { kind, size ->
                // What was typed for the screen before could go to another one. The
                // lock screen is the same one after its clock.
                if (!back || kind != 2) password = ""
                picture = null; ready = false; back = false
                says = ""
                again = seen && kind == 1
                this.kind = kind
                asked = kind == 1
                this.size = size
            }
            it.picture = { number, image, prompt -> this.number = number; this.prompt = prompt; picture = image }
            it.gone = gone@{
                // Windows goes back to its clock when nobody types for half a minute.
                val typed = if (this.kind == 2 && this.session == 1 && open) password else null
                if (typed == null) return@gone leave()
                clear()
                password = typed
                back = true
            }
            it.nothing = { why ->
                reports++
                if (why == 3) {
                    password = ""
                    back = false
                    over(F("{name} can’t show this screen", name) + "\n" + F("Someone needs to respond at {name}.", name))
                }
                if (why == 2) says = F("{name} didn’t accept that", name)
                if (why == 1 && kind == 1) says = T("Nothing was pressed")
            }
            it.open(computer, mac, session == 2, hosts.map(::bare).distinct(), ::end)
        }
    }
    /** Nobody has a session, and there is no screen to sign in on either. */
    private fun soon() {
        val mine = run
        Handler(Looper.getMainLooper()).postDelayed({ if (run === mine && session < 0 && waits) leave() }, 6000)
    }
    private fun leave() {
        if (mac || paired) stop() else {
            shut()
            clear()
        }
        done()
    }
    /** With the desktop back, there is nothing to wait for. A second later, as a
     *  session that connects again begins without knowing. Nor once the session is
     *  lost, as nothing takes the clock away then. */
    fun told(locked: Int) {
        // Connecting again takes a while, and the fingers may not have stopped since.
        if (session < 0 && locked >= 0 && closed != 0L && SystemClock.uptimeMillis() - closed < 60_000) closed = SystemClock.uptimeMillis()
        session = locked
        if (paired && locked > 0 && (locked == 2) != prompting && run != null) stop()
        if (locked < 0) soon()
        if (locked == 0 && waits) Handler(Looper.getMainLooper()).postDelayed({ if (session == 0 && waits) leave() }, 1000)
    }
    /** The page goes, the place stays until the session ends or the PC says so. */
    fun close() {
        shut()
        password = ""
        if (mac || paired || !seated) stop()
    }
    fun stop() {
        run?.stop()
        run = null
        shut()
        clear()
        seated = false
        says = ""
    }
    private fun clear() {
        kind = 0; picture = null; prompt = null; ready = false; again = false; password = ""; seen = false; cleared = false; back = false
    }
    private fun end(end: End) {
        run = null
        val (shown, signingIn) = open to (kind == 3)
        shut()
        clear()
        seated = false
        if (shown) when (end) {
            End.Unreachable -> over(F("Can’t reach {name}", name) + "\n" + T("It may be off or on another network."))
            End.Changed -> over(if (prompting) T("Remove this computer and pair again.") else loginChanged(name))
            End.Refused -> over(T("This phone is no longer allowed") + "\n" + if (mac || paired) loginOff(name) else T("Set it up again here."))
            End.Busy -> over(T("Another device is using this screen"))
            // The login window can disappear with its connection.
            End.Lost -> if (signingIn) done() else over(F("Lost connection to {name}", name))
            else -> {}
        }
    }
    private fun over(words: String) {
        shut()
        says = words
    }

    /** This picture is on the glass now. */
    fun shown(number: Int) {
        seen = true
        run?.act({ LockedCore.shown(it, number) })
    }
    /** The rule and its clock are in the core (LOOK); this updates the page and its accessibility actions.
     *  Goes on without a picture, as one screen can follow another between two frames. */
    suspend fun wait() {
        while (!ready && kind != 0) {
            delay(60)
            run?.act({ LockedCore.ready(it) }) { if (it && !ready && kind != 0) nowReady() }
        }
    }
    private fun nowReady() {
        ready = true
        // The clock lies over the password. A click beside everything takes it away.
        if (!mac && kind != 1 && !cleared) {
            cleared = true
            click(size.width * 0.2f, size.height * 0.4f)
        }
    }
    fun answer(yes: Boolean) {
        says = ""
        run?.act({ LockedCore.answer(it, yes) })
    }
    fun send() {
        val text = password
        if (text.isEmpty() || !ready) return
        says = ""
        run?.act({ run ->
            val bytes = text.utf8
            try { LockedCore.type(run, bytes) } finally { bytes.fill(0) }
        }) {
            if (it == 1) password = ""
            if (it < 0) says = T("Can’t type this password remotely")
        }
    }
    fun click(x: Float, y: Float) {
        if (x < 0 || y < 0 || x >= size.width || y >= size.height) return
        val before = reports
        run?.act({ LockedCore.click(it, x.toInt(), y.toInt()) }) { sent ->
            if (sent == 1 && ready && kind == 1 && reports == before) says = ""
        }
    }
}

/**
 * The part of a permission prompt's picture with the prompt in it: everything
 * connected that has the colour of its middle, and the title above. Windows dims
 * the rest. Null when that isn't clear. `promptArea` in Locked.swift.
 */
private fun promptArea(image: Bitmap): Rect? {
    val step = max(1, image.width / 480)
    val (w, h) = image.width / step to image.height / step
    if (w <= 40 || h <= 40) return null
    val small = Bitmap.createScaledBitmap(image, w, h, false)
    val px = IntArray(w * h).also { small.getPixels(it, 0, w, 0, 0, w, h) }
    fun near(a: Int, b: Int) = listOf(0, 8, 16).all { abs((a shr it and 255) - (b shr it and 255)) <= 8 }
    // The most common colour around the middle.
    val count = HashMap<Int, Int>()
    for (y in h / 2 - h / 16 until h / 2 + h / 16) for (x in w / 2 - w / 32 until w / 2 + w / 32) count.merge(px[y * w + x] and 0xf8f8f8, 1, Int::plus)
    val body = count.maxByOrNull { it.value }?.key ?: return null
    val first = px.indices.filter { near(px[it], body) }.minByOrNull { abs(it % w - w / 2) + abs(it / w - h / 2) } ?: return null
    val seen = BooleanArray(w * h).also { it[first] = true }
    val next = ArrayDeque(listOf(first))
    var (left, right) = first % w to first % w
    var (top, bottom) = first / w to first / w
    while (next.isNotEmpty()) {
        val i = next.removeLast()
        val (x, y) = i % w to i / w
        left = min(left, x); right = max(right, x); top = min(top, y); bottom = max(bottom, y)
        for ((a, b) in listOf(x - 1 to y, x + 1 to y, x to y - 1, x to y + 1)) {
            val j = b * w + a
            if (a in 0 until w && b in 0 until h && !seen[j] && near(px[j], body)) { seen[j] = true; next += j }
        }
    }
    val (wide, high) = right - left + 1 to bottom - top + 1
    // Around the middle, no thin strip, and not the whole screen.
    if (wide * 10 <= w || high * 10 <= h || wide * 10 >= w * 9 || left >= w / 2 || right <= w / 2) return null
    // Above it is the title, and below it the row with the answers, both in
    // another colour: they go on for as long as the two sides look the same.
    fun same(y: Int) = y in 0 until h && near(px[y * w + left + 3], px[y * w + right - 3])
    val (highest, lowest) = top - wide / 2 to bottom + wide / 2
    while (top > highest && same(top - 1)) top--
    while (bottom < lowest && same(bottom + 1)) bottom++
    return Rect(max(0, left - 3) * step.toFloat(), max(0, top - 3) * step.toFloat(), min(w, right + 4) * step.toFloat(), min(h, bottom + 4) * step.toFloat())
}

/** "gamepc is asking for permission  [Answer here]  x", over the stream. */
@Composable
fun LockedNotice(text: String, action: String?, act: () -> Unit, dismiss: () -> Unit) =
    Row(Modifier.glass(RoundedCornerShape(26.dp), fill = 0.88f).heightIn(min = 52.dp).padding(start = 18.dp, end = 6.dp), Arrangement.spacedBy(10.dp), Alignment.CenterVertically) {
        val lines = text.split("\n", limit = 2)
        Column(Modifier.weight(1f, false).padding(vertical = 8.dp)) {
            Text(lines[0], color = mist, fontWeight = FontWeight.Medium)
            if (lines.size > 1) Text(lines[1], color = haze, fontSize = 14.sp)
        }
        if (action != null) Box(Modifier.background(flow, CircleShape).clickable(onClick = act).padding(15.dp, 8.dp).semantics { role = Role.Button }) {
            Text(action, color = abyss, fontWeight = FontWeight.SemiBold, maxLines = 1)
        }
        IconButton(dismiss, Modifier.size(40.dp).semantics { contentDescription = T("Dismiss") }) { Icon("xmark", haze, 16f) }
    }

/** What the notice says now, if anything, in a window of `window` dp. */
@Composable
fun LockedSays(state: JSONObject, computer: String, title: String, link: LockedLink, window: Rect, answer: () -> Unit) {
    val locked = state.optInt("locked")
    val admin = locked == 0 && state.optBoolean("admin_front")
    var hidden by remember(locked, admin) { mutableStateOf(false) }
    var showAdmin by remember(admin) { mutableStateOf(false) }
    LaunchedEffect(admin) {
        if (admin) {
            delay(1000)
            showAdmin = true
        }
    }
    val context = LocalContext.current
    var allowed by remember(locked, computer) { mutableStateOf(false) }
    LaunchedEffect(locked, computer) {
        while (locked != 0) {
            val route = login(context, computer, false, locked == 2)
            allowed = route == Login.Paired || route == Login.Code
            if (allowed || locked == 2) break
            delay(1000)
        }
    }
    LaunchedEffect(locked) { if (locked == 0) link.says = "" }
    if (link.open) return
    Box(
        Modifier.absoluteOffset(window.left.dp, window.top.dp).size(window.width.dp, window.height.dp).padding(horizontal = 12.dp)
            .padding(bottom = if (admin) 64.dp else 16.dp), // the taskbar stays free
        Alignment.BottomCenter,
    ) {
        if (link.says.isNotEmpty()) LockedNotice(link.says, null, {}) { link.says = "" }
        else if (showAdmin && !hidden) LockedNotice(
            F("A window on {name} is running as administrator", title) + "\n" +
                T("Laminar can’t control it. Tap another window or the taskbar."), null, {},
        ) { hidden = true }
        else if (locked != 0 && !hidden) LockedNotice(
            if (locked == 2) F("{name} is asking for permission", title) +
                (if (allowed) "" else "\n" + F("End the session to answer the prompt on {name}.", title))
            else F("{name} is locked", title),
            if (!allowed) null else if (locked == 2) T("Answer here") else T("Unlock here"), answer,
        ) { hidden = true }
    }
}

@Composable
fun LockedPage(link: LockedLink) {
    val asks = link.kind == 1
    val view = LocalView.current
    val window = LocalActivity.current?.window
    BackHandler { link.close() }
    // Nothing of another app may lie over the answers, or take the touch.
    DisposableEffect(window) {
        val was = view.filterTouchesWhenObscured
        view.filterTouchesWhenObscured = true
        if (Build.VERSION.SDK_INT >= 31) window?.setHideOverlayWindows(true)
        val on = WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON
        val stays = (window?.attributes?.flags ?: 0) and on != 0
        // No screenshot, recording or picture among the recent apps has a password in it.
        window?.addFlags(on or WindowManager.LayoutParams.FLAG_SECURE)
        onDispose {
            window?.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
            if (!stays) window?.clearFlags(on)
            view.filterTouchesWhenObscured = was
            if (Build.VERSION.SDK_INT >= 31) window?.setHideOverlayWindows(false)
        }
    }
    LaunchedEffect(link.number, link.picture) {
        if (link.picture == null) return@LaunchedEffect
        val number = link.number
        view.viewTreeObserver.registerFrameCommitCallback { view.post { link.shown(number) } }
        view.invalidate()
    }
    // Not again with each picture, as a new one may come before it's asked.
    LaunchedEffect(link.kind, link.ready, link.picture == null) { link.wait() }
    val page = Modifier.fillMaxSize().background(Color.Black).clickable(null, null) {}
    val config = LocalConfiguration.current
    val remote = config.touchscreen == Configuration.TOUCHSCREEN_NOTOUCH ||
        (config.uiMode and Configuration.UI_MODE_TYPE_MASK) == Configuration.UI_MODE_TYPE_TELEVISION
    if (asks && !remote) {
        val pill = Modifier.windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal))
            .padding(8.dp).background(Color(0xFF22252A), CircleShape).border(1.dp, Color.White.copy(alpha = 0.2f), CircleShape)
            .padding(start = 14.dp)
        SubcomposeLayout(page) { bounds ->
            // Measure the full mark, but only draw the words that are there.
            val loose = bounds.copy(minWidth = 0, minHeight = 0)
            val clearance = subcompose("measure") { LockedMark(link, pill, reserve = true) }.single().measure(loose).height
            val content = subcompose("page") {
                Box(Modifier.fillMaxSize(), Alignment.Center) {
                    link.picture?.let { LockedPicture(link, it, clearance) } ?: Mark(1, 20f)
                    // The hand does not distinguish consent from a password prompt.
                    Box(Modifier.align(Alignment.TopCenter).fillMaxWidth().background(Color.Black)
                        .pointerInput(Unit) { detectTapGestures {} }, Alignment.Center) { LockedMark(link, pill) }
                }
            }.single().measure(bounds)
            layout(content.width, content.height) { content.place(0, 0) }
        }
    } else {
        Column(page.safeDrawingPadding(), horizontalAlignment = Alignment.CenterHorizontally) {
            LockedMark(link, Modifier.fillMaxWidth().padding(start = 20.dp, top = 8.dp, end = 8.dp).heightIn(min = 56.dp))
            Box(Modifier.weight(1f).fillMaxWidth().clipToBounds(), Alignment.Center) {
                link.picture?.let { LockedPicture(link, it) } ?: Mark(1, 20f)
            }
            if (link.kind != 0) Box(Modifier.padding(20.dp, 14.dp).widthIn(max = 460.dp)) { if (asks) Answers(link) else Password(link) }
        }
    }
}

@Composable
private fun LockedMark(link: LockedLink, modifier: Modifier, reserve: Boolean = false) {
    val asks = link.kind == 1
    Row(modifier, Arrangement.spacedBy(if (asks) 8.dp else 12.dp), Alignment.CenterVertically) {
        Icon("shield", flow, if (asks) 19f else 24f)
        Column(Modifier.weight(1f, fill = !asks)) {
            Text(if (link.kind == 0) F("Waiting for {name}…", link.name) else if (asks) F("{name}’s real permission prompt", link.name) else F("{name}’s real sign-in screen", link.name), color = mist, fontWeight = FontWeight.SemiBold, fontSize = if (asks) 14.sp else 17.sp, maxLines = 2)
            val more = if (link.again && !link.ready) T("Check the prompt again before you answer.") else link.says
            if (reserve) Box {
                Text(T("Check the prompt again before you answer."), fontSize = 14.sp)
                Text(T("Nothing was pressed"), fontSize = 14.sp)
                Text(F("{name} didn’t accept that", link.name), fontSize = 14.sp)
            } else if (more.isNotEmpty()) Text(more, color = haze, fontSize = 14.sp)
        }
        IconButton({ link.close() }, Modifier.semantics { contentDescription = T("Close") }) { Icon("xmark", haze) }
    }
}

/** The two look the same and stand in Windows' order. */
@Composable
private fun Answers(link: LockedLink) = Row(Modifier.alpha(if (link.ready) 1f else 0.4f), Arrangement.spacedBy(12.dp)) {
    for ((title, yes) in listOf(T("Yes") to true, T("No") to false)) Box(
        Modifier.weight(1f).height(56.dp).background(Color(0xFF263355), RoundedCornerShape(16.dp))
            .clickable(enabled = link.ready) { link.answer(yes) }.semantics { role = Role.Button },
        Alignment.Center,
    ) { Text(title, color = mist, fontSize = 20.sp, fontWeight = FontWeight.SemiBold) }
}

@Composable
private fun Password(link: LockedLink) {
    val field = remember { FocusRequester() }
    val keys = LocalSoftwareKeyboardController.current
    LaunchedEffect(link.ready) {
        withFrameNanos {}  // The page is open again at once, and the field not there yet.
        runCatching { field.requestFocus() }
        keys?.show()
    }
    val shape = RoundedCornerShape(18.dp)
    Row(Modifier.fillMaxWidth().background(Color(0xFF0C1833), shape).border(2.dp, flow, shape).padding(start = 16.dp, end = 6.dp).height(50.dp), verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.weight(1f)) {
            if (link.password.isEmpty()) Text(F("Password for {name}", link.name), color = haze, maxLines = 1)
            BasicTextField(
                link.password, { link.password = it }, Modifier.fillMaxWidth().focusRequester(field).semantics { contentDescription = F("Password for {name}", link.name) },
                singleLine = true, textStyle = TextStyle(mist, 16.sp), cursorBrush = SolidColor(flow), visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, keyboardType = KeyboardType.Password, imeAction = ImeAction.Send),
                keyboardActions = KeyboardActions { link.send() },
            )
        }
        val can = link.ready && link.password.isNotEmpty()
        Box(
            Modifier.size(38.dp).alpha(if (can) 1f else 0.5f).background(flow, CircleShape).clickable(enabled = can) { link.send() }
                .semantics { contentDescription = T("Send"); role = Role.Button },
            Alignment.Center,
        ) { Icon("arrow.up", abyss, 18f) }
    }
}

/** Pinch and drag to look around, tap to click. */
@Composable
private fun LockedPicture(link: LockedLink, picture: Bitmap, clearance: Int? = null) = BoxWithConstraints(Modifier.fillMaxSize()) {
    val (wide, high) = constraints.maxWidth.toFloat() to constraints.maxHeight.toFloat()
    val (w, h) = picture.width.toFloat() to picture.height.toFloat()
    val asks = link.kind == 1
    val prompt = link.prompt.takeIf { asks && clearance != null }
    // 32 units on a 456-wide Windows prompt become 44 dp at 627 dp.
    val width = min(wide, with(LocalDensity.current) { 627.dp.toPx() })
    fun fit(height: Float) = min(wide / w, height / h)
    fun zoom(area: Rect, height: Float) = max(fit(height), min(width / area.width, height / area.height))
    val gap = prompt?.let { (high - it.height * zoom(it, high)) / 2 } ?: 0f
    val top = if (clearance != null && gap < clearance) clearance.toFloat() else 0f
    val room = max(1f, high - top)
    val whole = fit(room)
    val start = when {
        prompt != null -> zoom(prompt, room)
        asks -> whole
        else -> max(wide / w, high / h)
    }
    /** The picture's left and top for this scale, without a gap where it is larger than its place. */
    fun held(at: Offset, k: Float) = Offset(
        if (w * k <= wide) (wide - w * k) / 2 else at.x.coerceIn(wide - w * k, 0f), if (h * k <= room) top + (room - h * k) / 2 else at.y.coerceIn(high - h * k, top),
    )
    // Not again for each new picture of the same prompt.
    var scale by remember(w, h, wide, high, top, prompt == null) { mutableFloatStateOf(start) }
    var at by remember(w, h, wide, high, top, prompt == null) {
        // Windows puts the name and the password a little below the middle.
        val middle = prompt?.center ?: Offset(w / 2, if (asks || link.mac) h / 2 else h * 0.55f)
        mutableStateOf(held(Offset(wide / 2, top + room / 2) - middle * start, start))
    }
    androidx.compose.foundation.Canvas(
        Modifier.fillMaxSize().alpha(if (asks && !link.ready) 0.5f else 1f).semantics {
            contentDescription = if (asks) T("The permission prompt") else T("The sign-in screen")
            if (asks && link.ready) customActions = listOf(
                CustomAccessibilityAction(T("Yes")) { link.answer(true); true },
                CustomAccessibilityAction(T("No")) { link.answer(false); true },
            )
        }
            .pointerInput(w, h, wide, high, top, prompt == null) {
                detectTransformGestures { center, pan, zoom, _ ->
                    val new = (scale * zoom).coerceIn(whole, start * 4)
                    at = held(center + pan - (center - at) * (new / scale), new)
                    scale = new
                }
            }.pointerInput(w, h, wide, high, top, prompt == null) { detectTapGestures { link.click((it.x - at.x) / scale, (it.y - at.y) / scale) } },
    ) {
        drawImage(
            picture.asImageBitmap(), dstOffset = IntOffset(at.x.toInt(), at.y.toInt()), dstSize = IntSize((w * scale).toInt(), (h * scale).toInt()),
            filterQuality = FilterQuality.Medium,
        )
    }
}

/** On that PC's page: let this phone in, or stop using it from here. */
@Composable
fun LockedRow(computer: String, title: String, addresses: List<String>, mac: Boolean, end: @Composable (String) -> Unit) {
    val context = LocalContext.current
    if (mac) {
        var route by remember(computer) { mutableStateOf(login(context, computer, true)) }
        var menu by remember { mutableStateOf(false) }
        val note = when (route) {
            Login.Off -> loginOff(title)
            Login.Changed -> loginChanged(title)
            else -> null
        }
        Row(if (route == Login.Code) ({ menu = true }) else null, T("Sign in remotely"), note) {
            end(if (note == null) T("On") else T("Off"))
            DropdownMenu(menu, { menu = false }) {
                DropdownMenuItem({ Text(T("Turn off"), color = coral) }, {
                    menu = false
                    Access.forget(context, computer)
                    route = login(context, computer, true)
                })
            }
        }
        return
    }
    var allowed by remember(computer) { mutableStateOf(Access.of(context, computer) != null) }
    var setting by remember { mutableStateOf(false) }
    var menu by remember { mutableStateOf(false) }
    val route = login(context, computer, false)
    val note = when (route) {
        Login.Paired -> null
        Login.Changed -> loginChanged(title)
        else -> loginOff(title)
    }
    Row(null, T("Sign in remotely"), note) {
        end(when (route) {
            Login.Paired -> T("On")
            Login.Changed -> T("Changed")
            else -> T("Off")
        })
    }
    val reach = T("Permission prompts")
    val status = LockedCore.login(0, context.filesDir.path.utf8, computer.utf8, true, null, null)
    if (status == 1 || status == -1 || status == -3 && !allowed) {
        Row(null, reach, if (status == -1) T("Remove this computer and pair again.") else null) {
            end(if (status == 1) T("On") else T("Off"))
        }
        return
    }
    Row({ if (allowed) menu = true else setting = true }, reach) {
        end(if (allowed) T("On") else T("Set up"))
        DropdownMenu(menu, { menu = false }) {
            if (status == 0) DropdownMenuItem({ Text(T("Set up again")) }, { menu = false; setting = true })
            DropdownMenuItem({ Text(T("Turn off"), color = coral) }, { menu = false; Access.forget(context, computer); allowed = false })
        }
    }
    if (setting) LockedSetup(computer, title, addresses, reach) { setting = false; allowed = Access.of(context, computer) != null }
}

/** Letting this phone in, once for each PC: the digits here, typed there. */
@Composable
private fun LockedSetup(computer: String, pc: String, addresses: List<String>, reach: String, close: () -> Unit) {
    val context = LocalContext.current
    var code by remember { mutableStateOf("") }
    var end by remember { mutableStateOf<End?>(null) }
    var tries by remember { mutableIntStateOf(0) }
    val lock = remember(tries) { context.getSystemService(KeyguardManager::class.java).isDeviceSecure }
    DisposableEffect(tries) {
        code = ""
        end = null
        val run = if (lock) Run(context, reach) else null
        run?.code = { code = it }
        run?.join(bare(addresses.first()), context.device) { how, access ->
            end = if (access == null || Access.save(context, computer, access)) how else End.Lost
        }
        onDispose { run?.stop() }
    }
    val view = LocalView.current
    DisposableEffect(view) {
        view.keepScreenOn = true
        onDispose { view.keepScreenOn = false }
    }
    val (title, text) = when {
        !lock -> T("Set a screen lock first") to F("This phone must confirm it’s you before it can open {name}’s lock screen.", pc)
        end == null -> F("Type this code on {name}", pc) to F("At {name} itself, open Laminar, click Allow a device, and type this code.", pc)
        end == End.Joined -> F("{name} is ready", pc) to F("You can now unlock {name}, sign in, and answer permission prompts from this phone.", pc)
        end == End.WrongCode -> T("That code didn’t match") to F("Get a new code and type it in Laminar on {name}.", pc)
        end == End.Unreachable -> F("Can’t reach {name}", pc) to T("It may be off or on another network.")
        end == End.Slow -> T("That didn’t work") to T("That took too long. Try again with a new code.")
        end == End.Disagreed -> T("That didn’t work") to T("This phone needs to verify it’s you with your face, fingerprint, or screen lock.")
        else -> T("That didn’t work") to T("Try again with a new code.")
    }
    AlertDialog(
        close,
        { TextButton({ if (end == End.Joined) close() else tries++ }, enabled = !lock || end != null) { Text(if (end == End.Joined) T("Done") else if (!lock) T("Try again") else T("New code")) } },
        dismissButton = { if (end != End.Joined) TextButton(close) { Text(T("Cancel")) } }, title = { Text(title) },
        text = {
            Column(Modifier.fillMaxWidth(), Arrangement.spacedBy(12.dp)) {
                if (end == null && code.isNotEmpty()) Text(code, Modifier.align(Alignment.CenterHorizontally), color = mist, style = MaterialTheme.typography.displayMedium, fontFamily = FontFamily.Monospace, letterSpacing = 10.sp, textAlign = TextAlign.Center)
                Text(text)
            }
        },
    )
}
