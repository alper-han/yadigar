//! One clipboard item: its content, compressed or on disk, and its summary.

use std::cell::OnceCell;
use std::io::{self, Read};
use std::sync::Arc;

use gtk::glib;
use memchr::memmem::Finder;
use sha2::{Digest, Sha256};

use crate::actions::CopyMode;
use crate::classify::{
    DESCRIBE_BYTES, Detail, Kind, Summary, describe, describe_prefix, is_json, one_line, plain_text,
};
use crate::i18n::{Lang, without_isolates};
use crate::normalize::{MAX_ITEM, PLAIN_UTF8, normalize};
use crate::transform::without_tracking;
use crate::vault::{Keeper, Vault, hex};

const SEARCH_BYTES: usize = 4096;
/// Below this size, compression saves less than its search sample costs.
pub(super) const PACK_BYTES: usize = 16 * 1024;
/// The fastest regular level. Higher ones hardly shrink clipboard items further.
const PACK_LEVEL: i32 = 1;
/// Enough of a compressed file to restore its first `DESCRIBE_BYTES`: zstd
/// works in blocks of up to 128 KiB, and never makes one noticeably larger.
const PACKED_HEAD: usize = DESCRIBE_BYTES + 2 * 128 * 1024;
// A single atomic favorite: normalized UTF-8 (never contains NUL), NUL, raw HTML.
const RICH: &str = "application/x-yadigar-text-html";

#[derive(Clone, Debug)]
pub struct Entry {
    /// Identifies the content in memory. Never written outside a vault.
    pub key: String,
    pub stamp_ms: i64,
    pub mime: String,
    pub(super) source: Source,
    pub summary: Summary,
    pub pinned: bool,
    /// The user's name for a favorite. Never without a star.
    pub title: Option<String>,
    pub(super) saved: Option<Saved>,
    search_text: OnceCell<String>,
}

/// The encrypted file of a favorite.
#[derive(Clone, Debug)]
pub(super) struct Saved {
    pub vault: Arc<Vault>,
    pub name: String,
    /// Compressed before encryption.
    packed: bool,
}

#[derive(Clone, Debug)]
pub enum Source {
    Memory(Content),
    /// Compressed, or only on disk. A worker turns it into content.
    Deferred {
        size: usize,
        plain_len: Option<usize>,
        sample: glib::Bytes,
        packed: Option<glib::Bytes>,
    },
}

/// Compress an item when that clearly saves memory; safe off the main thread.
fn pack(mime: &str, content: Content) -> Source {
    let stored = content.stored();
    let size = stored.len();
    // PNG, JPEG, WebP and GIF are compressed already.
    let dense = mime.starts_with("image/")
        && !["image/bmp", "image/tiff"]
            .iter()
            .any(|raw| mime.eq_ignore_ascii_case(raw));
    if size < PACK_BYTES || dense {
        return Source::Memory(content);
    }
    let Ok(packed) = zstd::bulk::compress(stored, PACK_LEVEL) else {
        return Source::Memory(content);
    };
    let sample = search_sample(mime, &content.data);
    if packed.len() + sample.len() > size / 4 * 3 {
        return Source::Memory(content);
    }
    Source::Deferred {
        size,
        plain_len: content.rich.as_ref().map(|_| content.data.len()),
        sample,
        packed: Some(glib::Bytes::from_owned(packed.into_boxed_slice())),
    }
}

