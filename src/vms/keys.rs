//! Keys for the VNC display: Raven keys as X11 keysyms and XT (set 1) scancodes, the codes QEMU's extended key
//! event takes (0xE0-prefixed codes are sent as 0x80 | code). With scancodes the guest's own keyboard layout
//! applies; the keysyms are for servers without the extension (a US layout is assumed for shifted symbols).
#![allow(dead_code)]
use raven::*;

pub const XK_SHIFT_L: u32 = 0xffe1;
pub const XK_CONTROL_L: u32 = 0xffe3;
pub const XK_ALT_L: u32 = 0xffe9;
pub const XK_DELETE: u32 = 0xffff;
/// The scancode of the left Shift (for `type_text`).
pub const SC_SHIFT_L: u32 = 0x2a;

/// Ctrl+Alt+Del: pressed in this order, released in the other.
pub const CTRL_ALT_DEL: [(u32, u32); 3] = [(XK_CONTROL_L, 0x1d), (XK_ALT_L, 0x38), (XK_DELETE, 0xd3)];

/// The scancodes of the letters A..Z.
const LETTERS: [u32; 26] = [
    0x1e, 0x30, 0x2e, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18, 0x19, 0x10, 0x13, 0x1f, 0x14, 0x16, 0x2f, 0x11, 0x2d, 0x15, 0x2c,
];

/// Digits 0..9: (shifted keysym, scancode).
const DIGITS: [(u32, u32); 10] = [(0x29, 0x0b), (0x21, 0x02), (0x40, 0x03), (0x23, 0x04), (0x24, 0x05), (0x25, 0x06), (0x5e, 0x07), (0x26, 0x08), (0x2a, 0x09), (0x28, 0x0a)];

/// Punctuation keys: (plain, shifted, scancode).
const PUNCT: [(char, char, u32); 11] = [
    ('\'', '"', 0x28),
    (',', '<', 0x33),
    ('-', '_', 0x0c),
    ('.', '>', 0x34),
    ('/', '?', 0x35),
    (';', ':', 0x27),
    ('=', '+', 0x0d),
    ('[', '{', 0x1a),
    ('\\', '|', 0x2b),
    (']', '}', 0x1b),
    ('`', '~', 0x29),
];

