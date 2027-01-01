package app.velune.android

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiManager
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import androidx.core.content.ContextCompat
import app.velune.bindings.remote.NetworkChangeReason
import app.velune.bindings.remote.PlatformNetwork
import app.velune.bindings.remote.PlatformNetworkSnapshot
import java.net.InetAddress

class NetworkMonitor(
    context: Context,
    private val report: (PlatformNetworkSnapshot) -> Unit,
    private val observed: ((PlatformNetworkSnapshot) -> Unit)? = null,
    private val onAvailabilityChanged: (Boolean) -> Unit = {},
) : AutoCloseable {
    private val appContext = context.applicationContext
    private val manager = context.getSystemService(ConnectivityManager::class.java)
    private val wifi = appContext.getSystemService(WifiManager::class.java)
    private val handler = Handler(Looper.getMainLooper())
    private val networks = mutableMapOf<Network, Facts>()
    private var defaultNetwork: Network? = null
    private var started = false
    private var sequence = 0uL
    private var pending: PlatformNetworkSnapshot? = null
    private var reported: PlatformNetworkSnapshot? = null
    private var flushScheduled = false
    private val flush = Runnable {
        val snapshot = pending
        pending = null
        flushScheduled = false
        val previous = reported
        if (snapshot != null && (previous == null || previous.defaultNetworkId != snapshot.defaultNetworkId ||
                previous.networks != snapshot.networks)) {
            reported = snapshot
            report(snapshot)
        }
    }
    private val defaultCallback = callback(default = true)
    private val lanCallback = callback(default = false)
    private val wifiStateReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            if (started) onAvailabilityChanged(networkAvailableNow())
        }
    }

    private data class Facts(
        var defaultObserved: Boolean = false,
        var lanObserved: Boolean = false,
        var wifi: Boolean = false,
        var cellular: Boolean = false,
        var ethernet: Boolean = false,
        var vpn: Boolean = false,
        var internet: Boolean = false,
        var validated: Boolean = false,
        var interfaceName: String? = null,
        var addresses: List<String> = emptyList(),
        var dnsServers: List<String> = emptyList(),
    )

    fun start() {
        requireMainThread()
        if (started) return
        started = true
        try {
            ContextCompat.registerReceiver(
                appContext, wifiStateReceiver, IntentFilter(WifiManager.WIFI_STATE_CHANGED_ACTION),
                ContextCompat.RECEIVER_NOT_EXPORTED,
            )
            manager.registerDefaultNetworkCallback(defaultCallback, handler)
            val request = NetworkRequest.Builder()
                .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
                .addTransportType(NetworkCapabilities.TRANSPORT_ETHERNET)
                .build()
            manager.registerNetworkCallback(request, lanCallback, handler)
            onAvailabilityChanged(networkAvailableNow())
        } catch (error: Exception) {
            close()
            throw error
        }
    }

    fun foreground() {
        requireMainThread()
        if (started) changed(NetworkChangeReason.FOREGROUND)
    }

    internal fun networkAvailableNow(): Boolean {
        requireMainThread()
        val wifiEnabled = wifi == null || wifi.wifiState == WifiManager.WIFI_STATE_ENABLED
        val active = manager.activeNetwork
        if (active != null && (wifiEnabled ||
                manager.getNetworkCapabilities(active)?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == false)
        ) return true
        return networks.values.any { it.lanObserved && (it.ethernet || wifiEnabled && it.wifi) }
    }

    private fun callback(default: Boolean) = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            if (!started) return
            val facts = networks.getOrPut(network) { Facts() }
            if (default) {
                defaultNetwork?.takeIf { it != network }?.let { previous ->
                    networks[previous]?.let { old ->
                        old.defaultObserved = false
                        if (!old.lanObserved) networks.remove(previous)
                    }
                }
                defaultNetwork = network
                facts.defaultObserved = true
            } else {
                facts.lanObserved = true
            }
            changed(NetworkChangeReason.AVAILABLE)
        }

        override fun onLost(network: Network) {
            if (!started) return
            networks[network]?.let { facts ->
                if (default) {
                    facts.defaultObserved = false
                    if (defaultNetwork == network) defaultNetwork = null
                } else {
                    facts.lanObserved = false
                }
                if (!facts.defaultObserved && !facts.lanObserved) networks.remove(network)
            }
            changed(NetworkChangeReason.LOST)
        }

        override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) {
            if (!started) return
            val facts = networks[network] ?: return
            facts.wifi = capabilities.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
            facts.cellular = capabilities.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)
            facts.ethernet = capabilities.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)
            facts.vpn = capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
            facts.internet = capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            facts.validated = capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)
            changed(NetworkChangeReason.CAPABILITIES)
        }

        override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) {
            if (!started) return
            val facts = networks[network] ?: return
            facts.interfaceName = properties.interfaceName?.takeIf { it.isNotBlank() }
            facts.addresses = properties.linkAddresses.map { address ->
                "${address.address.observedIp()}/${address.prefixLength}"
            }.sorted()
            facts.dnsServers = properties.dnsServers.map { it.observedIp() }.sorted()
            changed(NetworkChangeReason.LINK_PROPERTIES)
        }
    }

    private fun changed(reason: NetworkChangeReason) {
        onAvailabilityChanged(networkAvailableNow())
        sequence += 1uL
        val snapshot = PlatformNetworkSnapshot(
            sequence = sequence,
            elapsedRealtimeMs = SystemClock.elapsedRealtime().toULong(),
            reason = reason,
            defaultNetworkId = defaultNetwork?.identifier(),
            networks = networks.entries.sortedBy { it.key.identifier() }.map { (network, facts) ->
                PlatformNetwork(
                    id = network.identifier(),
                    wifi = facts.wifi,
                    cellular = facts.cellular,
                    ethernet = facts.ethernet,
                    vpn = facts.vpn,
                    internet = facts.internet,
                    validated = facts.validated,
                    interfaceName = facts.interfaceName,
                    addresses = facts.addresses,
                    dnsServers = facts.dnsServers,
                )
            },
        )
        observed?.invoke(snapshot)
        if (!started) return
        pending = snapshot
        if (!flushScheduled) {
            flushScheduled = true
            handler.postDelayed(flush, 100)
        }
    }

    override fun close() {
        requireMainThread()
        if (!started) return
        started = false
        handler.removeCallbacks(flush)
        pending = null
        reported = null
        flushScheduled = false
        try { manager.unregisterNetworkCallback(defaultCallback) } catch (_: IllegalArgumentException) { }
        try { manager.unregisterNetworkCallback(lanCallback) } catch (_: IllegalArgumentException) { }
        try { appContext.unregisterReceiver(wifiStateReceiver) } catch (_: IllegalArgumentException) { }
        networks.clear()
        defaultNetwork = null
    }

    private fun requireMainThread() {
        check(Looper.myLooper() == Looper.getMainLooper()) { L10n.text("网络观察必须由主线程管理。") }
    }
}

private fun Network.identifier(): String = networkHandle.toULong().toString()

private fun InetAddress.observedIp(): String = checkNotNull(hostAddress) { L10n.text("网络接口地址缺失。") }.substringBefore('%')
