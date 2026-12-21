//! Pure-Rust Linux `evdev` coordinate, key, and mouse-button translation helpers.
//!
//! Shared unconditionally across host platforms so input translation unit tests
//! and `/dev/uinput` injection run without X11 or `xkbcommon` dependencies.

use anyhow::{Result, bail};

use perigee_protocol::MouseButtonCode;

/// Linux `evdev` button code for primary (left) mouse button (`BTN_LEFT`).
pub const EVDEV_BTN_LEFT: u32 = 0x110;
/// Linux `evdev` button code for secondary (right) mouse button (`BTN_RIGHT`).
pub const EVDEV_BTN_RIGHT: u32 = 0x111;
/// Linux `evdev` button code for middle mouse button (`BTN_MIDDLE`).
pub const EVDEV_BTN_MIDDLE: u32 = 0x112;
/// Linux `evdev` button code for side/back mouse button (`BTN_SIDE`).
pub const EVDEV_BTN_SIDE: u32 = 0x113;
/// Linux `evdev` button code for extra/forward mouse button (`BTN_EXTRA`).
pub const EVDEV_BTN_EXTRA: u32 = 0x114;

/// Normalized and display-clamped pointer coordinates for Linux `uinput` injection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NormalizedPointerCoords {
    /// Normalized horizontal coordinate in `[0.0, 1.0]`.
    pub norm_x: f64,
    /// Normalized vertical coordinate in `[0.0, 1.0]`.
    pub norm_y: f64,
    /// Clamped pixel horizontal coordinate in `[0, screen_width - 1]`.
    pub pixel_x: u32,
    /// Clamped pixel vertical coordinate in `[0, screen_height - 1]`.
    pub pixel_y: u32,
}

fn sanitize_coord(value: f64, max_bound: f64) -> f64 {
    if value.is_nan() || value == f64::NEG_INFINITY {
        0.0
    } else if value == f64::INFINITY {
        max_bound
    } else {
        value
    }
}

fn build_pointer_coords(
    norm_x: f64,
    norm_y: f64,
    pixel_x: u32,
    pixel_y: u32,
) -> NormalizedPointerCoords {
    NormalizedPointerCoords {
        norm_x: norm_x.clamp(0.0, 1.0),
        norm_y: norm_y.clamp(0.0, 1.0),
        pixel_x,
        pixel_y,
    }
}

fn pixel_coords_to_normalized(
    pixel_x: u32,
    pixel_y: u32,
    screen_width: u32,
    screen_height: u32,
) -> NormalizedPointerCoords {
    let max_x = screen_width.saturating_sub(1);
    let max_y = screen_height.saturating_sub(1);
    let px = pixel_x.min(max_x);
    let py = pixel_y.min(max_y);
    let nx = if max_x > 0 {
        f64::from(px) / f64::from(max_x)
    } else {
        0.0
    };
    let ny = if max_y > 0 {
        f64::from(py) / f64::from(max_y)
    } else {
        0.0
    };
    build_pointer_coords(nx, ny, px, py)
}

/// Normalizes and clamps pointer coordinates against the target display dimensions.
///
/// - When `is_absolute` is `true`, values in `[0.0, 1.0]` are treated as normalized ratios,
///   whereas values exceeding `1.0` (or negative values) are clamped in pixel space
///   `[0, screen_width - 1]` / `[0, screen_height - 1]`.
/// - When `is_absolute` is `false`, `(x, y)` are treated as relative pixel deltas from the
///   display midpoint and clamped safely within display bounds.
pub fn normalize_pointer_coordinates(
    x: f64,
    y: f64,
    is_absolute: bool,
    screen_width: u32,
    screen_height: u32,
) -> Result<NormalizedPointerCoords> {
    if screen_width == 0 || screen_height == 0 {
        bail!(
            "Invalid display dimensions for pointer normalization: {}x{}",
            screen_width,
            screen_height
        );
    }

    let max_x = screen_width.saturating_sub(1);
    let max_y = screen_height.saturating_sub(1);
    let max_x_f = f64::from(max_x);
    let max_y_f = f64::from(max_y);

    if is_absolute {
        let is_normalized_space = (!x.is_finite() || x <= 1.0) && (!y.is_finite() || y <= 1.0);
        if is_normalized_space {
            let nx = sanitize_coord(x, 1.0).clamp(0.0, 1.0);
            let ny = sanitize_coord(y, 1.0).clamp(0.0, 1.0);
            let px = ((nx * max_x_f).round() as u32).min(max_x);
            let py = ((ny * max_y_f).round() as u32).min(max_y);
            Ok(build_pointer_coords(nx, ny, px, py))
        } else {
            let sx = sanitize_coord(x, max_x_f.max(1.0)).clamp(0.0, max_x_f);
            let sy = sanitize_coord(y, max_y_f.max(1.0)).clamp(0.0, max_y_f);
            let px = sx.round() as u32;
            let py = sy.round() as u32;
            Ok(pixel_coords_to_normalized(
                px,
                py,
                screen_width,
                screen_height,
            ))
        }
    } else {
        let dx = sanitize_coord(x, max_x_f);
        let dy = sanitize_coord(y, max_y_f);
        let base_x = f64::from(screen_width) / 2.0;
        let base_y = f64::from(screen_height) / 2.0;
        let px = (base_x + dx).clamp(0.0, max_x_f).round() as u32;
        let py = (base_y + dy).clamp(0.0, max_y_f).round() as u32;
        Ok(pixel_coords_to_normalized(
            px,
            py,
            screen_width,
            screen_height,
        ))
    }
}

