package dev.penbridge.client

import android.util.Log
import java.io.BufferedOutputStream
import java.io.IOException
import java.net.InetSocketAddress
import java.net.Socket
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

class UsbSocketClient(
    private val defaultPort: Int = PenProtocol.DEFAULT_PORT,
    private val onStateChange: (connected: Boolean, rateHz: Int, transport: String, lastError: String?) -> Unit,
) {
    private val running = AtomicBoolean(false)
    private val connected = AtomicBoolean(false)
    private val queue = ArrayBlockingQueue<ByteArray>(2048)
    private val sentInWindow = AtomicInteger(0)
    private var workerThread: Thread? = null

    fun start() {
        if (!running.compareAndSet(false, true)) return
        workerThread = Thread(::runLoop, "PenBridge-USB-Sender").apply {
            priority = Thread.MAX_PRIORITY
            isDaemon = true
            start()
        }
    }

    fun stop() {
        running.set(false)
        connected.set(false)
        workerThread?.interrupt()
        workerThread = null
        queue.clear()
    }

    fun enqueue(packet: ByteArray) {
        if (!connected.get()) return
        if (!queue.offer(packet)) {
            // Drop oldest sample on backpressure to preserve real-time latency.
            queue.poll()
            queue.offer(packet)
        }
    }

    private fun runLoop() {
        while (running.get()) {
            var socket: Socket? = null
            var errorMsg: String? = null
            var transport = ""
            try {
                val resolved = HostResolver.resolve(defaultPort, PenProtocol.DEFAULT_VIDEO_PORT)
                if (resolved == null) {
                    onStateChange(false, 0, "", "Searching PC (USB / Wi-Fi)...")
                    Thread.sleep(900)
                    continue
                }

                transport = resolved.transportLabel
                socket = Socket()
                socket.connect(InetSocketAddress(resolved.address, resolved.inputPort), 1500)
                socket.tcpNoDelay = true
                Log.i(TAG, "Connected to host ${resolved.address}:${resolved.inputPort} ($transport)")

                val out = BufferedOutputStream(socket.getOutputStream(), PenProtocol.PACKET_SIZE * 16)
                queue.clear()
                connected.set(true)
                sentInWindow.set(0)
                var lastStatNs = System.nanoTime()
                onStateChange(true, 0, transport, null)

                while (running.get()) {
                    val first = queue.poll(50, TimeUnit.MILLISECONDS)
                    if (first != null) {
                        out.write(first)
                        var count = 1
                        while (count < 32) {
                            val next = queue.poll() ?: break
                            out.write(next)
                            count++
                        }
                        out.flush()
                        sentInWindow.addAndGet(count)
                    }

                    val now = System.nanoTime()
                    val elapsedNs = now - lastStatNs
                    if (elapsedNs >= 500_000_000L) {
                        val hz = (sentInWindow.getAndSet(0) * 1_000_000_000L / elapsedNs).toInt()
                        onStateChange(true, hz, transport, null)
                        lastStatNs = now
                    }
                }
            } catch (e: IOException) {
                errorMsg = e.message ?: e.javaClass.simpleName
                Log.w(TAG, "Socket IO error ($transport): $errorMsg")
                HostResolver.activeHost = null
            } catch (_: InterruptedException) {
                break
            } catch (e: Exception) {
                errorMsg = "${e.javaClass.simpleName}: ${e.message}"
                Log.e(TAG, "Unexpected socket error: $errorMsg", e)
                HostResolver.activeHost = null
            } finally {
                connected.set(false)
                onStateChange(false, 0, "", errorMsg)
                try {
                    socket?.close()
                } catch (_: IOException) {
                }
            }

            if (running.get()) {
                try {
                    Thread.sleep(900)
                } catch (_: InterruptedException) {
                    break
                }
            }
        }
    }

    companion object {
        private const val TAG = "PenBridge"
    }
}
