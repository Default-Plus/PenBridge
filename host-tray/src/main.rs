#![windows_subsystem = "windows"]

use host_core::adb::{UsbStatus, launch_tablet_app, spawn_adb_watchdog};
use host_core::discovery::{DEFAULT_DISCOVERY_PORT, spawn_discovery_responder};
use host_core::monitor::{enable_per_monitor_dpi_awareness, list_monitors};
use host_core::protocol::{
    DEFAULT_INPUT_PORT, DEFAULT_VIDEO_PORT, ZOOM_MODE_ALT, ZOOM_MODE_AUTO, ZOOM_MODE_CTRL,
};
use host_core::server::{ServerConfig, run_input_server};
use host_core::video::{VideoServerConfig, run_video_server};
use host_core::web::{DEFAULT_WEB_PORT, spawn_web_bridge};
use std::env;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, HDC,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DispatchMessageW, GetCursorPos, GetMessageW, HICON, ICONINFO,
    MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, PostQuitMessage,
    RegisterClassW, SetForegroundWindow, SetTimer, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD,
    TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WM_DESTROY, WM_LBUTTONUP, WM_RBUTTONUP,
    WM_TIMER, WM_USER, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};
use windows::core::PCWSTR;

const WM_TRAYICON: u32 = WM_USER + 1;
const TRAY_UID: u32 = 1;
const TIMER_REFRESH: usize = 1;

const CMD_MONITOR_BASE: usize = 1000;
const CMD_PRESET_60_25: usize = 2001;
const CMD_PRESET_120_40: usize = 2002;
const CMD_PRESET_120_60: usize = 2003;
const CMD_GAMMA_SOFT: usize = 3001;
const CMD_GAMMA_LINEAR: usize = 3002;
const CMD_GAMMA_FIRM: usize = 3003;
const CMD_ZOOM_AUTO: usize = 3101;
const CMD_ZOOM_ALT: usize = 3102;
const CMD_ZOOM_CTRL: usize = 3103;
const CMD_LAUNCH_TABLET: usize = 4001;
const CMD_RECONNECT_USB: usize = 4002;
const CMD_AUTOSTART: usize = 4003;
const CMD_OPEN_IPAD_QR: usize = 4004;
const CMD_QUIT: usize = 4999;

struct AppState {
    active_monitor: Arc<AtomicUsize>,
    target_fps: Arc<AtomicU32>,
    bitrate_bps: Arc<AtomicU32>,
    pressure_gamma_bits: Arc<AtomicU32>,
    zoom_mode: Arc<AtomicU8>,
    client_connected: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    force_adb: Arc<AtomicBool>,
    usb_status: Arc<Mutex<UsbStatus>>,
    icon_idle: HICON,
    icon_connected: HICON,
    last_icon_connected: AtomicBool,
}

unsafe impl Send for AppState {}
unsafe impl Sync for AppState {}

static STATE: OnceLock<AppState> = OnceLock::new();

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn fill_tip(buf: &mut [u16; 128], text: &str) {
    buf.fill(0);
    for (dst, src) in buf.iter_mut().zip(text.encode_utf16().take(127)) {
        *dst = src;
    }
}

const TRAY_LOGO_BGRA: &[u8] = include_bytes!("../../assets/tray-32.bgra");

