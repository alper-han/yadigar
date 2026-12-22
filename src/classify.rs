//! Offline classification of clipboard items into display summaries.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use gtk::glib;
use gtk::{gdk_pixbuf, prelude::*};

use crate::i18n::{Lang, Msg, isolate, trn};
use crate::normalize::{
    PLAIN_UTF8, authority_and_path, decode, file_uri_path, is_uri, is_url, no_space, path_uri,
    quote, split_mime, uri_list_entries,
};

pub const LABEL_MAX: usize = 200;
pub const DESCRIBE_BYTES: usize = 64 * 1024;

const VIDEO_EXT: &[&str] = &[
    "mp4", "m4v", "mkv", "webm", "mov", "avi", "flv", "wmv", "mpg", "mpeg", "ogv", "3gp",
];
const AUDIO_EXT: &[&str] = &[
    "mp3", "flac", "wav", "ogg", "oga", "opus", "m4a", "aac", "wma", "aiff", "aif", "mka",
];
const PICTURE_EXT: &[&str] = &[
    "png", "jpg", "jpeg", "jpe", "gif", "webp", "bmp", "tif", "tiff", "ico", "avif", "ppm",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    Code,
    Color,
    Email,
    Html,
    Url,
    File,
    Folder,
    Video,
    Audio,
    Image,
}

impl Kind {
    pub fn msg(self) -> Msg {
        match self {
            Self::Text => Msg::KindText,
            Self::Code => Msg::KindCode,
            Self::Color => Msg::KindColor,
            Self::Email => Msg::KindEmail,
            Self::Html => Msg::KindHtml,
            Self::Url => Msg::KindUrl,
            Self::File => Msg::KindFile,
            Self::Folder => Msg::KindFolder,
            Self::Video => Msg::KindVideo,
            Self::Audio => Msg::KindAudio,
            Self::Image => Msg::KindImage,
        }
    }

    pub fn is_file(self) -> bool {
        matches!(self, Self::File | Self::Folder | Self::Video | Self::Audio)
    }

    /// Tab index: 0 texts, 1 images, 2 links, 3 files.
    pub fn tab(self) -> usize {
        match self {
            Self::Image => 1,
            Self::Url => 2,
            kind if kind.is_file() => 3,
            _ => 0,
        }
    }
}

/// Language-neutral detail line; the UI renders it.
#[derive(Clone, Debug, PartialEq)]
pub enum Detail {
    Chars(usize),
    Lines { lines: usize, chars: usize },
    LinesSize { lines: usize, size: u64 },
    Size(u64),
    Dimensions(u32, u32),
    Text(String),
    Items { count: usize, dir: String },
}

