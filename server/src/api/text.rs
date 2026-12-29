//! Token text is hostile input: what may be shown of it.

const MAX_TEXT_CHARS: usize = 32;

/// Token text is hostile: drops everything invisible or able to reorder the text around it.
pub(super) fn clean(text: &str) -> String {
    let invisible = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
                | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
                | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e0fff}')
    };
    let text: String = text.chars().filter(|c| !invisible(*c)).collect();
    text.trim().chars().take(MAX_TEXT_CHARS).collect::<String>().trim_end().to_string()
}

/// Cleaned text, or the start of the address when nothing readable is left.
pub(super) fn clean_or_address(text: &str, address: &str) -> String {
    let text = clean(text);
    if text.is_empty() { address.chars().take(10).collect() } else { text }
}
