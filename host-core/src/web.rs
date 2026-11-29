//! Embedded zero-dependency HTTP + RFC 6455 WebSocket bridge for iPad Safari & cross-browser PWA clients.
//!
//! Serves the standalone web client (`/`, `/app.js`, `/manifest.json`, `/icon.png`), a PC-side
//! QR-code onboarding page (`/connect`), and bridges `/ws/input` -> `127.0.0.1:7878` and
//! `/ws/video` -> `127.0.0.1:7879` with zero extra video re-encoding.

use crate::protocol::{INPUT_PACKET_SIZE, VIDEO_HEADER_SIZE, VIDEO_MAGIC};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream, UdpSocket};
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub const DEFAULT_WEB_PORT: u16 = 7881;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_VIDEO_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_WS_INCOMING_BYTES: usize = 256 * 1024;

const INDEX_HTML: &str = include_str!("../../web/index.html");
const APP_JS: &str = include_str!("../../web/app.js");
const MANIFEST_JSON: &str = include_str!("../../web/manifest.json");
const CONNECT_HTML: &str = include_str!("../../web/connect.html");
const ICON_PNG: &[u8] = include_bytes!("../../web/icon-192.png");

#[derive(Clone)]
struct BridgeState {
    web_port: u16,
    input_port: u16,
    video_port: u16,
    active_input_backend: Arc<Mutex<Option<TcpStream>>>,
    active_video_backend: Arc<Mutex<Option<TcpStream>>>,
}

pub fn spawn_web_bridge(
    web_port: u16,
    input_port: u16,
    video_port: u16,
    running: Arc<AtomicBool>,
) {
    let state = BridgeState {
        web_port,
        input_port,
        video_port,
        active_input_backend: Arc::new(Mutex::new(None)),
        active_video_backend: Arc::new(Mutex::new(None)),
    };

    let _ = thread::Builder::new()
        .name("penbridge-web".into())
        .spawn(move || {
            let bind_addr = format!("0.0.0.0:{web_port}");
            let listener = match TcpListener::bind(&bind_addr) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("[PenBridge] Web bridge failed to bind {bind_addr}: {e}");
                    return;
                }
            };
            println!("[PenBridge] Web/iPad bridge listening on http://{bind_addr} (QR: http://127.0.0.1:{web_port}/connect)");

            for incoming in listener.incoming() {
                if !running.load(Ordering::Acquire) {
                    break;
                }
                if let Ok(stream) = incoming {
                    let st = state.clone();
                    let _ = thread::Builder::new()
                        .name("penbridge-web-conn".into())
                        .spawn(move || handle_http_connection(stream, st));
                }
            }
        });
}

fn handle_http_connection(stream: TcpStream, state: BridgeState) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));

    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_path = parts.next().unwrap_or("/");
    let path = raw_path.split('?').next().unwrap_or("/");

    let mut ws_key: Option<String> = None;
    let mut is_upgrade = false;

    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key_lower = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key_lower == "sec-websocket-key" {
                ws_key = Some(val.to_string());
            } else if key_lower == "upgrade" && val.eq_ignore_ascii_case("websocket") {
                is_upgrade = true;
            }
        }
    }

    let mut stream = reader.into_inner();
    let _ = stream.set_read_timeout(None);

    if is_upgrade {
        if let Some(key) = ws_key {
            let accept = compute_ws_accept(&key);
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            if stream.write_all(resp.as_bytes()).is_err() {
                return;
            }
            match path {
                "/ws/input" => bridge_ws_input(stream, &state),
                "/ws/video" => bridge_ws_video(stream, &state),
                _ => {
                    let _ = send_ws_frame(&mut stream, 0x8, &[]);
                }
            }
            return;
        }
    }

    if method != "GET" && method != "HEAD" {
        let _ = write_http_response(&mut stream, "405 Method Not Allowed", "text/plain", b"Method Not Allowed", method == "HEAD");
        return;
    }

    match path {
        "/" | "/index.html" => {
            let _ = write_http_response(&mut stream, "200 OK", "text/html; charset=utf-8", INDEX_HTML.as_bytes(), method == "HEAD");
        }
        "/app.js" => {
            let _ = write_http_response(&mut stream, "200 OK", "application/javascript; charset=utf-8", APP_JS.as_bytes(), method == "HEAD");
        }
        "/manifest.json" => {
            let _ = write_http_response(&mut stream, "200 OK", "application/manifest+json; charset=utf-8", MANIFEST_JSON.as_bytes(), method == "HEAD");
        }
        "/connect" => {
            let _ = write_http_response(&mut stream, "200 OK", "text/html; charset=utf-8", CONNECT_HTML.as_bytes(), method == "HEAD");
        }
        "/icon.png" => {
            let _ = write_http_response(&mut stream, "200 OK", "image/png", ICON_PNG, method == "HEAD");
        }
        "/api/info" => {
            let body = build_info_json(state.web_port);
            let _ = write_http_response(&mut stream, "200 OK", "application/json; charset=utf-8", body.as_bytes(), method == "HEAD");
        }
        _ => {
            let _ = write_http_response(&mut stream, "404 Not Found", "text/plain; charset=utf-8", b"Not Found", method == "HEAD");
        }
    }
}

fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    head_only: bool,
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-cache\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    if !head_only {
        stream.write_all(body)?;
    }
    stream.flush()
}

fn preempt_slot(slot: &Mutex<Option<TcpStream>>, replacement: Option<TcpStream>) {
    if let Ok(mut guard) = slot.lock() {
        if let Some(old) = guard.take() {
            let _ = old.shutdown(Shutdown::Both);
        }
        *guard = replacement;
    }
}

fn bridge_ws_input(mut ws: TcpStream, state: &BridgeState) {
    // Preempt prior web input session so server.rs accepts immediately on tab refresh.
    preempt_slot(&state.active_input_backend, None);
    thread::sleep(Duration::from_millis(25));

    let addr = format!("127.0.0.1:{}", state.input_port);
    let mut backend = match TcpStream::connect(&addr) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[PenBridge] Web input bridge failed to connect to {addr}: {e}");
            let _ = send_ws_frame(&mut ws, 0x8, &[]);
            return;
        }
    };
    let _ = backend.set_nodelay(true);
    if let Ok(cloned) = backend.try_clone() {
        preempt_slot(&state.active_input_backend, Some(cloned));
    }

    loop {
        match read_ws_frame(&mut ws) {
            Ok((0x2, payload)) => {
                if !payload.is_empty() && payload.len() % INPUT_PACKET_SIZE == 0 {
                    if backend.write_all(&payload).is_err() {
                        break;
                    }
                }
            }
            Ok((0x9, payload)) => {
                let _ = send_ws_frame(&mut ws, 0xA, &payload);
            }
            Ok((0xA, _)) | Ok((0x1, _)) => {}
            Ok((0x8, _)) | Err(_) => break,
            _ => {}
        }
    }

    let _ = backend.shutdown(Shutdown::Both);
    let _ = send_ws_frame(&mut ws, 0x8, &[]);
}

