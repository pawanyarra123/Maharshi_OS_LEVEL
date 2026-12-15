//! Cursor position reader and directional quadrant pointer (`Bheem`).
//!
//! Preserves MAHARSHI's directional quadrant coordinate mapping:
//! - A: Top-Left     (left + w/4,     top + h/4)
//! - B: Top-Right    (left + 3*w/4,   top + h/4)
//! - C: Bottom-Left  (left + w/4,     top + 3*h/4)
//! - D: Bottom-Right (left + 3*w/4,   top + 3*h/4)
//!
//! Never injects mouse clicks, keyboard input, or window focus changes.

use crate::jailer::PixelRect;

/// Computes the target pixel coordinate on the monitor for A (Top-Left),
/// B (Top-Right), C (Bottom-Left), or D (Bottom-Right).
pub fn compute_directional_quadrant_point(
    choice: Option<&str>,
    monitor_bounds: PixelRect,
) -> Option<(i32, i32)> {
    let raw = choice?.trim().to_ascii_uppercase();
    if raw.is_empty() {
        return None;
    }

    let bytes = raw.as_bytes();
    let letter = bytes[0] as char;
    if !matches!(letter, 'A' | 'B' | 'C' | 'D') {
        return None;
    }
    if bytes.len() > 1 && !matches!(bytes[1] as char, ')' | '.' | ':' | '-' | ' ') {
        return None;
    }

    let w = monitor_bounds.width().max(4);
    let h = monitor_bounds.height().max(4);

    let pt = match letter {
        'A' => (monitor_bounds.left + w / 4, monitor_bounds.top + h / 4),
        'B' => (
            monitor_bounds.left + (w * 3) / 4,
            monitor_bounds.top + h / 4,
        ),
        'C' => (
            monitor_bounds.left + w / 4,
            monitor_bounds.top + (h * 3) / 4,
        ),
        'D' => (
            monitor_bounds.left + (w * 3) / 4,
            monitor_bounds.top + (h * 3) / 4,
        ),
        _ => return None,
    };
    Some(pt)
}

#[cfg(target_os = "windows")]
pub fn get_cursor_pos() -> (i32, i32) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let mut pt = POINT::default();
    unsafe {
        if GetCursorPos(&mut pt).is_ok() {
            (pt.x, pt.y)
        } else {
            (0, 0)
        }
    }
}

/// Smoothly moves the cursor to the directional quadrant corresponding to A/B/C/D.
/// Does not click, type, or alter window focus.
#[cfg(target_os = "windows")]
pub async fn move_cursor_smoothly_to_quadrant(
    choice: Option<&str>,
    monitor_bounds: PixelRect,
    cancel_token: tokio_util::sync::CancellationToken,
) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;

    let Some((target_x, target_y)) = compute_directional_quadrant_point(choice, monitor_bounds)
    else {
        return false;
    };

    let (start_x, start_y) = get_cursor_pos();
    let total_steps = 28i32;
    let delay = std::time::Duration::from_millis(12);

    for i in 1..=total_steps {
        if cancel_token.is_cancelled() {
            return false;
        }
        let t = i as f64 / total_steps as f64;
        let ease = t * t * (3.0 - 2.0 * t);

        let x = (start_x as f64 + (target_x - start_x) as f64 * ease).round() as i32;
        let y = (start_y as f64 + (target_y - start_y) as f64 * ease).round() as i32;
        unsafe {
            let _ = SetCursorPos(x, y);
        }

        if i < total_steps {
            tokio::time::sleep(delay).await;
        }
    }
    true
}

/// Generates an organic, slightly oval/non-exact circular loop around `(center_x, center_y)`
/// so the user can visually tell MAHARSHI is working/active even when no A/B/C/D answer is known.
pub fn compute_uncertain_loop_points(center_x: i32, center_y: i32, steps: usize) -> Vec<(i32, i32)> {
    let total = steps.max(12);
    let mut pts = Vec::with_capacity(total + 1);
    let base_rx = 34.0_f64;
    let base_ry = 26.0_f64;

    for i in 0..=total {
        let theta = (i as f64 / total as f64) * std::f64::consts::TAU;
        // Organic wobble so it is NOT a rigid geometric circle
        let wobble = 1.0 + 0.14 * (2.0 * theta).sin() + 0.07 * (3.0 * theta).cos();
        let x = (center_x as f64 + base_rx * wobble * theta.cos()).round() as i32;
        let y = (center_y as f64 + base_ry * wobble * theta.sin()).round() as i32;
        pts.push((x, y));
    }
    pts
}

/// Moves the cursor in a gentle organic loop around its current position when the AI
/// does not know the answer or needs clarification. Does not click, type, or steal focus.
#[cfg(target_os = "windows")]
pub async fn move_cursor_uncertain_loop(cancel_token: tokio_util::sync::CancellationToken) {
    use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;

    let (cx, cy) = get_cursor_pos();
    let pts = compute_uncertain_loop_points(cx, cy, 32);
    let delay = std::time::Duration::from_millis(16);

    for (x, y) in pts {
        if cancel_token.is_cancelled() {
            return;
        }
        unsafe {
            let _ = SetCursorPos(x, y);
        }
        tokio::time::sleep(delay).await;
    }
    unsafe {
        let _ = SetCursorPos(cx, cy);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directional_quadrant_mapping_matches_abcd() {
        let bounds = PixelRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        assert_eq!(
            compute_directional_quadrant_point(Some("A"), bounds),
            Some((480, 270))
        );
        assert_eq!(
            compute_directional_quadrant_point(Some("B)"), bounds),
            Some((1440, 270))
        );
        assert_eq!(
            compute_directional_quadrant_point(Some("c."), bounds),
            Some((480, 810))
        );
        assert_eq!(
            compute_directional_quadrant_point(Some("D: Answer"), bounds),
            Some((1440, 810))
        );
        assert_eq!(compute_directional_quadrant_point(Some("E"), bounds), None);
        assert_eq!(compute_directional_quadrant_point(None, bounds), None);
    }

    #[test]
    fn directional_quadrant_supports_multi_monitor_offset() {
        let second_mon = PixelRect {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1080,
        };
        assert_eq!(
            compute_directional_quadrant_point(Some("A"), second_mon),
            Some((2400, 270))
        );
    }

    #[test]
    fn uncertain_loop_produces_non_exact_organic_points() {
        let pts = compute_uncertain_loop_points(500, 465, 24);
        assert_eq!(pts.len(), 25);
        assert!(pts.iter().any(|&(x, _)| x > 520));
        assert!(pts.iter().any(|&(x, _)| x < 480));
        assert!(pts.iter().any(|&(_, y)| y > 480));
        assert!(pts.iter().any(|&(_, y)| y < 450));
    }
}
