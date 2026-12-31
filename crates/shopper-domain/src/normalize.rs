//! Deterministic text normalization used for local matching and ranking.
//! The original text is always preserved for display; normalization is only
//! for comparison.

use unicode_normalization::UnicodeNormalization;

/// A character that is not seen, or that turns the order of the writing. A
/// program reads it and a person does not: it can carry orders to an agent,
/// break a telephone in two or make two names of one.
pub fn is_unseen(c: char) -> bool {
    matches!(c,
        '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{115f}' | '\u{1160}' | '\u{180e}'
        | '\u{3164}' | '\u{feff}' | '\u{ffa0}'
        | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}'
        | '\u{fff9}'..='\u{fffb}'
        | '\u{e0000}'..='\u{e0fff}')
}

/// Case-folded, accent-stripped, whitespace-collapsed form of a text.
pub fn matching_key(text: &str) -> String {
    let decomposed: String = text.nfkd().collect();
    let mut out = String::with_capacity(decomposed.len());
    let mut last_space = true;
    for ch in decomposed.chars() {
        if unicode_normalization::char::is_combining_mark(ch) || is_unseen(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        last_space = false;
        for lower in ch.to_lowercase() {
            out.push(lower);
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Splits a normalized text into distinct non-empty terms in input order.
pub fn terms(text: &str) -> Vec<String> {
    let key = matching_key(text);
    let mut seen = Vec::new();
    for part in key.split(' ') {
        if !part.is_empty() && !seen.iter().any(|t: &String| t == part) {
            seen.push(part.to_owned());
        }
    }
    seen
}

/// Removes control characters (except newline and tab) and the ones nobody
/// sees, and truncates to at most `max_chars` characters, never splitting a code point.
pub fn sanitize_text(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if out.chars().count() >= max_chars {
            break;
        }
        if ch == '\n' || ch == '\t' || !(ch.is_control() || is_unseen(ch)) {
            out.push(ch);
        }
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_case_accents_and_spaces() {
        assert_eq!(matching_key("  SNES  Original  "), "snes original");
        assert_eq!(matching_key("Sucata Eletrônica"), "sucata eletronica");
        assert_eq!(matching_key("AÇÃO\tRápida"), "acao rapida");
    }

    #[test]
    fn terms_are_distinct_and_ordered() {
        assert_eq!(terms("Snes original snes"), vec!["snes", "original"]);
        assert!(terms("   ").is_empty());
    }

    #[test]
    fn sanitize_removes_controls_and_truncates() {
        assert_eq!(sanitize_text("  a\u{0000}b\nc\t ", 100), "ab\nc");
        assert_eq!(sanitize_text("abcdef", 3), "abc");
        assert_eq!(sanitize_text("ação", 2), "aç");
    }

    #[test]
    fn what_nobody_sees_does_not_stay_in_a_text_nor_makes_another_name() {
        // Letters of the block of tags: a program reads "pay", a person nothing.
        let orders = "SNES\u{e0070}\u{e0061}\u{e0079} usado";
        assert_eq!(sanitize_text(orders, 100), "SNES usado");
        assert_eq!(sanitize_text("a\u{202e}b\u{200b}c", 3), "abc");
        assert_eq!(matching_key("Ana\u{200b} Usa\u{00ad}dos"), "ana usados");
        assert_eq!(sanitize_text("Ótimo ❤\u{fe0f}", 100), "Ótimo ❤\u{fe0f}");
    }
}
