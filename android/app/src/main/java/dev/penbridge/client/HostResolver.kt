package dev.penbridge.client

import android.util.Log
import java.io.IOException
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.net.Socket
import java.net.SocketTimeoutException

data class ResolvedHost(
    val address: String,
    val inputPort: Int,
    val videoPort: Int,
    val transportLabel: String,
)

/**
 * Zero-config 3-tier host resolver:
 * 1) Loopback 127.0.0.1 (`adb reverse` when USB debugging is ON)
 * 2) USB Tethering interface subnet broadcast (`rndis0` / `ncm0` / `usb0` — no USB debugging needed)
 * 3) Wi-Fi / LAN subnet broadcast (wireless fallback on same network)
 */
object HostResolver {
    private const val TAG = "PenBridgeDiscovery"
    private const val DISCOVERY_PORT = 7880
    private val PROBE_BYTES = "PENBRIDGE_DISCOVER_V1".toByteArray(Charsets.US_ASCII)
    private const val REPLY_PREFIX = "PENBRIDGE_HOST_V1:"

    @Volatile
    var activeHost: ResolvedHost? = null

    fun resolve(
        defaultInputPort: Int = PenProtocol.DEFAULT_PORT,
        defaultVideoPort: Int = PenProtocol.DEFAULT_VIDEO_PORT,
    ): ResolvedHost? {
        // 1. Instant probe for USB ADB reverse tunnel (`127.0.0.1`).
        if (canTcpConnect("127.0.0.1", defaultInputPort, 120)) {
            val found = ResolvedHost("127.0.0.1", defaultInputPort, defaultVideoPort, "USB ADB")
            activeHost = found
            return found
        }

        // 2 & 3. Broadcast discovery across ALL IPv4 interfaces (USB Tethering prioritized over Wi-Fi).
        val discovered = discoverOverUdp(defaultInputPort, defaultVideoPort)
        if (discovered != null) {
            activeHost = discovered
            return discovered
        }

        activeHost = null
        return null
    }

    private fun canTcpConnect(host: String, port: Int, timeoutMs: Int): Boolean {
        return try {
            Socket().use { s ->
                s.connect(InetSocketAddress(host, port), timeoutMs)
                true
            }
        } catch (_: IOException) {
            false
        }
    }

    private data class BroadcastTarget(
        val broadcastAddr: InetAddress,
        val subnetPrefix: String,
        val isUsbTether: Boolean,
    )

    private fun collectBroadcastTargets(): List<BroadcastTarget> {
        val targets = mutableListOf<BroadcastTarget>()
        try {
            val ifaces = NetworkInterface.getNetworkInterfaces() ?: return targets
            for (iface in ifaces) {
                if (!iface.isUp || iface.isLoopback) continue
                val name = iface.name.lowercase()
                val isUsb = name.contains("rndis") ||
                    name.contains("usb") ||
                    name.contains("ncm") ||
                    name.contains("eth")
                for (ia in iface.interfaceAddresses) {
                    val addr = ia.address
                    val bcast = ia.broadcast
                    if (addr is Inet4Address && bcast is Inet4Address) {
                        val ip = addr.hostAddress ?: continue
                        val prefix = ip.substringBeforeLast('.') + "."
                        targets.add(BroadcastTarget(bcast, prefix, isUsb))
                    }
                }
            }
        } catch (e: Exception) {
            Log.w(TAG, "Interface enum error: ${e.message}")
        }
        // Sort USB tethering interfaces first so wired C-to-C is always preferred.
        return targets.sortedByDescending { it.isUsbTether }
    }

    private fun discoverOverUdp(defaultInputPort: Int, defaultVideoPort: Int): ResolvedHost? {
        val targets = collectBroadcastTargets()
        val usbPrefixes = targets.filter { it.isUsbTether }.map { it.subnetPrefix }.toSet()

        var bestHost: ResolvedHost? = null
        var socket: DatagramSocket? = null
        try {
            socket = DatagramSocket().apply {
                broadcast = true
                soTimeout = 350
            }

            // Send discovery probe to every active subnet broadcast + global broadcast.
            val sent = mutableSetOf<String>()
            for (t in targets) {
                val key = t.broadcastAddr.hostAddress ?: continue
                if (sent.add(key)) {
                    try {
                        socket.send(DatagramPacket(PROBE_BYTES, PROBE_BYTES.size, t.broadcastAddr, DISCOVERY_PORT))
                    } catch (_: IOException) {
                    }
                }
            }
            try {
                val global = InetAddress.getByName("255.255.255.255")
                socket.send(DatagramPacket(PROBE_BYTES, PROBE_BYTES.size, global, DISCOVERY_PORT))
            } catch (_: IOException) {
            }

            // Wait briefly for replies; return immediately if a USB-Tethering host answers.
            val buf = ByteArray(128)
            val deadlineNs = System.nanoTime() + 450_000_000L
            while (System.nanoTime() < deadlineNs) {
                val pkt = DatagramPacket(buf, buf.size)
                try {
                    socket.receive(pkt)
                } catch (_: SocketTimeoutException) {
                    break
                }
                val text = String(pkt.data, 0, pkt.length, Charsets.US_ASCII).trim()
                if (!text.startsWith(REPLY_PREFIX)) continue
                val parts = text.removePrefix(REPLY_PREFIX).split(':')
                val inPort = parts.getOrNull(0)?.toIntOrNull() ?: defaultInputPort
                val vidPort = parts.getOrNull(1)?.toIntOrNull() ?: defaultVideoPort
                val hostIp = pkt.address.hostAddress ?: continue

                val isUsb = usbPrefixes.any { hostIp.startsWith(it) }
                val label = if (isUsb) "USB Tether" else "Wi-Fi LAN"
                val candidate = ResolvedHost(hostIp, inPort, vidPort, label)
                Log.i(TAG, "Discovered host $hostIp:$inPort/$vidPort ($label)")

                if (isUsb) {
                    return candidate // Wired USB tethering always wins immediately.
                }
                if (bestHost == null) {
                    bestHost = candidate
                }
            }
        } catch (e: Exception) {
            Log.w(TAG, "UDP discovery error: ${e.message}")
        } finally {
            socket?.close()
        }

        return bestHost
    }
}
