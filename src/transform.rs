//! Other ways to copy a text. `None` when one does not apply to the text.

use crate::actions::CopyMode;
use crate::classify::{self, is_json, split_url, url_host, web_target};
use crate::normalize::MAX_ITEM;
use crate::store::{Content, Entry};

/// Parameters that only tell where a visitor came from.
const TRACKING: &[&str] = &[
    "fbclid",
    "gclid",
    "gclsrc",
    "dclid",
    "gbraid",
    "wbraid",
    "msclkid",
    "yclid",
    "ttclid",
    "twclid",
    "li_fat_id",
    "igshid",
    "igsh",
    "mc_cid",
    "mc_eid",
    "mkt_tok",
    "_hsenc",
    "_hsmi",
    "oly_anon_id",
    "oly_enc_id",
    "vero_id",
    "_openstat",
    "s_cid",
];
/// Here `si` names who shared the link. Elsewhere it may mean anything.
const SHARED: &[&str] = &["youtube.com", "youtu.be", "open.spotify.com"];

fn is_on(host: &str, site: &str) -> bool {
    host.strip_suffix(site)
        .is_some_and(|sub| sub.is_empty() || sub.ends_with('.'))
}

/// A web link without its tracking parameters; the rest stays as written.
pub fn without_tracking(url: &str) -> Option<String> {
    web_target(url)?;
    let (page, fragment) = url.split_at(url.find('#').unwrap_or(url.len()));
    let (base, query) = page.split_once('?')?;
    let host = url_host(split_url(url).0).to_ascii_lowercase();
    let shared = SHARED.iter().any(|site| is_on(&host, site));
    let tracks = |parameter: &&str| {
        let name = parameter.split('=').next().unwrap_or("");
        let name = name.to_ascii_lowercase();
        name.starts_with("utm_") || TRACKING.contains(&name.as_str()) || (shared && name == "si")
    };
    query.split('&').find(tracks)?;
    let kept: Vec<_> = query.split('&').filter(|p| !tracks(p)).collect();
    let mark = if kept.iter().all(|p| p.is_empty()) {
        ""
    } else {
        "?"
    };
    Some(format!("{base}{mark}{}{fragment}", kept.join("&")))
}

/// Several links have one line each.
fn clean_links(text: &str) -> Option<String> {
    let mut changed = false;
    let lines: Vec<_> = text
        .trim()
        .lines()
        .map(|line| {
            let line = line.trim();
            let clean = without_tracking(line);
            changed |= clean.is_some();
            clean.unwrap_or_else(|| line.to_owned())
        })
        .collect();
    changed.then(|| lines.join("\n"))
}

fn one_line(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    for line in text.split(['\n', '\r']).map(str::trim) {
        if line.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(line);
    }
    (!out.is_empty()).then_some(out)
}

/// Indent JSON. Numbers, escapes and repeated keys stay as written.
fn tidy_json(text: &str) -> Option<String> {
    if !is_json(text) {
        return None;
    }
    let text = text.trim();
    let bytes = text.as_bytes();
    let blank = |b: &u8| b" \t\r\n".contains(b);
    let mut out = String::with_capacity(text.len());
    let mut depth = 0;
    let mut i = 0;
    let new_line = |out: &mut String, depth: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n("  ", depth));
    };
    while let Some(&b) = bytes.get(i) {
        let start = i;
        i += 1;
        match b {
            b'"' => {
                while bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
                out.push_str(&text[start..i]);
            }
            b'{' | b'[' => {
                out.push(char::from(b));
                i += bytes[i..].iter().take_while(|b| blank(b)).count();
                if matches!(bytes[i], b'}' | b']') {
                    out.push(char::from(bytes[i]));
                    i += 1;
                } else {
                    depth += 1;
                    new_line(&mut out, depth);
                }
            }
            b'}' | b']' => {
                depth -= 1;
                new_line(&mut out, depth);
                out.push(char::from(b));
            }
            b',' => {
                out.push(',');
                new_line(&mut out, depth);
            }
            b':' => out.push_str(": "),
            _ if blank(&b) => {}
            _ => out.push(char::from(b)),
        }
        // Deep nesting can make a small text large.
        if out.len() > MAX_ITEM {
            return None;
        }
    }
    Some(out)
}

