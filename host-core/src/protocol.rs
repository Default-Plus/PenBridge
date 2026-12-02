//! PenBridge v1 fixed 32-byte input protocol and 16-byte framed H.264 video protocol.

use std::fmt;

pub const PACKET_MAGIC: u16 = 0x5042; // "PB" in little-endian
pub const PROTOCOL_VERSION: u8 = 1;
pub const INPUT_PACKET_SIZE: usize = 32;

pub const VIDEO_MAGIC: u16 = 0x5056; // "PV" in little-endian
pub const VIDEO_HEADER_SIZE: usize = 16;
pub const VIDEO_MSG_CONFIG: u8 = 1;
pub const VIDEO_MSG_FRAME: u8 = 2;
pub const VIDEO_FLAG_KEYFRAME: u8 = 0x01;

pub const DEFAULT_INPUT_PORT: u16 = 7878;
pub const DEFAULT_VIDEO_PORT: u16 = 7879;

pub const BTN_BARREL: u16 = 0x0001;
pub const BTN_INVERTED: u16 = 0x0002;
pub const BTN_ERASER: u16 = 0x0004;

/// Special monitor index sentinel in `SwitchMonitor` packet `buttons` field to cycle next display.
pub const MONITOR_SWITCH_NEXT: u16 = 0xFFFF;

/// Shortcut codes carried in `Shortcut` packet `buttons` field.
pub const SHORTCUT_UNDO: u16 = 1; // Ctrl + Z
pub const SHORTCUT_REDO: u16 = 2; // Ctrl + Y
pub const SHORTCUT_FIT_VIEW: u16 = 3; // Ctrl + 0

/// Zoom modifier key mode for pinch-to-zoom gestures.
pub const ZOOM_MODE_AUTO: u8 = 0; // Adobe (Photoshop/Illustrator/AE/InDesign) -> Alt+Wheel, others -> Ctrl+Wheel
pub const ZOOM_MODE_ALT: u8 = 1;
pub const ZOOM_MODE_CTRL: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PenEventType {
    HoverEnter = 1,
    HoverMove = 2,
    HoverExit = 3,
    PenDown = 4,
    PenMove = 5,
    PenUp = 6,
    PenCancel = 7,
    SwitchMonitor = 8,
    Shortcut = 9,
    PanStart = 10,
    PanMove = 11,
    PanEnd = 12,
    Zoom = 13,
}

impl TryFrom<u8> for PenEventType {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::HoverEnter),
            2 => Ok(Self::HoverMove),
            3 => Ok(Self::HoverExit),
            4 => Ok(Self::PenDown),
            5 => Ok(Self::PenMove),
            6 => Ok(Self::PenUp),
            7 => Ok(Self::PenCancel),
            8 => Ok(Self::SwitchMonitor),
            9 => Ok(Self::Shortcut),
            10 => Ok(Self::PanStart),
            11 => Ok(Self::PanMove),
            12 => Ok(Self::PanEnd),
            13 => Ok(Self::Zoom),
            other => Err(ProtocolError::UnknownEventType(other)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PenPacket {
    pub event_type: PenEventType,
    pub buttons: u16,
    pub x_norm: f32,
    pub y_norm: f32,
    pub pressure: f32,
    pub tilt_x: i16,
    pub tilt_y: i16,
    pub timestamp_us: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    InvalidMagic(u16),
    UnsupportedVersion(u8),
    UnknownEventType(u8),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMagic(m) => write!(f, "invalid packet magic: 0x{m:04X}"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported protocol version: {v}"),
            Self::UnknownEventType(t) => write!(f, "unknown pen event type: {t}"),
        }
    }
}

impl std::error::Error for ProtocolError {}

