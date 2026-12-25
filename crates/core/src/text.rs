//! Cleaning of text that comes from a server before it is shown.

/// Removes control characters and limits the length. Line breaks stay.
pub(crate) fn clean(text: &str, max_chars: usize) -> String {
    text.chars()
        .filter(|c| *c == '\n' || !(c.is_control() || is_bidi_control(*c)))
        .take(max_chars)
        .collect()
}

/// Whether a text is a single line without control characters.
pub(crate) fn is_plain(text: &str) -> bool {
    !text.chars().any(|c| c.is_control() || is_bidi_control(c))
}

/// Characters that reorder text and could make a prompt read differently.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    #[test]
    fn removes_control_characters_and_limits_length() {
        assert_eq!(
            super::clean("a\x1b[31m\r\nb\u{202e}c\u{9b}", 100),
            "a[31m\nbc"
        );
        assert_eq!(super::clean("abcdef", 3), "abc");
    }
}
