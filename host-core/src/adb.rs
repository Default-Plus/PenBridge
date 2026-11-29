//! Background ADB USB device watchdog that configures `adb reverse` automatically
//! whenever the Galaxy Tab is plugged in (with `CREATE_NO_WINDOW` to prevent console flashes).

use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsbStatus {
    Searching,
    Unauthorized(String),
    Connected(String),
    AdbMissing,
}

impl UsbStatus {
    pub fn label(&self) -> String {
        match self {
            Self::Searching => "USB: Waiting for Galaxy Tab".into(),
            Self::Unauthorized(s) => format!("USB: Tap 'Allow USB Debugging' ({s})"),
            Self::Connected(s) => format!("USB: Ready ({s})"),
            Self::AdbMissing => "USB: adb.exe not found in PATH".into(),
        }
    }
}

fn adb_command(args: &[&str]) -> std::io::Result<std::process::Output> {
    let mut cmd = Command::new("adb");
    cmd.args(args).creation_flags(CREATE_NO_WINDOW);
    cmd.output()
}

pub fn setup_reverse_ports(serial: Option<&str>, input_port: u16, video_port: Option<u16>) -> Result<(), String> {
    let in_tcp = format!("tcp:{input_port}");
    let mut ports = vec![in_tcp];
    if let Some(vp) = video_port {
        ports.push(format!("tcp:{vp}"));
    }

    for tcp in &ports {
        let mut args: Vec<&str> = Vec::new();
        if let Some(s) = serial {
            args.push("-s");
            args.push(s);
        }
        args.extend(["reverse", tcp.as_str(), tcp.as_str()]);
        let out = adb_command(&args).map_err(|e| format!("failed to run adb: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("adb reverse {tcp} failed: {}", err.trim()));
        }
    }
    Ok(())
}

pub fn launch_tablet_app(serial: Option<&str>) -> Result<(), String> {
    let mut args: Vec<&str> = Vec::new();
    if let Some(s) = serial {
        args.push("-s");
        args.push(s);
    }
    args.extend([
        "shell",
        "am",
        "start",
        "-n",
        "dev.penbridge.client/.MainActivity",
    ]);
    let out = adb_command(&args).map_err(|e| format!("failed to run adb: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(err.trim().to_string());
    }
    Ok(())
}

pub fn query_usb_device() -> UsbStatus {
    let Ok(out) = adb_command(&["devices"]) else {
        return UsbStatus::AdbMissing;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut unauthorized = None;
    for line in text.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(serial) = parts.next() else {
            continue;
        };
        let Some(state) = parts.next() else {
            continue;
        };
        if state == "device" {
            return UsbStatus::Connected(serial.to_string());
        }
        if state == "unauthorized" {
            unauthorized = Some(serial.to_string());
        }
    }
    if let Some(s) = unauthorized {
        UsbStatus::Unauthorized(s)
    } else {
        UsbStatus::Searching
    }
}

pub fn spawn_adb_watchdog(
    input_port: u16,
    video_port: Option<u16>,
    running: Arc<AtomicBool>,
    force_refresh: Arc<AtomicBool>,
    status_out: Arc<Mutex<UsbStatus>>,
) {
    let _ = thread::Builder::new()
        .name("penbridge-adb-watchdog".into())
        .spawn(move || {
            let mut last_configured_serial: Option<String> = None;

            while running.load(Ordering::Acquire) {
                let forced = force_refresh.swap(false, Ordering::AcqRel);
                let current = query_usb_device();

                match &current {
                    UsbStatus::Connected(serial) => {
                        if forced || last_configured_serial.as_deref() != Some(serial.as_str()) {
                            if setup_reverse_ports(Some(serial), input_port, video_port).is_ok() {
                                last_configured_serial = Some(serial.clone());
                            }
                        }
                    }
                    _ => {
                        last_configured_serial = None;
                    }
                }

                if let Ok(mut guard) = status_out.lock() {
                    *guard = current;
                }

                // Sleep in short slices so shutdown/manual reconnect stays instant.
                for _ in 0..15 {
                    if !running.load(Ordering::Acquire) || force_refresh.load(Ordering::Acquire) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        });
}
