//! Low-latency TCP input server receiving 32-byte PenBridge binary packets over USB (adb reverse).

use crate::monitor::{MonitorRect, list_monitors};
use crate::pen::{CanvasGestureController, PenInjector, inject_shortcut};
use crate::protocol::{INPUT_PACKET_SIZE, MONITOR_SWITCH_NEXT, PenEventType, PenPacket};
use std::io::{ErrorKind, Read};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub bind_addr: String,
    pub monitors: Vec<MonitorRect>,
    pub active_monitor: Arc<AtomicUsize>,
    pub pressure_gamma_bits: Arc<AtomicU32>,
    pub zoom_mode: Arc<AtomicU8>,
    pub client_connected: Arc<AtomicBool>,
    pub dry_run: bool,
    pub verbose: bool,
}

pub fn run_input_server(mut config: ServerConfig) -> Result<(), String> {
    let listener = TcpListener::bind(&config.bind_addr)
        .map_err(|e| format!("Failed to bind {}: {e}", config.bind_addr))?;

    let initial_idx = config
        .active_monitor
        .load(Ordering::Acquire)
        .min(config.monitors.len().saturating_sub(1));
    let initial_monitor = config.monitors[initial_idx].clone();
    let initial_gamma = f32::from_bits(config.pressure_gamma_bits.load(Ordering::Acquire));

    println!("[PenBridge] Input server listening on {}", config.bind_addr);
    println!("[PenBridge] Active monitor: {initial_monitor}");
    if config.dry_run {
        println!("[PenBridge] DRY-RUN mode enabled (Windows Ink injection disabled)");
    } else {
        println!("[PenBridge] Windows Ink ready (pressure gamma: {initial_gamma:.2})");
    }
    println!("[PenBridge] Waiting for Galaxy Tab client...");

    let mut injector = if config.dry_run {
        None
    } else {
        Some(PenInjector::new(initial_monitor, initial_gamma)?)
    };
    let mut gestures = CanvasGestureController::new();

    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                let peer = stream.peer_addr().ok();
                config.client_connected.store(true, Ordering::Release);
                if let Err(err) =
                    handle_client(stream, peer, injector.as_mut(), &mut gestures, &mut config)
                {
                    eprintln!("[PenBridge] Input session ended with error: {err}");
                }
                config.client_connected.store(false, Ordering::Release);
                gestures.pan_end();
                if let Some(inj) = injector.as_mut() {
                    let _ = inj.reset();
                }
                println!("[PenBridge] Input client disconnected. Waiting for reconnection...");
            }
            Err(err) => {
                eprintln!("[PenBridge] Input accept error: {err}");
            }
        }
    }

    Ok(())
}

