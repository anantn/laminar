package `in`.kix.laminar

import android.content.ClipData
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.database.Cursor
import android.database.MatrixCursor
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.net.Uri
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import android.widget.Toast
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import kotlin.math.sqrt

/** Images and files on their way between the phone and the computer: docs/clipboard.md. */
object Copies {
    private fun ask(op: String, vararg more: Pair<String, Any?>) = JSONObject(Native.ask(JSONObject(mapOf("op" to op, *more)).toString()))
    private fun say(context: Context, text: String) =
        Handler(Looper.getMainLooper()).post { Toast.makeText(context, text, Toast.LENGTH_SHORT).show() }

    /** What an earlier run sent or left behind. */
    fun clear(context: Context) = Thread {
        for (name in listOf("sent", "saved", "copied.png", "copied", "sent.png")) File(context.cacheDir, name).deleteRecursively()
    }.start()

    /** An image another app copied, as a PNG of ours. */
    fun png(context: Context, image: Uri): String? = runCatching {
        val file = File(context.cacheDir, "sent.png")
        val picture = ImageDecoder.decodeBitmap(ImageDecoder.createSource(context.contentResolver, image)) { d, about, _ ->
            d.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            // At most 16 million pixels: that always fits (IMAGE_LIMIT in the core).
            val less = sqrt(about.size.width.toDouble() * about.size.height / 16e6)
            if (less > 1) d.setTargetSize((about.size.width / less).toInt().coerceAtLeast(1), (about.size.height / less).toInt().coerceAtLeast(1))
        }
        check(file.outputStream().use { picture.compress(Bitmap.CompressFormat.PNG, 100, it) })
        file.path
    }.getOrNull()

    /** Pastes files on the computer at that address, or nowhere. */
    fun send(context: Context, chosen: List<Uri>, to: String, photos: Boolean) {
        if (chosen.isNotEmpty()) Thread {
            runCatching { offer(context, chosen, to, photos) }
                .onSuccess { pasted -> say(context, if (pasted) T("Sent and ready to paste") else T("Couldn’t send. Try again.")) }
                .onFailure { say(context, T("Couldn’t prepare the files. Try again.")) }
        }.start()
    }
    // Windows and Linux often can't open HEIC. The iPhone's picker does the same by itself.
    private fun jpeg(context: Context, uri: Uri, file: File) = File(file.parentFile, "${file.nameWithoutExtension}.jpg").also { to ->
        val picture = ImageDecoder.decodeBitmap(ImageDecoder.createSource(context.contentResolver, uri)) { d, _, _ -> d.allocator = ImageDecoder.ALLOCATOR_SOFTWARE }
        check(to.outputStream().use { picture.compress(Bitmap.CompressFormat.JPEG, 92, it) })
    }
    // The computer reads them when somebody pastes, long after the app that
    // gave them may have taken back the right to. So a copy waits here.
    private fun offer(context: Context, chosen: List<Uri>, to: String, photos: Boolean): Boolean {
        val all = File(context.cacheDir, "sent")
        all.listFiles()?.sortedBy { it.lastModified() }?.dropLast(1)?.forEach { it.deleteRecursively() }
        val now = File(all, "${System.currentTimeMillis()}")
        val files = chosen.mapIndexed { i, uri ->
            val name = context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { if (it.moveToFirst()) it.getString(0) else null }
            // Two of the same name each have a folder.
            val file = File(now, "$i/${File(name ?: "file").name}")
            file.parentFile!!.mkdirs()
            if (photos && context.contentResolver.getType(uri) in setOf("image/heic", "image/heif")) jpeg(context, uri, file)
            else file.also { context.contentResolver.openInputStream(uri)!!.use { from -> it.outputStream().use { to -> from.copyTo(to) } } }
        }.map { it.path
        }
        // The session ended behind the picker, and is back in a moment.
        for (n in 1..60) {
            if (ask("copied", "files" to JSONArray(files), "to" to to).optBoolean("pasted")) return true
            Thread.sleep(250)
        }
        return false
    }