impl Detail {
    pub fn render(&self, lang: Lang) -> String {
        let count = |msg, n: usize| trn(lang, msg, n as u64);
        match self {
            Self::Chars(n) => count(Msg::DetChars, *n),
            Self::Lines { lines, chars } => format!(
                "{} · {}",
                count(Msg::DetLines, *lines),
                count(Msg::DetChars, *chars)
            ),
            Self::LinesSize { lines, size } => format!(
                "{} · {}",
                count(Msg::DetLines, *lines),
                isolate(lang, human(*size))
            ),
            Self::Size(n) => isolate(lang, human(*n)),
            Self::Dimensions(w, h) => isolate(lang, format!("{w}×{h}")),
            Self::Text(s) => isolate(lang, s.clone()),
            Self::Items { count: 1, dir } => isolate(lang, dir.clone()),
            Self::Items { count: n, dir } if dir.is_empty() => count(Msg::DetItems, *n),
            Self::Items { count: n, dir } => format!(
                "{} · {}",
                count(Msg::DetItems, *n),
                isolate(lang, dir.clone())
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub kind: Kind,
    pub label: String,
    pub detail: Detail,
    pub color: Option<[u8; 4]>,
    pub html: bool,
    /// Validated web or email action, never a program or a file.
    pub target: Option<String>,
}

pub fn human(size: u64) -> String {
    if size < 1024 {
        return format!("{size} B");
    }
    let mut value = size as f64 / 1024.0;
    for unit in ["KiB", "MiB"] {
        if value < 1024.0 {
            return format!("{value:.1} {unit}");
        }
        value /= 1024.0;
    }
    format!("{value:.1} GiB")
}

impl Summary {
    fn new(kind: Kind, label: String, detail: Detail) -> Self {
        Self {
            kind,
            label,
            detail,
            color: None,
            html: false,
            target: None,
        }
    }
}

// ------------------------------------------------------------ text helpers

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn invisible(c: char) -> bool {
    c.is_control()
        || c.is_whitespace()
        || matches!(c, '\u{00AD}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}' | '\u{FEFF}')
}

fn prefix_chars(text: &str, n: usize) -> &str {
    text.char_indices().nth(n).map_or(text, |(i, _)| &text[..i])
}

/// One display line of at most `limit` characters.
fn one_line_max(text: &str, limit: usize) -> String {
    let mut out = String::new();
    for word in prefix_chars(text, limit * 4).split(invisible) {
        if word.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.chars().count() > limit {
        out = prefix_chars(&out, limit - 1).trim_end().to_owned();
        out.push('…');
    }
    out
}

pub fn one_line(text: &str) -> String {
    one_line_max(text, LABEL_MAX)
}

fn first_line(text: &str) -> &str {
    text.split(['\n', '\r'])
        .map(|line| line.trim_start_matches(invisible))
        .find(|line| !line.is_empty())
        .unwrap_or("")
}

fn count_lines(data: &[u8]) -> usize {
    memchr::memchr_iter(b'\n', data).count()
        + usize::from(!data.is_empty() && !data.ends_with(b"\n"))
}

fn tilde(path: &str) -> String {
    let home = glib::home_dir();
    let home = home.to_string_lossy();
    if !matches!(home.as_ref(), "" | "/")
        && let Some(rest) = path.strip_prefix(home.as_ref())
        && (rest.is_empty() || rest.starts_with('/'))
    {
        return format!("~{rest}");
    }
    path.to_owned()
}

fn text_detail(text: &str, size: u64, truncated: usize) -> Detail {
    if truncated > 0 {
        if truncated > 1 {
            Detail::LinesSize {
                lines: truncated,
                size,
            }
        } else {
            Detail::Size(size)
        }
    } else {
        let lines = count_lines(text.as_bytes());
        let chars = text.chars().count();
        if lines > 1 {
            Detail::Lines { lines, chars }
        } else {
            Detail::Chars(chars)
        }
    }
}

// ------------------------------------------------------------ colors

fn hex(s: &str) -> Option<u8> {
    u8::from_str_radix(s, 16).ok()
}

/// RGBA plus the other notation (`rgb(…)` for hex input, hex for functions).
fn parse_color(s: &str) -> Option<([u8; 4], String)> {
    if let Some(h) = s.strip_prefix('#') {
        if !matches!(h.len(), 3 | 4 | 6 | 8) || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let h: String = if h.len() <= 4 {
            h.chars().flat_map(|c| [c, c]).collect()
        } else {
            h.to_owned()
        };
        let c = [
            hex(&h[0..2])?,
            hex(&h[2..4])?,
            hex(&h[4..6])?,
            if h.len() == 8 { hex(&h[6..8])? } else { 255 },
        ];
        let other = if c[3] == 255 {
            format!("rgb({}, {}, {})", c[0], c[1], c[2])
        } else {
            format!(
                "rgba({}, {}, {}, {:.2})",
                c[0],
                c[1],
                c[2],
                f64::from(c[3]) / 255.0
            )
        };
        return Some((c, other));
    }
    let open = s.find('(')?;
    let func = s[..open].to_ascii_lowercase();
    if !matches!(func.as_str(), "rgb" | "rgba" | "hsl" | "hsla") || !s.ends_with(')') {
        return None;
    }
    let inner = &s[open + 1..s.len() - 1];
    if inner.contains(['(', ')']) {
        return None;
    }
    let args: Vec<&str> = inner
        .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
        .filter(|a| !a.is_empty())
        .collect();
    if !matches!(args.len(), 3 | 4) {
        return None;
    }
    let mut nums = Vec::with_capacity(4);
    for arg in &args {
        nums.push(parse_num(arg)?);
    }
    let clamp = |v: f64| v.round().clamp(0.0, 255.0) as u8;
    let alpha = nums.get(3).map_or(255, |&(v, pct)| {
        clamp(if pct { v / 100.0 } else { v } * 255.0)
    });
    let [r, g, b] = if func.starts_with("rgb") {
        let chan = |(v, pct): (f64, bool)| clamp(if pct { v * 255.0 / 100.0 } else { v });
        [chan(nums[0]), chan(nums[1]), chan(nums[2])]
    } else {
        let hue = nums[0].0.rem_euclid(360.0) / 360.0;
        let sat = (nums[1].0 / 100.0).clamp(0.0, 1.0);
        let lig = (nums[2].0 / 100.0).clamp(0.0, 1.0);
        hls_to_rgb(hue, lig, sat).map(|c| clamp(c * 255.0))
    };
    let mut css = format!("#{r:02x}{g:02x}{b:02x}");
    if alpha != 255 {
        css.push_str(&format!("{alpha:02x}"));
    }
    Some(([r, g, b, alpha], css))
}

/// `[+-]?(\d+\.?\d*|\.\d+)(%|deg)?` → (value, is_percent).
fn parse_num(s: &str) -> Option<(f64, bool)> {
    let lower = s.to_ascii_lowercase();
    let (body, pct) = if let Some(b) = lower.strip_suffix('%') {
        (b, true)
    } else {
        (lower.strip_suffix("deg").unwrap_or(&lower), false)
    };
    let digits = body.trim_start_matches(['+', '-']);
    if body.len() - digits.len() > 1
        || digits.is_empty()
        || digits == "."
        || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        || digits.matches('.').count() > 1
    {
        return None;
    }
    body.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| (v, pct))
}

fn hls_to_rgb(h: f64, l: f64, s: f64) -> [f64; 3] {
    if s == 0.0 {
        return [l; 3];
    }
    let m2 = if l <= 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let m1 = 2.0 * l - m2;
    let v = |hue: f64| {
        let hue = hue.rem_euclid(1.0);
        if hue < 1.0 / 6.0 {
            m1 + (m2 - m1) * hue * 6.0
        } else if hue < 0.5 {
            m2
        } else if hue < 2.0 / 3.0 {
            m1 + (m2 - m1) * (2.0 / 3.0 - hue) * 6.0
        } else {
            m1
        }
    };
    [v(h + 1.0 / 3.0), v(h), v(h - 1.0 / 3.0)]
}

// ------------------------------------------------------------ addresses and URLs

/// `[A-Za-z0-9._%+'-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}`
fn is_addr(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    let Some((domain, suffix)) = domain.rsplit_once('.') else {
        return false;
    };
    !local.is_empty()
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._%+'-".contains(&b))
        && suffix.len() >= 2
        && suffix.bytes().all(|b| b.is_ascii_alphabetic())
        && domain
            .split('.')
            .all(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

fn mailto(addr: &str) -> String {
    format!("mailto:{}", quote(addr.as_bytes(), b"@+'"))
}

/// Address and mailto target of a one-line email-like string.
fn email(s: &str) -> Option<(String, String)> {
    if let Some((scheme, rest)) = s.split_once(':')
        && scheme.eq_ignore_ascii_case("mailto")
    {
        let (addr, query) = rest.split_once('?').unwrap_or((rest, ""));
        let query_ok = query.is_empty() || no_space(query);
        return (is_addr(addr) && query_ok).then(|| (addr.to_owned(), s.to_owned()));
    }
    if is_addr(s) {
        return Some((s.to_owned(), mailto(s)));
    }
    let inner = s.strip_suffix('>')?;
    let (name, addr) = inner.split_once('<')?;
    (name.chars().count() <= 80 && !name.contains(['<', '>', '\n', '@']) && is_addr(addr))
        .then(|| (addr.to_owned(), mailto(addr)))
}

pub fn split_url(url: &str) -> (&str, &str) {
    let rest = url.split_once(':').map_or(url, |(_, r)| r);
    authority_and_path(rest)
}

pub fn url_host(netloc: &str) -> &str {
    let host = netloc.rsplit('@').next().unwrap_or("");
    match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    }
}

fn url_detail(url: &str) -> String {
    let (authority, path) = split_url(url);
    one_line(&format!(
        "{}{}",
        url_host(authority).to_ascii_lowercase(),
        if path == "/" { "" } else { path }
    ))
}

pub fn web_target(url: &str) -> Option<String> {
    let (scheme, _) = url.split_once("://")?;
    ((scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        && no_space(url)
        && !url_host(split_url(url).0).is_empty())
    .then(|| url.to_owned())
}

// ------------------------------------------------------------ HTML → text

const HTML_SKIP: &[&str] = &["script", "style", "title", "template", "noscript"];
const HTML_BLOCK: &[&str] = &[
    "p",
    "div",
    "section",
    "article",
    "header",
    "footer",
    "aside",
    "nav",
    "main",
    "ul",
    "ol",
    "table",
    "pre",
    "blockquote",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "form",
    "fieldset",
    "figure",
    "hr",
    "tr",
    "li",
    "dl",
    "dt",
    "dd",
    "details",
    "summary",
];

struct Extractor {
    out: String,
    skip: usize,
    pre: usize,
    pending_item: bool,
    single_leading_item: bool,
}

impl Extractor {
    fn tail(&self) -> char {
        self.out.chars().next_back().unwrap_or('\n')
    }

    fn newline(&mut self) {
        if self.tail() != '\n' {
            self.out.push('\n');
        }
    }

    fn start(&mut self, tag: &str) {
        if HTML_SKIP.contains(&tag) {
            self.skip += 1;
            return;
        }
        if self.skip > 0 {
            return;
        }
        if tag == "br" {
            self.out.push('\n');
            return;
        }
        if HTML_BLOCK.contains(&tag) {
            self.newline();
        }
        match tag {
            "pre" => self.pre += 1,
            "li" => self.pending_item = true,
            "td" | "th" if !matches!(self.tail(), '\n' | '\t') => self.out.push('\t'),
            _ => {}
        }
    }

    fn end(&mut self, tag: &str) {
        if HTML_SKIP.contains(&tag) {
            self.skip = self.skip.saturating_sub(1);
            return;
        }
        if self.skip > 0 {
            return;
        }
        if tag == "li" {
            self.pending_item = false;
        }
        if tag == "pre" {
            self.pre = self.pre.saturating_sub(1);
        }
        if HTML_BLOCK.contains(&tag) {
            self.newline();
        }
    }

    fn data(&mut self, raw: &str) {
        if self.skip > 0 || raw.is_empty() {
            return;
        }
        let text = entities(raw);
        // Chat clients wrap a selection in <li><div>…</div></li>. Emit a list
        // marker only with visible content, never as a line of its own.
        if self.pending_item {
            if text.chars().all(invisible) {
                return;
            }
            self.pending_item = false;
            self.single_leading_item = self.out.is_empty();
            self.out.push_str("• ");
        }
        if self.pre > 0 {
            if text.contains("\r\n") {
                self.out.push_str(&text.replace("\r\n", "\n"));
            } else {
                self.out.push_str(&text);
            }
            return;
        }
        let mut space = matches!(self.tail(), '\n' | '\t' | ' ');
        for c in text.chars() {
            if c.is_whitespace() {
                if !space {
                    self.out.push(' ');
                    space = true;
                }
            } else {
                self.out.push(c);
                space = false;
            }
        }
    }
}

fn entities(s: &str) -> Cow<'_, str> {
    if !s.contains('&') {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest[1..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '#'))
            .map_or(rest.len(), |e| e + 1);
        let name = &rest[1..end];
        let decoded = match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            _ => name.strip_prefix('#').and_then(|n| {
                let code = match n.strip_prefix(['x', 'X']) {
                    Some(h) => u32::from_str_radix(h, 16).ok(),
                    None => n.parse().ok(),
                };
                code.and_then(char::from_u32)
            }),
        };
        match decoded {
            Some(c) => {
                // A numeric NUL would truncate a GTK string (or panic on conversion).
                out.push(if c == '\0' {
                    char::REPLACEMENT_CHARACTER
                } else {
                    c
                });
                rest = &rest[end..];
                if let Some(r) = rest.strip_prefix(';') {
                    rest = r;
                }
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    hay.as_bytes()
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

/// Byte offset just past the `>` closing a tag that starts at 0.
fn tag_end(s: &str) -> usize {
    let mut quote = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '>') => return i + 1,
            _ => {}
        }
    }
    s.len()
}

fn tag_name(s: &str) -> Cow<'_, str> {
    let end = s
        .bytes()
        .position(|b| !b.is_ascii_alphanumeric())
        .unwrap_or(s.len());
    let name = &s[..end];
    if name.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(name.to_ascii_lowercase())
    } else {
        Cow::Borrowed(name)
    }
}

/// Plain-text rendering of an HTML fragment; nothing is fetched or executed.
pub fn html_to_text(html: &str) -> String {
    let mut html = html;
    if html.starts_with("Version:") {
        const START: &str = "<!--StartFragment-->";
        if let (Some(a), Some(b)) = (html.find(START), html.rfind("<!--EndFragment-->"))
            && a + START.len() <= b
        {
            html = &html[a + START.len()..b];
        } else {
            while let Some((line, rest)) = html.split_once('\n') {
                let line = line.trim_end_matches('\r');
                let header = line.split_once(':').is_some_and(|(k, v)| {
                    !k.is_empty()
                        && k.bytes().all(|b| b.is_ascii_alphabetic())
                        && (v.is_empty() || no_space(v))
                });
                if !header {
                    break;
                }
                html = rest;
            }
        }
    }
    let mut ex = Extractor {
        out: String::new(),
        skip: 0,
        pre: 0,
        pending_item: false,
        single_leading_item: false,
    };
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        ex.data(&rest[..lt]);
        rest = &rest[lt..];
        let next = rest[1..].chars().next();
        if rest.starts_with("<!--") {
            rest = rest.find("-->").map_or("", |e| &rest[e + 3..]);
        } else if matches!(next, Some('!' | '?')) {
            rest = &rest[tag_end(rest)..];
        } else if next == Some('/') && rest[2..].starts_with(|c: char| c.is_ascii_alphabetic()) {
            let name = tag_name(&rest[2..]);
            rest = &rest[tag_end(rest)..];
            ex.end(&name);
        } else if next.is_some_and(|c| c.is_ascii_alphabetic()) {
            let name = tag_name(&rest[1..]);
            rest = &rest[tag_end(rest)..];
            ex.start(&name);
            if name == "script" || name == "style" {
                let close = find_ci(rest, &format!("</{name}")).unwrap_or(rest.len());
                rest = &rest[close..];
            }
        } else {
            ex.data("<");
            rest = &rest[1..];
        }
    }
    ex.data(rest);
    if ex.single_leading_item {
        ex.out.drain(.."• ".len());
    }
    // A one-line fragment needs no second output buffer. For multiline input
    // the final newline is trimmed, so do not append it and grow the buffer.
    let mut text = if ex.out.contains('\n') {
        let mut text = String::with_capacity(ex.out.len());
        let mut blank = 0;
        for line in ex.out.split('\n') {
            let line = line.trim_end();
            if line.is_empty() {
                blank += 1;
                if blank > 1 {
                    continue;
                }
            } else {
                blank = 0;
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(line);
        }
        text
    } else {
        ex.out
    };
    text.truncate(text.trim_end().len());
    text.drain(..text.len() - text.trim_start().len());
    text
}

// ------------------------------------------------------------ code heuristics

fn ws0(s: &str) -> &str {
    s.trim_start()
}

fn ws1(s: &str) -> Option<&str> {
    let t = s.trim_start();
    (t.len() < s.len()).then_some(t)
}

fn lit<'a>(s: &'a str, word: &str) -> Option<&'a str> {
    s.strip_prefix(word)
}

