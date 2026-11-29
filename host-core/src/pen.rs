//! Windows Ink synthetic pen injector backed by `CreateSyntheticPointerDevice`.

use crate::monitor::{MonitorRect, virtual_screen_origin};
use crate::protocol::{PenEventType, PenPacket, SHORTCUT_FIT_VIEW, SHORTCUT_REDO, SHORTCUT_UNDO};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Controls::{
    CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, HSYNTHETICPOINTERDEVICE,
    POINTER_FEEDBACK_DEFAULT, POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
    VK_0, VK_CONTROL, VK_Y, VK_Z,
};
use windows::Win32::UI::Input::Pointer::{
    InjectSyntheticPointerInput, POINTER_BUTTON_CHANGE_TYPE, POINTER_CHANGE_FIRSTBUTTON_DOWN,
    POINTER_CHANGE_FIRSTBUTTON_UP, POINTER_CHANGE_NONE, POINTER_FLAG_CANCELED, POINTER_FLAG_DOWN,
    POINTER_FLAG_FIRSTBUTTON, POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_UP,
    POINTER_FLAG_UPDATE, POINTER_FLAGS, POINTER_INFO, POINTER_PEN_INFO,
};
use windows::Win32::UI::WindowsAndMessaging::{
    PEN_FLAG_BARREL, PEN_FLAG_ERASER, PEN_FLAG_INVERTED, PEN_FLAG_NONE, PEN_MASK_PRESSURE,
    PEN_MASK_TILT_X, PEN_MASK_TILT_Y, PT_PEN,
};

const MAX_WINDOWS_PEN_PRESSURE: f32 = 1024.0;
const SYNTHETIC_PEN_ID: u32 = 0;

pub struct PenInjector {
    device: HSYNTHETICPOINTERDEVICE,
    monitor: MonitorRect,
    pressure_gamma: f32,
    in_range: bool,
    in_contact: bool,
    last_point: POINT,
}

impl PenInjector {
    pub fn new(monitor: MonitorRect, pressure_gamma: f32) -> Result<Self, String> {
        let device = unsafe { CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT) }
            .map_err(|e| format!("CreateSyntheticPointerDevice(PT_PEN) failed: {e}"))?;

        let (vx, vy) = virtual_screen_origin();
        let last_point = POINT {
            x: monitor.left - vx,
            y: monitor.top - vy,
        };