    /** Fetches the files copied on the computer and puts them into Downloads. */
    fun save(context: Context, offer: Long) = Thread {
        val here = File(context.cacheDir, "saved/${System.nanoTime()}")
        val made = mutableListOf<Uri>()
        val resolver = context.contentResolver
        try {
            val reply = ask("save", "dir" to here.path, "id" to offer)
            if (reply.has("error")) throw Exception(reply.getString("error"))
            // Android finds a free name, and shows none before all are complete.
            for (file in here.walk().filter { it.isFile }) {
                val folder = file.parentFile!!.relativeTo(here).path
                val about = ContentValues().apply {
                    put(MediaStore.MediaColumns.DISPLAY_NAME, file.name)
                    put(MediaStore.MediaColumns.MIME_TYPE, MimeTypeMap.getSingleton().getMimeTypeFromExtension(file.extension.lowercase()) ?: "application/octet-stream")
                    put(MediaStore.MediaColumns.RELATIVE_PATH, listOf(Environment.DIRECTORY_DOWNLOADS, folder).filter { it.isNotEmpty() }.joinToString("/"))
                    put(MediaStore.MediaColumns.IS_PENDING, 1)
                }
                val to = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, about)!!
                made += to
                // On the storage before it gets its name: a phone that goes off now leaves no empty file.
                ParcelFileDescriptor.AutoCloseOutputStream(resolver.openFileDescriptor(to, "w")!!).use { out ->
                    file.inputStream().use { it.copyTo(out) }
                    out.fd.sync()
                }
                file.delete()
            }
            for (to in made) resolver.update(to, ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }, null, null)
            say(context, T("Saved in Downloads"))
        } catch (e: Exception) {
            for (to in made) resolver.delete(to, null, null)
            if (e.message != "cancelled") say(context, F("Couldn’t save: {error}", e.message ?: ""))
        }
        here.deleteRecursively()
    }.start()
    fun cancel() = Thread { ask("cancel") }.start()
}

/** What is on its way, or files that wait on the computer, over the stream in a window of `window` dp. */
@Composable
fun Copies(state: JSONObject, window: Rect) {
    val context = LocalContext.current.applicationContext
    var done by remember { mutableLongStateOf(0) }  // saved or put away
    val copying = state.optString("copying")
    val waiting = state.optJSONArray("waiting")?.takeIf { it.getLong(0) != done }
    if (copying.isEmpty() && waiting == null) return
    Box(Modifier.absoluteOffset(window.left.dp, window.top.dp).size(window.width.dp, window.height.dp).padding(6.dp), Alignment.TopCenter) {
        Row(Modifier.glass(CircleShape, fill = 0.88f).heightIn(min = 44.dp).padding(start = 16.dp), Arrangement.spacedBy(4.dp), Alignment.CenterVertically) {
            Text(if (copying.isEmpty()) waiting!!.getString(1) else copying, Modifier.weight(1f, false).padding(vertical = 8.dp), maxLines = if (copying.isEmpty()) 1 else 2, overflow = TextOverflow.MiddleEllipsis)
            if (copying.isEmpty()) TextButton({ done = waiting!!.getLong(0); Copies.save(context, done) }) { Text(T("Save")) }
            IconButton({ if (copying.isEmpty()) done = waiting!!.getLong(0) else Copies.cancel() }, Modifier.semantics { contentDescription = if (copying.isEmpty()) T("Dismiss") else T("Stop copying") }) { Icon("xmark", mist) }
        }
    }
}

/** The last images from the computer, for the app that pastes one. */
class Pictures : ContentProvider() {
    companion object {
        /** A name of its own for each, as apps keep what they read under a name. */
        fun clip(context: Context, label: String): ClipData? {
            val all = File(context.cacheDir, "copied").apply { mkdirs() }
            all.listFiles()?.sortedBy { it.lastModified() }?.dropLast(2)?.forEach { it.delete() }
            val file = File(all, "${System.nanoTime()}.png")
            if (!File(context.cacheDir, "copied.png").renameTo(file)) return null
            return ClipData.newUri(context.contentResolver, label, Uri.parse("content://${context.packageName}.pictures/${file.name}"))
        }
    }
    private fun file(uri: Uri) = File(File(context!!.cacheDir, "copied"), File(uri.path ?: "").name)
    override fun onCreate() = true
    override fun getType(uri: Uri) = "image/png"
    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor = ParcelFileDescriptor.open(file(uri), ParcelFileDescriptor.MODE_READ_ONLY)
    override fun query(uri: Uri, columns: Array<String>?, where: String?, args: Array<String>?, order: String?): Cursor =
        MatrixCursor(arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)).apply { addRow(arrayOf<Any>("image.png", file(uri).length())) }
    override fun insert(uri: Uri, values: ContentValues?) = null
    override fun update(uri: Uri, values: ContentValues?, where: String?, args: Array<String>?) = 0
    override fun delete(uri: Uri, where: String?, args: Array<String>?) = 0
}
