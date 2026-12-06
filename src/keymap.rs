//! Rune hands an app logical keys only (`Key::Text("A")`, `Key::Command('c')`, modifiers with
//! their pressed state), never the physical key. A Wayland client wants evdev keycodes, so this
//! turns a logical key back into the key that types it on a US layout (the keymap the embedded
//! clients get). Lossy by construction: anything a US keyboard can't type has no code.

use rune::{Key, Modifier};

// linux/input-event-codes.h
const ROW_NUM: &str = "1234567890-=";
const ROW_NUM_SHIFT: &str = "!@#$%^&*()_+";
const ROW_Q: &str = "qwertyuiop[]";
const ROW_Q_SHIFT: &str = "QWERTYUIOP{}";
const ROW_A: &str = "asdfghjkl;'";
const ROW_A_SHIFT: &str = "ASDFGHJKL:\"";
const ROW_Z: &str = "zxcvbnm,./";
const ROW_Z_SHIFT: &str = "ZXCVBNM<>?";

/// Whether a US keyboard types `c` with Shift held.
pub fn needs_shift(c: char) -> bool {
    ROW_NUM_SHIFT.contains(c)
        || ROW_Q_SHIFT.contains(c)
        || ROW_A_SHIFT.contains(c)
        || ROW_Z_SHIFT.contains(c)
        || c == '~'
        || c == '|'
}

fn char_code(c: char) -> Option<u32> {
    let find = |row: &str, base: u32| row.chars().position(|r| r == c).map(|i| base + i as u32);
    find(ROW_NUM, 2)
        .or_else(|| find(ROW_NUM_SHIFT, 2))
        .or_else(|| find(ROW_Q, 16))
        .or_else(|| find(ROW_Q_SHIFT, 16))
        .or_else(|| find(ROW_A, 30))
        .or_else(|| find(ROW_A_SHIFT, 30))
        .or_else(|| find(ROW_Z, 44))
        .or_else(|| find(ROW_Z_SHIFT, 44))
        .or(match c {
            '`' | '~' => Some(41),
            '\\' | '|' => Some(43),
            ' ' => Some(57),
            _ => None,
        })
}

fn modifier_code(m: Modifier) -> Option<u32> {
    Some(match m {
        Modifier::ShiftLeft => 42,
        Modifier::ShiftRight => 54,
        Modifier::ControlLeft => 29,
        Modifier::ControlRight => 97,
        Modifier::AltLeft => 56,
        Modifier::AltRight | Modifier::AltGraph => 100,
        Modifier::SuperLeft | Modifier::MetaLeft | Modifier::HyperLeft => 125,
        Modifier::SuperRight | Modifier::MetaRight | Modifier::HyperRight => 126,
        _ => return None,
    })
}

/// The evdev keycode for `key`, and for a modifier whether it went down (`Some(true)`) or up.
pub fn evdev(key: &Key) -> Option<(u32, Option<bool>)> {
    let code = match key {
        Key::Text(t) => {
            let mut chars = t.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            char_code(c)?
        }
        Key::Command(c) => char_code(*c)?,
        Key::Modifier { modifier, pressed } => {
            return modifier_code(*modifier).map(|c| (c, Some(*pressed)));
        }
        Key::Enter => 28,
        Key::Backspace => 14,
        Key::Delete => 111,
        Key::Left => 105,
        Key::Right => 106,
        Key::Up => 103,
        Key::Down => 108,
        Key::Home => 102,
        Key::End => 107,
        Key::PageUp => 104,
        Key::PageDown => 109,
        Key::Insert => 110,
        Key::PrintScreen => 99,
        Key::CapsLock => 58,
        Key::NumLock => 69,
        Key::ScrollLock => 70,
        Key::Pause => 119,
        Key::Escape => 1,
        Key::Tab => 15,
        Key::ContextMenu => 127,
        Key::Function(n @ 1..=10) => 58 + u32::from(*n),
        Key::Function(11) => 87,
        Key::Function(12) => 88,
        _ => return None,
    };
    Some((code, None))
}
