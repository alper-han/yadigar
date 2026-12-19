//! Small language-agnostic syntax highlighter producing Pango markup.

use gtk::glib;

const MAX_CHARS: usize = 40_000;
// GtkTextBuffer applies each span on the UI thread. Dense arrays can have
// thousands of spans even within the character limit. Keep the rest readable.
const MAX_SPANS: usize = 512;

const KEYWORDS: &[&str] = &[
    "fn",
    "let",
    "mut",
    "const",
    "var",
    "def",
    "class",
    "struct",
    "enum",
    "impl",
    "trait",
    "pub",
    "use",
    "mod",
    "import",
    "from",
    "export",
    "return",
    "if",
    "else",
    "elif",
    "for",
    "while",
    "loop",
    "match",
    "switch",
    "case",
    "break",
    "continue",
    "function",
    "async",
    "await",
    "try",
    "catch",
    "except",
    "finally",
    "throw",
    "raise",
    "new",
    "static",
    "void",
    "int",
    "float",
    "double",
    "bool",
    "string",
    "true",
    "false",
    "null",
    "None",
    "nil",
    "self",
    "this",
    "in",
    "of",
    "as",
    "type",
    "interface",
    "package",
    "func",
    "defer",
    "where",
    "with",
    "yield",
    "lambda",
];

#[derive(Clone, Copy)]
enum Tok {
    Keyword,
    Str,
    Comment,
    Number,
}

fn color(tok: Tok, dark: bool) -> &'static str {
    match (tok, dark) {
        (Tok::Keyword, true) => "#cba6f7",
        (Tok::Keyword, false) => "#8839ef",
        (Tok::Str, true) => "#a6e3a1",
        (Tok::Str, false) => "#40a02b",
        (Tok::Comment, true) => "#7f849c",
        (Tok::Comment, false) => "#8c8fa1",
        (Tok::Number, true) => "#fab387",
        (Tok::Number, false) => "#fe640b",
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn push(out: &mut String, text: &str, tok: Option<Tok>, dark: bool) {
    if text.is_empty() {
        return;
    }
    let escaped = glib::markup_escape_text(text);
    match tok {
        Some(tok) => {
            out.push_str("<span foreground=\"");
            out.push_str(color(tok, dark));
            out.push_str("\">");
            out.push_str(&escaped);
            out.push_str("</span>");
        }
        None => out.push_str(&escaped),
    }
}

/// Bound work before choosing the plain or highlighted code layout.
pub fn prefix(code: &str) -> &str {
    if code.len() <= MAX_CHARS {
        return code;
    }
    code.char_indices()
        .nth(MAX_CHARS)
        .map_or(code, |(i, _)| &code[..i])
}

pub fn markup(code: &str, dark: bool) -> String {
    let mut out = String::with_capacity(code.len() * 2);
    let mut plain_start = 0;
    let mut i = 0;
    let bytes = code.as_bytes();
    let mut line_start = true;
    let mut spans = 0;
    while i < code.len() && spans < MAX_SPANS {
        let rest = &code[i..];
        let c = rest.chars().next().unwrap_or(' ');
        let prev_word = code[..i].chars().next_back().is_some_and(is_word);
        let (tok, len) = if rest.starts_with("//")
            || (c == '#' && (line_start || code[..i].ends_with(char::is_whitespace)))
        {
            (Some(Tok::Comment), rest.find('\n').unwrap_or(rest.len()))
        } else if rest.starts_with("/*") {
            (
                Some(Tok::Comment),
                rest.strip_prefix("/*")
                    .and_then(|r| r.find("*/"))
                    .map_or(rest.len(), |e| e + 4),
            )
        } else if matches!(c, '"' | '\'' | '`') {
            let mut j = 1;
            while j < rest.len() {
                match bytes[i + j] {
                    b'\\' => j += 2,
                    b if b == c as u8 => {
                        j += 1;
                        break;
                    }
                    b'\n' if c != '`' => break,
                    _ => j += 1,
                }
            }
            let mut end = j.min(rest.len());
            while !rest.is_char_boundary(end) {
                end += 1;
            }
            (Some(Tok::Str), end)
        } else if c.is_ascii_digit() && !prev_word {
            let end = rest
                .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '.' || ch == '_'))
                .unwrap_or(rest.len());
            (Some(Tok::Number), end)
        } else if is_word(c) && !prev_word {
            let end = rest.find(|ch: char| !is_word(ch)).unwrap_or(rest.len());
            let word = &rest[..end];
            (KEYWORDS.contains(&word).then_some(Tok::Keyword), end)
        } else {
            (None, c.len_utf8())
        };
        if tok.is_some() {
            push(&mut out, &code[plain_start..i], None, dark);
            push(&mut out, &rest[..len], tok, dark);
            plain_start = i + len;
            spans += 1;
        }
        line_start = c == '\n' || (line_start && c.is_whitespace() && tok.is_none());
        if len > 0 && rest[..len].ends_with('\n') {
            line_start = true;
        }
        i += len.max(1);
        while !code.is_char_boundary(i) {
            i += 1;
        }
    }
    push(&mut out, &code[plain_start..], None, dark);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_round_trips_unicode_and_escaped_quotes_at_the_limit() {
        let code = format!("let x = \"a\\\"b\"; // {}\\", "ş".repeat(MAX_CHARS));
        let rendered = markup(prefix(&code), false);
        let (_, text, _) = gtk::pango::parse_markup(&rendered, '\0').unwrap();
        assert_eq!(
            text.as_str(),
            code.chars().take(MAX_CHARS).collect::<String>()
        );
    }

    #[test]
    fn dense_code_keeps_the_unstyled_tail_without_creating_a_tag_per_number() {
        let code = format!("[{}\"<ç&>\"]", "1,".repeat(19_000));
        let rendered = markup(&code, true);
        assert!(rendered.matches("<span ").count() <= MAX_SPANS);
        let (_, text, _) = gtk::pango::parse_markup(&rendered, '\0').unwrap();
        assert_eq!(text.as_str(), code);
    }

    #[test]
    fn highlights_and_escapes() {
        let m = markup("let s = \"<b>\"; // ç & 42\nx = 3 # note", true);
        assert!(m.starts_with("<span foreground=\"#cba6f7\">let</span>"));
        assert!(m.contains("<span foreground=\"#a6e3a1\">&quot;&lt;b&gt;&quot;</span>"));
        assert!(m.contains("<span foreground=\"#7f849c\">// ç &amp; 42</span>"));
        assert!(m.contains("<span foreground=\"#fab387\">3</span>"));
        assert!(m.contains("<span foreground=\"#7f849c\"># note</span>"));
        assert!(!markup("x1 = a#b", false).contains("span"));
        assert!(gtk::pango::parse_markup(&m, '\0').is_ok());
    }
}