        Ok(Self {
            device,
            monitor,
            pressure_gamma: pressure_gamma.clamp(0.2, 4.0),
            in_range: false,
            in_contact: false,
            last_point,
        })
    }

    pub fn monitor(&self) -> &MonitorRect {
        &self.monitor
    }

    pub fn set_pressure_gamma(&mut self, gamma: f32) {
        self.pressure_gamma = gamma.clamp(0.2, 4.0);
    }

    pub fn set_monitor(&mut self, monitor: MonitorRect) {
        let _ = self.reset();
        let (vx, vy) = virtual_screen_origin();
        self.last_point = POINT {
            x: monitor.left - vx,
            y: monitor.top - vy,
        };
        self.monitor = monitor;
    }

    pub fn inject(&mut self, pkt: &PenPacket) -> Result<(), String> {
        let (px, py) = self.monitor.map_for_synthetic_pointer(pkt.x_norm, pkt.y_norm);
        let point = POINT { x: px, y: py };
        self.last_point = point;

        let pen_flags = build_pen_flags(pkt);
        let pressure = map_pressure(pkt.pressure, self.pressure_gamma);

        match pkt.event_type {
            PenEventType::HoverEnter | PenEventType::HoverMove => {
                if self.in_contact {
                    self.send_raw(
                        point,
                        POINTER_FLAG_UP | POINTER_FLAG_INRANGE,
                        POINTER_CHANGE_FIRSTBUTTON_UP,
                        pen_flags,
                        0,
                        pkt.tilt_x as i32,
                        pkt.tilt_y as i32,
                    )?;
                    self.in_contact = false;
                }
                self.send_raw(
                    point,
                    POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE,
                    POINTER_CHANGE_NONE,
                    pen_flags,
                    0,
                    pkt.tilt_x as i32,
                    pkt.tilt_y as i32,
                )?;
                self.in_range = true;
            }
            PenEventType::HoverExit => {
                if self.in_contact {
                    self.send_raw(
                        point,
                        POINTER_FLAG_UP | POINTER_FLAG_INRANGE,
                        POINTER_CHANGE_FIRSTBUTTON_UP,
                        pen_flags,
                        0,
                        pkt.tilt_x as i32,
                        pkt.tilt_y as i32,
                    )?;
                    self.in_contact = false;
                }
                if self.in_range {
                    self.send_raw(
                        point,
                        POINTER_FLAG_UPDATE,
                        POINTER_CHANGE_NONE,
                        PEN_FLAG_NONE,
                        0,
                        0,
                        0,
                    )?;
                    self.in_range = false;
                }
            }
            PenEventType::PenDown => {
                // Ensure Windows Ink sees an INRANGE hover frame before DOWN (required by OneNote/Ink).
                if !self.in_range {
                    self.send_raw(
                        point,
                        POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE,
                        POINTER_CHANGE_NONE,
                        pen_flags,
                        0,
                        pkt.tilt_x as i32,
                        pkt.tilt_y as i32,
                    )?;
                    self.in_range = true;
                }
                let (flags, btn_change) = if self.in_contact {
                    (
                        POINTER_FLAG_UPDATE
                            | POINTER_FLAG_INRANGE
                            | POINTER_FLAG_INCONTACT
                            | POINTER_FLAG_FIRSTBUTTON,
                        POINTER_CHANGE_NONE,
                    )
                } else {
                    (
                        POINTER_FLAG_DOWN
                            | POINTER_FLAG_INRANGE
                            | POINTER_FLAG_INCONTACT
                            | POINTER_FLAG_FIRSTBUTTON,
                        POINTER_CHANGE_FIRSTBUTTON_DOWN,
                    )
                };
                self.send_raw(
                    point,
                    flags,
                    btn_change,
                    pen_flags,
                    pressure.max(1),
                    pkt.tilt_x as i32,
                    pkt.tilt_y as i32,
                )?;
                self.in_range = true;
                self.in_contact = true;
            }
            PenEventType::PenMove => {
                if !self.in_range {
                    self.send_raw(
                        point,
                        POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE,
                        POINTER_CHANGE_NONE,
                        pen_flags,
                        0,
                        pkt.tilt_x as i32,
                        pkt.tilt_y as i32,
                    )?;
                    self.in_range = true;
                }
                let (flags, btn_change) = if self.in_contact {
                    (
                        POINTER_FLAG_UPDATE
                            | POINTER_FLAG_INRANGE
                            | POINTER_FLAG_INCONTACT
                            | POINTER_FLAG_FIRSTBUTTON,
                        POINTER_CHANGE_NONE,
                    )
                } else {
                    (
                        POINTER_FLAG_DOWN
                            | POINTER_FLAG_INRANGE
                            | POINTER_FLAG_INCONTACT
                            | POINTER_FLAG_FIRSTBUTTON,
                        POINTER_CHANGE_FIRSTBUTTON_DOWN,
                    )
                };
                self.send_raw(
                    point,
                    flags,
                    btn_change,
                    pen_flags,
                    pressure.max(1),
                    pkt.tilt_x as i32,
                    pkt.tilt_y as i32,
                )?;
                self.in_range = true;
                self.in_contact = true;
            }
            PenEventType::PenUp => {
                if self.in_contact {
                    self.send_raw(
                        point,
                        POINTER_FLAG_UP | POINTER_FLAG_INRANGE,
                        POINTER_CHANGE_FIRSTBUTTON_UP,
                        pen_flags,
                        0,
                        pkt.tilt_x as i32,
                        pkt.tilt_y as i32,
                    )?;
                    self.in_contact = false;
                    self.in_range = true;
                }
            }
            PenEventType::PenCancel => {
                self.reset()?;
            }
            PenEventType::SwitchMonitor | PenEventType::Shortcut => {}
        }

        Ok(())
    }

    /// Safely releases contact and hover state (e.g., on USB disconnect or monitor switch).
    pub fn reset(&mut self) -> Result<(), String> {
        if self.in_contact {
            self.send_raw(
                self.last_point,
                POINTER_FLAG_UP | POINTER_FLAG_CANCELED,
                POINTER_CHANGE_FIRSTBUTTON_UP,
                PEN_FLAG_NONE,
                0,
                0,
                0,
            )?;
            self.in_contact = false;
            self.in_range = false;
        } else if self.in_range {
            self.send_raw(
                self.last_point,
                POINTER_FLAG_UPDATE | POINTER_FLAG_CANCELED,
                POINTER_CHANGE_NONE,
                PEN_FLAG_NONE,
                0,
                0,
                0,
            )?;
            self.in_range = false;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn send_raw(
        &self,
        point: POINT,
        pointer_flags: POINTER_FLAGS,
        button_change: POINTER_BUTTON_CHANGE_TYPE,
        pen_flags: u32,
        pressure: u32,
        tilt_x: i32,
        tilt_y: i32,
    ) -> Result<(), String> {
        let pen_info = POINTER_PEN_INFO {
            pointerInfo: POINTER_INFO {
                pointerType: PT_PEN,
                pointerId: SYNTHETIC_PEN_ID,
                pointerFlags: pointer_flags,
                ptPixelLocation: point,
                ButtonChangeType: button_change,
                ..Default::default()
            },
            penFlags: pen_flags,
            penMask: PEN_MASK_PRESSURE | PEN_MASK_TILT_X | PEN_MASK_TILT_Y,
            pressure: pressure.min(1024),
            rotation: 0,
            tiltX: tilt_x.clamp(-90, 90),
            tiltY: tilt_y.clamp(-90, 90),
        };

        let info = POINTER_TYPE_INFO {
            r#type: PT_PEN,
            Anonymous: POINTER_TYPE_INFO_0 { penInfo: pen_info },
        };

        unsafe { InjectSyntheticPointerInput(self.device, &[info]) }
            .map_err(|e| format!("InjectSyntheticPointerInput failed: {e}"))
    }
}

impl Drop for PenInjector {
    fn drop(&mut self) {
        let _ = self.reset();
        unsafe {
            DestroySyntheticPointerDevice(self.device);
        }
    }
}

fn build_pen_flags(pkt: &PenPacket) -> u32 {
    let mut flags = PEN_FLAG_NONE;
    if pkt.is_barrel_pressed() {
        flags |= PEN_FLAG_BARREL;
    }
    if pkt.is_inverted() {
        flags |= PEN_FLAG_INVERTED;
    }
    if pkt.is_eraser() {
        flags |= PEN_FLAG_ERASER;
    }
    flags
}

pub fn map_pressure(pressure_norm: f32, gamma: f32) -> u32 {
    let clamped = pressure_norm.clamp(0.0, 1.0);
    if clamped == 0.0 {
        return 0;
    }
    let curved = clamped.powf(gamma);
    (curved * MAX_WINDOWS_PEN_PRESSURE)
        .round()
        .clamp(0.0, MAX_WINDOWS_PEN_PRESSURE) as u32
}

/// Injects a Ctrl+<key> drawing shortcut (e.g., Undo Ctrl+Z / Redo Ctrl+Y) via Win32 `SendInput`.
pub fn inject_shortcut(code: u16) {
    let key: VIRTUAL_KEY = match code {
        SHORTCUT_UNDO => VK_Z,
        SHORTCUT_REDO => VK_Y,
        SHORTCUT_FIT_VIEW => VK_0,
        _ => return,
    };

    let make_key = |vk: VIRTUAL_KEY, key_up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if key_up { KEYEVENTF_KEYUP } else { Default::default() },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };

    let inputs = [
        make_key(VK_CONTROL, false),
        make_key(key, false),
        make_key(key, true),
        make_key(VK_CONTROL, true),
    ];

    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_mapping_bounds() {
        assert_eq!(map_pressure(0.0, 1.0), 0);
        assert_eq!(map_pressure(0.5, 1.0), 512);
        assert_eq!(map_pressure(1.0, 1.0), 1024);
        assert!(map_pressure(0.5, 0.7) > 512);
    }

    #[test]
    #[ignore = "injects live synthetic pointer input onto the active desktop"]
    fn synthetic_pen_injection_smoke_test() {
        crate::monitor::enable_per_monitor_dpi_awareness();
        crate::monitor::attach_to_input_desktop();
        let monitors = crate::monitor::list_monitors().expect("list_monitors");
        let mon = monitors[0].clone();
        let mut inj = PenInjector::new(mon, 1.0).expect("PenInjector::new");
        let base = PenPacket {
            event_type: PenEventType::HoverEnter,
            buttons: 0,
            x_norm: 0.5,
            y_norm: 0.5,
            pressure: 0.0,
            tilt_x: 10,
            tilt_y: -15,
            timestamp_us: 1000,
        };
        inj.inject(&base).expect("HoverEnter");
        inj.inject(&PenPacket {
            event_type: PenEventType::PenDown,
            pressure: 0.35,
            timestamp_us: 2000,
            ..base
        })
        .expect("PenDown");
        inj.inject(&PenPacket {
            event_type: PenEventType::PenMove,
            x_norm: 0.51,
            pressure: 0.85,
            timestamp_us: 3000,
            ..base
        })
        .expect("PenMove");
        inj.inject(&PenPacket {
            event_type: PenEventType::PenUp,
            x_norm: 0.51,
            pressure: 0.0,
            timestamp_us: 4000,
            ..base
        })
        .expect("PenUp");
        inj.inject(&PenPacket {
            event_type: PenEventType::HoverExit,
            x_norm: 0.51,
            pressure: 0.0,
            timestamp_us: 5000,
            ..base
        })
        .expect("HoverExit");
    }
}