/// The keysym and scancode of a Raven key; `shift` picks the shifted symbol of a printable key (US layout).
pub fn map(key: RKey, shift: bool) -> Option<(u32, u32)> {
    if (R_KEY_A..=R_KEY_Z).contains(&key) {
        let i = (key - R_KEY_A) as u32;
        let base = if shift { 'A' } else { 'a' } as u32;
        return Some((base + i, LETTERS[i as usize]));
    }
    if (R_KEY_0..=R_KEY_9).contains(&key) {
        let i = (key - R_KEY_0) as usize;
        let (shifted, sc) = DIGITS[i];
        return Some((if shift { shifted } else { '0' as u32 + i as u32 }, sc));
    }
    if (R_KEY_F1..=R_KEY_F12).contains(&key) {
        let i = (key - R_KEY_F1) as u32;
        let sc = if i < 10 { 0x3b + i } else { 0x57 + (i - 10) };
        return Some((0xffbe + i, sc));
    }
    let punct = |plain: char| PUNCT.iter().find(|p| p.0 == plain).map(|p| (if shift { p.1 } else { p.0 } as u32, p.2));
    match key {
        R_KEY_SPACE => Some((0x20, 0x39)),
        R_KEY_APOSTROPHE => punct('\''),
        R_KEY_COMMA => punct(','),
        R_KEY_MINUS => punct('-'),
        R_KEY_PERIOD => punct('.'),
        R_KEY_SLASH => punct('/'),
        R_KEY_SEMICOLON => punct(';'),
        R_KEY_EQUAL => punct('='),
        R_KEY_LEFT_BRACKET => punct('['),
        R_KEY_BACKSLASH => punct('\\'),
        R_KEY_RIGHT_BRACKET => punct(']'),
        R_KEY_GRAVE => punct('`'),
        R_KEY_ESCAPE => Some((0xff1b, 0x01)),
        R_KEY_ENTER => Some((0xff0d, 0x1c)),
        R_KEY_TAB => Some((0xff09, 0x0f)),
        R_KEY_BACKSPACE => Some((0xff08, 0x0e)),
        R_KEY_INSERT => Some((0xff63, 0xd2)),
        R_KEY_DELETE => Some((XK_DELETE, 0xd3)),
        R_KEY_RIGHT => Some((0xff53, 0xcd)),
        R_KEY_LEFT => Some((0xff51, 0xcb)),
        R_KEY_DOWN => Some((0xff54, 0xd0)),
        R_KEY_UP => Some((0xff52, 0xc8)),
        R_KEY_PAGE_UP => Some((0xff55, 0xc9)),
        R_KEY_PAGE_DOWN => Some((0xff56, 0xd1)),
        R_KEY_HOME => Some((0xff50, 0xc7)),
        R_KEY_END => Some((0xff57, 0xcf)),
        R_KEY_CAPS_LOCK => Some((0xffe5, 0x3a)),
        R_KEY_PRINT_SCREEN => Some((0xff61, 0xb7)),
        R_KEY_PAUSE => Some((0xff13, 0xc6)),
        R_KEY_KP_0 => Some((0xffb0, 0x52)),
        R_KEY_KP_1 => Some((0xffb1, 0x4f)),
        R_KEY_KP_2 => Some((0xffb2, 0x50)),
        R_KEY_KP_3 => Some((0xffb3, 0x51)),
        R_KEY_KP_4 => Some((0xffb4, 0x4b)),
        R_KEY_KP_5 => Some((0xffb5, 0x4c)),
        R_KEY_KP_6 => Some((0xffb6, 0x4d)),
        R_KEY_KP_7 => Some((0xffb7, 0x47)),
        R_KEY_KP_8 => Some((0xffb8, 0x48)),
        R_KEY_KP_9 => Some((0xffb9, 0x49)),
        R_KEY_KP_DECIMAL => Some((0xffae, 0x53)),
        R_KEY_KP_DIVIDE => Some((0xffaf, 0xb5)),
        R_KEY_KP_MULTIPLY => Some((0xffaa, 0x37)),
        R_KEY_KP_SUBTRACT => Some((0xffad, 0x4a)),
        R_KEY_KP_ADD => Some((0xffab, 0x4e)),
        R_KEY_KP_ENTER => Some((0xff8d, 0x9c)),
        R_KEY_LEFT_SHIFT => Some((XK_SHIFT_L, SC_SHIFT_L)),
        R_KEY_LEFT_CTRL => Some((XK_CONTROL_L, 0x1d)),
        R_KEY_LEFT_ALT => Some((XK_ALT_L, 0x38)),
        R_KEY_LEFT_SUPER => Some((0xffeb, 0xdb)),
        R_KEY_RIGHT_SHIFT => Some((0xffe2, 0x36)),
        R_KEY_RIGHT_CTRL => Some((0xffe4, 0x9d)),
        R_KEY_RIGHT_ALT => Some((0xffea, 0xb8)),
        R_KEY_RIGHT_SUPER => Some((0xffec, 0xdc)),
        R_KEY_MENU => Some((0xff67, 0xdd)),
        _ => None,
    }
}

/// The keysym of a typed character that has no key of its own: Latin-1 as is, the rest as Unicode keysyms.
pub fn keysym_for_char(c: char) -> u32 {
    let u = c as u32;
    match c {
        '\n' | '\r' => 0xff0d,
        '\t' => 0xff09,
        '\u{8}' => 0xff08,
        _ if (0x20..0x7f).contains(&u) || (0xa0..=0xff).contains(&u) => u,
        _ => 0x0100_0000 | u,
    }
}