impl PenPacket {
    pub fn decode(buf: &[u8; INPUT_PACKET_SIZE]) -> Result<Self, ProtocolError> {
        let magic = u16::from_le_bytes([buf[0], buf[1]]);
        if magic != PACKET_MAGIC {
            return Err(ProtocolError::InvalidMagic(magic));
        }

        let version = buf[2];
        if version != PROTOCOL_VERSION {
            return Err(ProtocolError::UnsupportedVersion(version));
        }

        let event_type = PenEventType::try_from(buf[3])?;
        let buttons = u16::from_le_bytes([buf[4], buf[5]]);
        let x_norm = f32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]).clamp(0.0, 1.0);
        let y_norm = f32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]).clamp(0.0, 1.0);
        let pressure = f32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]).clamp(0.0, 1.0);
        let raw_tilt_x = i16::from_le_bytes([buf[20], buf[21]]);
        let raw_tilt_y = i16::from_le_bytes([buf[22], buf[23]]);
        let (tilt_x, tilt_y) = if event_type == PenEventType::Zoom {
            // For Zoom events, tilt_x carries signed Win32 wheel delta (e.g., +120 / -120).
            (raw_tilt_x, raw_tilt_y)
        } else {
            (raw_tilt_x.clamp(-90, 90), raw_tilt_y.clamp(-90, 90))
        };
        let timestamp_us = u64::from_le_bytes([
            buf[24], buf[25], buf[26], buf[27], buf[28], buf[29], buf[30], buf[31],
        ]);

        Ok(Self {
            event_type,
            buttons,
            x_norm,
            y_norm,
            pressure,
            tilt_x,
            tilt_y,
            timestamp_us,
        })
    }

    pub fn encode(&self) -> [u8; INPUT_PACKET_SIZE] {
        let mut buf = [0u8; INPUT_PACKET_SIZE];
        buf[0..2].copy_from_slice(&PACKET_MAGIC.to_le_bytes());
        buf[2] = PROTOCOL_VERSION;
        buf[3] = self.event_type as u8;
        buf[4..6].copy_from_slice(&self.buttons.to_le_bytes());
        buf[8..12].copy_from_slice(&self.x_norm.to_le_bytes());
        buf[12..16].copy_from_slice(&self.y_norm.to_le_bytes());
        buf[16..20].copy_from_slice(&self.pressure.to_le_bytes());
        buf[20..22].copy_from_slice(&self.tilt_x.to_le_bytes());
        buf[22..24].copy_from_slice(&self.tilt_y.to_le_bytes());
        buf[24..32].copy_from_slice(&self.timestamp_us.to_le_bytes());
        buf
    }

    pub fn is_barrel_pressed(&self) -> bool {
        (self.buttons & BTN_BARREL) != 0
    }

    pub fn is_inverted(&self) -> bool {
        (self.buttons & BTN_INVERTED) != 0
    }

    pub fn is_eraser(&self) -> bool {
        (self.buttons & BTN_ERASER) != 0
    }
}

pub fn encode_video_header(
    msg_type: u8,
    flags: u8,
    payload_len: u32,
    pts_us: u64,
) -> [u8; VIDEO_HEADER_SIZE] {
    let mut hdr = [0u8; VIDEO_HEADER_SIZE];
    hdr[0..2].copy_from_slice(&VIDEO_MAGIC.to_le_bytes());
    hdr[2] = msg_type;
    hdr[3] = flags;
    hdr[4..8].copy_from_slice(&payload_len.to_le_bytes());
    hdr[8..16].copy_from_slice(&pts_us.to_le_bytes());
    hdr
}

pub fn encode_video_config_payload(
    width: u32,
    height: u32,
    fps: u32,
    monitor_idx: u16,
    monitor_count: u16,
) -> [u8; 16] {
    let mut payload = [0u8; 16];
    payload[0..4].copy_from_slice(&width.to_le_bytes());
    payload[4..8].copy_from_slice(&height.to_le_bytes());
    payload[8..12].copy_from_slice(&fps.to_le_bytes());
    payload[12..14].copy_from_slice(&monitor_idx.to_le_bytes());
    payload[14..16].copy_from_slice(&monitor_count.to_le_bytes());
    payload
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_packet() {
        let pkt = PenPacket {
            event_type: PenEventType::PenMove,
            buttons: BTN_BARREL,
            x_norm: 0.425,
            y_norm: 0.75,
            pressure: 0.65,
            tilt_x: -24,
            tilt_y: 18,
            timestamp_us: 123_456_789,
        };
        let encoded = pkt.encode();
        let decoded = PenPacket::decode(&encoded).expect("decode should succeed");
        assert_eq!(pkt, decoded);
        assert!(decoded.is_barrel_pressed());
        assert!(!decoded.is_eraser());
    }

    #[test]
    fn rejects_invalid_magic() {
        let mut raw = [0u8; INPUT_PACKET_SIZE];
        raw[0..2].copy_from_slice(&0x1234u16.to_le_bytes());
        assert_eq!(
            PenPacket::decode(&raw),
            Err(ProtocolError::InvalidMagic(0x1234))
        );
    }

    #[test]
    fn encodes_video_header_and_config() {
        let hdr = encode_video_header(VIDEO_MSG_CONFIG, 0, 16, 42);
        assert_eq!(u16::from_le_bytes([hdr[0], hdr[1]]), VIDEO_MAGIC);
        assert_eq!(hdr[2], VIDEO_MSG_CONFIG);
        assert_eq!(u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]), 16);
        let cfg = encode_video_config_payload(2560, 1440, 120, 1, 2);
        assert_eq!(u32::from_le_bytes([cfg[0], cfg[1], cfg[2], cfg[3]]), 2560);
        assert_eq!(u16::from_le_bytes([cfg[12], cfg[13]]), 1);
        assert_eq!(u16::from_le_bytes([cfg[14], cfg[15]]), 2);
    }

    #[test]
    fn roundtrip_zoom_delta_without_tilt_clamp() {
        let pkt = PenPacket {
            event_type: PenEventType::Zoom,
            buttons: 0,
            x_norm: 0.5,
            y_norm: 0.5,
            pressure: 0.0,
            tilt_x: -240,
            tilt_y: 0,
            timestamp_us: 999,
        };
        let decoded = PenPacket::decode(&pkt.encode()).expect("zoom decode");
        assert_eq!(decoded.event_type, PenEventType::Zoom);
        assert_eq!(decoded.tilt_x, -240);
    }
}
