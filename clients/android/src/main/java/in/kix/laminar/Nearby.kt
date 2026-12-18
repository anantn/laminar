package `in`.kix.laminar

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withTimeoutOrNull
import java.net.Inet4Address
import java.util.concurrent.ConcurrentHashMap
import kotlin.coroutines.resume

/** A computer that announces itself on this network: `Announcer` in hosts/mac/Host.swift. */
data class Nearby(val id: String, val name: String, val address: String)

/** Those there are now. They can be impostors: only pairing trusts a computer. */
fun Context.nearby() = callbackFlow {
    val nsd = getSystemService(NsdManager::class.java)
    val here = ConcurrentHashMap<String, NsdServiceInfo>()
    val more = Channel<Unit>(Channel.CONFLATED)
    val listener = object : NsdManager.DiscoveryListener {
        override fun onServiceFound(info: NsdServiceInfo) { here[info.serviceName] = info; more.trySend(Unit) }
        override fun onServiceLost(info: NsdServiceInfo) { here.remove(info.serviceName); more.trySend(Unit) }
        override fun onDiscoveryStarted(type: String) {}
        override fun onDiscoveryStopped(type: String) {}
        override fun onStartDiscoveryFailed(type: String, code: Int) {}
        override fun onStopDiscoveryFailed(type: String, code: Int) {}
    }
    nsd.discoverServices("_laminar._tcp", NsdManager.PROTOCOL_DNS_SD, listener)
    launch {
        val found = HashMap<String, Nearby>()
        val silent = HashMap<String, Int>()
        var asked = nsd
        while (true) {
            for (info in here.values.sortedBy { it.serviceName }) {
                // One at a time, as Android 11 to 13 refuse a second. One that never
                // reports back blocks its manager, so the next gets a new one.
                val told = withTimeoutOrNull(5000) { asked.resolve(info) }
                if (told == null) {
                    asked = createAttributionContext(null).getSystemService(NsdManager::class.java)
                    if (silent.merge(info.serviceName, 1, Int::plus) == 3) here.remove(info.serviceName)
                } else silent.remove(info.serviceName)
                told?.nearby()?.let { found[info.serviceName] = Nearby(it.first, info.serviceName, it.second) }
                send(found.values.filter { here.containsKey(it.name) })
            }
            if (here.isEmpty()) send(listOf())
            withTimeoutOrNull(8000) { more.receive() } // Again in a while, as addresses change.
        }
    }
    // It throws if the search never started.
    awaitClose { runCatching { nsd.stopServiceDiscovery(listener) } }
}

/** The service with what is known of it, or as it was if that failed. */
@Suppress("DEPRECATION")
private suspend fun NsdManager.resolve(service: NsdServiceInfo) = suspendCancellableCoroutine { done ->
    resolveService(service, object : NsdManager.ResolveListener {
        override fun onServiceResolved(info: NsdServiceInfo) = done.resume(info)
        override fun onResolveFailed(info: NsdServiceInfo, code: Int) = done.resume(service)
    })
}

/** Its id and an address, one that answers if there is one. */
@Suppress("DEPRECATION")
private suspend fun NsdServiceInfo.nearby(): Pair<String, String>? {
    val id = attributes["id"]?.decodeToString() ?: return null
    if (id.length != 32 || !id.all { it in "0123456789abcdef" }) return null
    val all = (if (Build.VERSION.SDK_INT >= 34) hostAddresses else listOf(host))
        .filter { it is Inet4Address && it.isSiteLocalAddress }.map { "${it.hostAddress}:$port" }
    return (answers(all) ?: all.firstOrNull())?.let { id to it }
}

/** The first of these addresses that answers. */
suspend fun answers(addresses: List<String>) = addresses.firstOrNull { ask("op" to "reach", "address" to it).optBoolean("up") }
