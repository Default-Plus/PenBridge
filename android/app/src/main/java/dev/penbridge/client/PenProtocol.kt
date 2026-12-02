package dev.penbridge.client

import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.roundToInt
import kotlin.math.sin

object PenProtocol {
    const val MAGIC: Short = 0x5042 // "PB" LE
    const val VERSION: Byte = 1
    const val PACKET_SIZE = 32

    const val VIDEO_MAGIC: Short = 0x5056 // "PV" LE
    const val VIDEO_HEADER_SIZE = 16
    const val VIDEO_MSG_CONFIG: Byte = 1
    const val VIDEO_MSG_FRAME: Byte = 2
    const val VIDEO_FLAG_KEYFRAME: Int = 0x01

    const val DEFAULT_HOST = "127.0.0.1"
    const val DEFAULT_PORT = 7878
    const val DEFAULT_VIDEO_PORT = 7879

    const val EVENT_HOVER_ENTER: Byte = 1
    const val EVENT_HOVER_MOVE: Byte = 2
    const val EVENT_HOVER_EXIT: Byte = 3
    const val EVENT_PEN_DOWN: Byte = 4
    const val EVENT_PEN_MOVE: Byte = 5
    const val EVENT_PEN_UP: Byte = 6
    const val EVENT_PEN_CANCEL: Byte = 7
    const val EVENT_SWITCH_MONITOR: Byte = 8
    const val EVENT_SHORTCUT: Byte = 9
    const val EVENT_PAN_START: Byte = 10
    const val EVENT_PAN_MOVE: Byte = 11
    const val EVENT_PAN_END: Byte = 12
    const val EVENT_ZOOM: Byte = 13

    const val BTN_BARREL: Int = 0x0001
    const val BTN_INVERTED: Int = 0x0002
    const val BTN_ERASER: Int = 0x0004
    const val MONITOR_SWITCH_NEXT: Int = 0xFFFF

    const val SHORTCUT_UNDO: Int = 1
    const val SHORTCUT_REDO: Int = 2
    const val SHORTCUT_FIT_VIEW: Int = 3

    /**
     * Converts Android polar stylus tilt (AXIS_TILT, AXIS_ORIENTATION in radians)
     * into Windows Ink Cartesian tiltX / tiltY in degrees [-90, 90].
     */
    fun convertTilt(tiltRad: Float, orientationRad: Float): Pair<Short, Short> {
        if (tiltRad <= 0f) return Pair(0, 0)
        val sinTilt = sin(tiltRad.toDouble())
        val cosTilt = cos(tiltRad.toDouble())
        val tiltXDeg = Math.toDegrees(atan2(sinTilt * sin(orientationRad.toDouble()), cosTilt))
        val tiltYDeg = Math.toDegrees(atan2(-sinTilt * cos(orientationRad.toDouble()), cosTilt))
        return Pair(
            tiltXDeg.roundToInt().coerceIn(-90, 90).toShort(),
            tiltYDeg.roundToInt().coerceIn(-90, 90).toShort(),
        )
    }

    fun encodePacket(
        eventType: Byte,
        buttons: Int,
        xNorm: Float,
        yNorm: Float,
        pressure: Float,
        tiltX: Short,
        tiltY: Short,
        timestampUs: Long,
    ): ByteArray {
        val bytes = ByteArray(PACKET_SIZE)
        val buf = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)
        buf.putShort(MAGIC)
        buf.put(VERSION)
        buf.put(eventType)
        buf.putShort(buttons.toShort())
        buf.putShort(0) // reserved
        buf.putFloat(xNorm.coerceIn(0f, 1f))
        buf.putFloat(yNorm.coerceIn(0f, 1f))
        buf.putFloat(pressure.coerceIn(0f, 1f))
        buf.putShort(tiltX)
        buf.putShort(tiltY)
        buf.putLong(timestampUs)
        return bytes
    }

    fun encodeSwitchMonitorPacket(targetIndex: Int = MONITOR_SWITCH_NEXT): ByteArray {
        return encodePacket(
            eventType = EVENT_SWITCH_MONITOR,
            buttons = targetIndex,
            xNorm = 0f,
            yNorm = 0f,
            pressure = 0f,
            tiltX = 0,
            tiltY = 0,
            timestampUs = 0L,
        )
    }

    fun encodeShortcutPacket(shortcutCode: Int): ByteArray {
        return encodePacket(
            eventType = EVENT_SHORTCUT,
            buttons = shortcutCode,
            xNorm = 0f,
            yNorm = 0f,
            pressure = 0f,
            tiltX = 0,
            tiltY = 0,
            timestampUs = 0L,
        )
    }

    fun encodePanPacket(eventType: Byte, xNorm: Float, yNorm: Float): ByteArray {
        return encodePacket(
            eventType = eventType,
            buttons = 0,
            xNorm = xNorm,
            yNorm = yNorm,
            pressure = 0f,
            tiltX = 0,
            tiltY = 0,
            timestampUs = 0L,
        )
    }

    fun encodeZoomPacket(xNorm: Float, yNorm: Float, wheelDelta: Int): ByteArray {
        return encodePacket(
            eventType = EVENT_ZOOM,
            buttons = 0,
            xNorm = xNorm,
            yNorm = yNorm,
            pressure = 0f,
            tiltX = wheelDelta.coerceIn(-32768, 32767).toShort(),
            tiltY = 0,
            timestampUs = 0L,
        )
    }
}
