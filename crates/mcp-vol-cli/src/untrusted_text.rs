//! Making text that came from an audited server safe to print.
//!
//! Server stderr and HTTP error bodies are attacker-controlled when the server is untrusted.
//! Printed as-is, they could inject terminal escape sequences or GitHub Actions workflow
//! commands (`::add-mask::`, `::warning::`, `::set-output::`), which the runner only honours at
//! the start of a line.

/// Escapes control characters (except tab) and prefixes every line with `| `, so no line of
/// server text can start a workflow command or carry a terminal escape sequence.
pub fn quote_server_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    for (i, line) in text.lines().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str("  | ");
        for ch in line.chars() {
            if ch.is_control() && ch != '\t' {
                out.push_str(&format!("\\u{{{:x}}}", ch as u32));
            } else {
                out.push(ch);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::quote_server_text;

    #[test]
    fn workflow_commands_and_escape_sequences_are_neutralised() {
        let quoted = quote_server_text("boom\n::add-mask::x\r::warning::y\n\u{1b}[31mred");
        for line in quoted.lines() {
            assert!(line.starts_with("  | "), "{line}");
            assert!(!line.trim_start().starts_with("::"), "{line}");
        }
        assert!(!quoted.contains('\u{1b}'));
        assert!(!quoted.contains('\r'));
        assert!(quoted.contains("\\u{1b}[31mred"));
    }

    #[test]
    fn plain_text_is_kept_readable() {
        assert_eq!(quote_server_text("error: bad\ttab"), "  | error: bad\ttab");
    }
}