/// `word\b`
fn kw<'a>(s: &'a str, word: &str) -> Option<&'a str> {
    s.strip_prefix(word).filter(|r| !r.starts_with(is_word))
}

fn take(s: &str, pred: impl Fn(char) -> bool) -> Option<&str> {
    let end = s.find(|c: char| !pred(c)).unwrap_or(s.len());
    (end > 0).then(|| &s[end..])
}

fn ident(s: &str) -> Option<&str> {
    take(s, is_word)
}

fn dotted(s: &str) -> Option<&str> {
    s.starts_with(is_word)
        .then(|| take(s, |c| is_word(c) || c == '.'))
        .flatten()
}

fn any_kw<'a>(s: &'a str, words: &[&str]) -> Option<&'a str> {
    words.iter().find_map(|w| kw(s, w))
}

fn any_lit<'a>(s: &'a str, words: &[&str]) -> Option<&'a str> {
    words.iter().find_map(|w| lit(s, w))
}

fn ends_block(s: &str) -> bool {
    let t = s.trim();
    let t = t.strip_suffix('{').unwrap_or(t).trim_end();
    t.is_empty()
}

fn has_word(s: &str, word: &str) -> bool {
    s.match_indices(word)
        .any(|(i, _)| !s[..i].ends_with(is_word) && !s[i + word.len()..].starts_with(is_word))
}