/// The US-layout key of an ASCII character: (keysym, scancode, shift needed).
fn ascii_key(c: char) -> Option<(u32, u32, bool)> {
    let b = c as u32;
    if c.is_ascii_lowercase() {
        return Some((b, LETTERS[(b - 'a' as u32) as usize], false));
    }
    if c.is_ascii_uppercase() {
        return Some((b, LETTERS[(b - 'A' as u32) as usize], true));
    }
    if c.is_ascii_digit() {
        return Some((b, DIGITS[(b - '0' as u32) as usize].1, false));
    }
    if let Some((_, sc)) = DIGITS.iter().find(|d| d.0 == b) {
        return Some((b, *sc, true));
    }
    for (plain, shifted, sc) in PUNCT {
        if c == plain {
            return Some((b, sc, false));
        }
        if c == shifted {
            return Some((b, sc, true));
        }
    }
    match c {
        ' ' => Some((0x20, 0x39, false)),
        '\n' | '\r' => Some((0xff0d, 0x1c, false)),
        '\t' => Some((0xff09, 0x0f, false)),
        _ => None,
    }
}

/// The keys that type `text` ("Type the clipboard"): ASCII with its US scancode and whether Shift is needed, the
/// rest as keysyms only (scancode 0). "\r\n" is one Return.
pub fn type_text(text: &str) -> Vec<(u32, u32, bool)> {
    text.replace("\r\n", "\n").chars().map(|c| ascii_key(c).unwrap_or((keysym_for_char(c), 0, false))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(map(R_KEY_A, false), Some((0x61, 0x1e)));
        assert_eq!(map(R_KEY_Z, true), Some((0x5a, 0x2c)));
        assert_eq!(map(R_KEY_1, true), Some((0x21, 0x02)));
        assert_eq!(map(R_KEY_0, false), Some((0x30, 0x0b)));
        assert_eq!(map(R_KEY_APOSTROPHE, true), Some((0x22, 0x28)));
        assert_eq!(map(R_KEY_SLASH, false), Some((0x2f, 0x35)));
        assert_eq!(map(R_KEY_F1, false), Some((0xffbe, 0x3b)));
        assert_eq!(map(R_KEY_F10, false), Some((0xffc7, 0x44)));
        assert_eq!(map(R_KEY_F11, false), Some((0xffc8, 0x57)));
        assert_eq!(map(R_KEY_F12, false), Some((0xffc9, 0x58)));
        assert_eq!(map(R_KEY_RIGHT_CTRL, false), Some((0xffe4, 0x9d)));
        assert_eq!(map(R_KEY_UP, false), Some((0xff52, 0xc8)));
        assert_eq!(map(R_KEY_KP_ENTER, false), Some((0xff8d, 0x9c)));
        assert_eq!(map(R_KEY_UNKNOWN, false), None);
        for k in [R_KEY_SPACE, R_KEY_GRAVE, R_KEY_ESCAPE, R_KEY_MENU, R_KEY_KP_ADD, R_KEY_PAUSE, R_KEY_PRINT_SCREEN, R_KEY_CAPS_LOCK, R_KEY_RIGHT_SUPER] {
            assert!(map(k, false).is_some(), "{k}");
        }
        assert_eq!(CTRL_ALT_DEL[2], (0xffff, 0xd3));
    }

    #[test]
    fn text() {
        assert_eq!(keysym_for_char('é'), 0xe9);
        assert_eq!(keysym_for_char('€'), 0x0100_20ac);
        let t = type_text("aA!\r\n€");
        assert_eq!(t[0], (0x61, 0x1e, false));
        assert_eq!(t[1], (0x41, 0x1e, true));
        assert_eq!(t[2], (0x21, 0x02, true));
        assert_eq!(t[3], (0xff0d, 0x1c, false));
        assert_eq!(t[4], (0x0100_20ac, 0, false));
        assert_eq!(t.len(), 5);
        assert_eq!(type_text("~")[0], (0x7e, 0x29, true));
    }
}
