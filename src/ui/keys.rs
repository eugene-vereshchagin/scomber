//! Key helpers: hotkeys must work in the Russian layout too (Alt+Ф = Alt+F).

/// ЙЦУКЕН → QWERTY by key position, lower case.
pub fn latin(c: char) -> char {
    const RU: &str = "йцукенгшщзхъфывапролджэячсмитьбюё"; // i18n: data (keyboard layout)
    const EN: &str = "qwertyuiop[]asdfghjkl;'zxcvbnm,.`";
    let lower = c.to_lowercase().next().unwrap_or(c);
    RU.chars()
        .position(|r| r == lower)
        .and_then(|i| EN.chars().nth(i))
        .unwrap_or(lower)
}

#[cfg(test)]
mod tests {
    #[test]
    fn russian_layout_maps_by_position() {
        assert_eq!(super::latin('ф'), 'a');
        assert_eq!(super::latin('Ч'), 'x');
        assert_eq!(super::latin('а'), 'f');
        assert_eq!(super::latin('x'), 'x');
    }
}
