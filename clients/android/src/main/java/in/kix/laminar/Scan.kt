package `in`.kix.laminar

import android.Manifest.permission.CAMERA
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.SystemClock
import android.provider.Settings as System
import android.util.Size
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.camera.core.ImageProxy
import androidx.camera.core.resolutionselector.ResolutionSelector
import androidx.camera.core.resolutionselector.ResolutionStrategy
import androidx.camera.view.CameraController
import androidx.camera.view.LifecycleCameraController
import androidx.camera.view.PreviewView
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import com.google.zxing.BinaryBitmap
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.ReaderException
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import java.util.concurrent.Executors
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch

/** A computer that a new device may get: where to try it, best first, and what became of it: null while asking, "" when added. */
class Given(val address: String, val routes: List<String>, val name: String) {
    var on by mutableStateOf(true)
    var answer by mutableStateOf<String?>(null)
}
private enum class Stage { Scanning, Reaching, Asking, Adding, Done }

/**
 * Scan.swift: this phone lets a new device use its computers (docs/pairing.md).
 * Only this page starts it, never a link from outside the app.
 */
@Composable
fun Scan(computers: List<Given>, back: () -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var stage by remember { mutableStateOf(Stage.Scanning) }
    var device by remember { mutableStateOf("") }
    var problem by remember { mutableStateOf("") }
    var last by remember { mutableStateOf("" to 0L) }  // one that failed, and until when it isn’t tried again
    DisposableEffect(Unit) { onDispose { Thread { Native.ask("""{"op":"unscan"}""") }.start() } }
    fun read(text: String) {
        if (stage != Stage.Scanning || text == last.first && SystemClock.uptimeMillis() < last.second) return
        if (!text.startsWith("LAMINAR:")) { problem = T("That isn’t a Laminar pairing code."); return }
        stage = Stage.Reaching
        problem = ""
        scope.launch {
            val found = ask("op" to "scan", "text" to text, "device" to context.device)
            problem = found.optString("error")
            device = found.optString("device")
            last = text to SystemClock.uptimeMillis() + 3000
            stage = if (problem.isEmpty()) Stage.Asking else Stage.Scanning
        }
    }
    fun allow() {
        stage = Stage.Adding
        scope.launch {
            coroutineScope {
                for (c in computers.filter { it.on }) launch {
                    val at = answers(c.routes)
                    c.answer = if (at == null) T("Can’t reach this computer.")
                        else ask("op" to "vouch", "dir" to context.filesDir.path, "address" to c.address, "at" to at, "name" to c.name).optString("error")
                }
            }
            val took = ask("op" to "vouched").optBoolean("took")
            if (!took && computers.any { it.answer == "" }) problem = F("Couldn’t confirm pairing with {device}. Check it, or scan its code again.", device)
            stage = Stage.Done
        }
    }
    Screen(if (stage <= Stage.Reaching) T("Scan a new device’s code") else "", back) {
        if (stage <= Stage.Reaching) Camera(stage == Stage.Reaching, problem, ::read)
        else {
            val added = computers.count { it.answer == "" }
            Column(Modifier.fillMaxWidth(), Arrangement.spacedBy(6.dp), Alignment.CenterHorizontally) {
                Text(
                    if (stage != Stage.Done) F("Allow {device}?", device) else if (added == 0) F("{device} wasn’t added", device) else N(added, "{device} can use 1 computer", "{device} can use {n} computers", device),
                    style = MaterialTheme.typography.titleLarge, textAlign = TextAlign.Center,
                )
                if (problem.isNotEmpty()) Text(problem, color = MaterialTheme.colorScheme.error, textAlign = TextAlign.Center)
            }
            for (c in computers) {
                val why = c.answer
                if (stage == Stage.Asking) Switch(c.name, null, c.on) { c.on = it }
                else if (c.on) Row({}, c.name, why?.ifEmpty { T("Added") }) {
                    if (why == null) CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                    else Text(if (why.isEmpty()) "✓" else "✕", color = if (why.isEmpty()) flow else MaterialTheme.colorScheme.error)
                }
            }
            if (stage == Stage.Asking) Text(T("Only allow a device you have in front of you."), color = haze)
            Button({ if (stage == Stage.Done) back() else allow() }, Modifier.fillMaxWidth(), stage == Stage.Done || stage == Stage.Asking && computers.any { it.on }) {
                Text(when (stage) { Stage.Done -> T("Done"); Stage.Adding -> T("Adding…"); else -> T("Allow") })
            }
        }
    }
}

