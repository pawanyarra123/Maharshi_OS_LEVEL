//! Monitor enumeration, PerMonitorV2 DPI awareness, and physical centimetre-to-pixel
//! activation box geometry (`Jailer`).

use serde::{Deserialize, Serialize};

const CENTIMETRES_PER_INCH: f64 = 2.54;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PixelRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PixelRect {
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorDisplayInfo {
    pub device_name: String,
    pub bounds: PixelRect,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub scale_factor: f64,
    pub is_primary: bool,
}

/// Converts a physical length in centimetres to pixels using the monitor's effective DPI.
/// Windows effective DPI incorporates display scaling (e.g. 96 = 100%, 144 = 150%, 192 = 200%).
pub fn centimetres_to_pixels(centimetres: f64, effective_dpi: f64) -> i32 {
    if centimetres <= 0.0 || effective_dpi <= 0.0 {
        return 0;
    }
    let inches = centimetres / CENTIMETRES_PER_INCH;
    (inches * effective_dpi).round().max(1.0) as i32
}

/// Computes the pixel bounding box of the activation square centered at `(center_x, center_y)`.
pub fn compute_activation_bounds(
    center_x: i32,
    center_y: i32,
    width_cm: f64,
    height_cm: f64,
    dpi_x: f64,
    dpi_y: f64,
) -> PixelRect {
    let width_px = centimetres_to_pixels(width_cm, dpi_x);
    let height_px = centimetres_to_pixels(height_cm, dpi_y);

    let half_w = width_px / 2;
    let half_h = height_px / 2;

    PixelRect {
        left: center_x - half_w,
        top: center_y - half_h,
        right: center_x + (width_px - half_w),
        bottom: center_y + (height_px - half_h),
    }
}

#[cfg(target_os = "windows")]
pub fn enable_per_monitor_v2_dpi_awareness() {
    use windows::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

#[cfg(target_os = "windows")]
pub fn get_all_monitors() -> Vec<MonitorDisplayInfo> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

    unsafe extern "system" fn enum_proc(
        hmonitor: HMONITOR,
        _hdc: HDC,
        _lprc: *mut RECT,
        dw_data: LPARAM,
    ) -> BOOL {
        let list = &mut *(dw_data.0 as *mut Vec<MonitorDisplayInfo>);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmonitor, &mut info.monitorInfo).as_bool() {
            let mut dpi_x = 96u32;
            let mut dpi_y = 96u32;
            let _ = GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);

            let end = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            let device_name = String::from_utf16_lossy(&info.szDevice[..end]);
            let rc = info.monitorInfo.rcMonitor;
            let is_primary = (info.monitorInfo.dwFlags & 1) != 0; // MONITORINFOF_PRIMARY = 1

            list.push(MonitorDisplayInfo {
                device_name,
                bounds: PixelRect {
                    left: rc.left,
                    top: rc.top,
                    right: rc.right,
                    bottom: rc.bottom,
                },
                dpi_x: dpi_x.max(48),
                dpi_y: dpi_y.max(48),
                scale_factor: (dpi_x as f64 / 96.0).max(0.5),
                is_primary,
            });
        }
        BOOL(1)
    }

    let mut monitors: Vec<MonitorDisplayInfo> = Vec::new();
    unsafe {
        let ptr = &mut monitors as *mut Vec<MonitorDisplayInfo> as isize;
        let _ = EnumDisplayMonitors(None, None, Some(enum_proc), LPARAM(ptr));
    }
    monitors
}

#[cfg(target_os = "windows")]
pub fn resolve_target_monitor(selected_device: &str, cursor_x: i32, cursor_y: i32) -> MonitorDisplayInfo {
    let monitors = get_all_monitors();
    if !selected_device.eq_ignore_ascii_case("AUTO") {
        if let Some(m) = monitors
            .iter()
            .find(|m| m.device_name.eq_ignore_ascii_case(selected_device))
        {
            return m.clone();
        }
    }
    if let Some(m) = monitors
        .iter()
        .find(|m| m.bounds.contains(cursor_x, cursor_y))
    {
        return m.clone();
    }
    monitors
        .iter()
        .find(|m| m.is_primary)
        .cloned()
        .or_else(|| monitors.into_iter().next())
        .unwrap_or(MonitorDisplayInfo {
            device_name: "PRIMARY".to_string(),
            bounds: PixelRect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            dpi_x: 96,
            dpi_y: 96,
            scale_factor: 1.0,
            is_primary: true,
        })
}

/// Resolves the capture rectangle to the root window under `(cursor_x, cursor_y)`
/// (clamped to `monitor_bounds`), excluding `self_hwnd` (MAHARSHI's own window).
/// Falls back to `monitor_bounds` if no suitable application window is under the cursor.
#[cfg(target_os = "windows")]
pub fn resolve_capture_bounds(
    cursor_x: i32,
    cursor_y: i32,
    monitor_bounds: PixelRect,
    self_hwnd_raw: Option<isize>,
) -> PixelRect {
    use windows::Win32::Foundation::{POINT, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetWindowRect, WindowFromPoint, GA_ROOT,
    };

    unsafe {
        let hwnd = WindowFromPoint(POINT {
            x: cursor_x,
            y: cursor_y,
        });
        if hwnd.0.is_null() {
            return monitor_bounds;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        let target = if root.0.is_null() { hwnd } else { root };

        if let Some(self_raw) = self_hwnd_raw {
            if target.0 as isize == self_raw {
                return monitor_bounds;
            }
        }

        let mut rc = RECT::default();
        if GetWindowRect(target, &mut rc).is_err() {
            return monitor_bounds;
        }

        let clamped = PixelRect {
            left: rc.left.max(monitor_bounds.left),
            top: rc.top.max(monitor_bounds.top),
            right: rc.right.min(monitor_bounds.right),
            bottom: rc.bottom.min(monitor_bounds.bottom),
        };

        if clamped.width() >= 200 && clamped.height() >= 150 {
            clamped
        } else {
            monitor_bounds
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_cm_at_96_dpi_is_76_px() {
        // 2.0 / 2.54 * 96 = 75.59 -> 76 px
        assert_eq!(centimetres_to_pixels(2.0, 96.0), 76);
    }

    #[test]
    fn two_cm_at_144_dpi_is_113_px() {
        // 2.0 / 2.54 * 144 = 113.38 -> 113 px (150% scaling)
        assert_eq!(centimetres_to_pixels(2.0, 144.0), 113);
    }

    #[test]
    fn default_activation_bounds_centered_at_500_465() {
        let rect = compute_activation_bounds(500, 465, 2.0, 2.0, 96.0, 96.0);
        assert_eq!(rect.width(), 76);
        assert_eq!(rect.height(), 76);
        assert!(rect.contains(500, 465));
        assert!(rect.contains(462, 427));
        assert!(!rect.contains(461, 427));
    }

    #[test]
    fn multi_monitor_negative_offset_contains_works() {
        let left_monitor = PixelRect {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        assert!(left_monitor.contains(-500, 500));
        assert!(!left_monitor.contains(100, 500));
    }
}