fn handle_client(
    mut stream: TcpStream,
    peer: Option<SocketAddr>,
    mut injector: Option<&mut PenInjector>,
    gestures: &mut CanvasGestureController,
    config: &mut ServerConfig,
) -> Result<(), String> {
    stream
        .set_nodelay(true)
        .map_err(|e| format!("set_nodelay failed: {e}"))?;

    println!(
        "[PenBridge] Input client connected: {}",
        peer.map(|p| p.to_string())
            .unwrap_or_else(|| "unknown".into())
    );

    let mut buf = [0u8; INPUT_PACKET_SIZE];
    let mut packets_in_window: u64 = 0;
    let mut window_start = Instant::now();
    let mut synced_monitor_idx = config.active_monitor.load(Ordering::Acquire);
    let mut synced_gamma_bits = config.pressure_gamma_bits.load(Ordering::Acquire);

    loop {
        match stream.read_exact(&mut buf) {
            Ok(()) => {}
            Err(e)
                if e.kind() == ErrorKind::UnexpectedEof
                    || e.kind() == ErrorKind::ConnectionReset =>
            {
                return Ok(());
            }
            Err(e) => return Err(format!("read error: {e}")),
        }

        let pkt = match PenPacket::decode(&buf) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("[PenBridge] Dropping malformed packet: {e}");
                continue;
            }
        };

        // Sync if monitor or pressure curve was changed from the tray menu.
        let desired_idx = config.active_monitor.load(Ordering::Acquire);
        if desired_idx != synced_monitor_idx {
            gestures.pan_end();
            if let Ok(fresh) = list_monitors() {
                if !fresh.is_empty() {
                    config.monitors = fresh;
                }
            }
            let clamped = desired_idx.min(config.monitors.len().saturating_sub(1));
            if let Some(target) = config.monitors.get(clamped).cloned() {
                if let Some(inj) = injector.as_deref_mut() {
                    inj.set_monitor(target);
                }
                synced_monitor_idx = clamped;
            }
        }

        if pkt.event_type == PenEventType::Shortcut {
            gestures.pan_end();
            if !config.dry_run {
                if let Some(inj) = injector.as_deref_mut() {
                    let _ = inj.reset();
                }
                inject_shortcut(pkt.buttons);
            }
            if config.verbose || config.dry_run {
                println!("  Shortcut code={}", pkt.buttons);
            }
            continue;
        }

        if pkt.event_type == PenEventType::SwitchMonitor {
            gestures.pan_end();
            if let Ok(fresh) = list_monitors() {
                if !fresh.is_empty() {
                    config.monitors = fresh;
                }
            }
            let count = config.monitors.len().max(1);
            let cur = config.active_monitor.load(Ordering::Acquire) % count;
            let next_idx = if pkt.buttons == MONITOR_SWITCH_NEXT {
                (cur + 1) % count
            } else {
                (pkt.buttons as usize) % count
            };
            config.active_monitor.store(next_idx, Ordering::Release);
            synced_monitor_idx = next_idx;
            let target = config.monitors[next_idx].clone();
            println!("[PenBridge] Switched active monitor -> {target}");
            if let Some(inj) = injector.as_deref_mut() {
                inj.set_monitor(target);
            }
            continue;
        }

        if matches!(
            pkt.event_type,
            PenEventType::PanStart | PenEventType::PanMove | PenEventType::PanEnd | PenEventType::Zoom
        ) {
            let mon = &config.monitors[synced_monitor_idx.min(config.monitors.len() - 1)];
            if config.verbose || config.dry_run {
                println!(
                    "  Gesture {:?} norm=({:.3},{:.3}) delta={}",
                    pkt.event_type, pkt.x_norm, pkt.y_norm, pkt.tilt_x
                );
            }
            if !config.dry_run {
                if let Some(inj) = injector.as_deref_mut() {
                    let _ = inj.reset();
                }
                match pkt.event_type {
                    PenEventType::PanStart => gestures.pan_start(mon, pkt.x_norm, pkt.y_norm),
                    PenEventType::PanMove => gestures.pan_move(mon, pkt.x_norm, pkt.y_norm),
                    PenEventType::PanEnd => gestures.pan_end(),
                    PenEventType::Zoom => {
                        let mode = config.zoom_mode.load(Ordering::Acquire);
                        gestures.zoom(mon, pkt.x_norm, pkt.y_norm, pkt.tilt_x, mode);
                    }
                    _ => {}
                }
            }
            continue;
        }

        if gestures.is_panning() {
            gestures.pan_end();
        }

        let desired_gamma_bits = config.pressure_gamma_bits.load(Ordering::Acquire);
        if desired_gamma_bits != synced_gamma_bits {
            if let Some(inj) = injector.as_deref_mut() {
                inj.set_pressure_gamma(f32::from_bits(desired_gamma_bits));
            }
            synced_gamma_bits = desired_gamma_bits;
        }

        packets_in_window += 1;

        if config.verbose || config.dry_run {
            let mon = &config.monitors[synced_monitor_idx.min(config.monitors.len() - 1)];
            let (px, py) = mon.map_normalized(pkt.x_norm, pkt.y_norm);
            println!(
                "  {:?} pos=({px},{py}) norm=({:.3},{:.3}) p={:.3} tilt=({},{}) btn=0x{:02X}",
                pkt.event_type,
                pkt.x_norm,
                pkt.y_norm,
                pkt.pressure,
                pkt.tilt_x,
                pkt.tilt_y,
                pkt.buttons
            );
        }

        if let Some(inj) = injector.as_deref_mut() {
            if let Err(e) = inj.inject(&pkt) {
                eprintln!("[PenBridge] Inject error: {e}");
            }
        }

        if !config.verbose && !config.dry_run && window_start.elapsed() >= Duration::from_secs(2) {
            let secs = window_start.elapsed().as_secs_f64();
            let hz = packets_in_window as f64 / secs;
            println!("[PenBridge] Active pen stream: {:.0} pkt/s", hz);
            packets_in_window = 0;
            window_start = Instant::now();
        }
    }
}