fn strong(line: &str) -> bool {
    let t = ws0(line);
    let indented = t.len() < line.len();
    let checks: [&dyn Fn() -> Option<()>; 16] = [
        &|| {
            let u = lit(t, "async").and_then(ws1).unwrap_or(t);
            ws0(ident(ws1(lit(u, "def")?)?)?)
                .starts_with('(')
                .then_some(())
        },
        &|| {
            let mut r = ws0(ident(ws1(lit(t, "class")?)?)?);
            if r.starts_with('(') {
                r = ws0(&r[r.find(')')? + 1..]);
            }
            if let Some(e) = lit(r, "extends").and_then(ws1) {
                r = ws0(ident(e)?);
            }
            let r = r.strip_prefix([':', '{'])?;
            r.trim().is_empty().then_some(())
        },
        &|| {
            let u = lit(t, "from")
                .and_then(ws1)
                .and_then(dotted)
                .and_then(ws1)
                .unwrap_or(t);
            ws1(lit(u, "import")?)?
                .starts_with(|c: char| is_word(c) || ".{*\"'".contains(c))
                .then_some(())
        },
        &|| {
            let mut u = t;
            for p in ["export", "default", "async"] {
                if let Some(r) = lit(u, p).and_then(ws1) {
                    u = r;
                }
            }
            kw(u, "function").map(|_| ())
        },
        &|| {
            let u = lit(t, "export").and_then(ws1).unwrap_or(t);
            let r = ws0(take(ws1(any_lit(u, &["const", "let", "var"])?)?, |c| {
                is_word(c) || "{[$".contains(c)
            })?);
            match r.strip_prefix(':') {
                Some(ty) => (ty.find('=')? > 0).then_some(()),
                None => r.starts_with('=').then_some(()),
            }
        },
        &|| {
            if let Some(r) = lit(t, "#include") {
                return ws0(r).starts_with(['<', '"']).then_some(());
            }
            any_kw(lit(t, "#")?, &["define", "ifdef", "ifndef", "pragma"]).map(|_| ())
        },
        &|| {
            let r = ws1(any_lit(
                t,
                &["public", "private", "protected", "static", "final"],
            )?)?;
            let r = take(r, |c| is_word(c) || "<>[]".contains(c))?;
            ident(ws1(r)?).map(|_| ())
        },
        &|| ident(ws1(any_lit(t, &["fn", "func"])?)?).map(|_| ()),
        &|| {
            let r = take(ws1(lit(t, "package")?)?, |c| is_word(c) || c == '.')?;
            r.strip_prefix(';')
                .unwrap_or(r)
                .trim()
                .is_empty()
                .then_some(())
        },
        &|| {
            take(ws1(lit(t, "using")?)?, |c| is_word(c) || c == '.')?
                .starts_with(';')
                .then_some(())
        },
        &|| lit(t, "<?php").map(|_| ()),
        &|| {
            let r = kw(t, "SELECT")
                .or_else(|| kw(t, "UPDATE"))
                .or_else(|| kw(ws1(lit(t, "INSERT")?)?, "INTO"))
                .or_else(|| kw(ws1(lit(t, "DELETE")?)?, "FROM"))
                .or_else(|| kw(ws1(lit(t, "CREATE")?)?, "TABLE"))?;
            (r.contains('(') || ["FROM", "VALUES", "SET"].iter().any(|w| has_word(r, w)))
                .then_some(())
        },
        &|| {
            let r = ident(lit(t, "@")?)?.trim_end();
            (r.is_empty() || r.starts_with('(') && r.ends_with(')')).then_some(())
        },
        &|| {
            if let Some(r) = any_lit(t, &["else", "try", "finally"]) {
                let r = ws0(r);
                if ends_block(r.strip_prefix(':').unwrap_or(r)) {
                    return Some(());
                }
            }
            if let Some(r) = any_lit(t, &["elif", "if", "while", "with", "except"]).and_then(ws1) {
                let r = r.trim_end();
                if r.len() > 1 && r.ends_with(':') {
                    return Some(());
                }
            }
            let r = ws1(lit(t, "for")?)?.trim_end().strip_suffix(':')?;
            r.match_indices("in")
                .any(|(i, _)| {
                    i > 0
                        && r[..i].ends_with(char::is_whitespace)
                        && r[i + 2..].starts_with(char::is_whitespace)
                        && !r[i + 2..].trim().is_empty()
                })
                .then_some(())
        },
        &|| {
            if let Some(r) = any_lit(t, &["if", "for", "while", "switch"]) {
                let r = ws0(r);
                let body = r.trim_end();
                let body = body.strip_suffix('{').unwrap_or(body).trim_end();
                if r.starts_with('(') && body.ends_with(')') {
                    return Some(());
                }
            }
            if let Some(r) = lit(t, "}")
                && kw(ws0(r), "else").is_some()
            {
                return Some(());
            }
            ws0(lit(t, "catch")?).starts_with('(').then_some(())
        },
        &|| {
            let r = ws0(dotted(t)?);
            if let Some(value) = r.strip_prefix('=')
                && any_kw(ws0(value), &["lambda", "function"]).is_some()
            {
                return Some(());
            }
            let r = r.strip_prefix('(')?;
            let close = r.find(')')?;
            (!r[..close].contains('(') && ws0(&r[close + 1..]).strip_prefix(';')?.trim().is_empty())
                .then_some(())
        },
    ];
    if indented
        && any_kw(
            t,
            &["return", "yield", "raise", "pass", "break", "continue"],
        )
        .is_some()
    {
        return true;
    }
    checks.iter().any(|check| check().is_some())
}