fn create_tray_icon(connected: bool) -> HICON {
    const SIZE: i32 = 32;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            biHeight: -SIZE, // Top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut core::ffi::c_void = ptr::null_mut();
    let color_bmp = unsafe { CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) }
        .expect("CreateDIBSection failed");

    if !bits_ptr.is_null() {
        let pixels = unsafe {
            std::slice::from_raw_parts_mut(bits_ptr as *mut u8, (SIZE * SIZE * 4) as usize)
        };
        if TRAY_LOGO_BGRA.len() == pixels.len() {
            pixels.copy_from_slice(TRAY_LOGO_BGRA);
        }

        // Crisp live status indicator dot at bottom-right (25, 25) with dark ring
        let (dr, dg, db) = if connected {
            (34u8, 197u8, 94u8) // Green when streaming/connected
        } else {
            (245u8, 158u8, 11u8) // Amber while waiting
        };
        for dy in -5i32..=5 {
            for dx in -5i32..=5 {
                let d2 = dx * dx + dy * dy;
                let x = 25 + dx;
                let y = 25 + dy;
                if !(0..SIZE).contains(&x) || !(0..SIZE).contains(&y) {
                    continue;
                }
                let idx = ((y * SIZE + x) * 4) as usize;
                if d2 <= 14 {
                    pixels[idx] = db;
                    pixels[idx + 1] = dg;
                    pixels[idx + 2] = dr;
                    pixels[idx + 3] = 255;
                } else if d2 <= 25 {
                    pixels[idx] = 20;
                    pixels[idx + 1] = 14;
                    pixels[idx + 2] = 11;
                    pixels[idx + 3] = 255;
                }
            }
        }
    }

    let mask_bmp = unsafe { CreateBitmap(SIZE, SIZE, 1, 1, None) };
    let icon_info = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp,
        hbmColor: color_bmp,
    };

    let icon = unsafe { CreateIconIndirect(&icon_info) }.expect("CreateIconIndirect failed");
    unsafe {
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
    }
    icon
}

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "PenBridge";

fn is_autostart_enabled() -> bool {
    let subkey = to_wide(RUN_SUBKEY);
    let value = to_wide(RUN_VALUE);
    let mut hkey = HKEY::default();
    let ok = unsafe {
        RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), 0, KEY_READ, &mut hkey).is_ok()
    };
    if !ok {
        return false;
    }
    let exists = unsafe {
        RegQueryValueExW(hkey, PCWSTR(value.as_ptr()), None, None, None, None).is_ok()
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    exists
}

fn toggle_autostart() {
    let subkey = to_wide(RUN_SUBKEY);
    let value = to_wide(RUN_VALUE);
    let mut hkey = HKEY::default();
    if unsafe {
        RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), 0, KEY_WRITE, &mut hkey).is_err()
    } {
        return;
    }
    if is_autostart_enabled() {
        unsafe {
            let _ = RegDeleteValueW(hkey, PCWSTR(value.as_ptr()));
        }
    } else if let Ok(exe) = env::current_exe() {
        let quoted = format!("\"{}\"", exe.display());
        let wide = to_wide(&quoted);
        let bytes = unsafe {
            std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2)
        };
        unsafe {
            let _ = RegSetValueExW(hkey, PCWSTR(value.as_ptr()), 0, REG_SZ, Some(bytes));
        }
    }
    unsafe {
        let _ = RegCloseKey(hkey);
    }
}

fn update_tray_tooltip_and_icon(hwnd: HWND, add: bool) {
    let Some(st) = STATE.get() else {
        return;
    };
    let connected = st.client_connected.load(Ordering::Acquire);
    let usb_label = st
        .usb_status
        .lock()
        .map(|s| s.label())
        .unwrap_or_else(|_| "PenBridge".into());
    let fps = st.target_fps.load(Ordering::Acquire);
    let mbps = st.bitrate_bps.load(Ordering::Acquire) / 1_000_000;

    let tip_text = if connected {
        format!("PenBridge v0.2 · Active ({fps}fps / {mbps}Mbps)")
    } else {
        format!("PenBridge v0.2 · {usb_label}")
    };

    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_UID,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAYICON,
        hIcon: if connected { st.icon_connected } else { st.icon_idle },
        ..Default::default()
    };
    fill_tip(&mut nid.szTip, &tip_text);
    st.last_icon_connected.store(connected, Ordering::Release);

    unsafe {
        let _ = Shell_NotifyIconW(if add { NIM_ADD } else { NIM_MODIFY }, &nid);
    }
}

