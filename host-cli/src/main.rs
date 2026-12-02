use host_core::adb::{UsbStatus, spawn_adb_watchdog};
use host_core::discovery::{DEFAULT_DISCOVERY_PORT, spawn_discovery_responder};
use host_core::monitor::{enable_per_monitor_dpi_awareness, list_monitors};
use host_core::protocol::{DEFAULT_INPUT_PORT, DEFAULT_VIDEO_PORT, ZOOM_MODE_AUTO};
use host_core::server::{ServerConfig, run_input_server};
use host_core::video::{VideoServerConfig, run_video_server};
use host_core::web::{DEFAULT_WEB_PORT, spawn_web_bridge};
use std::env;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize};
use std::sync::{Arc, Mutex};
use std::thread;

struct CliArgs {
    list_monitors: bool,
    monitor_index: usize,
    input_port: u16,
    video_port: u16,
    web_port: u16,
    fps: u32,
    bitrate_mbps: u32,
    pressure_gamma: f32,
    dry_run: bool,
    verbose: bool,
    no_adb: bool,
    no_video: bool,
    no_web: bool,
}

impl Default for CliArgs {
    fn default() -> Self {
        Self {
            list_monitors: false,
            monitor_index: 0,
            input_port: DEFAULT_INPUT_PORT,
            video_port: DEFAULT_VIDEO_PORT,
            web_port: DEFAULT_WEB_PORT,
            fps: 120,
            bitrate_mbps: 40,
            pressure_gamma: 1.0,
            dry_run: false,
            verbose: false,
            no_adb: false,
            no_video: false,
            no_web: false,
        }
    }
}

fn print_usage() {
    println!(
        "PenBridge Host CLI v0.3 (USB/LAN/Web iPad & Galaxy Tab 120Hz Display + Stylus)\n\n\
         USAGE:\n  host-cli [OPTIONS]\n\n\
         OPTIONS:\n  \
           --list-monitors            List connected Windows displays and exit\n  \
           --monitor <INDEX>          Initial target monitor index (default: 0, primary)\n  \
           --port <PORT>              Input TCP port (default: {DEFAULT_INPUT_PORT})\n  \
           --video-port <PORT>        Video TCP port (default: {DEFAULT_VIDEO_PORT})\n  \
           --web-port <PORT>          iPad/Browser HTTP+WebSocket port (default: {DEFAULT_WEB_PORT})\n  \
           --fps <FPS>                Target capture/encode FPS (default: 120)\n  \
           --bitrate <MBPS>           H.264 target bitrate in Mbps (default: 40)\n  \
           --pressure-gamma <FLOAT>   Pressure curve gamma 0.2..4.0 (default: 1.0)\n  \
           --dry-run                  Decode & print pen packets without injecting input\n  \
           --no-video                 Disable screen capture/streaming (pen-only mode)\n  \
           --no-web                   Disable built-in iPad/Browser HTTP+WebSocket bridge\n  \
           --verbose                  Log every received pen packet\n  \
           --no-adb                   Disable automatic USB `adb reverse` watchdog\n  \
           -h, --help                 Show this help message"
    );
}

