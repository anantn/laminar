package `in`.kix.laminar

import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.platform.LocalContext
import kotlinx.coroutines.*
import java.net.HttpURLConnection
import java.net.URL

/** A note when a newer Laminar is out, for the APK from our release page. It asks once whether it may look, and
 *  then reads the list of our releases once a day, as the Mac and Windows apps do. Google Play updates what it
 *  installed itself, and a build that isn't signed with our key (build.gradle.kts) isn't looked after. */
object Updates {
    private const val PLACE = "https://github.com/anantn/laminar/releases/latest"
    private const val DAY = 86_400_000L

    fun here(context: Context) = BuildConfig.OURS &&
        context.packageManager.getInstallSourceInfo(context.packageName).installingPackageName != "com.android.vending"

    private fun parts(version: String) = version.split('.').map { it.toIntOrNull() ?: 0 }
    fun newer(a: String, b: String): Boolean {
        val (x, y) = parts(a) to parts(b)
        for (i in 0 until maxOf(x.size, y.size)) (x.getOrElse(i) { 0 }).compareTo(y.getOrElse(i) { 0 }).let { if (it != 0) return it > 0 }
        return false
    }

    /** The newest version, if it is newer than this one. */
    suspend fun look(context: Context): String? {
        val kept = context.settings
        if (System.currentTimeMillis() - kept.getLong("lookedForUpdate", 0) !in 0..DAY) withContext(Dispatchers.IO) {
            runCatching {
                val to = URL("$PLACE/download/appcast.xml").openConnection() as HttpURLConnection
                to.setRequestProperty("User-Agent", "Laminar")
                to.connectTimeout = 10_000
                to.readTimeout = 10_000
                val list = try {
                    to.inputStream.use { from ->
                        // Never more than this, whatever comes. readNBytes would need Android 13.
                        val room = ByteArray(100_000)
                        var full = 0
                        while (full < room.size) full += from.read(room, full, room.size - full).takeIf { it > 0 } ?: break
                        String(room, 0, full)
                    }
                } finally { to.disconnect() }
                Regex("<sparkle:shortVersionString>([0-9.]{1,20})<").find(list)?.groupValues?.get(1)
            }.getOrNull()?.let { kept.edit().putLong("lookedForUpdate", System.currentTimeMillis()).putString("newest", it).apply() }
        }
        val app = context.packageManager.getPackageInfo(context.packageName, 0).versionName ?: return null
        return kept.getString("newest", null)?.takeIf { newer(it, app) }
    }

    @Composable
    fun Note() {
        val context = LocalContext.current
        if (!remember { here(context) }) return
        val kept = context.settings
        var may by remember { mutableStateOf(if (kept.contains("updates")) kept.getBoolean("updates", false) else null) }
        // Not on the first start, when somebody only wants to see their computer.
        val second = remember { kept.getBoolean("startedBefore", false).also { kept.edit().putBoolean("startedBefore", true).apply() } }
        val answer = { yes: Boolean -> may = yes; kept.edit().putBoolean("updates", yes).apply() }
        if (may == null && second) AlertDialog(
            {}, { TextButton({ answer(true) }) { Text(T("Check automatically")) } },
            dismissButton = { TextButton({ answer(false) }) { Text(T("Don’t check")) } },
            title = { Text(T("Check for updates automatically?")) },
            text = { Text(T("Laminar can check GitHub for updates once a day. You can change this in Settings.")) },
        )
        val next by produceState<String?>(null, may) { value = if (may == true) look(context) else null }
        next?.let {
            Row({ context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(PLACE))) }, F("Laminar {version} is available", it), T("Tap to open the download page")) {}
        }
    }
}