fn show_tray_menu(hwnd: HWND) {
    let Some(st) = STATE.get() else {
        return;
    };

    let Ok(hmenu) = (unsafe { CreatePopupMenu() }) else {
        return;
    };

    let connected = st.client_connected.load(Ordering::Acquire);
    let usb_status = st
        .usb_status
        .lock()
        .map(|s| s.clone())
        .unwrap_or(UsbStatus::Searching);

    let header = if connected {
        "PenBridge v0.3  ·  Tablet Connected".to_string()
    } else {
        format!("PenBridge v0.3  ·  {}", usb_status.label())
    };
    append_item(hmenu, 0, &header, MF_STRING | MF_GRAYED);
    append_sep(hmenu);

    // Dynamic monitor list
    let monitors = list_monitors().unwrap_or_default();
    let cur_mon = st
        .active_monitor
        .load(Ordering::Acquire)
        .min(monitors.len().saturating_sub(1));
    for (idx, mon) in monitors.iter().enumerate() {
        let label = format!(
            "Monitor {}: {} ({}×{}){}",
            idx + 1,
            mon.name.trim_start_matches("\\\\.\\"),
            mon.width(),
            mon.height(),
            if mon.is_primary { " ★" } else { "" }
        );
        let flags = MF_STRING | if idx == cur_mon { MF_CHECKED } else { MF_UNCHECKED };
        append_item(hmenu, CMD_MONITOR_BASE + idx, &label, flags);
    }

    append_sep(hmenu);

    // Stream presets
    let cur_fps = st.target_fps.load(Ordering::Acquire);
    let cur_mbps = st.bitrate_bps.load(Ordering::Acquire) / 1_000_000;
    append_item(
        hmenu,
        CMD_PRESET_60_25,
        "Stream: 60 fps · 25 Mbps (Balanced)",
        MF_STRING | if cur_fps == 60 { MF_CHECKED } else { MF_UNCHECKED },
    );
    append_item(
        hmenu,
        CMD_PRESET_120_40,
        "Stream: 120 fps · 40 Mbps (Ultra Smooth)",
        MF_STRING | if cur_fps == 120 && cur_mbps <= 45 { MF_CHECKED } else { MF_UNCHECKED },
    );
    append_item(
        hmenu,
        CMD_PRESET_120_60,
        "Stream: 120 fps · 60 Mbps (Studio Crisp)",
        MF_STRING | if cur_fps == 120 && cur_mbps > 45 { MF_CHECKED } else { MF_UNCHECKED },
    );

    append_sep(hmenu);

    // Pressure curve presets
    let cur_gamma = f32::from_bits(st.pressure_gamma_bits.load(Ordering::Acquire));
    append_item(
        hmenu,
        CMD_GAMMA_SOFT,
        "Pressure: Soft (Gamma 0.70)",
        MF_STRING | if cur_gamma < 0.85 { MF_CHECKED } else { MF_UNCHECKED },
    );
    append_item(
        hmenu,
        CMD_GAMMA_LINEAR,
        "Pressure: Linear (Gamma 1.00)",
        MF_STRING | if (0.85..=1.15).contains(&cur_gamma) { MF_CHECKED } else { MF_UNCHECKED },
    );
    append_item(
        hmenu,
        CMD_GAMMA_FIRM,
        "Pressure: Firm (Gamma 1.35)",
        MF_STRING | if cur_gamma > 1.15 { MF_CHECKED } else { MF_UNCHECKED },
    );

    append_sep(hmenu);

    // Pinch-to-zoom modifier key mode
    let cur_zoom = st.zoom_mode.load(Ordering::Acquire);
    append_item(
        hmenu,
        CMD_ZOOM_AUTO,
        "Pinch Zoom: Auto (Adobe Alt / Ctrl)",
        MF_STRING | if cur_zoom == ZOOM_MODE_AUTO { MF_CHECKED } else { MF_UNCHECKED },
    );
    append_item(
        hmenu,
        CMD_ZOOM_ALT,
        "Pinch Zoom: Alt + Wheel (Photoshop)",
        MF_STRING | if cur_zoom == ZOOM_MODE_ALT { MF_CHECKED } else { MF_UNCHECKED },
    );
    append_item(
        hmenu,
        CMD_ZOOM_CTRL,
        "Pinch Zoom: Ctrl + Wheel (CSP / Figma)",
        MF_STRING | if cur_zoom == ZOOM_MODE_CTRL { MF_CHECKED } else { MF_UNCHECKED },
    );

    append_sep(hmenu);

    append_item(hmenu, CMD_OPEN_IPAD_QR, "Connect iPad / Browser (QR)...", MF_STRING);
    append_item(hmenu, CMD_LAUNCH_TABLET, "Launch PenBridge on Galaxy Tab", MF_STRING);
    append_item(hmenu, CMD_RECONNECT_USB, "Reconnect USB (adb reverse)", MF_STRING);
    append_item(
        hmenu,
        CMD_AUTOSTART,
        "Start with Windows",
        MF_STRING | if is_autostart_enabled() { MF_CHECKED } else { MF_UNCHECKED },
    );
    append_sep(hmenu);
    append_item(hmenu, CMD_QUIT, "Quit PenBridge", MF_STRING);

    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        )
        .0 as usize;
        let _ = DestroyMenu(hmenu);
        handle_menu_command(hwnd, cmd, &monitors);
    }
}