/// Translates a wire `key_code` (X11/Unicode keysym or ASCII code) and hardware `scancode`
/// into a canonical Linux `evdev` scancode (`linux/input-event-codes.h`).
///
/// If `scancode` is non-zero, it is assumed to already be a hardware `evdev` keycode and
/// returned directly. Otherwise, `key_code` is mapped from Unicode/X11 keysyms or ASCII.
pub fn translate_key_to_evdev_scancode(key_code: u32, scancode: u32) -> u32 {
    if scancode != 0 {
        return scancode;
    }

    let normalized_keysym = if (key_code & 0xff00_0000) == 0x0100_0000 {
        key_code & 0x00ff_ffff
    } else {
        key_code
    };

    if let Ok(ascii) = u8::try_from(normalized_keysym) {
        let ascii_evdev = match ascii {
            0x1b => 1,         // KEY_ESC
            b'1' | b'!' => 2,  // KEY_1
            b'2' | b'@' => 3,  // KEY_2
            b'3' | b'#' => 4,  // KEY_3
            b'4' | b'$' => 5,  // KEY_4
            b'5' | b'%' => 6,  // KEY_5
            b'6' | b'^' => 7,  // KEY_6
            b'7' | b'&' => 8,  // KEY_7
            b'8' | b'*' => 9,  // KEY_8
            b'9' | b'(' => 10, // KEY_9
            b'0' | b')' => 11, // KEY_0
            b'-' | b'_' => 12, // KEY_MINUS
            b'=' | b'+' => 13, // KEY_EQUAL
            0x08 => 14,        // KEY_BACKSPACE
            0x09 => 15,        // KEY_TAB
            b'q' | b'Q' => 16,
            b'w' | b'W' => 17,
            b'e' | b'E' => 18,
            b'r' | b'R' => 19,
            b't' | b'T' => 20,
            b'y' | b'Y' => 21,
            b'u' | b'U' => 22,
            b'i' | b'I' => 23,
            b'o' | b'O' => 24,
            b'p' | b'P' => 25,
            b'[' | b'{' => 26,
            b']' | b'}' => 27,
            0x0d | 0x0a => 28, // KEY_ENTER
            b'a' | b'A' => 30,
            b's' | b'S' => 31,
            b'd' | b'D' => 32,
            b'f' | b'F' => 33,
            b'g' | b'G' => 34,
            b'h' | b'H' => 35,
            b'j' | b'J' => 36,
            b'k' | b'K' => 37,
            b'l' | b'L' => 38,
            b';' | b':' => 39,
            b'\'' | b'"' => 40,
            b'`' | b'~' => 41,
            b'\\' | b'|' => 43,
            b'z' | b'Z' => 44,
            b'x' | b'X' => 45,
            b'c' | b'C' => 46,
            b'v' | b'V' => 47,
            b'b' | b'B' => 48,
            b'n' | b'N' => 49,
            b'm' | b'M' => 50,
            b',' | b'<' => 51,
            b'.' | b'>' => 52,
            b'/' | b'?' => 53,
            b' ' => 57,  // KEY_SPACE
            0x7f => 111, // DEL -> KEY_DELETE
            _ => 0,
        };
        if ascii_evdev != 0 {
            return ascii_evdev;
        }
    }

    match normalized_keysym {
        0xff1b => 1,           // KEY_ESC
        0xff08 => 14,          // KEY_BACKSPACE
        0xff09 | 0xfe20 => 15, // KEY_TAB / XKB_KEY_ISO_Left_Tab
        0xff0d => 28,          // KEY_ENTER
        0xffe3 => 29,          // KEY_LEFTCTRL
        0xffe1 => 42,          // KEY_LEFTSHIFT
        0xffe2 => 54,          // KEY_RIGHTSHIFT
        0xffe9 => 56,          // KEY_LEFTALT
        0xffe5 => 58,          // KEY_CAPSLOCK

        // Function keys F1..=F12
        0xffbe => 59, // KEY_F1
        0xffbf => 60, // KEY_F2
        0xffc0 => 61, // KEY_F3
        0xffc1 => 62, // KEY_F4
        0xffc2 => 63, // KEY_F5
        0xffc3 => 64, // KEY_F6
        0xffc4 => 65, // KEY_F7
        0xffc5 => 66, // KEY_F8
        0xffc6 => 67, // KEY_F9
        0xffc7 => 68, // KEY_F10
        0xff7f => 69, // KEY_NUMLOCK
        0xff14 => 70, // KEY_SCROLLLOCK
        0xffc8 => 87, // KEY_F11
        0xffc9 => 88, // KEY_F12

        // Keypad keys
        0xff8d => 96, // KEY_KPENTER
        0xffaa => 55, // KEY_KPASTERISK
        0xffab => 78, // KEY_KPPLUS
        0xffad => 74, // KEY_KPMINUS
        0xffae => 83, // KEY_KPDOT
        0xffaf => 98, // KEY_KPSLASH
        0xffb0 => 82, // KEY_KP0
        0xffb1 => 79, // KEY_KP1
        0xffb2 => 80, // KEY_KP2
        0xffb3 => 81, // KEY_KP3
        0xffb4 => 75, // KEY_KP4
        0xffb5 => 76, // KEY_KP5
        0xffb6 => 77, // KEY_KP6
        0xffb7 => 71, // KEY_KP7
        0xffb8 => 72, // KEY_KP8
        0xffb9 => 73, // KEY_KP9

        // Extended modifiers & navigation keys
        0xffe4 => 97,  // KEY_RIGHTCTRL
        0xff61 => 99,  // KEY_SYSRQ (Print)
        0xffea => 100, // KEY_RIGHTALT
        0xff50 => 102, // KEY_HOME
        0xff52 => 103, // KEY_UP
        0xff55 => 104, // KEY_PAGEUP
        0xff51 => 105, // KEY_LEFT
        0xff53 => 106, // KEY_RIGHT
        0xff57 => 107, // KEY_END
        0xff54 => 108, // KEY_DOWN
        0xff56 => 109, // KEY_PAGEDOWN
        0xff63 => 110, // KEY_INSERT
        0xffff => 111, // KEY_DELETE
        0xff13 => 119, // KEY_PAUSE
        0xffeb => 125, // KEY_LEFTMETA (Super_L)
        0xffec => 126, // KEY_RIGHTMETA (Super_R)
        0xff67 => 139, // KEY_MENU

        _ => 0,
    }
}