/// The text for `mode`; large items take a while, so this runs on a worker.
pub fn apply(entry: &Entry, content: &Content, mode: CopyMode) -> Option<String> {
    let text = classify::plain_text(&entry.mime, &content.data)?;
    match mode {
        CopyMode::Clean => clean_links(&text),
        CopyMode::OneLine => one_line(&text),
        CopyMode::Json => tidy_json(&text),
        CopyMode::Default | CopyMode::Formatted | CopyMode::Path => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tracking_leaves_a_link() {
        for (url, clean) in [
            (
                "https://example.org/a?utm_source=x&id=7&b=%20%26#s?utm_x=1",
                "https://example.org/a?id=7&b=%20%26#s?utm_x=1",
            ),
            (
                "HTTPS://example.org/?UTM_Medium=m&fbclid=1&gclid",
                "HTTPS://example.org/",
            ),
            (
                "http://example.org?q=a&&utm_id=&q=b",
                "http://example.org?q=a&&q=b",
            ),
            ("https://example.org/?utm_a=1&", "https://example.org/"),
            ("https://youtu.be/x?si=abc&t=5", "https://youtu.be/x?t=5"),
            (
                "https://Music.YouTube.com/w?v=1&si=a",
                "https://Music.YouTube.com/w?v=1",
            ),
        ] {
            assert_eq!(without_tracking(url).as_deref(), Some(clean));
            assert_eq!(without_tracking(clean), None);
        }
        for url in [
            "https://example.org/?si=1&ref=2",
            "https://notyoutube.com/?si=1",
            "https://example.org/utm_source=x",
            "https://example.org/#?utm_source=x",
            "https://example.org/?redirect=utm_source=x",
            "file:///a?utm_source=x",
            "mailto:a@example.org?utm_source=x",
            "https://example.org/?utm_source=a b",
        ] {
            assert_eq!(without_tracking(url), None, "{url}");
        }
        assert_eq!(
            clean_links(" https://a.org/?fbclid=1\r\nhttps://b.org/?q=1 \r\n").as_deref(),
            Some("https://a.org/\nhttps://b.org/?q=1")
        );
        assert_eq!(clean_links("https://b.org/?q=1\n"), None);
    }

    #[test]
    fn lines_join_with_single_spaces() {
        for (text, line) in [
            ("a\r\n\r\n  b\tc  \n\td\n", Some("a b\tc d")),
            ("satır  bir\rİKİ", Some("satır  bir İKİ")),
            ("one", Some("one")),
            (" \n\t\n", None),
        ] {
            assert_eq!(one_line(text).as_deref(), line);
        }
    }

    #[test]
    fn json_is_indented_without_changing_a_value() {
        let text = r#" {"a":[1.0,-2E+3 , 12345678901234567890],"b":{ },"ç{,:}":"x\"\\ {,:[ \u00e7",
            "a":[ ],"n":[null,[true]]} "#;
        let tidy = r#"{
  "a": [
    1.0,
    -2E+3,
    12345678901234567890
  ],
  "b": {},
  "ç{,:}": "x\"\\ {,:[ \u00e7",
  "a": [],
  "n": [
    null,
    [
      true
    ]
  ]
}"#;
        assert_eq!(tidy_json(text).as_deref(), Some(tidy));
        assert_eq!(tidy_json(tidy).as_deref(), Some(tidy));
        for text in ["{}", "{a:1}", "[1,]", "7", "", "{\"a\":1} {\"a\":2}"] {
            assert_eq!(tidy_json(text), None, "{text}");
        }
        let deep = format!("{}1{}", "[".repeat(60), ",1]".repeat(60));
        assert!(tidy_json(&deep).is_some());
        let row = format!(
            "{}{}1{}",
            "[".repeat(60),
            "1,".repeat(300_000),
            "]".repeat(60)
        );
        assert_eq!(tidy_json(&row), None);
    }
}
