package dev.penbridge.client

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.os.SystemClock
import android.view.MotionEvent
import android.view.View
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.max

/**
 * Transparent S Pen capture & minimalist HUD overlay layered above the hardware-decoded
 * SurfaceView. Maps stylus coordinates 1:1 against the exact aspect-fitted video rectangle.
 */
class PenCanvasView(
    context: Context,
    private val socketClient: UsbSocketClient,
    private val onSwitchMonitor: () -> Unit,
) : View(context) {

    private data class TrailSegment(
        val x0: Float,
        val y0: Float,
        val x1: Float,
        val y1: Float,
        val pressure: Float,
        val timeMs: Long,
        val eraser: Boolean,
    )

    private val trail = ArrayDeque<TrailSegment>(512)
    private var prevX: Float = Float.NaN
    private var prevY: Float = Float.NaN

    @Volatile private var penConnected = false
    @Volatile private var penRateHz = 0
    @Volatile private var transportLabel = ""
    @Volatile private var lastError: String? = null

    @Volatile private var videoConnected = false
    @Volatile private var videoFps = 0
    @Volatile private var monitorIdx = 0
    @Volatile private var monitorCount = 1

    private val videoBounds = RectF()
    private var hasVideoBounds = false

    private var hoverX = -1f
    private var hoverY = -1f
    private var isHovering = false
    private var isContact = false
    private var lastPressure = 0f
    private var lastTiltX: Short = 0
    private var lastTiltY: Short = 0
    private var hudCollapsed = false

    // Multi-finger gesture tracking: 1-finger pan, 2-finger pinch zoom & pan, 2/3-finger tap Undo/Redo
    private var fingerPanEnabled = true
    private var lastStylusTimeMs = 0L
    private var fingerGestureStartMs = 0L
    private var fingerMaxCount = 0
    private var fingerGestureValid = false
    private var fingerAnchorX = 0f
    private var fingerAnchorY = 0f
    private var isFingerPanning = false
    private var panFingerCount = 0
    private var didPinchZoom = false
    private var pinchAnchorDist = 0f
    private var pinchAnchorMidX = 0f
    private var pinchAnchorMidY = 0f
    private var toastText: String? = null
    private var toastUntilMs = 0L

    private val bgColor = Color.parseColor("#0A0B0E")

    private val gridPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.parseColor("#1A1D26")
        strokeWidth = 2f
    }

    private val inkPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeCap = Paint.Cap.ROUND
        strokeJoin = Paint.Join.ROUND
    }

    private val hoverOuterPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.parseColor("#88E2E8F0")
        style = Paint.Style.STROKE
        strokeWidth = 2f
    }

    private val hoverDotPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.parseColor("#F8FAFC")
        style = Paint.Style.FILL
    }

    private val hudBgPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.parseColor("#B810131A")
        style = Paint.Style.FILL
    }

    private val hudBorderPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.parseColor("#384152")
        style = Paint.Style.STROKE
        strokeWidth = 1.5f
    }

    private val btnBgPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.parseColor("#D81E293B")
        style = Paint.Style.FILL
    }

    private val hudTextPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.parseColor("#E2E8F0")
        textSize = 26f
        isSubpixelText = true
    }

    private val statusDotPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
    }

    private val pressureTrackPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.parseColor("#242938")
        style = Paint.Style.FILL
    }

    private val pressureFillPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.parseColor("#38BDF8")
        style = Paint.Style.FILL
    }

    private val hudRect = RectF()
    private val panBtnRect = RectF()
    private val switchBtnRect = RectF()
    private val collapseBtnRect = RectF()
    private val pressureRect = RectF()

    fun updateConnectionState(connected: Boolean, hz: Int, transport: String, error: String?) {
        penConnected = connected
        penRateHz = hz
        transportLabel = transport
        lastError = error
        postInvalidateOnAnimation()
    }

    fun updateVideoInfo(info: VideoStreamInfo) {
        videoConnected = info.connected
        videoFps = info.fps
        monitorIdx = info.monitorIdx
        monitorCount = info.monitorCount
        postInvalidateOnAnimation()
    }

    fun setVideoBounds(left: Float, top: Float, right: Float, bottom: Float) {
        videoBounds.set(left, top, right, bottom)
        hasVideoBounds = right > left && bottom > top
        postInvalidateOnAnimation()
    }

    override fun onHoverEvent(event: MotionEvent): Boolean {
        val idx = event.actionIndex
        if (!isStylusTool(event.getToolType(idx))) {
            return super.onHoverEvent(event)
        }

        when (event.actionMasked) {
            MotionEvent.ACTION_HOVER_ENTER -> {
                isHovering = true
                lastStylusTimeMs = SystemClock.uptimeMillis()
                endFingerPan()
                emitCurrent(event, idx, PenProtocol.EVENT_HOVER_ENTER, includeHistory = false)
            }
            MotionEvent.ACTION_HOVER_MOVE -> {
                isHovering = true
                lastStylusTimeMs = SystemClock.uptimeMillis()
                emitCurrent(event, idx, PenProtocol.EVENT_HOVER_MOVE, includeHistory = true)
            }
            MotionEvent.ACTION_HOVER_EXIT -> {
                isHovering = false
                lastStylusTimeMs = SystemClock.uptimeMillis()
                emitCurrent(event, idx, PenProtocol.EVENT_HOVER_EXIT, includeHistory = false)
            }
        }
        invalidate()
        return true
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        val idx = event.actionIndex
        val x = event.getX(idx)
        val y = event.getY(idx)

        // Handle HUD pill clicks (works with both finger and S Pen tap).
        if (event.actionMasked == MotionEvent.ACTION_DOWN) {
            if (collapseBtnRect.contains(x, y)) {
                hudCollapsed = !hudCollapsed
                invalidate()
                return true
            }
            if (!hudCollapsed && panBtnRect.contains(x, y)) {
                endFingerPan()
                fingerPanEnabled = !fingerPanEnabled
                showToast(if (fingerPanEnabled) "Touch: Pan + Pinch Zoom" else "Touch: Locked (Pen Only)")
                invalidate()
                return true
            }
            if (!hudCollapsed && switchBtnRect.contains(x, y)) {
                onSwitchMonitor()
                invalidate()
                return true
            }
        }

        val toolType = event.getToolType(idx)
        if (!isStylusTool(toolType)) {
            handleFingerGesture(event)
            return true
        }
        // Cancel any pending finger gesture as soon as stylus touches down.
        fingerGestureValid = false
        endFingerPan()
        lastStylusTimeMs = SystemClock.uptimeMillis()

        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                isContact = true
                isHovering = true
                prevX = x
                prevY = y
                emitCurrent(event, idx, PenProtocol.EVENT_PEN_DOWN, includeHistory = false)
            }
            MotionEvent.ACTION_MOVE -> {
                isContact = true
                emitCurrent(event, idx, PenProtocol.EVENT_PEN_MOVE, includeHistory = true)
            }
            MotionEvent.ACTION_UP -> {
                isContact = false
                prevX = Float.NaN
                prevY = Float.NaN
                emitCurrent(event, idx, PenProtocol.EVENT_PEN_UP, includeHistory = false)
            }
            MotionEvent.ACTION_CANCEL -> {
                isContact = false
                isHovering = false
                prevX = Float.NaN
                prevY = Float.NaN
                emitCurrent(event, idx, PenProtocol.EVENT_PEN_CANCEL, includeHistory = false)
            }
        }
        invalidate()
        return true
    }

    private fun isStylusTool(toolType: Int): Boolean {
        return toolType == MotionEvent.TOOL_TYPE_STYLUS || toolType == MotionEvent.TOOL_TYPE_ERASER
    }

    private fun endFingerPan() {
        if (!isFingerPanning) return
        isFingerPanning = false
        panFingerCount = 0
        socketClient.enqueue(PenProtocol.encodePanPacket(PenProtocol.EVENT_PAN_END, 0f, 0f))
    }

    private fun handleFingerGesture(event: MotionEvent) {
        val now = SystemClock.uptimeMillis()
        // Palm rejection: ignore finger gestures while S Pen is active or within 400ms of lift.
        if (isHovering || isContact || (now - lastStylusTimeMs < 400L)) {
            fingerGestureValid = false
            endFingerPan()
            return
        }

        val panSlopPx = 24f
        val zoomStepPx = 48f

        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                fingerGestureStartMs = now
                fingerMaxCount = 1
                fingerGestureValid = true
                didPinchZoom = false
                fingerAnchorX = event.x
                fingerAnchorY = event.y
            }
            MotionEvent.ACTION_POINTER_DOWN -> {
                fingerMaxCount = max(fingerMaxCount, event.pointerCount)
                if (isFingerPanning && panFingerCount != 2) {
                    endFingerPan()
                }
                if (event.pointerCount == 2) {
                    val x0 = event.getX(0)
                    val y0 = event.getY(0)
                    val x1 = event.getX(1)
                    val y1 = event.getY(1)
                    pinchAnchorDist = hypot(x1 - x0, y1 - y0)
                    pinchAnchorMidX = (x0 + x1) * 0.5f
                    pinchAnchorMidY = (y0 + y1) * 0.5f
                }
            }
            MotionEvent.ACTION_MOVE -> {
                if (event.pointerCount == 2) {
                    val x0 = event.getX(0)
                    val y0 = event.getY(0)
                    val x1 = event.getX(1)
                    val y1 = event.getY(1)
                    val dist = hypot(x1 - x0, y1 - y0)
                    val midX = (x0 + x1) * 0.5f
                    val midY = (y0 + y1) * 0.5f

                    val distDelta = dist - pinchAnchorDist
                    if (abs(distDelta) >= zoomStepPx) {
                        if (isFingerPanning) endFingerPan()
                        val steps = (distDelta / zoomStepPx).toInt()
                        if (steps != 0) {
                            val (nx, ny) = normalizeCoord(midX, midY)
                            socketClient.enqueue(PenProtocol.encodeZoomPacket(nx, ny, steps * 120))
                            pinchAnchorDist = dist
                            pinchAnchorMidX = midX
                            pinchAnchorMidY = midY
                            didPinchZoom = true
                            fingerGestureValid = false
                        }
                    } else if (fingerPanEnabled) {
                        val midMove = hypot(midX - pinchAnchorMidX, midY - pinchAnchorMidY)
                        if (isFingerPanning && panFingerCount == 2) {
                            val (nx, ny) = normalizeCoord(midX, midY)
                            socketClient.enqueue(PenProtocol.encodePanPacket(PenProtocol.EVENT_PAN_MOVE, nx, ny))
                        } else if (!didPinchZoom && midMove > 32f) {
                            val (nx, ny) = normalizeCoord(midX, midY)
                            isFingerPanning = true
                            panFingerCount = 2
                            fingerGestureValid = false
                            socketClient.enqueue(PenProtocol.encodePanPacket(PenProtocol.EVENT_PAN_START, nx, ny))
                        }
                    }
                } else if (event.pointerCount == 1) {
                    val dx = event.x - fingerAnchorX
                    val dy = event.y - fingerAnchorY
                    if (dx * dx + dy * dy > 65f * 65f) {
                        fingerGestureValid = false
                    }
                    if (fingerPanEnabled && !didPinchZoom && fingerMaxCount == 1) {
                        if (isFingerPanning && panFingerCount == 1) {
                            val (nx, ny) = normalizeCoord(event.x, event.y)
                            socketClient.enqueue(PenProtocol.encodePanPacket(PenProtocol.EVENT_PAN_MOVE, nx, ny))
                        } else if (hypot(dx, dy) > panSlopPx) {
                            val (nx, ny) = normalizeCoord(event.x, event.y)
                            isFingerPanning = true
                            panFingerCount = 1
                            fingerGestureValid = false
                            socketClient.enqueue(PenProtocol.encodePanPacket(PenProtocol.EVENT_PAN_START, nx, ny))
                        }
                    }
                }
            }
            MotionEvent.ACTION_POINTER_UP -> {
                if (isFingerPanning && event.pointerCount - 1 < panFingerCount) {
                    endFingerPan()
                }
            }
            MotionEvent.ACTION_UP -> {
                endFingerPan()
                val elapsed = now - fingerGestureStartMs
                if (fingerGestureValid && !didPinchZoom && elapsed in 15L..280L) {
                    when (fingerMaxCount) {
                        2 -> {
                            socketClient.enqueue(PenProtocol.encodeShortcutPacket(PenProtocol.SHORTCUT_UNDO))
                            showToast("Undo  (Ctrl+Z)")
                        }
                        3 -> {
                            socketClient.enqueue(PenProtocol.encodeShortcutPacket(PenProtocol.SHORTCUT_REDO))
                            showToast("Redo  (Ctrl+Y)")
                        }
                    }
                }
                fingerGestureValid = false
                fingerMaxCount = 0
                didPinchZoom = false
            }
            MotionEvent.ACTION_CANCEL -> {
                endFingerPan()
                fingerGestureValid = false
                fingerMaxCount = 0
                didPinchZoom = false
            }
        }
    }

    private fun showToast(label: String) {
        toastText = label
        toastUntilMs = SystemClock.uptimeMillis() + 750L
        postInvalidateOnAnimation()
    }

    private fun extractButtons(event: MotionEvent, pointerIdx: Int): Int {
        var bits = 0
        if ((event.buttonState and MotionEvent.BUTTON_STYLUS_PRIMARY) != 0) {
            bits = bits or PenProtocol.BTN_BARREL
        }
        if (event.getToolType(pointerIdx) == MotionEvent.TOOL_TYPE_ERASER) {
            bits = bits or PenProtocol.BTN_INVERTED or PenProtocol.BTN_ERASER
        }
        return bits
    }

    private fun normalizeCoord(x: Float, y: Float): Pair<Float, Float> {
        return if (hasVideoBounds) {
            val nx = ((x - videoBounds.left) / videoBounds.width()).coerceIn(0f, 1f)
            val ny = ((y - videoBounds.top) / videoBounds.height()).coerceIn(0f, 1f)
            Pair(nx, ny)
        } else {
            val w = max(width, 1).toFloat()
            val h = max(height, 1).toFloat()
            Pair((x / w).coerceIn(0f, 1f), (y / h).coerceIn(0f, 1f))
        }
    }

    private fun emitCurrent(
        event: MotionEvent,
        pointerIdx: Int,
        eventType: Byte,
        includeHistory: Boolean,
    ) {
        val buttons = extractButtons(event, pointerIdx)
        val isEraser = (buttons and PenProtocol.BTN_ERASER) != 0
        val nowMs = SystemClock.uptimeMillis()

        if (includeHistory) {
            val histCount = event.historySize
            for (hIdx in 0 until histCount) {
                val hx = event.getHistoricalX(pointerIdx, hIdx)
                val hy = event.getHistoricalY(pointerIdx, hIdx)
                val hp = event.getHistoricalPressure(pointerIdx, hIdx)
                val hTilt = event.getHistoricalAxisValue(MotionEvent.AXIS_TILT, pointerIdx, hIdx)
                val hOrient = event.getHistoricalAxisValue(MotionEvent.AXIS_ORIENTATION, pointerIdx, hIdx)
                val (tx, ty) = PenProtocol.convertTilt(hTilt, hOrient)
                val (nx, ny) = normalizeCoord(hx, hy)
                val tsUs = event.getHistoricalEventTime(hIdx) * 1000L

                socketClient.enqueue(
                    PenProtocol.encodePacket(
                        eventType = eventType,
                        buttons = buttons,
                        xNorm = nx,
                        yNorm = ny,
                        pressure = hp,
                        tiltX = tx,
                        tiltY = ty,
                        timestampUs = tsUs,
                    ),
                )

                if (!videoConnected && eventType == PenProtocol.EVENT_PEN_MOVE) {
                    pushTrail(hx, hy, hp, nowMs, isEraser)
                }
            }
        }

        val x = event.getX(pointerIdx)
        val y = event.getY(pointerIdx)
        val p = event.getPressure(pointerIdx)
        val tilt = event.getAxisValue(MotionEvent.AXIS_TILT, pointerIdx)
        val orient = event.getAxisValue(MotionEvent.AXIS_ORIENTATION, pointerIdx)
        val (tx, ty) = PenProtocol.convertTilt(tilt, orient)
        val (nx, ny) = normalizeCoord(x, y)

        hoverX = x
        hoverY = y
        lastPressure = if (isContact) p else 0f
        lastTiltX = tx
        lastTiltY = ty

        socketClient.enqueue(
            PenProtocol.encodePacket(
                eventType = eventType,
                buttons = buttons,
                xNorm = nx,
                yNorm = ny,
                pressure = p,
                tiltX = tx,
                tiltY = ty,
                timestampUs = event.eventTime * 1000L,
            ),
        )

        if (!videoConnected && eventType == PenProtocol.EVENT_PEN_MOVE) {
            pushTrail(x, y, p, nowMs, isEraser)
        }
    }

    private fun pushTrail(x: Float, y: Float, pressure: Float, nowMs: Long, eraser: Boolean) {
        if (!prevX.isNaN() && !prevY.isNaN()) {
            if (trail.size >= 512) trail.removeFirst()
            trail.addLast(TrailSegment(prevX, prevY, x, y, pressure, nowMs, eraser))
        }
        prevX = x
        prevY = y
    }

    override fun onDraw(canvas: Canvas) {
        if (!videoConnected) {
            canvas.drawColor(bgColor)
            val step = 64f
            var gy = step
            while (gy < height) {
                var gx = step
                while (gx < width) {
                    canvas.drawPoint(gx, gy, gridPaint)
                    gx += step
                }
                gy += step
            }

            // Local ink preview only while video stream is not active.
            val nowMs = SystemClock.uptimeMillis()
            val fadeDurationMs = 1200f
            while (trail.isNotEmpty() && nowMs - trail.first().timeMs > fadeDurationMs) {
                trail.removeFirst()
            }
            for (seg in trail) {
                val age = (nowMs - seg.timeMs).toFloat()
                val alpha = ((1f - age / fadeDurationMs).coerceIn(0f, 1f) * 210f).toInt()
                inkPaint.color = if (seg.eraser) {
                    Color.argb(alpha, 248, 113, 113)
                } else {
                    Color.argb(alpha, 56, 189, 248)
                }
                inkPaint.strokeWidth = 2.5f + seg.pressure.coerceIn(0f, 1f) * 14f
                canvas.drawLine(seg.x0, seg.y0, seg.x1, seg.y1, inkPaint)
            }
            if (trail.isNotEmpty()) {
                postInvalidateOnAnimation()
            }
        }

        // Crisp 0ms local hover reticle
        if (isHovering && hoverX >= 0f && hoverY >= 0f) {
            val radius = if (isContact) 8f + lastPressure * 14f else 11f
            canvas.drawCircle(hoverX, hoverY, radius, hoverOuterPaint)
            canvas.drawCircle(hoverX, hoverY, 2.5f, hoverDotPaint)
        }

        drawHud(canvas)
        drawToast(canvas)
    }

    private fun drawToast(canvas: Canvas) {
        val text = toastText ?: return
        val now = SystemClock.uptimeMillis()
        if (now >= toastUntilMs) {
            toastText = null
            return
        }
        val tw = hudTextPaint.measureText(text)
        val pillW = tw + 48f
        val pillH = 54f
        val left = (width - pillW) / 2f
        val bottom = height - 48f
        val rect = RectF(left, bottom - pillH, left + pillW, bottom)
        canvas.drawRoundRect(rect, 27f, 27f, hudBgPaint)
        canvas.drawRoundRect(rect, 27f, 27f, hudBorderPaint)
        canvas.drawText(text, left + 24f, bottom - 18f, hudTextPaint)
        postInvalidateOnAnimation()
    }

    private fun drawHud(canvas: Canvas) {
        val pad = 20f
        if (hudCollapsed) {
            collapseBtnRect.set(pad, pad, pad + 88f, pad + 48f)
            switchBtnRect.setEmpty()
            panBtnRect.setEmpty()
            canvas.drawRoundRect(collapseBtnRect, 14f, 14f, hudBgPaint)
            canvas.drawRoundRect(collapseBtnRect, 14f, 14f, hudBorderPaint)
            statusDotPaint.color = statusDotColor()
            canvas.drawCircle(pad + 24f, pad + 24f, 6f, statusDotPaint)
            canvas.drawText("PB", pad + 42f, pad + 33f, hudTextPaint)
            return
        }

        val hudW = 790f
        val hudH = 84f
        hudRect.set(pad, pad, pad + hudW, pad + hudH)
        canvas.drawRoundRect(hudRect, 16f, 16f, hudBgPaint)
        canvas.drawRoundRect(hudRect, 16f, 16f, hudBorderPaint)

        // Collapse button [—] at far right
        collapseBtnRect.set(pad + hudW - 56f, pad + 14f, pad + hudW - 14f, pad + hudH - 14f)
        canvas.drawRoundRect(collapseBtnRect, 10f, 10f, btnBgPaint)
        canvas.drawText("—", collapseBtnRect.left + 11f, collapseBtnRect.top + 36f, hudTextPaint)

        // Monitor switch button [M1/2 ⇄]
        switchBtnRect.set(pad + hudW - 236f, pad + 14f, pad + hudW - 66f, pad + hudH - 14f)
        canvas.drawRoundRect(switchBtnRect, 10f, 10f, btnBgPaint)
        canvas.drawRoundRect(switchBtnRect, 10f, 10f, hudBorderPaint)
        val monLabel = "M${monitorIdx + 1}/$monitorCount ⇄"
        canvas.drawText(monLabel, switchBtnRect.left + 26f, switchBtnRect.top + 37f, hudTextPaint)

        // Touch pan/zoom toggle [Pan] / [Lock]
        panBtnRect.set(pad + hudW - 352f, pad + 14f, pad + hudW - 246f, pad + hudH - 14f)
        canvas.drawRoundRect(panBtnRect, 10f, 10f, btnBgPaint)
        canvas.drawRoundRect(panBtnRect, 10f, 10f, hudBorderPaint)
        val panLabel = if (fingerPanEnabled) "Pan ✓" else "Lock"
        canvas.drawText(panLabel, panBtnRect.left + 18f, panBtnRect.top + 37f, hudTextPaint)

        // Connection status line
        statusDotPaint.color = statusDotColor()
        canvas.drawCircle(pad + 24f, pad + 28f, 6.5f, statusDotPaint)

        val modePrefix = if (transportLabel.isNotBlank()) transportLabel else "Live"
        val statusLabel = when {
            penConnected && videoConnected -> "$modePrefix · ${videoFps}fps · ${penRateHz}Hz"
            penConnected -> "$modePrefix (${penRateHz}Hz) · Waiting Video"
            !lastError.isNullOrBlank() -> lastError!!.take(32)
            else -> "Searching PC (USB / Wi-Fi)..."
        }
        canvas.drawText(statusLabel, pad + 42f, pad + 37f, hudTextPaint)

        // Live pressure bar + numeric readout
        val barLeft = pad + 18f
        val barTop = pad + 56f
        val barWidth = 170f
        val barHeight = 10f
        pressureRect.set(barLeft, barTop, barLeft + barWidth, barTop + barHeight)
        canvas.drawRoundRect(pressureRect, 5f, 5f, pressureTrackPaint)

        val fillW = barWidth * lastPressure.coerceIn(0f, 1f)
        if (fillW > 1f) {
            pressureRect.set(barLeft, barTop, barLeft + fillW, barTop + barHeight)
            canvas.drawRoundRect(pressureRect, 5f, 5f, pressureFillPaint)
        }

        val detail = String.format("P %.2f  Tilt %+d°,%+d°", lastPressure, lastTiltX, lastTiltY)
        canvas.drawText(detail, barLeft + barWidth + 14f, pad + 68f, hudTextPaint)
    }

    private fun statusDotColor(): Int {
        return when {
            penConnected && videoConnected -> Color.parseColor("#22C55E")
            penConnected -> Color.parseColor("#38BDF8")
            else -> Color.parseColor("#F59E0B")
        }
    }
}