fn parse_args() -> Result<Option<CliArgs>, String> {
    let mut args = CliArgs::default();
    let mut iter = env::args().skip(1);

    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "-h" | "--help" => {
                print_usage();
                return Ok(None);
            }
            "--list-monitors" => args.list_monitors = true,
            "--dry-run" => args.dry_run = true,
            "--verbose" => args.verbose = true,
            "--no-adb" => args.no_adb = true,
            "--no-video" => args.no_video = true,
            "--no-web" => args.no_web = true,
            "--web-port" => {
                let val = iter.next().ok_or("--web-port requires a port number")?;
                args.web_port = val
                    .parse::<u16>()
                    .map_err(|_| format!("invalid web port: {val}"))?;
            }
            "--monitor" => {
                let val = iter.next().ok_or("--monitor requires an integer index")?;
                args.monitor_index = val
                    .parse::<usize>()
                    .map_err(|_| format!("invalid monitor index: {val}"))?;
            }
            "--port" => {
                let val = iter.next().ok_or("--port requires a port number")?;
                args.input_port = val
                    .parse::<u16>()
                    .map_err(|_| format!("invalid port: {val}"))?;
            }
            "--video-port" => {
                let val = iter.next().ok_or("--video-port requires a port number")?;
                args.video_port = val
                    .parse::<u16>()
                    .map_err(|_| format!("invalid video port: {val}"))?;
            }
            "--fps" => {
                let val = iter.next().ok_or("--fps requires an integer")?;
                args.fps = val
                    .parse::<u32>()
                    .map_err(|_| format!("invalid fps: {val}"))?
                    .clamp(15, 120);
            }
            "--bitrate" => {
                let val = iter.next().ok_or("--bitrate requires an integer Mbps")?;
                args.bitrate_mbps = val
                    .parse::<u32>()
                    .map_err(|_| format!("invalid bitrate: {val}"))?
                    .clamp(4, 120);
            }
            "--pressure-gamma" => {
                let val = iter.next().ok_or("--pressure-gamma requires a float")?;
                args.pressure_gamma = val
                    .parse::<f32>()
                    .map_err(|_| format!("invalid pressure gamma: {val}"))?;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    Ok(Some(args))
}

fn main() -> ExitCode {
    enable_per_monitor_dpi_awareness();

    let args = match parse_args() {
        Ok(Some(a)) => a,
        Ok(None) => return ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}\n");
            print_usage();
            return ExitCode::FAILURE;
        }
    };

    let monitors = match list_monitors() {
        Ok(m) if !m.is_empty() => m,
        Ok(_) => {
            eprintln!("Error: no displays detected.");
            return ExitCode::FAILURE;
        }
        Err(e) => {
            eprintln!("Error listing monitors: {e}");
            return ExitCode::FAILURE;
        }
    };

    if args.list_monitors {
        println!("Connected Windows Monitors (Physical Pixels):");
        for mon in &monitors {
            println!("  {mon}");
        }
        return ExitCode::SUCCESS;
    }

    if args.monitor_index >= monitors.len() {
        eprintln!(
            "Error: monitor index {} out of range (available: 0..{}). Use --list-monitors.",
            args.monitor_index,
            monitors.len() - 1
        );
        return ExitCode::FAILURE;
    }

    let running = Arc::new(AtomicBool::new(true));
    let force_adb = Arc::new(AtomicBool::new(true));
    let usb_status = Arc::new(Mutex::new(UsbStatus::Searching));

    if !args.no_adb {
        spawn_adb_watchdog(
            args.input_port,
            if args.no_video {
                None
            } else {
                Some(args.video_port)
            },
            Arc::clone(&running),
            Arc::clone(&force_adb),
            Arc::clone(&usb_status),
        );
        println!("[PenBridge] USB auto-detect watchdog started");
    }

    spawn_discovery_responder(
        DEFAULT_DISCOVERY_PORT,
        args.input_port,
        args.video_port,
        Arc::clone(&running),
    );
    if !args.no_web {
        spawn_web_bridge(
            args.web_port,
            args.input_port,
            args.video_port,
            Arc::clone(&running),
        );
    }

    let active_monitor = Arc::new(AtomicUsize::new(args.monitor_index));
    let target_fps = Arc::new(AtomicU32::new(args.fps));
    let bitrate_bps = Arc::new(AtomicU32::new(args.bitrate_mbps * 1_000_000));
    let pressure_gamma_bits = Arc::new(AtomicU32::new(args.pressure_gamma.to_bits()));
    let client_connected = Arc::new(AtomicBool::new(false));

    if !args.no_video {
        let video_cfg = VideoServerConfig {
            bind_addr: format!("0.0.0.0:{}", args.video_port),
            active_monitor: Arc::clone(&active_monitor),
            target_fps: Arc::clone(&target_fps),
            bitrate_bps: Arc::clone(&bitrate_bps),
        };
        thread::Builder::new()
            .name("penbridge-video".into())
            .spawn(move || {
                if let Err(e) = run_video_server(video_cfg) {
                    eprintln!("[PenBridge] Video server fatal error: {e}");
                }
            })
            .expect("failed to spawn video thread");
    }

    let input_cfg = ServerConfig {
        bind_addr: format!("0.0.0.0:{}", args.input_port),
        monitors,
        active_monitor,
        pressure_gamma_bits,
        zoom_mode: Arc::new(AtomicU8::new(ZOOM_MODE_AUTO)),
        client_connected,
        dry_run: args.dry_run,
        verbose: args.verbose,
    };

    if let Err(e) = run_input_server(input_cfg) {
        eprintln!("[PenBridge] Input server fatal error: {e}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