fn weak(line: &str) -> bool {
    let end = line.trim_end();
    end.ends_with([';', '{', '}'])
        || ["=>", "->", "::", "===", "!==", "&&", "||", "++"]
            .iter()
            .any(|p| line.contains(p))
        || line
            .match_indices("()")
            .any(|(i, _)| line[..i].ends_with(is_word))
        || ws0(line).starts_with("//")
        || ws0(line).starts_with("/*")
}

/// `\w\s*(=|\()[^;]*;\s*$` searched anywhere in the line.
fn statement(line: &str) -> bool {
    let Some(body) = line.trim_end().strip_suffix(';') else {
        return false;
    };
    let seg = &body[body.rfind(';').map_or(0, |i| i + 1)..];
    seg.char_indices()
        .any(|(i, c)| is_word(c) && ws0(&seg[i + c.len_utf8()..]).starts_with(['=', '(']))
}

struct Json<'a> {
    s: &'a [u8],
    i: usize,
}

impl Json<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && b" \t\r\n".contains(&self.s[self.i]) {
            self.i += 1;
        }
    }

    fn eat(&mut self, b: u8) -> bool {
        self.ws();
        let ok = self.s.get(self.i) == Some(&b);
        self.i += usize::from(ok);
        ok
    }

    fn string(&mut self) -> bool {
        if !self.eat(b'"') {
            return false;
        }
        while let Some(&c) = self.s.get(self.i) {
            self.i += 1;
            match c {
                b'"' => return true,
                b'\\' => {
                    let Some(&e) = self.s.get(self.i) else {
                        return false;
                    };
                    self.i += 1;
                    if e == b'u' {
                        let ok = self
                            .s
                            .get(self.i..self.i + 4)
                            .is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit));
                        if !ok {
                            return false;
                        }
                        self.i += 4;
                    } else if !b"\"\\/bfnrt".contains(&e) {
                        return false;
                    }
                }
                0..0x20 => return false,
                _ => {}
            }
        }
        false
    }

    fn number(&mut self) -> bool {
        if self.s.get(self.i) == Some(&b'-') {
            self.i += 1;
        }
        let digits = |j: &mut Self| {
            let from = j.i;
            while j.s.get(j.i).is_some_and(u8::is_ascii_digit) {
                j.i += 1;
            }
            j.i > from
        };
        if self.s.get(self.i) == Some(&b'0') {
            self.i += 1;
        } else if !digits(self) {
            return false;
        }
        if self.s.get(self.i) == Some(&b'.') {
            self.i += 1;
            if !digits(self) {
                return false;
            }
        }
        if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !digits(self) {
                return false;
            }
        }
        true
    }

    fn value(&mut self, depth: usize) -> bool {
        if depth > 64 {
            return false;
        }
        self.ws();
        match self.s.get(self.i) {
            Some(b'{') => {
                self.i += 1;
                if self.eat(b'}') {
                    return true;
                }
                loop {
                    if !self.string() || !self.eat(b':') || !self.value(depth + 1) {
                        return false;
                    }
                    if self.eat(b'}') {
                        return true;
                    }
                    if !self.eat(b',') {
                        return false;
                    }
                }
            }
            Some(b'[') => {
                self.i += 1;
                if self.eat(b']') {
                    return true;
                }
                loop {
                    if !self.value(depth + 1) {
                        return false;
                    }
                    if self.eat(b']') {
                        return true;
                    }
                    if !self.eat(b',') {
                        return false;
                    }
                }
            }
            Some(b'"') => self.string(),
            Some(b't') => self.word(b"true"),
            Some(b'f') => self.word(b"false"),
            Some(b'n') => self.word(b"null"),
            _ => self.number(),
        }
    }

    fn word(&mut self, w: &[u8]) -> bool {
        let ok = self.s[self.i..].starts_with(w);
        self.i += if ok { w.len() } else { 0 };
        ok
    }
}

