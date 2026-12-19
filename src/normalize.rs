//! Canonical (mime, data) for stored items, plus the text helpers it needs.

use std::borrow::Cow;
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use gtk::glib;

pub const MAX_ITEM: usize = 32 * 1024 * 1024;
pub const GNOME_FILES: &str = "x-special/gnome-copied-files";
pub const PLAIN_UTF8: &str = "text/plain;charset=utf-8";
const TEXT_ATOMS: [&str; 3] = ["utf8_string", "string", "text"];

/// Lower-cased base type and the `charset` parameter, if any.
pub fn split_mime(mime: &str) -> (String, Option<String>) {
    let mut parts = mime.split(';');
    let base = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    let charset = parts.find_map(|part| {
        let (key, value) = part.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("charset")
            .then(|| value.trim().trim_matches('"').to_ascii_lowercase())
    });
    (base, charset)
}

fn utf16(data: &[u8], little: bool) -> String {
    let units = data.as_chunks::<2>().0.iter().map(|&pair| {
        if little {
            u16::from_le_bytes(pair)
        } else {
            u16::from_be_bytes(pair)
        }
    });
    char::decode_utf16(units)
        .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

fn latin1(data: &[u8]) -> String {
    data.iter().map(|&b| b as char).collect()
}

/// Best-effort text decode (BOM, charset, UTF-16 sniffing); NULs removed.
pub fn decode<'a>(data: &'a [u8], charset: Option<&str>) -> Cow<'a, str> {
    let mut text = if let Some(rest) = data.strip_prefix(b"\xef\xbb\xbf") {
        String::from_utf8_lossy(rest)
    } else if let Some(rest) = data.strip_prefix(b"\xff\xfe") {
        Cow::Owned(utf16(rest, true))
    } else if let Some(rest) = data.strip_prefix(b"\xfe\xff") {
        Cow::Owned(utf16(rest, false))
    } else {
        match charset {
            Some("utf-8" | "utf8") => String::from_utf8_lossy(data),
            Some("utf-16le" | "utf-16") => Cow::Owned(utf16(data, true)),
            Some("utf-16be") => Cow::Owned(utf16(data, false)),
            Some("iso-8859-1" | "latin1" | "latin-1" | "iso8859-1") => Cow::Owned(latin1(data)),
            Some("windows-1252" | "cp1252") => {
                let converted = glib::convert(data, "UTF-8", "WINDOWS-1252");
                Cow::Owned(converted.map_or_else(
                    |_| latin1(data),
                    |(bytes, _)| String::from_utf8_lossy(&bytes).into_owned(),
                ))
            }
            _ => {
                let sample = &data[..data.len().min(512)];
                let zeros = sample.iter().filter(|&&b| b == 0).count();
                if zeros >= 2 && zeros * 4 >= sample.len() {
                    let odd = sample
                        .iter()
                        .skip(1)
                        .step_by(2)
                        .filter(|&&b| b == 0)
                        .count();
                    Cow::Owned(utf16(data, odd > zeros - odd))
                } else {
                    String::from_utf8_lossy(data)
                }
            }
        }
    };
    if text.contains('\0') {
        text.to_mut().retain(|c| c != '\0');
    }
    text
}

/// Non-empty, non-comment lines of a `text/uri-list`.
pub fn uri_list_entries(text: &str) -> impl Iterator<Item = &str> + Clone {
    text.lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
}

fn is_scheme(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

pub fn no_space(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// `scheme:rest` with no blanks or control characters.
pub fn is_uri(s: &str) -> bool {
    s.split_once(':')
        .is_some_and(|(scheme, rest)| is_scheme(scheme) && no_space(rest))
}

/// `scheme://rest` with no blanks or control characters.
pub fn is_url(s: &str) -> bool {
    s.split_once("://")
        .is_some_and(|(scheme, rest)| is_scheme(scheme) && no_space(rest))
}

fn unhex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

fn unquote(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (unhex(b[i + 1]), unhex(b[i + 2]))
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// Like `posixpath.normpath` for an absolute byte path; `..` stops at `/`.
fn normpath(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    for part in raw.split(|&b| b == b'/') {
        match part {
            b"" | b"." => {}
            b".." => {
                out.truncate(out.iter().rposition(|&b| b == b'/').unwrap_or(0));
            }
            p => {
                out.push(b'/');
                out.extend_from_slice(p);
            }
        }
    }
    if out.is_empty() {
        out.push(b'/');
    }
    out
}

/// Split the part after the scheme, leaving percent-encoded delimiters intact.
pub fn authority_and_path(rest: &str) -> (&str, &str) {
    let rest = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    match rest.strip_prefix("//") {
        Some(after) => after.split_at(after.find('/').unwrap_or(after.len())),
        None => ("", rest),
    }
}

/// Local absolute path of a `file:` URI (host empty or `localhost`).
pub fn file_uri_path(uri: &str) -> Option<PathBuf> {
    let (scheme, rest) = uri.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("file") {
        return None;
    }
    let (host, path) = authority_and_path(rest);
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return None;
    }
    let raw = unquote(path);
    if !raw.starts_with(b"/") || raw.contains(&0) {
        return None;
    }
    Some(PathBuf::from(OsString::from_vec(normpath(&raw))))
}

/// Percent-encode like Python's `quote(path)` (`/` and unreserved kept).
pub fn quote(bytes: &[u8], safe: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b.is_ascii_alphanumeric() || b"_.-~".contains(&b) || safe.contains(&b) {
            out.push(b as char);
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 15) as usize] as char);
        }
    }
    out
}