fn bridge_ws_video(mut ws: TcpStream, state: &BridgeState) {
    // Preempt prior web video session so video.rs immediately emits fresh CONFIG + IDR.
    preempt_slot(&state.active_video_backend, None);
    thread::sleep(Duration::from_millis(35));

    let addr = format!("127.0.0.1:{}", state.video_port);
    let mut backend = match TcpStream::connect(&addr) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[PenBridge] Web video bridge failed to connect to {addr}: {e}");
            let _ = send_ws_frame(&mut ws, 0x8, &[]);
            return;
        }
    };
    let _ = backend.set_nodelay(true);
    if let Ok(cloned) = backend.try_clone() {
        preempt_slot(&state.active_video_backend, Some(cloned));
    }

    // Monitor browser-side close/ping in parallel so closing the Safari tab stops capture immediately.
    if let (Ok(mut ws_reader), Ok(mut ws_pong), Ok(backend_killer)) = (
        ws.try_clone(),
        ws.try_clone(),
        backend.try_clone(),
    ) {
        let _ = thread::Builder::new()
            .name("penbridge-web-vclose".into())
            .spawn(move || loop {
                match read_ws_frame(&mut ws_reader) {
                    Ok((0x9, payload)) => {
                        let _ = send_ws_frame(&mut ws_pong, 0xA, &payload);
                    }
                    Ok((0x8, _)) | Err(_) => {
                        let _ = backend_killer.shutdown(Shutdown::Both);
                        break;
                    }
                    _ => {}
                }
            });
    }

    let mut hdr = [0u8; VIDEO_HEADER_SIZE];
    let mut frame_buf = Vec::with_capacity(256 * 1024);

    loop {
        if let Err(e) = backend.read_exact(&mut hdr) {
            if e.kind() != ErrorKind::UnexpectedEof && e.kind() != ErrorKind::ConnectionReset {
                eprintln!("[PenBridge] Web video backend read error: {e}");
            }
            break;
        }

        let magic = u16::from_le_bytes([hdr[0], hdr[1]]);
        if magic != VIDEO_MAGIC {
            break;
        }
        let payload_len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
        if payload_len > MAX_VIDEO_FRAME_BYTES {
            break;
        }

        frame_buf.clear();
        frame_buf.resize(VIDEO_HEADER_SIZE + payload_len, 0);
        frame_buf[..VIDEO_HEADER_SIZE].copy_from_slice(&hdr);

        if payload_len > 0
            && backend
                .read_exact(&mut frame_buf[VIDEO_HEADER_SIZE..])
                .is_err()
        {
            break;
        }

        if send_ws_frame(&mut ws, 0x2, &frame_buf).is_err() {
            break;
        }
    }

    let _ = backend.shutdown(Shutdown::Both);
    let _ = send_ws_frame(&mut ws, 0x8, &[]);
}

// ============================================================================
// RFC 6455 WebSocket Frame Codec
// ============================================================================

fn read_ws_frame(stream: &mut TcpStream) -> std::io::Result<(u8, Vec<u8>)> {
    let mut header = [0u8; 2];
    stream.read_exact(&mut header)?;
    let opcode = header[0] & 0x0F;
    let masked = (header[1] & 0x80) != 0;
    let len_code = (header[1] & 0x7F) as u64;

    let payload_len: usize = match len_code {
        0..=125 => len_code as usize,
        126 => {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext)?;
            u16::from_be_bytes(ext) as usize
        }
        _ => {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext)?;
            u64::from_be_bytes(ext) as usize
        }
    };

    if payload_len > MAX_WS_INCOMING_BYTES {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            "websocket frame too large",
        ));
    }

    let mut mask = [0u8; 4];
    if masked {
        stream.read_exact(&mut mask)?;
    }

    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        stream.read_exact(&mut payload)?;
        if masked {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i & 3];
            }
        }
    }

    Ok((opcode, payload))
}

fn send_ws_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut hdr = [0u8; 10];
    hdr[0] = 0x80 | (opcode & 0x0F);
    let len = payload.len();
    let hdr_len = if len < 126 {
        hdr[1] = len as u8;
        2
    } else if len <= 65535 {
        hdr[1] = 126;
        hdr[2..4].copy_from_slice(&(len as u16).to_be_bytes());
        4
    } else {
        hdr[1] = 127;
        hdr[2..10].copy_from_slice(&(len as u64).to_be_bytes());
        10
    };

    stream.write_all(&hdr[..hdr_len])?;
    if !payload.is_empty() {
        stream.write_all(payload)?;
    }
    Ok(())
}

// ============================================================================
// Network Interface Enumeration for `/connect` QR Code Page
// ============================================================================