/// Non-empty JSON object or array.
pub fn is_json(text: &str) -> bool {
    let s = text.trim();
    if !s.starts_with(['{', '[']) || !s.ends_with(['}', ']']) {
        return false;
    }
    let mut p = Json {
        s: s.as_bytes(),
        i: 0,
    };
    let ok = p.value(0) && {
        p.ws();
        p.i == s.len()
    };
    let inner = s[1..s.len() - 1].trim();
    ok && !inner.is_empty()
}

fn looks_like_code(text: &str) -> bool {
    let s = text.trim();
    if s.starts_with("#!/") || is_json(s) {
        return true;
    }
    let mut lines = prefix_chars(s, 20_000)
        .lines()
        .take(200)
        .filter(|l| !l.trim().is_empty());
    let Some(first) = lines.next() else {
        return false;
    };
    let Some(second) = lines.next() else {
        return strong(first) || statement(first);
    };
    let mut signals = 0;
    let mut count = 0;
    for line in [first, second].into_iter().chain(lines) {
        count += 1;
        signals += usize::from(strong(line) || weak(line));
    }
    signals >= 2 && signals * 2 >= count
}

// ------------------------------------------------------------ classification

fn text_info(text: &str, size: u64, truncated: usize, html: bool) -> Summary {
    let s = text.trim();
    if !html
        && s.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("file:"))
        && s.lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .all(|s| s.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("file:")))
        && let Some(summary) = uris_info(s)
    {
        return summary;
    }
    if truncated == 0 && !s.contains(['\n', '\r']) && s.chars().take(2049).count() <= 2048 {
        if let Some((rgba, other)) = parse_color(s) {
            let mut info = Summary::new(Kind::Color, one_line(s), Detail::Text(other));
            info.color = Some(rgba);
            return info;
        }
        if let Some((addr, target)) = email(s) {
            let mut info = Summary::new(Kind::Email, one_line(s), Detail::Text(addr));
            info.target = Some(target);
            return info;
        }
        if is_url(s) {
            return link_info(s, 1);
        }
    }
    let kind = if looks_like_code(s) {
        Kind::Code
    } else if html {
        Kind::Html
    } else {
        Kind::Text
    };
    let mut label = one_line(first_line(text));
    if label.is_empty() {
        label = if html { "HTML" } else { "…" }.to_owned();
    }
    Summary::new(kind, label, text_detail(text, size, truncated))
}

/// Picture, video or audio file judged by its extension.
pub fn file_media(path: &Path) -> Option<Kind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if VIDEO_EXT.contains(&ext.as_str()) {
        Some(Kind::Video)
    } else if AUDIO_EXT.contains(&ext.as_str()) {
        Some(Kind::Audio)
    } else if PICTURE_EXT.contains(&ext.as_str()) {
        Some(Kind::Image)
    } else {
        None
    }
}

fn file_kind(paths: &[PathBuf]) -> Kind {
    if let [path] = paths {
        let Ok(meta) = path.metadata() else {
            return Kind::File;
        };
        if meta.is_dir() {
            return Kind::Folder;
        }
        if meta.is_file()
            && let Some(kind @ (Kind::Video | Kind::Audio)) = file_media(path)
        {
            return kind;
        }
    } else if paths.len() <= 50 && paths.iter().all(|p| p.is_dir()) {
        return Kind::Folder;
    }
    Kind::File
}

fn link_info(first: &str, count: usize) -> Summary {
    let mut label = one_line(first);
    if count > 1 {
        label = one_line(&format!("{label} (+{})", count - 1));
    }
    let mut summary = Summary::new(Kind::Url, label, Detail::Text(url_detail(first)));
    summary.target = web_target(first);
    summary
}

fn parent(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new("/"))
}

fn uris_info(text: &str) -> Option<Summary> {
    let uris = uri_list_entries(text);
    let paths: Vec<_> = uris.clone().filter_map(file_uri_path).collect();
    if let Some(path) = paths.first() {
        let mut label = paths
            .iter()
            .take(3)
            .map(|p| p.file_name().unwrap_or(p.as_os_str()).to_string_lossy())
            .collect::<Vec<_>>()
            .join(", ");
        if paths.len() > 3 {
            label.push_str(&format!(" (+{})", paths.len() - 3));
        }
        let first = parent(path);
        let dir = if paths.iter().all(|p| parent(p) == first) {
            one_line(&tilde(&first.to_string_lossy()))
        } else {
            String::new()
        };
        return Some(Summary::new(
            file_kind(&paths),
            one_line(&label),
            Detail::Items {
                count: paths.len(),
                dir,
            },
        ));
    }
    let mut urls = uris.filter(|u| is_uri(u));
    let first = urls.next()?;
    let count = 1 + urls.count();
    if count == 1
        && let Some((addr, target)) = email(first)
    {
        let mut info = Summary::new(Kind::Email, one_line(first), Detail::Text(one_line(&addr)));
        info.target = Some(target);
        return Some(info);
    }
    Some(link_info(first, count))
}

fn format_label(sub: &str) -> String {
    let sub = sub.strip_prefix("x-").unwrap_or(sub);
    sub.split('+').next().unwrap_or("").to_ascii_uppercase()
}

/// Clipboard MIME names and file extensions are untrusted. Only instantiate
/// raster loaders, never an XML/SVG or document loader selected by sniffing.
pub fn raster_loader(data: &[u8]) -> Option<gdk_pixbuf::PixbufLoader> {
    let format = match data {
        [0x89, b'P', b'N', b'G', 13, 10, 26, 10, ..] => "png",
        [0xff, 0xd8, 0xff, ..] => "jpeg",
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => "gif",
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => "webp",
        [b'B', b'M', ..] => "bmp",
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => "tiff",
        [0, 0, 1, 0, ..] => "ico",
        [b'P', b'1'..=b'6', ..] => "pnm",
        _ if data.get(4..12) == Some(b"ftypavif") => "avif",
        _ => return None,
    };
    gdk_pixbuf::PixbufLoader::with_type(format).ok()
}