fn unpack(packed: &[u8], size: usize) -> io::Result<Vec<u8>> {
    if size > MAX_ITEM {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let data = zstd::bulk::decompress(packed, size)?;
    if data.len() != size {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(data)
}

/// The first `DESCRIBE_BYTES` of an item, from the start of its compressed form.
fn unpack_head(packed: &[u8]) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    zstd::stream::read::Decoder::with_buffer(packed)?
        .take(DESCRIBE_BYTES as u64)
        .read_to_end(&mut head)
        .map_err(|_| io::ErrorKind::InvalidData)?;
    Ok(head)
}

/// Only complete, validated bytes can reach an action or a decoder.
#[derive(Clone, Debug)]
pub struct Content {
    pub data: glib::Bytes,
    pub(super) rich: Option<glib::Bytes>,
}

impl Content {
    fn parse(payload: Vec<u8>, rich: bool) -> Option<Self> {
        let payload = glib::Bytes::from_owned(payload.into_boxed_slice());
        if !rich {
            return Some(Self {
                data: payload,
                rich: None,
            });
        }
        let end = memchr::memchr(0, &payload)?;
        if end == 0 || end + 1 == payload.len() || std::str::from_utf8(&payload[..end]).is_err() {
            return None;
        }
        Some(Self {
            data: glib::Bytes::from_bytes(&payload, ..end),
            rich: Some(payload),
        })
    }

    /// The bytes that a file keeps, with the formatting.
    pub fn stored(&self) -> &glib::Bytes {
        self.rich.as_ref().unwrap_or(&self.data)
    }

    pub fn formatted(&self) -> glib::Bytes {
        match &self.rich {
            Some(payload) => glib::Bytes::from_bytes(payload, self.data.len() + 1..),
            None => self.data.clone(),
        }
    }
}

// Match Turkish text typed with either a Turkish or an ASCII keyboard.
pub(super) fn fold(text: &str) -> String {
    if !text.contains(['İ', 'ı']) {
        return text.to_lowercase();
    }
    text.chars()
        .flat_map(|c| match c {
            'İ' | 'ı' => 'i'.to_lowercase(),
            _ => c.to_lowercase(),
        })
        .collect()
}

impl Entry {
    pub fn resident(&self) -> Option<&Content> {
        match &self.source {
            Source::Memory(content) => Some(content),
            Source::Deferred { .. } => None,
        }
    }

    /// Other ways to copy this item, judged by its summary and sample.
    pub fn copy_modes(&self) -> Vec<CopyMode> {
        let summary = &self.summary;
        let mut modes = Vec::new();
        let target = summary.target.as_deref();
        if summary.kind == Kind::Url && target.and_then(without_tracking).is_some() {
            modes.push(CopyMode::Clean);
        }
        let several = matches!(summary.detail,
            Detail::Lines { lines, .. } | Detail::LinesSize { lines, .. } if lines > 1);
        if several && matches!(summary.kind, Kind::Text | Kind::Code | Kind::Html) {
            modes.push(CopyMode::OneLine);
        }
        if self.mime == PLAIN_UTF8 && self.may_be_json() {
            modes.push(CopyMode::Json);
        }
        modes
    }

    /// Only the start of a long text is judged.
    fn may_be_json(&self) -> bool {
        let sample = self.sample();
        if sample.len() == self.plain_len().unwrap_or_else(|| self.size()) {
            return std::str::from_utf8(sample).is_ok_and(is_json);
        }
        let mut signs = sample.iter().filter(|b| !b.is_ascii_whitespace());
        match (signs.next(), signs.next()) {
            (Some(b'{'), Some(b'"')) => true,
            (Some(b'['), Some(next)) => next.is_ascii_digit() || b"{[\"-tfn".contains(next),
            _ => false,
        }
    }

    /// The complete item without disk I/O, compressed or not.
    pub fn in_memory(&self) -> Option<Source> {
        match &self.source {
            Source::Deferred { packed: None, .. } => None,
            source => Some(source.clone()),
        }
    }

    /// A favorite read back from disk to stay in memory. Runs on a worker,
    /// like `content`.
    pub fn reload(&self) -> io::Result<Source> {
        Ok(pack(&self.mime, self.content()?))
    }

    pub fn size(&self) -> usize {
        match &self.source {
            Source::Memory(content) => content.stored().len(),
            Source::Deferred { size, .. } => *size,
        }
    }

    /// Bytes this item keeps in memory.
    pub(super) fn footprint(&self) -> usize {
        match &self.source {
            Source::Memory(content) => content.stored().len(),
            Source::Deferred { sample, packed, .. } => {
                sample.len() + packed.as_ref().map_or(0, |packed| packed.len())
            }
        }
    }

    fn plain_len(&self) -> Option<usize> {
        match &self.source {
            Source::Memory(content) => content.rich.as_ref().map(|_| content.data.len()),
            Source::Deferred { plain_len, .. } => *plain_len,
        }
    }

    fn stored_mime(&self) -> &str {
        if self.plain_len().is_some() {
            RICH
        } else {
            &self.mime
        }
    }

    /// Decompression, disk I/O, decryption and verification run on a worker,
    /// not the GTK thread.
    pub fn content(&self) -> io::Result<Content> {
        let (size, rich, packed) = match &self.source {
            Source::Memory(content) => return Ok(content.clone()),
            Source::Deferred {
                size,
                plain_len,
                packed,
                ..
            } => (*size, plain_len.is_some(), packed),
        };
        let raw = if let Some(packed) = packed {
            unpack(packed, size)?
        } else {
            let saved = self.saved.as_ref().ok_or(io::ErrorKind::InvalidData)?;
            let mut raw = saved.vault.read(&saved.name)?;
            if saved.packed {
                raw = unpack(&raw, size)?;
            }
            if raw.len() != size || key_of(self.stored_mime(), &raw) != self.key {
                return Err(io::ErrorKind::InvalidData.into());
            }
            raw
        };
        Content::parse(raw, rich).ok_or(io::ErrorKind::InvalidData.into())
    }

    pub(super) fn keeper(&self) -> Option<Keeper> {
        self.saved.as_ref().map(|saved| saved.vault.keeper)
    }

    fn sample(&self) -> &[u8] {
        match &self.source {
            Source::Memory(content) => &content.data[..content.data.len().min(SEARCH_BYTES)],
            Source::Deferred { sample, .. } => sample,
        }
    }

    /// Name a favorite, or take the name away. Returns the previous one.
    pub(super) fn set_title(&mut self, title: Option<String>) -> Option<String> {
        self.search_text = OnceCell::new();
        std::mem::replace(&mut self.title, title)
    }

    /// Back to an ordinary item. Its file is not touched.
    pub(super) fn unstar(&mut self) {
        self.pinned = false;
        self.saved = None;
        self.set_title(None);
    }

    /// Give a star its file in `vault`. Returns the bytes to write, or `None`
    /// when they are not in memory.
    pub(super) fn save_in(&mut self, vault: Arc<Vault>) -> Option<(String, glib::Bytes)> {
        let (stored, packed) = match &self.source {
            Source::Memory(content) => (content.stored().clone(), false),
            Source::Deferred { packed, .. } => (packed.clone()?, true),
        };
        let name = glib::uuid_string_random().to_string();
        self.saved = Some(Saved {
            vault,
            name: name.clone(),
            packed,
        });
        Some((name, stored))
    }

    /// What every index says about a favorite.
    fn describe_in(&self, index: &glib::KeyFile, group: &str) {
        index.set_string(group, "key", &self.key);
        index.set_string(group, "mime", self.stored_mime());
        index.set_int64(group, "stamp", self.stamp_ms);
        if let Some(title) = &self.title {
            index.set_string(group, "title", title);
        }
    }

    /// Add this favorite to the index of a backup.
    pub fn back_up_in(&self, index: &glib::KeyFile, group: &str) {
        self.describe_in(index, group);
        index.set_uint64(group, "size", self.size() as u64);
    }

    /// Add this favorite to the index of its vault.
    pub(super) fn list_in(&self, index: &glib::KeyFile) {
        let Some(saved) = &self.saved else { return };
        self.describe_in(index, &saved.name);
        if saved.packed {
            index.set_uint64(&saved.name, "size", self.size() as u64);
        }
        if self.size() > DESCRIBE_BYTES {
            if let Some(n) = self.plain_len() {
                index.set_uint64(&saved.name, "plain_bytes", n as u64);
            }
            if let Detail::LinesSize { lines, .. } = self.summary.detail {
                index.set_uint64(&saved.name, "lines", lines as u64);
            }
        }
    }

    /// Whether a saved favorite is too large to stay in memory too.
    pub(super) fn over_budget(&self, remaining: &mut usize) -> bool {
        if matches!(self.source, Source::Deferred { packed: None, .. }) {
            return false;
        }
        let footprint = self.footprint();
        if self.size() > DESCRIBE_BYTES || footprint > *remaining {
            return true;
        }
        *remaining -= footprint;
        false
    }

    pub(super) fn keep_on_disk(&mut self) {
        self.source = Source::Deferred {
            size: self.size(),
            plain_len: self.plain_len(),
            sample: search_sample(&self.mime, self.sample()),
            packed: None,
        };
    }

    pub(super) fn is_saved_as(&self, name: &str) -> bool {
        self.saved.as_ref().is_some_and(|saved| saved.name == name)
    }

    /// The outcome of writing or removing the file is still open.
    pub(super) fn unsettled(&self) -> bool {
        self.saved
            .as_ref()
            .is_some_and(|saved| saved.vault.pending(&saved.name))
    }

    /// Whether every word occurs in the name, the text or the details below it.
    pub(super) fn matches(&self, words: &[Finder<'_>], lang: Lang) -> bool {
        let text = self.search_text.get_or_init(|| {
            let mut text = String::new();
            if let Some(title) = &self.title {
                text = fold(title);
                text.push('\n');
            }
            text.push_str(&fold(&self.summary.label));
            // Bound search work independently of the payload size. Never scan
            // an entire large clipboard entry on each keypress.
            let sample = self.sample();
            if self.mime == PLAIN_UTF8
                && sample != self.summary.label.as_bytes()
                && let Some(body) = sample.utf8_chunks().next()
            {
                text.push('\n');
                text.push_str(&fold(body.valid()));
            } else if self.summary.html
                && self.plain_len().is_none()
                && let Some(body) = plain_text(&self.mime, sample)
            {
                text.push('\n');
                text.push_str(&fold(&body));
            }
            text
        });
        let mut detail = None;
        words.iter().all(|word| {
            word.find(text.as_bytes()).is_some() || {
                let detail = detail.get_or_insert_with(|| {
                    fold(&without_isolates(self.summary.detail.render(lang)))
                });
                word.find(detail.as_bytes()).is_some()
            }
        })
    }
}

/// A name as shown and saved: one line of limited length, or none.
pub(super) fn clean_title(title: &str) -> Option<String> {
    Some(one_line(title)).filter(|title| !title.is_empty())
}

fn search_sample(mime: &str, prefix: &[u8]) -> glib::Bytes {
    if mime.starts_with("image/") {
        glib::Bytes::from_static(b"")
    } else {
        glib::Bytes::from(&prefix[..prefix.len().min(SEARCH_BYTES)])
    }
}

pub(super) fn key_of(mime: &str, data: &[u8]) -> String {
    // Saved favorites are checked against this format: MIME, NUL, payload.
    let mut sum = Sha256::new();
    sum.update(mime.as_bytes());
    sum.update([0]);
    sum.update(data);
    hex(&sum.finalize())
}

fn build(mime: String, data: Vec<u8>, stamp_ms: i64, key: String) -> Option<Entry> {
    let rich = mime == RICH;
    let content = Content::parse(data, rich)?;
    let mime = if rich { PLAIN_UTF8.to_owned() } else { mime };
    let mut summary = describe(&mime, &content.data);
    summary.html |= rich;
    let source = pack(&mime, content);
    Some(Entry {
        key,
        stamp_ms,
        mime,
        source,
        summary,
        pinned: false,
        title: None,
        saved: None,
        search_text: OnceCell::new(),
    })
}

/// What `Entry::back_up_in` wrote to the index of a backup.
pub struct Backup {
    key: String,
    mime: String,
    stamp_ms: i64,
    title: Option<String>,
    pub size: usize,
}

impl Backup {
    pub fn listed(index: &glib::KeyFile, group: &str) -> Option<Self> {
        let text = |field: &str| index.string(group, field).ok().map(|s| s.to_string());
        Some(Self {
            key: text("key")?,
            mime: text("mime")?,
            stamp_ms: index.int64(group, "stamp").ok()?.max(0),
            title: text("title").and_then(|title| clean_title(&title)),
            size: index.uint64(group, "size").ok()?.try_into().ok()?,
        })
    }

    pub fn fits(&self, data: &[u8]) -> bool {
        data.len() == self.size && key_of(&self.mime, data) == self.key
    }

    /// The item, not starred yet, but with its name for `Store::restore`.
    pub fn into_entry(self, data: Vec<u8>) -> Option<Entry> {
        let entry = build(self.mime, data, self.stamp_ms, self.key)?;
        Some(Entry {
            title: self.title,
            ..entry
        })
    }
}

/// Read what `Entry::list_in` wrote to an index, and the start of the file.
/// `None` for a file that is damaged or does not match its record.
pub(super) fn read_favorite(
    vault: &Arc<Vault>,
    name: &str,
    index: &glib::KeyFile,
) -> io::Result<Option<Entry>> {
    let text = |field: &str| index.string(name, field).map(|s| s.to_string());
    let (Ok(key), Ok(mime)) = (text("key"), text("mime")) else {
        return Ok(None);
    };
    let stamp_ms = index.int64(name, "stamp").unwrap_or(0).max(0);
    let title = text("title").ok().and_then(|title| clean_title(&title));
    let number = |field: &str| {
        index
            .uint64(name, field)
            .ok()
            .and_then(|n| usize::try_from(n).ok())
    };
    // Only compressed files have their real size in the index.
    let unpacked = number("size");
    let head = match unpacked {
        None => vault.read_head(name, 0),
        Some(size) => vault
            .read_head(name, PACKED_HEAD)
            .and_then(|(packed, _)| Ok((unpack_head(&packed)?, size))),
    };
    let (head, size) = match head {
        Ok(head) => head,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidData
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let saved = Some(Saved {
        vault: vault.clone(),
        name: name.to_owned(),
        packed: unpacked.is_some(),
    });
    if size == head.len() {
        if key_of(&mime, &head) != key {
            return Ok(None);
        }
        return Ok(build(mime, head, stamp_ms, key).map(|entry| Entry {
            pinned: true,
            title,
            saved,
            ..entry
        }));
    }

    // The separator of a rich favorite may lie beyond the first chunk.
    // The complete record is always split and verified again before use.
    let plain_len = (mime == RICH).then(|| {
        memchr::memchr(0, &head)
            .or_else(|| number("plain_bytes").filter(|&n| n >= head.len() && n < size))
            .unwrap_or(size)
    });
    let mime = if plain_len.is_some() {
        PLAIN_UTF8.to_owned()
    } else {
        mime
    };
    let visible_len = plain_len.unwrap_or(size);
    let head = &head[..visible_len.min(head.len())];
    let mut summary = describe_prefix(&mime, head, visible_len, || {
        number("lines")
            .filter(|&n| n > 0 && n <= visible_len)
            .unwrap_or(1)
    });
    summary.html |= plain_len.is_some();
    let source = Source::Deferred {
        size,
        plain_len,
        sample: search_sample(&mime, head),
        packed: None,
    };
    Ok(Some(Entry {
        key,
        stamp_ms,
        mime,
        source,
        summary,
        pinned: true,
        title,
        saved,
        search_text: OnceCell::new(),
    }))
}

/// Normalize, classify and hash a captured item; safe off the main thread.
pub fn make_entry(mime: &str, data: Vec<u8>, stamp_ms: i64) -> Option<Entry> {
    let (mime, data) = normalize(mime, data)?;
    let key = key_of(&mime, &data);
    build(mime, data, stamp_ms, key)
}

pub fn make_rich_entry(mime: &str, data: Vec<u8>, html: Vec<u8>, stamp_ms: i64) -> Option<Entry> {
    // Some owners advertise their HTML bytes unchanged under every text alias.
    // There is no independent plain rendition to prefer or store in that case.
    if data == html {
        return make_entry("text/html", html, stamp_ms);
    }
    let Some((mime, mut plain)) = normalize(mime, data) else {
        return make_entry("text/html", html, stamp_ms);
    };
    if html.len() < MAX_ITEM - plain.len() && !html.iter().all(u8::is_ascii_whitespace) {
        plain.reserve_exact(1 + html.len());
        plain.push(0);
        plain.extend_from_slice(&html);
        let key = key_of(RICH, &plain);
        build(RICH.to_owned(), plain, stamp_ms, key)
    } else {
        let key = key_of(&mime, &plain);
        build(mime, plain, stamp_ms, key)
    }
}

/// One item made of several, in their order: files among files, and else text
/// with each item on its own line. Reads contents, so it runs on a worker.
pub fn join(entries: &[Entry], stamp_ms: i64) -> io::Result<(Entry, Content)> {
    let size: usize = entries.iter().map(Entry::size).sum();
    if size > MAX_ITEM {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let files = entries.iter().all(|entry| entry.summary.kind.is_file());
    let mut data = Vec::with_capacity(size + entries.len());
    for entry in entries {
        let content = entry.content()?;
        let text = if files {
            String::from_utf8_lossy(&content.data)
        } else {
            plain_text(&entry.mime, &content.data).ok_or(io::ErrorKind::InvalidInput)?
        };
        if !data.is_empty() && !data.ends_with(b"\n") {
            data.push(b'\n');
        }
        data.extend_from_slice(text.as_bytes());
    }
    let mime = if files { "text/uri-list" } else { PLAIN_UTF8 };
    let entry = make_entry(mime, data, stamp_ms).ok_or(io::ErrorKind::InvalidData)?;
    let content = entry.content()?;
    Ok((entry, content))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn item_keys_never_change() {
        // Saved favorites with another key would count as damaged.
        let key = key_of(PLAIN_UTF8, "İşık".as_bytes());
        assert_eq!(
            key,
            "4a8dcaef563c30f984202c2e356e7b1a9ef1970bfbe5b28cfdb9f4be3879a79e"
        );
    }

    /// Bytes that do not compress.
    pub fn noise(len: usize) -> Vec<u8> {
        let mut state = 1u64;
        let next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 32) as u8
        };
        std::iter::repeat_with(next).take(len).collect()
    }

    #[test]
    fn only_items_that_shrink_are_compressed() {
        let words = "Merhaba dünya, bugün hava güzel.\n".repeat(4096);
        let source = |mime: &str, data: &[u8]| {
            let entry = make_entry(mime, data.to_vec(), 1).unwrap();
            assert_eq!(entry.content().unwrap().data.as_ref(), data);
            assert_eq!(entry.size(), data.len());
            assert_eq!(entry.resident().is_none(), entry.footprint() < entry.size());
            entry.resident().is_none()
        };
        let end = words.floor_char_boundary(PACK_BYTES - 1);
        assert!(!source(PLAIN_UTF8, &words.as_bytes()[..end]));
        assert!(source(PLAIN_UTF8, words.as_bytes()));
        assert!(source("text/html", words.as_bytes()));
        assert!(source("image/bmp", &vec![7; PACK_BYTES]));
        assert!(source("Image/TIFF", &vec![7; PACK_BYTES]));
        assert!(!source("image/bmp", &noise(PACK_BYTES)));
        for mime in ["image/png", "image/jpeg", "image/webp", "image/gif"] {
            assert!(!source(mime, &vec![7; PACK_BYTES]));
        }
    }

    #[test]
    fn other_ways_to_copy_fit_the_item() {
        use CopyMode::{Clean, Json, OneLine};
        let modes = |mime: &str, data: &str| {
            let entry = make_entry(mime, data.as_bytes().to_vec(), 1).unwrap();
            entry.copy_modes()
        };
        let long = "1, ".repeat(SEARCH_BYTES);
        for (text, expected) in [
            ("https://example.org/?utm_source=a", &[Clean][..]),
            ("https://example.org/?q=a", &[]),
            ("one line", &[]),
            ("two\nlines", &[OneLine]),
            ("{\"a\": 1}", &[Json]),
            ("[1,\n2]", &[OneLine, Json]),
            ("[1,\n2", &[OneLine]),
            (&format!("[{long}1]"), &[Json]),
            (&format!("[x{long}"), &[]),
        ] {
            assert_eq!(modes(PLAIN_UTF8, text), expected, "{text:.40}");
        }
        assert_eq!(modes("text/html", "<p>two</p><p>lines</p>"), [OneLine]);
        let links = "https://a.org/?gclid=1\r\nhttps://b.org/\r\n";
        assert_eq!(modes("text/uri-list", links), [Clean]);
        assert!(modes("text/uri-list", "file:///a?utm_a=1\r\n").is_empty());
        assert!(modes("image/png", "{\"a\": 1}").is_empty());
    }

    #[test]
    fn several_items_join_in_order() {
        let text = |s: &str| make_entry(PLAIN_UTF8, s.as_bytes().to_vec(), 1).unwrap();
        let html = make_entry("text/html", b"<b>bold</b>".to_vec(), 1).unwrap();
        let files = |s: &str| make_entry("text/uri-list", s.as_bytes().to_vec(), 1).unwrap();
        let (one, two) = (files("file:///a%20b\r\nfile:///c"), files("file:///d"));
        for (entries, mime, expected) in [
            (
                vec![text("b\n"), text(" a"), html],
                PLAIN_UTF8,
                "b\n a\nbold",
            ),
            (
                vec![two.clone(), one.clone()],
                "text/uri-list",
                "file:///d\r\nfile:///a%20b\r\nfile:///c\r\n",
            ),
            (
                vec![text("file:///x"), two.clone()],
                "text/uri-list",
                "file:///x\r\nfile:///d\r\n",
            ),
            (vec![one, text("a")], PLAIN_UTF8, "/a b\n/c\na"),
        ] {
            let (entry, content) = join(&entries, 9).unwrap();
            assert_eq!((entry.mime.as_str(), entry.stamp_ms), (mime, 9));
            assert_eq!(std::str::from_utf8(&content.data).unwrap(), expected);
        }
        let image = make_entry("image/png", vec![1; 9], 1).unwrap();
        assert!(join(&[text("a"), image], 9).is_err());
        let half = make_entry("image/png", vec![1; MAX_ITEM / 2 + 1], 1).unwrap();
        let error = join(&[half.clone(), half], 9).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
    }

    #[test]
    fn rich_text_fallbacks_keep_usable_content() {
        let html = b"<p>first</p><p>second</p>";
        let entry = make_rich_entry(PLAIN_UTF8, vec![], html.to_vec(), 1).unwrap();
        assert_eq!(entry.summary.label, "first");
        assert!(entry.matches(&[Finder::new("second")], Lang::En));
        let plain = b"  https://example.org/ \n";
        let entry = make_rich_entry(PLAIN_UTF8, plain.to_vec(), vec![1; MAX_ITEM], 1).unwrap();
        assert_eq!(entry.summary.kind, Kind::Url);
        assert_eq!(entry.content().unwrap().data.as_ref(), plain);
        assert!(!entry.summary.html);
    }
}
