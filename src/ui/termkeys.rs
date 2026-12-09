//! Turning crossterm key and mouse events back into the bytes an xterm sends,
//! for the program on the other side of a session's PTY.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

/// xterm modifier parameter: 1 + shift(1) + alt(2) + ctrl(4).
fn modparam(m: KeyModifiers) -> u8 {
    1 + u8::from(m.contains(KeyModifiers::SHIFT))
        + 2 * u8::from(m.contains(KeyModifiers::ALT))
        + 4 * u8::from(m.contains(KeyModifiers::CONTROL))
}

/// Bytes for a key, or `None` for keys a terminal does not send.
/// `app_cursor`: DECCKM, arrows send `ESC O x` instead of `ESC [ x`.
pub fn encode_key(k: KeyEvent, app_cursor: bool) -> Option<Vec<u8>> {
    let m = k.modifiers;
    let ctrl = m.contains(KeyModifiers::CONTROL);
    let alt = m.contains(KeyModifiers::ALT);
    let mp = modparam(m);
    let csi_letter = |c: char| -> Vec<u8> {
        if mp > 1 {
            format!("\x1b[1;{mp}{c}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{c}").into_bytes()
        } else {
            format!("\x1b[{c}").into_bytes()
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        if mp > 1 {
            format!("\x1b[{n};{mp}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };
    let mut out = match k.code {
        KeyCode::Char(c) => {
            let mut b = Vec::new();
            if alt {
                b.push(0x1b);
            }
            if ctrl {
                let l = super::keys::latin(c).to_ascii_lowercase();
                let code = match l {
                    'a'..='z' => l as u8 - b'a' + 1,
                    '@' | ' ' | '2' => 0,
                    '[' | '3' => 0x1b,
                    '\\' | '4' => 0x1c,
                    ']' | '5' => 0x1d,
                    '^' | '6' => 0x1e,
                    '_' | '-' | '7' => 0x1f,
                    '?' | '8' => 0x7f,
                    _ => {
                        let mut s = [0u8; 4];
                        b.extend_from_slice(c.encode_utf8(&mut s).as_bytes());
                        return Some(b);
                    }
                };
                b.push(code);
            } else {
                let mut s = [0u8; 4];
                b.extend_from_slice(c.encode_utf8(&mut s).as_bytes());
            }
            return Some(b);
        }
        KeyCode::Enter => b"\r".to_vec(),
        KeyCode::Tab => b"\t".to_vec(),
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Backspace => {
            if ctrl {
                b"\x08".to_vec()
            } else {
                b"\x7f".to_vec()
            }
        }
        KeyCode::Esc => b"\x1b".to_vec(),
        KeyCode::Up => csi_letter('A'),
        KeyCode::Down => csi_letter('B'),
        KeyCode::Right => csi_letter('C'),
        KeyCode::Left => csi_letter('D'),
        KeyCode::Home => csi_letter('H'),
        KeyCode::End => csi_letter('F'),
        KeyCode::Insert => tilde(2),
        KeyCode::Delete => tilde(3),
        KeyCode::PageUp => tilde(5),
        KeyCode::PageDown => tilde(6),
        KeyCode::F(n @ 1..=4) => {
            let c = (b'P' + n - 1) as char;
            if mp > 1 {
                format!("\x1b[1;{mp}{c}").into_bytes()
            } else {
                format!("\x1bO{c}").into_bytes()
            }
        }
        KeyCode::F(n @ 5..=12) => tilde([15, 17, 18, 19, 20, 21, 23, 24][(n - 5) as usize]),
        _ => return None,
    };
    // Alt with a non-character key: the modifier parameter already says so,
    // except for the single-byte ones.
    if alt
        && matches!(
            k.code,
            KeyCode::Enter | KeyCode::Tab | KeyCode::Backspace | KeyCode::Esc
        )
    {
        out.insert(0, 0x1b);
    }
    Some(out)
}

/// Text pasted into a session; wrapped when the remote program asked for bracketed paste.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    // Terminals send CR for newlines on paste.
    let body = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        // A pasted end marker must not end the paste early.
        let body = body.replace("\x1b[201~", "");
        format!("\x1b[200~{body}\x1b[201~").into_bytes()
    } else {
        body.into_bytes()
    }
}

/// A mouse event at `(col, row)` inside the remote screen (0-based), in the
/// encoding the remote program asked for. `None` when it wants no such events.
pub fn encode_mouse(
    m: &MouseEvent,
    col: u16,
    row: u16,
    mode: vt100::MouseProtocolMode,
    encoding: vt100::MouseProtocolEncoding,
) -> Option<Vec<u8>> {
    use vt100::MouseProtocolMode as M;
    let button = |b: MouseButton| match b {
        MouseButton::Left => 0u8,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let (mut code, release) = match m.kind {
        MouseEventKind::Down(b) => (button(b), false),
        MouseEventKind::Up(b) => {
            if mode == M::Press {
                return None;
            }
            (button(b), true)
        }
        MouseEventKind::Drag(b) => {
            if !matches!(mode, M::ButtonMotion | M::AnyMotion) {
                return None;
            }
            (button(b) + 32, false)
        }
        MouseEventKind::Moved => {
            if mode != M::AnyMotion {
                return None;
            }
            (35, false)
        }
        MouseEventKind::ScrollUp => (64, false),
        MouseEventKind::ScrollDown => (65, false),
        _ => return None,
    };
    if mode == M::None {
        return None;
    }
    if m.modifiers.contains(KeyModifiers::ALT) {
        code += 8;
    }
    if m.modifiers.contains(KeyModifiers::CONTROL) {
        code += 16;
    }
    let (x, y) = (col + 1, row + 1);
    Some(match encoding {
        vt100::MouseProtocolEncoding::Sgr => {
            format!("\x1b[<{code};{x};{y}{}", if release { 'm' } else { 'M' }).into_bytes()
        }
        _ => {
            if x > 222 || y > 222 {
                return None;
            }
            let c = if release { 3 } else { code };
            vec![0x1b, b'[', b'M', 32 + c, 32 + x as u8, 32 + y as u8]
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(code: KeyCode, m: KeyModifiers) -> Vec<u8> {
        encode_key(KeyEvent::new(code, m), false).unwrap()
    }

    #[test]
    fn keys_like_xterm() {
        let n = KeyModifiers::NONE;
        assert_eq!(k(KeyCode::Char('ж'), n), "ж".as_bytes());
        assert_eq!(k(KeyCode::Char('c'), KeyModifiers::CONTROL), b"\x03");
        // Ctrl+С in the Russian layout is still ^C.
        assert_eq!(k(KeyCode::Char('с'), KeyModifiers::CONTROL), b"\x03");
        assert_eq!(k(KeyCode::Char('x'), KeyModifiers::ALT), b"\x1bx");
        assert_eq!(k(KeyCode::Up, n), b"\x1b[A");
        assert_eq!(encode_key(KeyEvent::new(KeyCode::Up, n), true).unwrap(), b"\x1bOA");
        assert_eq!(k(KeyCode::Right, KeyModifiers::CONTROL), b"\x1b[1;5C");
        assert_eq!(k(KeyCode::F(1), n), b"\x1bOP");
        assert_eq!(k(KeyCode::F(10), n), b"\x1b[21~");
        assert_eq!(k(KeyCode::Delete, KeyModifiers::SHIFT), b"\x1b[3;2~");
        assert_eq!(k(KeyCode::Backspace, n), b"\x7f");
        assert_eq!(k(KeyCode::Enter, n), b"\r");
    }

    #[test]
    fn paste_is_bracketed_on_request() {
        assert_eq!(encode_paste("a\nb", false), b"a\rb");
        assert_eq!(encode_paste("x\x1b[201~y", true), b"\x1b[200~xy\x1b[201~");
    }

    #[test]
    fn mouse_sgr_and_default() {
        use vt100::{MouseProtocolEncoding as E, MouseProtocolMode as M};
        let ev = |kind| MouseEvent {
            kind,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        let down = ev(MouseEventKind::Down(MouseButton::Left));
        assert_eq!(
            encode_mouse(&down, 4, 2, M::PressRelease, E::Sgr).unwrap(),
            b"\x1b[<0;5;3M"
        );
        assert_eq!(
            encode_mouse(&down, 0, 0, M::Press, E::Default).unwrap(),
            [0x1b, b'[', b'M', 32, 33, 33]
        );
        assert!(encode_mouse(&down, 0, 0, M::None, E::Sgr).is_none());
        let up = ev(MouseEventKind::Up(MouseButton::Left));
        assert_eq!(
            encode_mouse(&up, 4, 2, M::PressRelease, E::Sgr).unwrap(),
            b"\x1b[<0;5;3m"
        );
        assert_eq!(
            encode_mouse(&ev(MouseEventKind::ScrollDown), 0, 0, M::Press, E::Sgr).unwrap(),
            b"\x1b[<65;1;1M"
        );
    }
}