fn image_info(base: &str, data: &[u8], size: u64) -> Summary {
    use std::cell::Cell;
    use std::rc::Rc;

    // The PNG header has fixed offsets. Avoid starting a decoder for every
    // screenshot while the panel is hidden. Decoding still validates the file.
    if let Some(header) = data.strip_prefix(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
        && let [w, h, ..] = header.as_chunks::<4>().0
    {
        let (w, h) = (u32::from_be_bytes(*w), u32::from_be_bytes(*h));
        if w > 0 && h > 0 {
            return Summary::new(Kind::Image, "PNG".into(), Detail::Dimensions(w, h));
        }
    }
    let fallback = format_label(base.split_once('/').map_or("", |(_, s)| s));
    let Some(loader) = raster_loader(data) else {
        return Summary::new(Kind::Image, fallback, Detail::Size(size));
    };
    let dims = Rc::new(Cell::new(None));
    let seen = dims.clone();
    loader.connect_size_prepared(move |loader, w, h| {
        seen.set(Some((w, h)));
        loader.set_size(1, 1);
    });
    let _ = loader.write(data);
    let _ = loader.close();
    let label = loader
        .format()
        .and_then(|f| f.name())
        .map_or(fallback, |n| n.to_ascii_uppercase());
    let label = if label.is_empty() {
        "IMAGE".to_owned()
    } else {
        label
    };
    let detail = match dims.get() {
        Some((w, h)) if w > 0 && h > 0 => Detail::Dimensions(w as u32, h as u32),
        _ => Detail::Size(size),
    };
    Summary::new(Kind::Image, label, detail)
}

/// Classify only a bounded prefix. Copying does not run the classifier again.
pub fn describe(mime: &str, data: &[u8]) -> Summary {
    let prefix = &data[..data.len().min(DESCRIBE_BYTES)];
    describe_prefix(mime, prefix, data.len(), || count_lines(data))
}

pub fn describe_prefix(
    mime: &str,
    prefix: &[u8],
    len: usize,
    lines: impl FnOnce() -> usize,
) -> Summary {
    let (base, charset) = split_mime(mime);
    let size = len as u64;
    if base.starts_with("image/") && base != "image/svg+xml" {
        return image_info(&base, prefix, size);
    }
    let text = decode(prefix, charset.as_deref());
    if base == "text/uri-list" {
        let mut summary =
            uris_info(&text).unwrap_or_else(|| Summary::new(Kind::File, base, Detail::Size(size)));
        if prefix.len() < len {
            summary.target = None;
        }
        return summary;
    }
    let truncated = if prefix.len() < len { lines() } else { 0 };
    if matches!(base.as_str(), "text/html" | "application/xhtml+xml") {
        let mut info = text_info(&html_to_text(&text), size, truncated, true);
        info.html = true;
        info
    } else {
        text_info(&text, size, truncated, false)
    }
}

/// Separate display heuristics from copy semantics: never trim a plain payload.
pub fn plain_text<'a>(mime: &str, data: &'a [u8]) -> Option<Cow<'a, str>> {
    if mime == PLAIN_UTF8 {
        return std::str::from_utf8(data).ok().map(Cow::Borrowed);
    }
    let (base, charset) = split_mime(mime);
    match base.as_str() {
        "text/uri-list" => Some(Cow::Owned(uri_text(data, false)?)),
        "text/html" | "application/xhtml+xml" => {
            Some(Cow::Owned(html_to_text(&decode(data, charset.as_deref()))))
        }
        "text/plain" => Some(decode(data, charset.as_deref())),
        _ => None,
    }
}

/// Render normalized URIs without allocating a vector for every path.
pub fn uri_text(data: &[u8], paths_only: bool) -> Option<String> {
    let mut text = String::new();
    for uri in uri_list_entries(std::str::from_utf8(data).ok()?) {
        let path = file_uri_path(uri);
        let line = match path.as_ref() {
            Some(path) => path.to_string_lossy(),
            None if paths_only => continue,
            None => Cow::Borrowed(uri),
        };
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&line);
    }
    (!text.is_empty()).then_some(text)
}

pub fn local_paths(data: &[u8]) -> impl Iterator<Item = PathBuf> + '_ {
    uri_list_entries(std::str::from_utf8(data).unwrap_or("")).filter_map(file_uri_path)
}

