//! Converts crossterm key events to the bytes that a terminal program expects.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Returns the bytes for a key. `app_cursor` is the DECCKM mode of the target
/// screen (arrows send `ESC O A` and not `ESC [ A`).
pub fn key_to_bytes(key: &KeyEvent, app_cursor: bool) -> Option<Vec<u8>> {
    let m = key.modifiers;
    let ctrl = m.contains(KeyModifiers::CONTROL);
    let alt = m.contains(KeyModifiers::ALT);
    let shift = m.contains(KeyModifiers::SHIFT);
    // The xterm modifier parameter: 1 + shift(1) + alt(2) + ctrl(4).
    let param = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;

    let bytes: Vec<u8> = match key.code {
        KeyCode::Char(c) => {
            // AltGr gives Ctrl+Alt on Windows. Send the character as it is.
            if ctrl && alt && !c.is_ascii_alphabetic() {
                return Some(utf8(c));
            }
            let mut out = Vec::new();
            if alt {
                out.push(0x1b);
            }
            if ctrl {
                match ctrl_byte(c) {
                    Some(b) => out.push(b),
                    None => out.extend(utf8(c)),
                }
            } else {
                out.extend(utf8(c));
            }
            out
        }
        KeyCode::Enter => {
            if alt || shift { b"\x1b\r".to_vec() } else { b"\r".to_vec() }
        }
        KeyCode::Tab => {
            if shift { b"\x1b[Z".to_vec() } else { b"\t".to_vec() }
        }
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Backspace => {
            let b = if ctrl { 0x08 } else { 0x7f };
            if alt { vec![0x1b, b] } else { vec![b] }
        }
        KeyCode::Esc => vec![0x1b],
        KeyCode::Up => cursor(b'A', param, app_cursor),
        KeyCode::Down => cursor(b'B', param, app_cursor),
        KeyCode::Right => cursor(b'C', param, app_cursor),
        KeyCode::Left => cursor(b'D', param, app_cursor),
        KeyCode::Home => cursor(b'H', param, app_cursor),
        KeyCode::End => cursor(b'F', param, app_cursor),
        KeyCode::Insert => tilde(2, param),
        KeyCode::Delete => tilde(3, param),
        KeyCode::PageUp => tilde(5, param),
        KeyCode::PageDown => tilde(6, param),
        KeyCode::F(n) => function_key(n, param)?,
        _ => return None,
    };
    Some(bytes)
}

fn utf8(c: char) -> Vec<u8> {
    let mut b = [0u8; 4];
    c.encode_utf8(&mut b).as_bytes().to_vec()
}

/// Returns the control byte for Ctrl+<c>, for example 0x01 for Ctrl+A.
pub fn ctrl_byte(c: char) -> Option<u8> {
    match c.to_ascii_lowercase() {
        l @ 'a'..='z' => Some(l as u8 - b'a' + 1),
        ' ' | '@' | '2' => Some(0),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '-' | '7' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

fn cursor(code: u8, param: u8, app_cursor: bool) -> Vec<u8> {
    if param > 1 {
        format!("\x1b[1;{}{}", param, code as char).into_bytes()
    } else if app_cursor {
        vec![0x1b, b'O', code]
    } else {
        vec![0x1b, b'[', code]
    }
}

fn tilde(n: u8, param: u8) -> Vec<u8> {
    if param > 1 { format!("\x1b[{n};{param}~").into_bytes() } else { format!("\x1b[{n}~").into_bytes() }
}

fn function_key(n: u8, param: u8) -> Option<Vec<u8>> {
    let ss3 = |c: u8| {
        if param > 1 { format!("\x1b[1;{}{}", param, c as char).into_bytes() } else { vec![0x1b, b'O', c] }
    };
    Some(match n {
        1 => ss3(b'P'),
        2 => ss3(b'Q'),
        3 => ss3(b'R'),
        4 => ss3(b'S'),
        5 => tilde(15, param),
        6 => tilde(17, param),
        7 => tilde(18, param),
        8 => tilde(19, param),
        9 => tilde(20, param),
        10 => tilde(21, param),
        11 => tilde(23, param),
        12 => tilde(24, param),
        _ => return None,
    })
}

/// Returns the bytes for pasted text.
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        let mut v = b"\x1b[200~".to_vec();
        v.extend_from_slice(text.as_bytes());
        v.extend_from_slice(b"\x1b[201~");
        v
    } else {
        text.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(code: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, m)
    }

    #[test]
    fn plain_and_control_chars() {
        assert_eq!(key_to_bytes(&k(KeyCode::Char('x'), KeyModifiers::NONE), false).unwrap(), b"x");
        assert_eq!(key_to_bytes(&k(KeyCode::Char('c'), KeyModifiers::CONTROL), false).unwrap(), [3]);
        assert_eq!(key_to_bytes(&k(KeyCode::Char('A'), KeyModifiers::CONTROL), false).unwrap(), [1]);
        assert_eq!(key_to_bytes(&k(KeyCode::Char('b'), KeyModifiers::ALT), false).unwrap(), b"\x1bb");
        assert_eq!(key_to_bytes(&k(KeyCode::Char('é'), KeyModifiers::NONE), false).unwrap(), "é".as_bytes());
    }

    #[test]
    fn altgr_chars_pass_through() {
        let m = KeyModifiers::CONTROL | KeyModifiers::ALT;
        assert_eq!(key_to_bytes(&k(KeyCode::Char('@'), m), false).unwrap(), b"@");
    }

    #[test]
    fn arrows_follow_cursor_mode_and_modifiers() {
        let up = k(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(key_to_bytes(&up, false).unwrap(), b"\x1b[A");
        assert_eq!(key_to_bytes(&up, true).unwrap(), b"\x1bOA");
        let cup = k(KeyCode::Up, KeyModifiers::CONTROL);
        assert_eq!(key_to_bytes(&cup, true).unwrap(), b"\x1b[1;5A");
    }

    #[test]
    fn special_keys() {
        assert_eq!(key_to_bytes(&k(KeyCode::Enter, KeyModifiers::NONE), false).unwrap(), b"\r");
        assert_eq!(key_to_bytes(&k(KeyCode::Enter, KeyModifiers::SHIFT), false).unwrap(), b"\x1b\r");
        assert_eq!(key_to_bytes(&k(KeyCode::Backspace, KeyModifiers::NONE), false).unwrap(), [0x7f]);
        assert_eq!(key_to_bytes(&k(KeyCode::Delete, KeyModifiers::NONE), false).unwrap(), b"\x1b[3~");
        assert_eq!(key_to_bytes(&k(KeyCode::F(5), KeyModifiers::NONE), false).unwrap(), b"\x1b[15~");
        assert_eq!(key_to_bytes(&k(KeyCode::F(1), KeyModifiers::NONE), false).unwrap(), b"\x1bOP");
        assert_eq!(key_to_bytes(&k(KeyCode::BackTab, KeyModifiers::SHIFT), false).unwrap(), b"\x1b[Z");
    }

    #[test]
    fn paste_wraps_when_bracketed() {
        assert_eq!(paste_bytes("a\nb", true), b"\x1b[200~a\rb\x1b[201~");
        assert_eq!(paste_bytes("a\r\nb", false), b"a\rb");
    }
}