/** The back camera, reading QR codes only. */
@Composable
private fun Camera(reaching: Boolean, problem: String, found: (String) -> Unit) = Column(
    Modifier.fillMaxWidth(), Arrangement.spacedBy(20.dp), Alignment.CenterHorizontally,
) {
    val context = LocalContext.current
    val owner = LocalLifecycleOwner.current
    fun may() = context.checkSelfPermission(CAMERA) == PackageManager.PERMISSION_GRANTED
    var allowed by remember { mutableStateOf(may()) }
    var refused by remember { mutableStateOf(false) }
    val request = rememberLauncherForActivityResult(RequestPermission()) { allowed = it; refused = !it }
    LaunchedEffect(Unit) {
        if (!allowed) request.launch(CAMERA)
        owner.repeatOnLifecycle(Lifecycle.State.RESUMED) { allowed = may() } // back from Android's settings
    }
    if (allowed) {
        val read by rememberUpdatedState(found)
        val camera = remember {
            LifecycleCameraController(context).apply {
                setEnabledUseCases(CameraController.IMAGE_ANALYSIS)
                imageAnalysisResolutionSelector = ResolutionSelector.Builder()
                    .setResolutionStrategy(ResolutionStrategy(Size(1280, 720), ResolutionStrategy.FALLBACK_RULE_CLOSEST_HIGHER_THEN_LOWER)).build()
            }
        }
        DisposableEffect(Unit) {
            val thread = Executors.newSingleThreadExecutor()
            camera.setImageAnalysisAnalyzer(thread) { picture ->
                picture.use(::code)?.let { text -> context.mainExecutor.execute { read(text) } }
            }
            camera.bindToLifecycle(owner)
            onDispose { camera.unbind(); thread.shutdown() }
        }
        Box(Modifier.widthIn(max = 420.dp).fillMaxWidth().aspectRatio(1f).clip(RoundedCornerShape(24.dp)), Alignment.Center) {
            AndroidView({ PreviewView(it).apply { controller = camera; implementationMode = PreviewView.ImplementationMode.COMPATIBLE } }, Modifier.fillMaxSize())
            if (reaching) CircularProgressIndicator()
        }
        if (reaching) Text(T("Connecting to the new device…"), color = haze)
        Text(problem, color = MaterialTheme.colorScheme.error, textAlign = TextAlign.Center)
    } else if (refused) {
        Text(T("Laminar can’t use the camera"), style = MaterialTheme.typography.titleMedium)
        Text(T("Allow camera access in Settings to scan the code."), color = haze, textAlign = TextAlign.Center)
        Button({ context.startActivity(Intent(System.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", context.packageName, null))) }) { Text(T("Open Settings")) }
    }
}

/** The text of the QR code in a camera's picture, whichever way up it is. */
private fun code(picture: ImageProxy): String? {
    val light = picture.planes[0]
    val bytes = ByteArray(light.rowStride * picture.height)
    light.buffer.run { get(bytes, 0, minOf(remaining(), bytes.size)) }
    val source = PlanarYUVLuminanceSource(bytes, light.rowStride, picture.height, 0, 0, picture.width, picture.height, false)
    return try { QRCodeReader().decode(BinaryBitmap(HybridBinarizer(source))).text } catch (_: ReaderException) { null }
}
