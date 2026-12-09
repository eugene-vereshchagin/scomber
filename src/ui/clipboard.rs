//! System clipboard: arboard (X11/Wayland) with an OSC 52 fallback for
//! sessions without a display (e.g. Scomber itself running over ssh).

use std::io::Write;

pub trait Clipboard {
    fn set(&mut self, text: &str) -> Result<(), String>;
    /// The regular clipboard (Ctrl+V).
    fn get(&mut self) -> Option<String>;
    /// The X11/Wayland primary selection (middle click).
    fn get_primary(&mut self) -> Option<String>;
}

pub struct SystemClipboard {
    // Must live as long as the app: on X11 the owner serves the content.
    inner: Option<arboard::Clipboard>,
}

impl SystemClipboard {
    pub fn new() -> Self {
        Self {
            inner: arboard::Clipboard::new().ok(),
        }
    }
}

impl Default for SystemClipboard {
    fn default() -> Self {
        Self::new()
    }
}

impl Clipboard for SystemClipboard {
    fn set(&mut self, text: &str) -> Result<(), String> {
        if let Some(cb) = self.inner.as_mut()
            && cb.set_text(text.to_string()).is_ok()
        {
            return Ok(());
        }
        osc52(text).map_err(|e| tf!("буфер обмена недоступен: {e}", "clipboard unavailable: {e}"))
    }

    fn get(&mut self) -> Option<String> {
        self.inner.as_mut()?.get_text().ok()
    }

    fn get_primary(&mut self) -> Option<String> {
        use arboard::{GetExtLinux, LinuxClipboardKind};
        self.inner
            .as_mut()?
            .get()
            .clipboard(LinuxClipboardKind::Primary)
            .text()
            .ok()
    }
}

/// Ask the terminal to put `text` into its clipboard.
fn osc52(text: &str) -> std::io::Result<()> {
    let mut out = std::io::stdout();
    write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()))?;
    out.flush()
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

/// In-memory clipboard for tests.
#[derive(Default)]
pub struct MemoryClipboard {
    pub text: Option<String>,
    pub primary: Option<String>,
}

impl Clipboard for MemoryClipboard {
    fn set(&mut self, text: &str) -> Result<(), String> {
        self.text = Some(text.to_string());
        Ok(())
    }
    fn get(&mut self) -> Option<String> {
        self.text.clone()
    }
    fn get_primary(&mut self) -> Option<String> {
        self.primary.clone()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_reference() {
        for (input, out) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("тунец", "0YLRg9C90LXRhg=="),
        ] {
            assert_eq!(super::base64(input.as_bytes()), out);
        }
    }
}