pub fn path_uri(path: &Path) -> String {
    format!("file://{}", quote(path.as_os_str().as_bytes(), b"/"))
}

fn normalize_uris(text: &str, files_only: bool) -> Option<Vec<u8>> {
    let mut uris = String::new();
    // GNOME's copy/cut/link header isn't a URI; never preserve a cut operation.
    for entry in uri_list_entries(text) {
        let Some((scheme, _)) = entry.split_once(':') else {
            continue;
        };
        if scheme.eq_ignore_ascii_case("file") {
            let Some(path) = file_uri_path(entry) else {
                continue;
            };
            uris.push_str(&path_uri(&path));
        } else if !files_only
            && ["http", "https", "ftp", "mailto"]
                .iter()
                .any(|s| scheme.eq_ignore_ascii_case(s))
            && is_uri(entry)
        {
            uris.push_str(entry);
        } else {
            continue;
        }
        uris.push_str("\r\n");
        if uris.len() > MAX_ITEM {
            return None;
        }
    }
    (!uris.is_empty()).then(|| uris.into_bytes())
}

/// Canonical form of a captured item; `None` when nothing usable is left.
pub fn normalize(mime: &str, data: Vec<u8>) -> Option<(String, Vec<u8>)> {
    if data.is_empty() || data.len() > MAX_ITEM {
        return None;
    }
    let (base, charset) = split_mime(mime);
    if base == GNOME_FILES || base == "text/uri-list" {
        let text = decode(&data, charset.as_deref());
        return Some((
            "text/uri-list".into(),
            normalize_uris(&text, base == GNOME_FILES)?,
        ));
    }
    if base == "text/plain" || TEXT_ATOMS.contains(&base.as_str()) {
        let charset = match base.as_str() {
            "string" => Some("iso-8859-1"),
            "utf8_string" => Some("utf-8"),
            _ => charset.as_deref(),
        };
        let text = decode(&data, charset);
        if text.len() > MAX_ITEM || text.trim().is_empty() {
            return None;
        }
        let bytes = match text {
            Cow::Borrowed(s) if s.len() == data.len() => data,
            other => other.into_owned().into_bytes(),
        };
        return Some((PLAIN_UTF8.into(), bytes));
    }
    (!data.iter().all(u8::is_ascii_whitespace)).then(|| (mime.to_owned(), data))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normalized(mime: &str, data: &[u8]) -> Option<(String, Vec<u8>)> {
        normalize(mime, data.to_vec())
    }

    #[test]
    fn declared_encoding_takes_precedence_over_nul_sniffing() {
        for mime in ["UTF8_STRING", "text/plain; charset=UTF-8"] {
            for bytes in [b"abc\0", b"a\0bc"] {
                assert_eq!(normalized(mime, bytes).unwrap().1, b"abc");
            }
        }
        assert_eq!(decode(b"\x80", Some("windows-1252")), "€");
        assert!(normalized("text/plain", "\u{2003} \u{a0}".as_bytes()).is_none());
    }

    #[test]
    fn local_uri_round_trip_preserves_unix_bytes() {
        let path = Path::new(std::ffi::OsStr::from_bytes(b"/a b/%\xff#c"));
        assert_eq!(file_uri_path(&path_uri(path)).as_deref(), Some(path));
        assert_eq!(file_uri_path("file:///a/../b/../../c"), Some("/c".into()));
        assert!(file_uri_path("file:///a%00b").is_none());
        assert_eq!(
            file_uri_path("file://LOCALHOST/a%3Fb%23c?query#fragment"),
            Some("/a?b#c".into())
        );
        assert!(file_uri_path("file://remote?ignored=/tmp").is_none());
    }

    #[test]
    fn file_lists_become_uri_lists() {
        let got = normalized(
            "x-special/gnome-copied-files",
            b"cut\nfile:///tmp/a%20b\nfile:///tmp/../etc/x\nhttp://e.com\n",
        );
        assert_eq!(
            got,
            Some((
                "text/uri-list".to_owned(),
                b"file:///tmp/a%20b\r\nfile:///etc/x\r\n".to_vec()
            ))
        );
        let got = normalized("text/uri-list", b"# c\nhttps://e.com/x\njavascript:x\n").unwrap();
        assert_eq!(got.1, b"https://e.com/x\r\n");
        assert_eq!(normalized("text/uri-list", b"javascript:alert(1)"), None);
        assert_eq!(normalized("text/uri-list", b"file://host/etc/x"), None);
    }

    #[test]
    fn text_is_utf8() {
        let got = normalized("UTF8_STRING", "çay".as_bytes()).unwrap();
        assert_eq!(got, (PLAIN_UTF8.to_owned(), "çay".as_bytes().to_vec()));
        let got = normalized("STRING", b"\xe7ay").unwrap();
        assert_eq!(got.1, "çay".as_bytes());
        let got = normalized("text/plain", b"\xff\xfeh\0i\0").unwrap();
        assert_eq!(got.1, b"hi");
        assert_eq!(normalized("text/plain", b"  \n\t "), None);
        assert_eq!(
            normalized("image/png", b"\x89PNG").unwrap(),
            ("image/png".to_owned(), b"\x89PNG".to_vec())
        );
    }
}