/// Open a validated link or a directory, never the file itself.
pub fn open_target<'a>(summary: &'a Summary, data: &[u8]) -> Option<Cow<'a, str>> {
    if summary.kind.is_file() {
        let path = local_paths(data).next()?;
        let dir = parent(&path);
        return dir.is_dir().then(|| Cow::Owned(path_uri(dir)));
    }
    summary.target.as_deref().map(Cow::Borrowed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(text: &str) -> Kind {
        describe("text/plain;charset=utf-8", text.as_bytes()).kind
    }

    #[test]
    fn classifies_text_kinds() {
        let s = describe("text/plain", b"#CBA6F7");
        assert_eq!(s.kind, Kind::Color);
        assert_eq!(s.color, Some([0xcb, 0xa6, 0xf7, 0xff]));
        assert_eq!(s.detail, Detail::Text("rgb(203, 166, 247)".into()));
        let s = describe("text/plain", b"hsl(120, 100%, 50%)");
        assert_eq!(s.color, Some([0, 255, 0, 255]));
        assert_eq!(kind("https://example.org/demo"), Kind::Url);
        assert_eq!(kind("selam@example.org"), Kind::Email);
        assert_eq!(kind("Ali <ali@example.org>"), Kind::Email);
        assert_eq!(kind("a@b.c.example.org"), Kind::Email);
        assert_ne!(kind("a@b..org"), Kind::Email);
        assert_ne!(kind("a@b.42"), Kind::Email);
        assert_eq!(
            url_detail("https://user@[ABCD::1]:443/a%23b?q=1#top"),
            "abcd::1/a%23b"
        );
        assert_eq!(kind("def greet(name):\n    return name"), Kind::Code);
        assert_eq!(kind("{\"a\": [1, 2.5e3, true, null]}"), Kind::Code);
        assert_eq!(kind("let x = 5;"), Kind::Code);
        assert_eq!(kind("fn main() {\n    println!(\"hi\");\n}"), Kind::Code);
        assert_eq!(kind("Example note for clipboard history"), Kind::Text);
        assert_eq!(kind("Toplantı yarın saat 10'da.\nUnutma."), Kind::Text);
        assert_eq!(kind("{}"), Kind::Text);
    }

    #[test]
    fn unicode_and_plain_payloads_round_trip() {
        for s in [
            "123456ç",
            "12345\u{1f4ce}",
            "İyi günler",
            "# note\nfile:///tmp/a",
            " https://example.org/ \n",
            "  #abc  ",
            " ali@example.org\t",
        ] {
            let summary = describe(PLAIN_UTF8, s.as_bytes());
            assert!(!summary.kind.is_file());
            assert_eq!(plain_text(PLAIN_UTF8, s.as_bytes()).as_deref(), Some(s));
        }
        assert_eq!(html_to_text("<p>a&#0;b</p>"), "a\u{fffd}b");
        assert!(!is_json(r#"{"x":01}"#));
        assert!(is_json(r#"{"x":-0.5e-3}"#));
        assert!(!is_json(&format!("{}1{}", "[".repeat(65), "]".repeat(65))));
    }

    #[test]
    fn only_supported_actions_are_offered() {
        let data = b"mailto:selam@example.org\r\n";
        let s = describe("text/uri-list", data);
        assert_eq!(s.kind, Kind::Email);
        assert_eq!(
            open_target(&s, data).as_deref(),
            Some("mailto:selam@example.org")
        );
        for u in [
            "ftp://example.org",
            "javascript:alert(1)",
            "https:///path",
            "custom://app",
        ] {
            assert!(open_target(&describe(PLAIN_UTF8, u.as_bytes()), u.as_bytes()).is_none());
        }
        let data = b"file:///tmp/a%20b\r\nhttps://example.org\r\n";
        assert_eq!(
            uri_text(data, false).as_deref(),
            Some("/tmp/a b\nhttps://example.org")
        );
        assert_eq!(uri_text(data, true).as_deref(), Some("/tmp/a b"));
    }

    #[test]
    fn html_is_reduced_to_text() {
        let s = describe("text/html", b"<p><b>Merhaba</b></p>");
        assert_eq!(s.kind, Kind::Html);
        assert_eq!(s.label, "Merhaba");
        assert!(s.html);
        let text = html_to_text(
            "<style>p{}</style><ul><li>a &amp; b</li><li>c&#x21;</li></ul><script>x<y</script>",
        );
        assert_eq!(text, "• a & b\n• c!");
        let message = "zekayı kısınca kota da kısılıyor";
        let html = format!("<ol><li> <div><p>{message}</p></div></li></ol>");
        let summary = describe("text/html", html.as_bytes());
        assert_eq!(summary.label, message);
        assert_eq!(summary.detail, Detail::Chars(message.chars().count()));
        assert_eq!(html_to_text(&html), message);
        assert_eq!(
            html_to_text("<ul><li><div>A</div></li><li></li><li><p>B</p></li></ul>"),
            "• A\n• B"
        );
        assert_eq!(html_to_text("<template><li>hidden</li></template>ok"), "ok");
        assert_eq!(html_to_text("• actual<ul><li>a</li></ul>"), "• actual\n• a");
        assert_eq!(html_to_text("<pre>  abc  </pre>"), "abc");
        assert_eq!(html_to_text("<PRE>a\r\nb</PRE><SCRIPT>x</SCRIPT>"), "a\nb");
        assert_eq!(html_to_text(" a<br><br><br>b  "), "a\n\nb");
        let s = describe("text/html", b"<a href=x>https://example.org/</a>");
        assert_eq!((s.kind, s.html), (Kind::Url, true));
        assert_eq!(
            plain_text("text/html", b"<p>a</p><p>b</p>").as_deref(),
            Some("a\nb")
        );
    }

    #[test]
    fn line_count_matches_rust_across_buffer_boundaries() {
        for suffix in ["", "\n", "\r", "\r\n", "\n\n", "\nç"] {
            for len in [0, 1, 31, 32, 63, 64, DESCRIBE_BYTES + 1] {
                let text = format!("{}{suffix}", "x".repeat(len));
                assert_eq!(count_lines(text.as_bytes()), text.lines().count());
            }
        }
    }

    #[test]
    fn details_and_labels() {
        let s = describe("text/plain", "  line one\nline two\n".as_bytes());
        assert_eq!(s.label, "line one");
        assert_eq!(
            describe(PLAIN_UTF8, "\u{200b}\nMerhaba".as_bytes()).label,
            "Merhaba"
        );
        assert_eq!(
            s.detail,
            Detail::Lines {
                lines: 2,
                chars: 20
            }
        );
        assert_eq!(s.detail.render(Lang::Tr), "2 satır · 20 karakter");
        let long = "x".repeat(500);
        let s = describe("text/plain", long.as_bytes());
        assert_eq!(s.label.chars().count(), LABEL_MAX);
        assert!(s.label.ends_with('…'));
    }

    #[test]
    fn file_lists() {
        let s = describe(
            "text/uri-list",
            b"file:///nonexistent/a.txt\r\nfile:///nonexistent/b.txt\r\n",
        );
        assert_eq!(s.kind, Kind::File);
        assert_eq!(s.label, "a.txt, b.txt");
        assert_eq!(s.detail.render(Lang::En), "2 items · /nonexistent");
        let s = describe("text/uri-list", b"file:///tmp\r\n");
        assert_eq!(s.kind, Kind::Folder);
        assert_eq!(
            local_paths(b"file:///tmp/a%20b\r\n").collect::<Vec<_>>(),
            vec![PathBuf::from("/tmp/a b")]
        );
        assert_eq!(
            open_target(&s, b"file:///tmp/x\r\n").as_deref(),
            Some("file:///tmp")
        );
        assert_eq!(plain_text("image/png", b"\x89PNG"), None);
        assert_eq!(
            open_target(&describe("text/plain", b"https://example.org/demo"), b"").as_deref(),
            Some("https://example.org/demo")
        );
        assert_eq!(
            open_target(&describe("text/plain", b"selam@example.org"), b"").as_deref(),
            Some("mailto:selam@example.org")
        );
    }

    #[test]
    fn image_dimensions() {
        let pixbuf = gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, true, 8, 2, 3).unwrap();
        let png = pixbuf.save_to_bufferv("png", &[]).unwrap();
        let s = describe("image/png", &png);
        assert_eq!(s.kind, Kind::Image);
        assert_eq!(s.detail, Detail::Dimensions(2, 3));
        assert_eq!(s.label, "PNG");
    }
}