fn handle_menu_command(hwnd: HWND, cmd: usize, monitors: &[host_core::monitor::MonitorRect]) {
    let Some(st) = STATE.get() else {
        return;
    };
    if cmd == 0 {
        return;
    }

    if cmd >= CMD_MONITOR_BASE && cmd < CMD_MONITOR_BASE + monitors.len() {
        st.active_monitor
            .store(cmd - CMD_MONITOR_BASE, Ordering::Release);
    } else {
        match cmd {
            CMD_PRESET_60_25 => {
                st.target_fps.store(60, Ordering::Release);
                st.bitrate_bps.store(25_000_000, Ordering::Release);
            }
            CMD_PRESET_120_40 => {
                st.target_fps.store(120, Ordering::Release);
                st.bitrate_bps.store(40_000_000, Ordering::Release);
            }
            CMD_PRESET_120_60 => {
                st.target_fps.store(120, Ordering::Release);
                st.bitrate_bps.store(60_000_000, Ordering::Release);
            }
            CMD_GAMMA_SOFT => {
                st.pressure_gamma_bits
                    .store(0.70f32.to_bits(), Ordering::Release);
            }
            CMD_GAMMA_LINEAR => {
                st.pressure_gamma_bits
                    .store(1.00f32.to_bits(), Ordering::Release);
            }
            CMD_GAMMA_FIRM => {
                st.pressure_gamma_bits
                    .store(1.35f32.to_bits(), Ordering::Release);
            }
            CMD_ZOOM_AUTO => {
                st.zoom_mode.store(ZOOM_MODE_AUTO, Ordering::Release);
            }
            CMD_ZOOM_ALT => {
                st.zoom_mode.store(ZOOM_MODE_ALT, Ordering::Release);
            }
            CMD_ZOOM_CTRL => {
                st.zoom_mode.store(ZOOM_MODE_CTRL, Ordering::Release);
            }
            CMD_OPEN_IPAD_QR => {
                let url = format!("http://127.0.0.1:{DEFAULT_WEB_PORT}/connect");
                let _ = Command::new("cmd")
                    .args(["/C", "start", "", &url])
                    .creation_flags(0x0800_0000)
                    .spawn();
            }
            CMD_LAUNCH_TABLET => {
                st.force_adb.store(true, Ordering::Release);
                thread::spawn(|| {
                    let _ = launch_tablet_app(None);
                });
            }
            CMD_RECONNECT_USB => {
                st.force_adb.store(true, Ordering::Release);
            }
            CMD_AUTOSTART => {
                toggle_autostart();
            }
            CMD_QUIT => {
                st.running.store(false, Ordering::Release);
                unsafe {
                    PostQuitMessage(0);
                }
            }
            _ => {}
        }
    }

    update_tray_tooltip_and_icon(hwnd, false);
}

fn append_item(
    hmenu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    id: usize,
    label: &str,
    flags: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS,
) {
    let wide = to_wide(label);
    unsafe {
        let _ = AppendMenuW(hmenu, flags, id, PCWSTR(wide.as_ptr()));
    }
}

