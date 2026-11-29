package dev.penbridge.client

import android.graphics.Color
import android.os.Bundle
import android.view.Gravity
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.WindowManager
import android.widget.FrameLayout
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import kotlin.math.roundToInt

class MainActivity : AppCompatActivity() {

    private lateinit var socketClient: UsbSocketClient
    private lateinit var videoClient: VideoStreamClient
    private lateinit var rootLayout: FrameLayout
    private lateinit var videoSurfaceView: SurfaceView
    private lateinit var canvasView: PenCanvasView

    private var streamWidth = 0
    private var streamHeight = 0

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        WindowCompat.setDecorFitsSystemWindows(window, false)

        socketClient = UsbSocketClient { connected, hz, transport, lastError ->
            if (::canvasView.isInitialized) {
                canvasView.updateConnectionState(connected, hz, transport, lastError)
            }
        }

        videoClient = VideoStreamClient { info ->
            runOnUiThread {
                if (!::canvasView.isInitialized) return@runOnUiThread
                canvasView.updateVideoInfo(info)
                if (info.width > 0 && info.height > 0 &&
                    (info.width != streamWidth || info.height != streamHeight)
                ) {
                    streamWidth = info.width
                    streamHeight = info.height
                    updateVideoSurfaceLayout()
                }
            }
        }

        rootLayout = FrameLayout(this).apply {
            setBackgroundColor(Color.BLACK)
        }

        videoSurfaceView = SurfaceView(this).apply {
            holder.addCallback(object : SurfaceHolder.Callback {
                override fun surfaceCreated(holder: SurfaceHolder) {
                    videoClient.setSurface(holder.surface)
                }

                override fun surfaceChanged(
                    holder: SurfaceHolder,
                    format: Int,
                    width: Int,
                    height: Int,
                ) {
                    videoClient.setSurface(holder.surface)
                }

                override fun surfaceDestroyed(holder: SurfaceHolder) {
                    videoClient.setSurface(null)
                }
            })
        }

        canvasView = PenCanvasView(
            context = this,
            socketClient = socketClient,
            onSwitchMonitor = {
                socketClient.enqueue(PenProtocol.encodeSwitchMonitorPacket())
            },
        ).apply {
            setBackgroundColor(Color.TRANSPARENT)
        }

        rootLayout.addView(
            videoSurfaceView,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
                Gravity.CENTER,
            ),
        )
        rootLayout.addView(
            canvasView,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
            ),
        )

        rootLayout.addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ ->
            updateVideoSurfaceLayout()
        }

        setContentView(rootLayout)
        enterImmersiveMode()
    }

    private fun updateVideoSurfaceLayout() {
        val containerW = rootLayout.width
        val containerH = rootLayout.height
        if (containerW <= 0 || containerH <= 0 || streamWidth <= 0 || streamHeight <= 0) return

        val containerAspect = containerW.toFloat() / containerH.toFloat()
        val videoAspect = streamWidth.toFloat() / streamHeight.toFloat()

        val targetW: Int
        val targetH: Int
        if (videoAspect > containerAspect) {
            targetW = containerW
            targetH = (containerW / videoAspect).roundToInt()
        } else {
            targetH = containerH
            targetW = (containerH * videoAspect).roundToInt()
        }

        val lp = videoSurfaceView.layoutParams as FrameLayout.LayoutParams
        if (lp.width != targetW || lp.height != targetH) {
            lp.width = targetW
            lp.height = targetH
            lp.gravity = Gravity.CENTER
            videoSurfaceView.layoutParams = lp
        }

        val left = (containerW - targetW) / 2f
        val top = (containerH - targetH) / 2f
        canvasView.setVideoBounds(left, top, left + targetW, top + targetH)
    }

    override fun onStart() {
        super.onStart()
        socketClient.start()
        videoClient.start()
    }

    override fun onStop() {
        videoClient.stop()
        socketClient.stop()
        super.onStop()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) {
            enterImmersiveMode()
        }
    }

    private fun enterImmersiveMode() {
        val controller = WindowCompat.getInsetsController(window, window.decorView)
        controller.systemBarsBehavior =
            WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        controller.hide(WindowInsetsCompat.Type.systemBars())
    }
}