fn build_info_json(web_port: u16) -> String {
    let hostname = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows-PC".into());
    let entries = discover_local_urls(web_port);

    let mut json = format!(
        "{{\"hostname\":\"{}\",\"web_port\":{},\"urls\":[",
        escape_json(&hostname),
        web_port
    );
    for (idx, (label, url)) in entries.iter().enumerate() {
        if idx > 0 {
            json.push(',');
        }
        json.push_str(&format!(
            "{{\"label\":\"{}\",\"url\":\"{}\"}}",
            escape_json(label),
            escape_json(url)
        ));
    }
    json.push_str("]}");
    json
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

fn probe_primary_ipv4() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    match sock.local_addr().ok()? {
        std::net::SocketAddr::V4(v4) if !v4.ip().is_loopback() => Some(*v4.ip()),
        _ => None,
    }
}

fn parse_ipconfig_ipv4s() -> Vec<Ipv4Addr> {
    let Ok(out) = Command::new("ipconfig")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut ips = Vec::new();
    for line in text.lines() {
        if !line.contains("IPv4") {
            continue;
        }
        if let Some((_, rhs)) = line.split_once(':') {
            let token = rhs.trim().split('(').next().unwrap_or("").trim();
            if let Ok(ip) = token.parse::<Ipv4Addr>() {
                let o = ip.octets();
                if !ip.is_loopback() && !(o[0] == 169 && o[1] == 254) {
                    ips.push(ip);
                }
            }
        }
    }
    ips
}

fn discover_local_urls(web_port: u16) -> Vec<(String, String)> {
    let primary = probe_primary_ipv4();
    let mut seen = BTreeSet::new();
    let mut all = Vec::new();

    if let Some(ip) = primary {
        if seen.insert(ip) {
            all.push(ip);
        }
    }
    for ip in parse_ipconfig_ipv4s() {
        if seen.insert(ip) {
            all.push(ip);
        }
    }

    let mut ranked: Vec<(u8, String, String)> = all
        .into_iter()
        .map(|ip| {
            let o = ip.octets();
            let (priority, label) = if o == [192, 168, 137, 1] {
                (0, "Windows Mobile Hotspot (1:1 Direct)".to_string())
            } else if Some(ip) == primary {
                (1, "Local Wi-Fi / LAN (Primary)".to_string())
            } else if o[0] == 100 && (64..=127).contains(&o[1]) {
                (2, "Tailscale VPN".to_string())
            } else if o[0] == 192 && o[1] == 168 {
                (3, "Local Network".to_string())
            } else if o[0] == 10 {
                (4, "Private Network".to_string())
            } else {
                (5, "Virtual / Other Adapter".to_string())
            };
            (priority, label, format!("http://{ip}:{web_port}"))
        })
        .collect();

    ranked.sort_by_key(|(p, _, _)| *p);

    // Hide Hyper-V / WSL virtual switches (172.16-31.*) if a real LAN/Hotspot/Tailscale IP exists.
    let has_real = ranked.iter().any(|(p, _, _)| *p <= 4);
    let mut out: Vec<(String, String)> = ranked
        .into_iter()
        .filter(|(p, _, _)| !has_real || *p <= 4)
        .map(|(_, label, url)| (label, url))
        .collect();

    if out.is_empty() {
        out.push(("Localhost (This PC)".into(), format!("http://127.0.0.1:{web_port}")));
    }
    out
}

// ============================================================================
// Minimal FIPS 180-4 SHA-1 & RFC 4648 Base64 for RFC 6455 Sec-WebSocket-Accept
// ============================================================================

fn compute_ws_accept(client_key: &str) -> String {
    let mut input = Vec::with_capacity(client_key.len() + WS_GUID.len());
    input.extend_from_slice(client_key.trim().as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    let digest = sha1(&input);
    base64_encode(&digest)
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let bit_len = (data.len() as u64) * 8;

    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for chunk in msg.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC_u32),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, &word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i] as u32;
        let b1 = if i + 1 < bytes.len() { bytes[i + 1] as u32 } else { 0 };
        let b2 = if i + 2 < bytes.len() { bytes[i + 2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(if i + 1 < bytes.len() { TABLE[((n >> 6) & 0x3F) as usize] as char } else { '=' });
        out.push(if i + 2 < bytes.len() { TABLE[(n & 0x3F) as usize] as char } else { '=' });
        i += 3;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6455_websocket_accept_vector() {
        assert_eq!(
            compute_ws_accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }
}