fn append_sep(hmenu: windows::Win32::UI::WindowsAndMessaging::HMENU) {
    unsafe {
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAYICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP {
                show_tray_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            update_tray_tooltip_and_icon(hwnd, false);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    enable_per_monitor_dpi_awareness();

    // Prevent launching duplicate tray instances.
    let mutex_name = to_wide("Local\\PenBridgeTraySingleInstance");
    let _mutex = unsafe { CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return;
    }

    let monitors = match list_monitors() {
        Ok(m) if !m.is_empty() => m,
        _ => return,
    };

    let active_monitor = Arc::new(AtomicUsize::new(0));
    let target_fps = Arc::new(AtomicU32::new(120));
    let bitrate_bps = Arc::new(AtomicU32::new(40_000_000));
    let pressure_gamma_bits = Arc::new(AtomicU32::new(1.0f32.to_bits()));
    let zoom_mode = Arc::new(AtomicU8::new(ZOOM_MODE_AUTO));
    let client_connected = Arc::new(AtomicBool::new(false));
    let running = Arc::new(AtomicBool::new(true));
    let force_adb = Arc::new(AtomicBool::new(true));
    let usb_status = Arc::new(Mutex::new(UsbStatus::Searching));

    let icon_idle = create_tray_icon(false);
    let icon_connected = create_tray_icon(true);

    let _ = STATE.set(AppState {
        active_monitor: Arc::clone(&active_monitor),
        target_fps: Arc::clone(&target_fps),
        bitrate_bps: Arc::clone(&bitrate_bps),
        pressure_gamma_bits: Arc::clone(&pressure_gamma_bits),
        zoom_mode: Arc::clone(&zoom_mode),
        client_connected: Arc::clone(&client_connected),
        running: Arc::clone(&running),
        force_adb: Arc::clone(&force_adb),
        usb_status: Arc::clone(&usb_status),
        icon_idle,
        icon_connected,
        last_icon_connected: AtomicBool::new(false),
    });

    // 1. Background USB auto-detect watchdog (`adb reverse`) + UDP discovery (USB Tethering & Wi-Fi).
    spawn_adb_watchdog(
        DEFAULT_INPUT_PORT,
        Some(DEFAULT_VIDEO_PORT),
        Arc::clone(&running),
        Arc::clone(&force_adb),
        Arc::clone(&usb_status),
    );
    spawn_discovery_responder(
        DEFAULT_DISCOVERY_PORT,
        DEFAULT_INPUT_PORT,
        DEFAULT_VIDEO_PORT,
        Arc::clone(&running),
    );
    spawn_web_bridge(
        DEFAULT_WEB_PORT,
        DEFAULT_INPUT_PORT,
        DEFAULT_VIDEO_PORT,
        Arc::clone(&running),
    );

    // 2. Background GPU DXGI + NVENC H.264 video server (0.0.0.0 for ADB + USB Tethering + LAN).
    let video_cfg = VideoServerConfig {
        bind_addr: format!("0.0.0.0:{DEFAULT_VIDEO_PORT}"),
        active_monitor: Arc::clone(&active_monitor),
        target_fps: Arc::clone(&target_fps),
        bitrate_bps: Arc::clone(&bitrate_bps),
    };
    let _ = thread::Builder::new()
        .name("penbridge-video".into())
        .spawn(move || {
            let _ = run_video_server(video_cfg);
        });

    // 3. Background Windows Ink pen & shortcut server.
    let input_cfg = ServerConfig {
        bind_addr: format!("0.0.0.0:{DEFAULT_INPUT_PORT}"),
        monitors,
        active_monitor,
        pressure_gamma_bits,
        zoom_mode,
        client_connected,
        dry_run: false,
        verbose: false,
    };
    let _ = thread::Builder::new()
        .name("penbridge-input".into())
        .spawn(move || {
            let _ = run_input_server(input_cfg);
        });

    // 4. Hidden message window + Windows System Tray icon loop.
    let hinstance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let class_name = to_wide("PenBridgeTrayClass");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&wc);
    }

    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(to_wide("PenBridge").as_ptr()),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            0,
            0,
            None,
            None,
            hinstance,
            None,
        )
    }
    .expect("CreateWindowExW failed");

    update_tray_tooltip_and_icon(hwnd, true);
    unsafe {
        SetTimer(hwnd, TIMER_REFRESH, 1500, None);
    }

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_UID,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        let _ = DestroyIcon(icon_idle);
        let _ = DestroyIcon(icon_connected);
    }
}