/// Maps a wire [`MouseButtonCode`] to the corresponding Linux `evdev` button constant.
pub fn mouse_button_to_evdev(button: MouseButtonCode) -> u32 {
    match button {
        MouseButtonCode::Left => EVDEV_BTN_LEFT,
        MouseButtonCode::Right => EVDEV_BTN_RIGHT,
        MouseButtonCode::Middle => EVDEV_BTN_MIDDLE,
        MouseButtonCode::Back => EVDEV_BTN_SIDE,
        MouseButtonCode::Forward => EVDEV_BTN_EXTRA,
        MouseButtonCode::Other(code) => {
            if u32::from(code) >= EVDEV_BTN_LEFT {
                u32::from(code)
            } else {
                EVDEV_BTN_LEFT + u32::from(code)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_evdev_pointer_key_and_button_translation() {
        // 1. Normalized [0.0, 1.0] center, origin, and bottom-right corner
        let center = normalize_pointer_coordinates(0.5, 0.5, true, 1920, 1080).unwrap();
        assert!((center.norm_x - 0.5).abs() < 1e-6);
        assert!((center.norm_y - 0.5).abs() < 1e-6);
        assert_eq!(center.pixel_x, 960);
        assert_eq!(center.pixel_y, 540);

        let origin = normalize_pointer_coordinates(0.0, 0.0, true, 2560, 1440).unwrap();
        assert_eq!(origin.pixel_x, 0);
        assert_eq!(origin.pixel_y, 0);

        let corner = normalize_pointer_coordinates(1.0, 1.0, true, 2560, 1440).unwrap();
        assert_eq!(corner.pixel_x, 2559);
        assert_eq!(corner.pixel_y, 1439);

        // 2. Pixel-space absolute coordinates and out-of-bounds clamping
        let pixel_coords = normalize_pointer_coordinates(1280.0, 720.0, true, 2560, 1440).unwrap();
        assert_eq!(pixel_coords.pixel_x, 1280);
        assert_eq!(pixel_coords.pixel_y, 720);

        let clamped = normalize_pointer_coordinates(5000.0, -250.0, true, 1920, 1080).unwrap();
        assert_eq!(clamped.pixel_x, 1919);
        assert_eq!(clamped.pixel_y, 0);
        assert!((clamped.norm_x - 1.0).abs() < 1e-6);
        assert!((clamped.norm_y - 0.0).abs() < 1e-6);

        // 3. Non-finite coordinates, negative normalized, 1x1 display, and relative motion
        let nan_coords =
            normalize_pointer_coordinates(f64::NAN, f64::INFINITY, true, 1920, 1080).unwrap();
        assert_eq!(nan_coords.pixel_x, 0);
        assert_eq!(nan_coords.pixel_y, 1079);

        let neg_norm = normalize_pointer_coordinates(-0.2, 0.5, true, 1920, 1080).unwrap();
        assert_eq!(neg_norm.pixel_x, 0);
        assert_eq!(neg_norm.pixel_y, 540);

        let one_by_one = normalize_pointer_coordinates(0.5, 0.5, true, 1, 1).unwrap();
        assert_eq!(one_by_one.pixel_x, 0);
        assert_eq!(one_by_one.pixel_y, 0);

        let rel_center = normalize_pointer_coordinates(-100.0, 50.0, false, 1920, 1080).unwrap();
        assert_eq!(rel_center.pixel_x, 860);
        assert_eq!(rel_center.pixel_y, 590);

        // 4. Zero dimensions are rejected
        assert!(normalize_pointer_coordinates(0.5, 0.5, true, 0, 1080).is_err());
        assert!(normalize_pointer_coordinates(0.5, 0.5, true, 1920, 0).is_err());

        // 5. Hardware scancode passthrough and ASCII/X11/Unicode keysym translation
        assert_eq!(translate_key_to_evdev_scancode(0, 30), 30);
        assert_eq!(translate_key_to_evdev_scancode(u32::from(b'z'), 44), 44);
        assert_eq!(translate_key_to_evdev_scancode(u32::from(b'a'), 0), 30);
        assert_eq!(translate_key_to_evdev_scancode(u32::from(b'A'), 0), 30);
        assert_eq!(
            translate_key_to_evdev_scancode(0x0100_0000 | u32::from(b'a'), 0),
            30
        );
        assert_eq!(translate_key_to_evdev_scancode(0x0100_0041, 0), 30);
        assert_eq!(translate_key_to_evdev_scancode(u32::from(b'1'), 0), 2);
        assert_eq!(translate_key_to_evdev_scancode(u32::from(b' '), 0), 57);
        assert_eq!(translate_key_to_evdev_scancode(0xff0d, 0), 28);
        assert_eq!(translate_key_to_evdev_scancode(0xff1b, 0), 1);
        assert_eq!(translate_key_to_evdev_scancode(0xfe20, 0), 15);
        assert_eq!(translate_key_to_evdev_scancode(0xffe1, 0), 42);
        assert_eq!(translate_key_to_evdev_scancode(0xffe3, 0), 29);
        assert_eq!(translate_key_to_evdev_scancode(0xffe9, 0), 56);
        assert_eq!(translate_key_to_evdev_scancode(0xffeb, 0), 125);
        assert_eq!(translate_key_to_evdev_scancode(0xffbe, 0), 59);
        assert_eq!(translate_key_to_evdev_scancode(0xff52, 0), 103);
        assert_eq!(translate_key_to_evdev_scancode(0xff8d, 0), 96);
        assert_eq!(translate_key_to_evdev_scancode(0xffb0, 0), 82);
        assert_eq!(translate_key_to_evdev_scancode(0xdead_beef, 0), 0);

        // 6. Mouse button mapping for all MouseButtonCode variants
        assert_eq!(mouse_button_to_evdev(MouseButtonCode::Left), EVDEV_BTN_LEFT);
        assert_eq!(
            mouse_button_to_evdev(MouseButtonCode::Right),
            EVDEV_BTN_RIGHT
        );
        assert_eq!(
            mouse_button_to_evdev(MouseButtonCode::Middle),
            EVDEV_BTN_MIDDLE
        );
        assert_eq!(mouse_button_to_evdev(MouseButtonCode::Back), EVDEV_BTN_SIDE);
        assert_eq!(
            mouse_button_to_evdev(MouseButtonCode::Forward),
            EVDEV_BTN_EXTRA
        );
        assert_eq!(
            mouse_button_to_evdev(MouseButtonCode::Other(5)),
            EVDEV_BTN_LEFT + 5
        );
        assert_eq!(mouse_button_to_evdev(MouseButtonCode::Other(0x115)), 0x115);
    }
}
