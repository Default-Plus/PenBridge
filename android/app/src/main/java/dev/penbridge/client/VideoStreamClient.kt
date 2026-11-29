package dev.penbridge.client

import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Build
import android.util.Log
import android.view.Surface
import java.io.BufferedInputStream
import java.io.DataInputStream
import java.io.IOException
import java.net.InetSocketAddress
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.atomic.AtomicBoolean

data class VideoStreamInfo(
    val connected: Boolean,
    val fps: Int,
    val width: Int,
    val height: Int,
    val monitorIdx: Int,
    val monitorCount: Int,
)

class VideoStreamClient(
    private val defaultPort: Int = PenProtocol.DEFAULT_VIDEO_PORT,
    private val onStreamInfo: (VideoStreamInfo) -> Unit,
) {
    private val running = AtomicBoolean(false)
    private val surfaceLock = Any()
    @Volatile private var surface: Surface? = null
    @Volatile private var pendingSurfaceChange = false

    private var workerThread: Thread? = null
    private var activeSocket: Socket? = null

    fun setSurface(newSurface: Surface?) {
        synchronized(surfaceLock) {
            surface = newSurface
            pendingSurfaceChange = true
        }
    }

    fun start() {
        if (!running.compareAndSet(false, true)) return
        workerThread = Thread(::runLoop, "PenBridge-Video-Rx").apply {
            priority = Thread.MAX_PRIORITY
            isDaemon = true
            start()
        }
    }

    fun stop() {
        running.set(false)
        try {
            activeSocket?.close()
        } catch (_: IOException) {
        }
        workerThread?.interrupt()
        workerThread = null
    }

    private fun runLoop() {
        val hdrBytes = ByteArray(PenProtocol.VIDEO_HEADER_SIZE)
        val hdrBuf = ByteBuffer.wrap(hdrBytes).order(ByteOrder.LITTLE_ENDIAN)
        var payloadBuf = ByteArray(512 * 1024)
        val bufferInfo = MediaCodec.BufferInfo()

        while (running.get()) {
            var socket: Socket? = null
            var codec: MediaCodec? = null
            var curWidth = 0
            var curHeight = 0
            var curMonIdx = 0
            var curMonCount = 1
            var framesInWindow = 0
            var lastStatNs = System.nanoTime()

            try {
                val resolved = HostResolver.activeHost
                    ?: HostResolver.resolve(PenProtocol.DEFAULT_PORT, defaultPort)
                if (resolved == null) {
                    Thread.sleep(600)
                    continue
                }

                socket = Socket()
                activeSocket = socket
                socket.receiveBufferSize = 2 * 1024 * 1024
                socket.connect(InetSocketAddress(resolved.address, resolved.videoPort), 1500)
                socket.tcpNoDelay = true
                Log.i(TAG, "Video connected to ${resolved.address}:${resolved.videoPort} (${resolved.transportLabel})")

                val input = DataInputStream(BufferedInputStream(socket.getInputStream(), 256 * 1024))

                while (running.get()) {
                    input.readFully(hdrBytes)
                    hdrBuf.clear()
                    val magic = hdrBuf.short
                    val msgType = hdrBuf.get()
                    val flags = hdrBuf.get().toInt() and 0xFF
                    val payloadLen = hdrBuf.int
                    val ptsUs = hdrBuf.long

                    if (magic != PenProtocol.VIDEO_MAGIC || payloadLen < 0 || payloadLen > 16 * 1024 * 1024) {
                        throw IOException("Invalid video header magic=0x${magic.toInt().toString(16)} len=$payloadLen")
                    }

                    if (payloadBuf.size < payloadLen) {
                        payloadBuf = ByteArray(payloadLen)
                    }
                    if (payloadLen > 0) {
                        input.readFully(payloadBuf, 0, payloadLen)
                    }

                    when (msgType) {
                        PenProtocol.VIDEO_MSG_CONFIG -> {
                            if (payloadLen >= 16) {
                                val cfg = ByteBuffer.wrap(payloadBuf, 0, payloadLen)
                                    .order(ByteOrder.LITTLE_ENDIAN)
                                val w = cfg.int
                                val h = cfg.int
                                val fps = cfg.int
                                val monIdx = cfg.short.toInt() and 0xFFFF
                                val monCount = (cfg.short.toInt() and 0xFFFF).coerceAtLeast(1)

                                Log.i(TAG, "Video config: ${w}x${h} @ ${fps}fps monitor=${monIdx + 1}/$monCount")
                                curWidth = w
                                curHeight = h
                                curMonIdx = monIdx
                                curMonCount = monCount

                                releaseCodec(codec)
                                codec = createDecoder(w, h)
                                onStreamInfo(
                                    VideoStreamInfo(
                                        connected = true,
                                        fps = 0,
                                        width = curWidth,
                                        height = curHeight,
                                        monitorIdx = curMonIdx,
                                        monitorCount = curMonCount,
                                    ),
                                )
                            }
                        }

                        PenProtocol.VIDEO_MSG_FRAME -> {
                            if (pendingSurfaceChange && curWidth > 0 && curHeight > 0) {
                                pendingSurfaceChange = false
                                releaseCodec(codec)
                                codec = createDecoder(curWidth, curHeight)
                            }
                            if (codec == null && curWidth > 0 && curHeight > 0) {
                                codec = createDecoder(curWidth, curHeight)
                            }

                            val dec = codec ?: continue
                            val inIdx = dec.dequeueInputBuffer(10_000)
                            if (inIdx >= 0) {
                                val inBuf = dec.getInputBuffer(inIdx)
                                if (inBuf != null) {
                                    inBuf.clear()
                                    inBuf.put(payloadBuf, 0, payloadLen)
                                    val codecFlags = if ((flags and PenProtocol.VIDEO_FLAG_KEYFRAME) != 0) {
                                        MediaCodec.BUFFER_FLAG_KEY_FRAME
                                    } else {
                                        0
                                    }
                                    dec.queueInputBuffer(inIdx, 0, payloadLen, ptsUs, codecFlags)
                                }
                            }

                            // Drain all decoded frames immediately for lowest glass-to-glass latency.
                            while (true) {
                                val outIdx = dec.dequeueOutputBuffer(bufferInfo, 0)
                                if (outIdx >= 0) {
                                    dec.releaseOutputBuffer(outIdx, true)
                                    framesInWindow++
                                } else {
                                    break
                                }
                            }

                            val now = System.nanoTime()
                            val elapsedNs = now - lastStatNs
                            if (elapsedNs >= 1_000_000_000L) {
                                val fps = (framesInWindow * 1_000_000_000L / elapsedNs).toInt()
                                framesInWindow = 0
                                lastStatNs = now
                                onStreamInfo(
                                    VideoStreamInfo(
                                        connected = true,
                                        fps = fps,
                                        width = curWidth,
                                        height = curHeight,
                                        monitorIdx = curMonIdx,
                                        monitorCount = curMonCount,
                                    ),
                                )
                            }
                        }
                    }
                }
            } catch (e: IOException) {
                Log.w(TAG, "Video IO error: ${e.message}")
            } catch (e: Exception) {
                Log.e(TAG, "Video decoder error: ${e.message}", e)
            } finally {
                releaseCodec(codec)
                activeSocket = null
                try {
                    socket?.close()
                } catch (_: IOException) {
                }
                onStreamInfo(
                    VideoStreamInfo(
                        connected = false,
                        fps = 0,
                        width = curWidth,
                        height = curHeight,
                        monitorIdx = curMonIdx,
                        monitorCount = curMonCount,
                    ),
                )
            }

            if (running.get()) {
                try {
                    Thread.sleep(1000)
                } catch (_: InterruptedException) {
                    break
                }
            }
        }
    }

    private fun createDecoder(width: Int, height: Int): MediaCodec? {
        val targetSurface = synchronized(surfaceLock) { surface } ?: return null
        if (!targetSurface.isValid) return null

        return try {
            val format = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, width, height)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                format.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            }
            format.setInteger(MediaFormat.KEY_OPERATING_RATE, Short.MAX_VALUE.toInt())
            format.setInteger(MediaFormat.KEY_PRIORITY, 0) // Real-time priority
            format.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, width * height)

            val codec = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
            codec.configure(format, targetSurface, null, 0)
            codec.start()
            Log.i(TAG, "MediaCodec H.264 decoder started (${width}x${height})")
            codec
        } catch (e: Exception) {
            Log.e(TAG, "Failed to start MediaCodec decoder: ${e.message}", e)
            null
        }
    }

    private fun releaseCodec(codec: MediaCodec?) {
        if (codec == null) return
        try {
            codec.stop()
        } catch (_: Exception) {
        }
        try {
            codec.release()
        } catch (_: Exception) {
        }
    }

    companion object {
        private const val TAG = "PenBridgeVideo"
    }
}
