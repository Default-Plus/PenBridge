//! Zero-config UDP LAN / USB-Tethering discovery responder.
//! Listens on UDP `0.0.0.0:7880` for `PENBRIDGE_DISCOVER_V1` probes from the Android client
//! and immediately replies with `PENBRIDGE_HOST_V1:<input_port>:<video_port>`.

use std::net::UdpSocket;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

pub const DEFAULT_DISCOVERY_PORT: u16 = 7880;
pub const DISCOVER_MAGIC: &[u8] = b"PENBRIDGE_DISCOVER_V1";

pub fn spawn_discovery_responder(
    discovery_port: u16,
    input_port: u16,
    video_port: u16,
    running: Arc<AtomicBool>,
) {
    let _ = thread::Builder::new()
        .name("penbridge-discovery".into())
        .spawn(move || {
            let bind_addr = format!("0.0.0.0:{discovery_port}");
            let Ok(socket) = UdpSocket::bind(&bind_addr) else {
                eprintln!("[PenBridge] Warning: could not bind UDP discovery on {bind_addr}");
                return;
            };
            let _ = socket.set_broadcast(true);
            let _ = socket.set_read_timeout(Some(Duration::from_millis(500)));

            let reply = format!("PENBRIDGE_HOST_V1:{input_port}:{video_port}");
            let mut buf = [0u8; 128];

            println!("[PenBridge] Discovery responder active on UDP {bind_addr} (USB Tether / LAN)");

            while running.load(Ordering::Acquire) {
                match socket.recv_from(&mut buf) {
                    Ok((len, src)) => {
                        if len >= DISCOVER_MAGIC.len() && &buf[..DISCOVER_MAGIC.len()] == DISCOVER_MAGIC {
                            let _ = socket.send_to(reply.as_bytes(), src);
                        }
                    }
                    Err(_) => {
                        // Timeout or transient error; continue checking `running`.
                    }
                }
            }
        });
}
