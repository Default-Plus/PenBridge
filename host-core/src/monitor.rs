//! Windows display monitor enumeration, DPI awareness setup, and normalized coordinate mapping.

use std::fmt;
use windows::Win32::Foundation::{BOOL, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, OpenInputDesktop, SetThreadDesktop,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, MONITORINFOF_PRIMARY, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

/// Attaches the calling thread to the active interactive input desktop so DXGI capture
/// and `InjectSyntheticPointerInput` do not fail with `E_ACCESSDENIED`.
pub fn attach_to_input_desktop() {
    const DESKTOP_READOBJECTS: u32 = 0x0001;
    const DESKTOP_WRITEOBJECTS: u32 = 0x0080;
    const DESKTOP_SWITCHDESKTOP: u32 = 0x0100;
    unsafe {
        if let Ok(hdesk) = OpenInputDesktop(
            DESKTOP_CONTROL_FLAGS(0),
            false,
            DESKTOP_ACCESS_FLAGS(
                DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS | DESKTOP_SWITCHDESKTOP,
            ),
        ) {
            let _ = SetThreadDesktop(hdesk);
            let _ = CloseDesktop(hdesk);
        }
    }
}

/// Returns the virtual desktop origin `(SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN)`.
/// `InjectSyntheticPointerInput` expects `ptPixelLocation` offset relative to this origin
/// (i.e. `x - virtual_left`, `y - virtual_top`), which is critical when a monitor is to the
/// left or above the primary display (negative desktop coordinates).
pub fn virtual_screen_origin() -> (i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
        )
    }
}

/// Must be called once at process startup so `EnumDisplayMonitors`, DXGI, and
/// `InjectSyntheticPointerInput` all share true physical desktop pixel coordinates.
pub fn enable_per_monitor_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

#[derive(Debug, Clone)]
pub struct MonitorRect {
    pub index: usize,
    pub name: String,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub is_primary: bool,
}

impl MonitorRect {
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(1)
    }

    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(1)
    }

    /// Maps normalized tablet coordinates `[0.0, 1.0]` to Windows virtual desktop pixels.
    pub fn map_normalized(&self, x_norm: f32, y_norm: f32) -> (i32, i32) {
        let x_max = (self.width() - 1).max(0) as f32;
        let y_max = (self.height() - 1).max(0) as f32;
        let px = self.left + (x_norm.clamp(0.0, 1.0) * x_max).round() as i32;
        let py = self.top + (y_norm.clamp(0.0, 1.0) * y_max).round() as i32;
        (px, py)
    }

    /// Maps normalized tablet coordinates `[0.0, 1.0]` to 0-based virtual-screen coordinates
    /// required by `InjectSyntheticPointerInput` (`ptPixelLocation`).
    pub fn map_for_synthetic_pointer(&self, x_norm: f32, y_norm: f32) -> (i32, i32) {
        let (px, py) = self.map_normalized(x_norm, y_norm);
        let (vx, vy) = virtual_screen_origin();
        (px - vx, py - vy)
    }
}

impl fmt::Display for MonitorRect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tag = if self.is_primary { " [PRIMARY]" } else { "" };
        write!(
            f,
            "[{}] {} ({}x{} @ {},{}){}",
            self.index,
            self.name,
            self.width(),
            self.height(),
            self.left,
            self.top,
            tag
        )
    }
}

unsafe extern "system" fn enum_monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let monitors = &mut *(lparam.0 as *mut Vec<MonitorRect>);
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;

    if GetMonitorInfoW(hmonitor, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
        let nul_pos = info
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szDevice.len());
        let name = String::from_utf16_lossy(&info.szDevice[..nul_pos]);
        let rc = info.monitorInfo.rcMonitor;
        let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;
        let index = monitors.len();

        monitors.push(MonitorRect {
            index,
            name,
            left: rc.left,
            top: rc.top,
            right: rc.right,
            bottom: rc.bottom,
            is_primary,
        });
    }

    BOOL(1)
}

pub fn list_monitors() -> Result<Vec<MonitorRect>, String> {
    let mut monitors: Vec<MonitorRect> = Vec::new();
    let ptr = &mut monitors as *mut Vec<MonitorRect> as isize;
    let ok = unsafe { EnumDisplayMonitors(HDC::default(), None, Some(enum_monitor_proc), LPARAM(ptr)) };

    if !ok.as_bool() {
        return Err("EnumDisplayMonitors failed".to_string());
    }

    // Sort primary monitor first, then left-to-right for predictable numbering.
    monitors.sort_by_key(|m| (!m.is_primary, m.left, m.top));
    for (idx, m) in monitors.iter_mut().enumerate() {
        m.index = idx;
    }

    Ok(monitors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_normalized_coords_correctly() {
        let mon = MonitorRect {
            index: 1,
            name: "VIRTUAL".into(),
            left: 2560,
            top: 0,
            right: 5360,
            bottom: 1752,
            is_primary: false,
        };
        assert_eq!(mon.map_normalized(0.0, 0.0), (2560, 0));
        assert_eq!(mon.map_normalized(1.0, 1.0), (5359, 1751));
        assert_eq!(mon.map_normalized(0.5, 0.5), (3960, 876));
    }
}
