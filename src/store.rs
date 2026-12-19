//! In-memory session history plus favorites persisted under the data dir.

use std::cell::OnceCell;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::glib;
use memchr::memmem::Finder;
use sha2::{Digest, Sha256};

use crate::classify::{DESCRIBE_BYTES, Detail, Summary, describe, describe_prefix};
use crate::config;
use crate::i18n::Lang;
use crate::normalize::{MAX_ITEM, PLAIN_UTF8, normalize};

const MAX_TOTAL: usize = 128 * 1024 * 1024;
const MAX_COUNT: usize = 750;
const SEARCH_BYTES: usize = 4096;
const FAVORITE_BYTES: usize = 8 * 1024 * 1024;
// A single atomic favorite: normalized UTF-8 (never contains NUL), NUL, raw HTML.
const RICH: &str = "application/x-yadigar-text-html";

#[derive(Clone, Debug)]
pub struct Entry {
    pub key: String,
    pub stamp_ms: i64,
    pub mime: String,
    source: Source,
    pub summary: Summary,
    pub pinned: bool,
    search_text: OnceCell<String>,
}

#[derive(Clone, Debug)]
enum Source {
    Memory(Content),
    Favorite {
        path: PathBuf,
        size: usize,
        plain_len: Option<usize>,
        sample: glib::Bytes,
    },
}

/// Only complete, validated bytes can reach an action or a decoder.
#[derive(Clone, Debug)]
pub struct Content {
    pub data: glib::Bytes,
    rich: Option<glib::Bytes>,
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

    fn stored(&self) -> &glib::Bytes {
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
fn fold(text: &str) -> String {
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
            Source::Favorite { .. } => None,
        }
    }

    pub fn size(&self) -> usize {
        match &self.source {
            Source::Memory(content) => content.stored().len(),
            Source::Favorite { size, .. } => *size,
        }
    }

    fn plain_len(&self) -> Option<usize> {
        match &self.source {
            Source::Memory(content) => content.rich.as_ref().map(|_| content.data.len()),
            Source::Favorite { plain_len, .. } => *plain_len,
        }
    }

    fn stored_mime(&self) -> &str {
        if self.plain_len().is_some() {
            RICH
        } else {
            &self.mime
        }
    }

    /// Disk I/O and verification run on a worker, not the GTK thread.
    pub fn content(&self) -> io::Result<Content> {
        match &self.source {
            Source::Memory(content) => Ok(content.clone()),
            Source::Favorite {
                path,
                size,
                plain_len,
                ..
            } => {
                let raw = config::read_regular(path, *size)?;
                if raw.len() != *size || key_of(self.stored_mime(), &raw) != self.key {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Content::parse(raw, plain_len.is_some()).ok_or(io::ErrorKind::InvalidData.into())
            }
        }
    }

    fn sample(&self) -> &[u8] {
        match &self.source {
            Source::Memory(content) => &content.data[..content.data.len().min(SEARCH_BYTES)],
            Source::Favorite { sample, .. } => sample,
        }
    }

    fn budget_favorite(item: &mut Rc<Self>, dir: &Path, remaining: &mut usize) {
        if item.resident().is_none() {
            return;
        }
        if item.size() > DESCRIBE_BYTES || item.size() > *remaining {
            Rc::make_mut(item).source = Source::Favorite {
                path: dir.join("favorites").join(&item.key),
                size: item.size(),
                plain_len: item.plain_len(),
                sample: search_sample(&item.mime, item.sample()),
            };
        } else {
            *remaining -= item.size();
        }
    }

    fn matches(&self, query: &Finder<'_>, lang: Lang) -> bool {
        let text = self.search_text.get_or_init(|| {
            let mut text = fold(&self.summary.label);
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
                && let Some(body) = crate::classify::plain_text(&self.mime, sample)
            {
                text.push('\n');
                text.push_str(&fold(&body));
            }
            text
        });
        if query.find(text.as_bytes()).is_some() {
            return true;
        }
        let detail = self.summary.detail.render(lang);
        let detail = if query.needle().contains(&b' ') {
            format!("{} {detail}", self.summary.label)
        } else {
            detail
        };
        query.find(fold(&detail).as_bytes()).is_some()
    }
}

fn search_sample(mime: &str, prefix: &[u8]) -> glib::Bytes {
    if mime.starts_with("image/") {
        glib::Bytes::from_static(b"")
    } else {
        glib::Bytes::from(&prefix[..prefix.len().min(SEARCH_BYTES)])
    }
}

fn key_of(mime: &str, data: &[u8]) -> String {
    // Keep the original MIME + NUL + payload format for existing favorites.
    let mut sum = Sha256::new();
    sum.update(mime.as_bytes());
    sum.update([0]);
    sum.update(data);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut key = String::with_capacity(64);
    for byte in sum.finalize() {
        key.push(HEX[usize::from(byte >> 4)] as char);
        key.push(HEX[usize::from(byte & 15)] as char);
    }
    key
}

fn build(mime: String, data: Vec<u8>, stamp_ms: i64, key: String) -> Option<Entry> {
    let rich = mime == RICH;
    let content = Content::parse(data, rich)?;
    let mime = if rich { PLAIN_UTF8.to_owned() } else { mime };
    let mut summary = describe(&mime, &content.data);
    summary.html |= rich;
    Some(Entry {
        key,
        stamp_ms,
        mime,
        source: Source::Memory(content),
        summary,
        pinned: false,
        search_text: OnceCell::new(),
    })
}

fn read_favorite(
    path: PathBuf,
    key: String,
    mime: String,
    stamp_ms: i64,
    index: &glib::KeyFile,
) -> io::Result<Option<Entry>> {
    let (mut file, len) = config::open_regular(&path)?;
    if len > MAX_ITEM as u64 {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let size = len as usize;
    let mut prefix = vec![0; size.min(DESCRIBE_BYTES)];
    file.read_exact(&mut prefix)?;
    if size == prefix.len() {
        if key_of(&mime, &prefix) != key {
            remove_missing_ok(&path)?;
            return Ok(None);
        }
        return Ok(build(mime, prefix, stamp_ms, key));
    }

    // Legacy rich favorites may have their separator beyond the prefix.
    // The complete record is always split and verified again before use.
    let plain_len = if mime == RICH {
        Some(
            memchr::memchr(0, &prefix)
                .or_else(|| {
                    index
                        .uint64(&key, "plain_bytes")
                        .ok()
                        .and_then(|n| usize::try_from(n).ok())
                        .filter(|&n| n >= prefix.len() && n < size)
                })
                .unwrap_or(size),
        )
    } else {
        None
    };
    let mime = if plain_len.is_some() {
        PLAIN_UTF8.to_owned()
    } else {
        mime
    };
    let visible_len = plain_len.unwrap_or(size);
    let prefix = &prefix[..visible_len.min(prefix.len())];
    let mut summary = describe_prefix(&mime, prefix, visible_len, || {
        index
            .uint64(&key, "lines")
            .ok()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n > 0 && n <= visible_len)
            .unwrap_or(1)
    });
    summary.html |= plain_len.is_some();
    let source = Source::Favorite {
        path,
        size,
        plain_len,
        sample: search_sample(&mime, prefix),
    };
    Ok(Some(Entry {
        key,
        stamp_ms,
        mime,
        source,
        summary,
        pinned: true,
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

fn valid_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub struct Store {
    dir: PathBuf,
    /// Newest first.
    entries: Vec<Rc<Entry>>,
    /// Never replace an index that we could not read completely.
    read_only: bool,
    session_only: bool,
}

impl Store {
    /// Never access the favorites directory in session-only mode.
    pub fn load(dir: PathBuf, session_only: bool) -> Self {
        let mut store = Self {
            dir,
            entries: Vec::new(),
            read_only: false,
            session_only,
        };
        if session_only {
            return store;
        }
        if let Err(e) = store.load_favorites() {
            eprintln!("yadigar: favorites are read-only: {e}");
            store.read_only = true;
        }
        store.entries.sort_by_key(|e| std::cmp::Reverse(e.stamp_ms));
        store
    }

    pub fn set_session_only(&mut self, session_only: bool) {
        if self.session_only == session_only {
            return;
        }
        let mut next = Self::load(self.dir.clone(), session_only);
        let saved: std::collections::HashSet<_> =
            next.entries.iter().map(|e| e.key.as_str()).collect();
        self.entries.retain_mut(|entry| {
            if (entry.pinned && !self.session_only) || saved.contains(entry.key.as_str()) {
                return false;
            }
            if entry.pinned {
                // Never convert temporary stars to persistent favorites implicitly.
                Rc::make_mut(entry).pinned = false;
            }
            true
        });
        next.entries.append(&mut self.entries);
        next.entries.sort_by_key(|e| std::cmp::Reverse(e.stamp_ms));
        next.trim();
        *self = next;
    }

    fn load_favorites(&mut self) -> io::Result<()> {
        if !self.dir.try_exists()? {
            return Ok(());
        }
        config::private_dir(&self.dir)?;
        let index = match config::read_keyfile(&self.index_path(), MAX_ITEM) {
            Ok(index) => index,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        config::private_dir(&self.dir.join("favorites"))?;
        let mut dropped = false;
        let mut remaining = FAVORITE_BYTES;
        for group in index.groups() {
            let key = group.to_string();
            if !valid_key(&key) {
                dropped = true;
                continue;
            }
            let mime = index
                .string(&key, "mime")
                .map_err(io::Error::other)?
                .to_string();
            let stamp = index.int64(&key, "stamp").unwrap_or(0).max(0);
            let path = self.payload_path(&key);
            let mut entry = match read_favorite(path, key, mime, stamp, &index) {
                Ok(Some(entry)) => entry,
                Ok(None) => {
                    dropped = true;
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    dropped = true;
                    continue;
                }
                Err(e) => return Err(e),
            };
            entry.pinned = true;
            let mut entry = Rc::new(entry);
            Entry::budget_favorite(&mut entry, &self.dir, &mut remaining);
            self.entries.push(entry);
        }
        if dropped {
            self.save_index()?;
        }
        Ok(())
    }

    fn index_path(&self) -> PathBuf {
        self.dir.join("favorites.ini")
    }

    fn payload_path(&self, key: &str) -> PathBuf {
        self.dir.join("favorites").join(key)
    }

    fn save_index(&self) -> io::Result<()> {
        if self.read_only || self.session_only {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let index = glib::KeyFile::new();
        for e in self.entries.iter().filter(|e| e.pinned) {
            index.set_string(&e.key, "mime", e.stored_mime());
            if e.size() > DESCRIBE_BYTES {
                if let Some(n) = e.plain_len() {
                    index.set_uint64(&e.key, "plain_bytes", n as u64);
                }
                if let Detail::LinesSize { lines, .. } = e.summary.detail {
                    index.set_uint64(&e.key, "lines", lines as u64);
                }
            }
            index.set_int64(&e.key, "stamp", e.stamp_ms);
        }
        let data = index.to_data();
        if data.len() > MAX_ITEM {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        config::write_private(&self.index_path(), data.as_bytes())
    }

    pub fn get(&self, key: &str) -> Option<&Rc<Entry>> {
        self.entries.iter().find(|e| e.key == key)
    }

    fn position(&self, key: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.key == key)
    }

    fn insert_sorted(&mut self, entry: Rc<Entry>) {
        let at = self
            .entries
            .partition_point(|e| e.stamp_ms > entry.stamp_ms);
        self.entries.insert(at, entry);
    }

    fn restamp(&mut self, i: usize, stamp_ms: i64) {
        if self.entries[i].stamp_ms > stamp_ms {
            return;
        }
        let mut entry = self.entries.remove(i);
        Rc::make_mut(&mut entry).stamp_ms = stamp_ms;
        let pinned = entry.pinned;
        self.insert_sorted(entry);
        if pinned
            && !self.session_only
            && let Err(e) = self.save_index()
        {
            eprintln!("yadigar: could not save favorite order: {e}");
        }
    }

    /// Add a captured item; a repeat only refreshes the stamp.
    pub fn ingest(&mut self, entry: Entry) {
        if let Some(i) = self.position(&entry.key) {
            self.restamp(i, entry.stamp_ms);
        } else {
            self.insert_sorted(Rc::new(entry));
            self.trim();
        }
    }

    pub fn touch(&mut self, key: &str, now_ms: i64) {
        if let Some(i) = self.position(key) {
            self.restamp(i, now_ms);
        }
    }

    /// Oldest unpinned items go first past 750 items or 128 MiB.
    fn trim(&mut self) {
        let mut count = 0;
        let mut total = 0;
        self.entries.retain(|e| {
            if e.pinned {
                return true;
            }
            count += 1;
            total += e.size();
            count <= MAX_COUNT && total <= MAX_TOTAL
        });
    }

    pub fn delete(&mut self, key: &str) -> io::Result<()> {
        let Some(i) = self.position(key) else {
            return Ok(());
        };
        if self.entries[i].pinned {
            self.remove_favorite(i)?;
        }
        self.entries.remove(i);
        Ok(())
    }

    pub fn pin(&mut self, key: &str) -> io::Result<()> {
        let Some(i) = self.position(key) else {
            return Ok(());
        };
        if self.entries[i].pinned {
            return Ok(());
        }
        if self.session_only {
            let mut bytes = self.entries[i].size();
            for (n, favorite) in self.entries.iter().filter(|item| item.pinned).enumerate() {
                bytes += favorite.size();
                if n + 1 >= MAX_COUNT || bytes > MAX_TOTAL {
                    return Err(io::ErrorKind::StorageFull.into());
                }
            }
            Rc::make_mut(&mut self.entries[i]).pinned = true;
            return Ok(());
        }
        if self.read_only {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        config::private_dir(&self.dir)?;
        let path = self.payload_path(key);
        let content = self.entries[i]
            .resident()
            .ok_or(io::ErrorKind::InvalidData)?;
        config::write_private(&path, content.stored())?;
        Rc::make_mut(&mut self.entries[i]).pinned = true;
        let saved = self.save_index();
        if saved.is_err() {
            Rc::make_mut(&mut self.entries[i]).pinned = false;
            let _ = fs::remove_file(path);
        } else {
            let mut remaining = FAVORITE_BYTES;
            for item in self.entries.iter_mut().filter(|e| e.pinned) {
                Entry::budget_favorite(item, &self.dir, &mut remaining);
            }
        }
        saved
    }

    fn remove_favorite(&mut self, i: usize) -> io::Result<()> {
        if self.session_only {
            Rc::make_mut(&mut self.entries[i]).pinned = false;
            return Ok(());
        }
        config::private_dir(&self.dir.join("favorites"))?;
        Rc::make_mut(&mut self.entries[i]).pinned = false;
        if let Err(e) = self.save_index() {
            Rc::make_mut(&mut self.entries[i]).pinned = true;
            return Err(e);
        }
        if let Err(e) = remove_missing_ok(&self.payload_path(&self.entries[i].key)) {
            Rc::make_mut(&mut self.entries[i]).pinned = true;
            self.save_index()?;
            return Err(e);
        }
        Ok(())
    }

    pub fn unpin(&mut self, key: &str, content: Content) -> io::Result<()> {
        let Some(i) = self.position(key) else {
            return Ok(());
        };
        if !self.entries[i].pinned {
            return Ok(());
        }
        self.remove_favorite(i)?;
        Rc::make_mut(&mut self.entries[i]).source = Source::Memory(content);
        self.trim();
        Ok(())
    }

    pub fn clear_unpinned(&mut self) {
        self.entries.retain(|e| e.pinned);
    }

    pub fn has_session_items(&self) -> bool {
        self.entries.iter().any(|e| !e.pinned)
    }

    /// Drop unpinned items older than `retention_min`; 0 keeps the session.
    pub fn prune(&mut self, now_ms: i64, retention_min: u32) -> bool {
        if retention_min == 0 {
            return false;
        }
        let cutoff = now_ms.saturating_sub(i64::from(retention_min) * 60_000);
        // Newest first: nothing can expire before the oldest entry.
        if self.entries.last().is_none_or(|e| e.stamp_ms >= cutoff) {
            return false;
        }
        let before = self.entries.len();
        self.entries.retain(|e| e.pinned || e.stamp_ms >= cutoff);
        self.entries.len() != before
    }

    /// Visit matches once, counting all tabs without materializing five lists.
    pub fn sections(
        &self,
        query: &str,
        lang: Lang,
        mut visit: impl FnMut(usize, &Rc<Entry>),
    ) -> [usize; 5] {
        let query = fold(query.trim());
        let finder = (!query.is_empty()).then(|| Finder::new(&query));
        let mut counts = [0; 5];
        for e in &self.entries {
            if let Some(query) = &finder
                && !e.matches(query, lang)
            {
                continue;
            }
            let tab = e.summary.kind.tab();
            counts[tab] += 1;
            visit(tab, e);
            if e.pinned {
                counts[4] += 1;
                visit(4, e);
            }
        }
        counts
    }

    pub fn counts(&self) -> [usize; 5] {
        self.sections("", Lang::En, |_, _| {})
    }
}

fn remove_missing_ok(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify::Kind;

    fn text(s: &str, stamp: i64) -> Entry {
        make_entry("text/plain", s.as_bytes().to_vec(), stamp).unwrap()
    }

    #[test]
    fn favorite_keys_match_existing_glib_indexes() {
        for (mime, payload) in [
            (PLAIN_UTF8, "İşık".as_bytes()),
            (RICH, b"plain\0<b>plain</b>"),
            ("image/png", &[0xff, 0, 0x80]),
        ] {
            let mut legacy = glib::Checksum::new(glib::ChecksumType::Sha256).unwrap();
            legacy.update(mime.as_bytes());
            legacy.update(b"\0");
            legacy.update(payload);
            assert_eq!(key_of(mime, payload), legacy.string().unwrap().as_str());
        }
    }

    #[test]
    fn session_star_count_limit_keeps_the_first_star_off_disk() {
        let dir = config::temp_dir();
        let mut store = Store::load(dir.clone(), true);
        let first = text("0", 0).key;
        for n in 0..750 {
            let entry = text(&n.to_string(), n);
            let key = entry.key.clone();
            store.ingest(entry);
            store.pin(&key).unwrap();
        }
        let extra = text("750", 750);
        let key = extra.key.clone();
        store.ingest(extra);
        assert_eq!(
            store.pin(&key).unwrap_err().kind(),
            io::ErrorKind::StorageFull
        );
        assert!(!store.get(&key).unwrap().pinned);
        store.clear_unpinned();
        assert_eq!(store.counts()[4], 750);
        assert!(store.get(&first).unwrap().pinned);
        assert!(dir.read_dir().unwrap().next().is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn session_star_budget_rejects_overflow_without_evicting_other_stars() {
        let dir = config::temp_dir();
        let mut store = Store::load(dir.clone(), true);
        let bytes = glib::Bytes::from_owned(vec![0; MAX_ITEM]);
        for n in 1..=MAX_TOTAL / MAX_ITEM {
            let mut entry = text(&n.to_string(), n as i64);
            entry.source = Source::Memory(Content {
                data: bytes.clone(),
                rich: None,
            });
            let key = entry.key.clone();
            store.ingest(entry);
            store.pin(&key).unwrap();
        }
        let extra = text("extra", 9);
        let key = extra.key.clone();
        store.ingest(extra);
        assert_eq!(
            store.pin(&key).unwrap_err().kind(),
            io::ErrorKind::StorageFull
        );
        assert!(!store.get(&key).unwrap().pinned);
        store.clear_unpinned();
        assert_eq!(store.counts()[4], MAX_TOTAL / MAX_ITEM);
        assert!(dir.read_dir().unwrap().next().is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn small_favorites_over_budget_still_copy_and_search() {
        let dir = config::temp_dir();
        let original = "ö".repeat(DESCRIBE_BYTES / 2);
        let mut item = Rc::new(text(&original, 1));
        let path = dir.join("favorites").join(&item.key);
        config::write_private(&path, original.as_bytes()).unwrap();
        let mut remaining = DESCRIBE_BYTES - 1;
        Entry::budget_favorite(&mut item, &dir, &mut remaining);
        assert!(item.resident().is_none());
        assert!(item.matches(&Finder::new("ö"), Lang::Tr));
        assert_eq!(item.content().unwrap().data.as_ref(), original.as_bytes());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn session_stars_never_load_overwrite_or_migrate_disk_data() {
        let dir = config::temp_dir();
        let mut store = Store::load(dir.clone(), true);
        let note = text("session", 2);
        let key = note.key.clone();
        store.ingest(note);
        store.pin(&key).unwrap();
        store.touch(&key, 3);
        store.clear_unpinned();
        assert!(store.get(&key).unwrap().pinned);
        assert!(dir.read_dir().unwrap().next().is_none());
        store.set_session_only(false);
        assert!(!store.get(&key).unwrap().pinned);
        assert!(Store::load(dir.clone(), false).get(&key).is_none());
        store.pin(&key).unwrap();
        let index = fs::read(store.index_path()).unwrap();
        store.set_session_only(true);
        assert!(store.get(&key).is_none());
        store.ingest(text("session", 4));
        store.pin(&key).unwrap();
        store.delete(&key).unwrap();
        assert_eq!(fs::read(store.index_path()).unwrap(), index);
        assert!(Store::load(dir.clone(), true).get(&key).is_none());
        store.set_session_only(false);
        assert_eq!(
            store.get(&key).unwrap().content().unwrap().data.as_ref(),
            b"session"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn deferred_favorites_keep_search_format_and_unpinned_bytes() {
        let dir = config::temp_dir();
        for len in [21, DESCRIBE_BYTES + 1] {
            let mut store = Store::load(dir.clone(), false);
            let plain = format!("Başlık\nAranan\n{}", "a".repeat(len));
            let html = vec![b'z'; DESCRIBE_BYTES];
            let entry =
                make_rich_entry(PLAIN_UTF8, plain.as_bytes().to_vec(), html.clone(), 1).unwrap();
            let summary = entry.summary.clone();
            let key = entry.key.clone();
            store.ingest(entry);
            store.pin(&key).unwrap();
            assert!(store.get(&key).unwrap().resident().is_none());
            let mut store = Store::load(dir.clone(), false);
            let saved = store.get(&key).unwrap();
            assert_eq!(saved.summary, summary);
            assert!(saved.resident().is_none());
            assert!(saved.matches(&Finder::new("aranan"), Lang::Tr));
            let content = saved.content().unwrap();
            assert_eq!(content.formatted().as_ref(), html);
            store.unpin(&key, content).unwrap();
            assert!(!store.payload_path(&key).exists());
            assert_eq!(
                store.get(&key).unwrap().content().unwrap().data.as_ref(),
                plain.as_bytes()
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn lazy_reads_reject_tampering_links_and_missing_files() {
        let dir = config::temp_dir();
        let mut store = Store::load(dir.clone(), false);
        let bytes = vec![b'a'; DESCRIBE_BYTES + 1];
        let entry = make_entry(PLAIN_UTF8, bytes.clone(), 1).unwrap();
        let key = entry.key.clone();
        store.ingest(entry);
        store.pin(&key).unwrap();
        let store = Store::load(dir.clone(), false);
        let path = store.payload_path(&key);
        let entry = store.get(&key).unwrap();
        let mut tampered = bytes.clone();
        tampered[DESCRIBE_BYTES] = b'b';
        fs::write(&path, tampered).unwrap();
        assert!(entry.content().is_err());
        fs::remove_file(&path).unwrap();
        assert!(entry.content().is_err());
        let other = dir.join("other");
        fs::write(&other, bytes).unwrap();
        std::os::unix::fs::symlink(other, &path).unwrap();
        assert!(entry.content().is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rich_favorites_keep_native_text_and_original_formatting_together() {
        let dir = config::temp_dir();
        let mut store = Store::load(dir.clone(), false);
        let message = "zekayı kısınca kota da kısılıyor";
        let html = b"<li><div>different HTML content</div></li>";
        let entry =
            make_rich_entry(PLAIN_UTF8, message.as_bytes().to_vec(), html.to_vec(), 1).unwrap();
        let key = entry.key.clone();
        store.ingest(entry);
        store.pin(&key).unwrap();
        let store = Store::load(dir.clone(), false);
        let entry = store.get(&key).unwrap();
        assert_eq!(entry.summary.kind, Kind::Text);
        assert_eq!(entry.summary.label, message);
        assert!(entry.summary.html);
        let content = entry.content().unwrap();
        assert_eq!(content.data.as_ref(), message.as_bytes());
        assert_eq!(content.formatted().as_ref(), html);
        assert!(entry.matches(&Finder::new("kota"), Lang::Tr));
        assert!(!entry.matches(&Finder::new("different"), Lang::En));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rich_text_fallbacks_keep_usable_content() {
        let html = b"<p>first</p><p>second</p>";
        let entry = make_rich_entry(PLAIN_UTF8, vec![], html.to_vec(), 1).unwrap();
        assert_eq!(entry.summary.label, "first");
        assert!(entry.matches(&Finder::new("second"), Lang::En));
        let plain = b"  https://example.org/ \n";
        let entry = make_rich_entry(PLAIN_UTF8, plain.to_vec(), vec![1; MAX_ITEM], 1).unwrap();
        assert_eq!(entry.summary.kind, Kind::Url);
        assert_eq!(entry.content().unwrap().data.as_ref(), plain);
        assert!(!entry.summary.html);
    }

    #[test]
    fn dedupes_and_caps_history() {
        let mut store = Store::load(config::temp_dir(), false);
        store.ingest(text("same", 1));
        store.ingest(text("same", 5));
        assert_eq!(store.counts()[0], 1);
        assert_eq!(store.entries[0].stamp_ms, 5);
        for i in 0..751 {
            store.ingest(text(&format!("item {i}"), 10 + i));
        }
        assert_eq!(store.counts()[0], 750);
        assert_eq!(store.sections("ITEM 750", Lang::En, |_, _| {})[0], 1);
        assert!(store.get(&text("same", 0).key).is_none());
        fs::remove_dir_all(store.dir).unwrap();
    }

    #[test]
    fn search_matches_turkish_case_and_multiline_text_in_both_tabs() {
        let mut store = Store::load(config::temp_dir(), false);
        let entry = text("İstanbul\nIŞIK", 4);
        let key = entry.key.clone();
        store.ingest(entry);
        store.pin(&key).unwrap();
        store.ingest(text("Başka kayıt", 5));
        for query in ["istanbul", "ışık", "İSTANBUL"] {
            let mut matches = Vec::new();
            let counts = store.sections(query, Lang::Tr, |tab, entry| {
                assert_eq!(entry.key, key);
                matches.push(tab);
            });
            assert_eq!(counts, [1, 0, 0, 0, 1], "{query}");
            assert_eq!(matches, [0, 4]);
        }
        assert_eq!(store.sections("yok", Lang::Tr, |_, _| {}), [0; 5]);
        fs::remove_dir_all(store.dir).unwrap();
    }

    #[test]
    fn prune_keeps_favorites() {
        let dir = config::temp_dir();
        let mut store = Store::load(dir.clone(), false);
        let old = text("old", 0);
        let kept = text("kept", 0);
        let (old_key, kept_key) = (old.key.clone(), kept.key.clone());
        store.ingest(old);
        store.ingest(kept);
        store.pin(&kept_key).unwrap();
        assert!(store.has_session_items());
        assert!(!store.prune(60 * 60_000, 60));
        assert!(store.prune(60 * 60_000 + 1, 60));
        assert!(store.get(&old_key).is_none());
        assert!(store.get(&kept_key).is_some());
        assert!(!store.has_session_items());
        assert!(!store.prune(i64::MAX, 0));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn favorites_survive_reload_and_corruption_is_dropped() {
        let dir = config::temp_dir();
        let mut store = Store::load(dir.clone(), false);
        let a = text("https://example.org/demo", 7);
        let b = text("second", 8);
        let (ka, kb) = (a.key.clone(), b.key.clone());
        store.ingest(a);
        store.ingest(b);
        store.pin(&ka).unwrap();
        store.pin(&kb).unwrap();
        assert!(dir.join("favorites").join(&ka).is_file());
        fs::write(dir.join("favorites").join(&kb), b"tampered").unwrap();

        let store = Store::load(dir.clone(), false);
        let entry = store.get(&ka).unwrap();
        assert!(entry.pinned);
        assert_eq!(entry.stamp_ms, 7);
        assert_eq!(entry.summary.kind, Kind::Url);
        assert!(store.get(&kb).is_none());
        assert!(!dir.join("favorites").join(&kb).exists());
        assert_eq!(store.counts(), [0, 0, 1, 0, 1]);

        let mut store = store;
        store
            .unpin(&ka, store.get(&ka).unwrap().content().unwrap())
            .unwrap();
        assert!(!dir.join("favorites").join(&ka).exists());
        assert!(Store::load(dir.clone(), false).get(&ka).is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_index_writes_leave_items_and_payloads_intact() {
        let dir = config::temp_dir();
        let mut store = Store::load(dir.clone(), false);
        let item = text("keep", 1);
        let key = item.key.clone();
        store.ingest(item);
        let index = store.index_path();
        fs::create_dir(&index).unwrap();
        assert!(store.pin(&key).is_err());
        assert!(!store.get(&key).unwrap().pinned);
        assert!(!store.payload_path(&key).exists());
        fs::remove_dir(&index).unwrap();
        store.pin(&key).unwrap();
        fs::rename(&index, dir.join("saved")).unwrap();
        fs::create_dir(&index).unwrap();
        assert!(
            store
                .unpin(&key, store.get(&key).unwrap().content().unwrap())
                .is_err()
        );
        assert!(store.delete(&key).is_err());
        assert!(store.get(&key).unwrap().pinned);
        assert_eq!(fs::read(store.payload_path(&key)).unwrap(), b"keep");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unreadable_index_is_not_overwritten() {
        let dir = config::temp_dir();
        let index = dir.join("favorites.ini");
        fs::write(&index, b"broken index").unwrap();
        let mut store = Store::load(dir.clone(), false);
        let item = text("new", 1);
        let key = item.key.clone();
        store.ingest(item);
        assert!(store.pin(&key).is_err());
        assert_eq!(fs::read(index).unwrap(), b"broken index");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn byte_limit_and_late_arrivals_keep_the_newest_items() {
        let dir = config::temp_dir();
        let mut store = Store::load(dir.clone(), false);
        let shared = glib::Bytes::from_owned(vec![0u8; MAX_ITEM]);
        for stamp in [2, 1, 4, 3, 5] {
            let mut item = text(&stamp.to_string(), stamp);
            item.source = Source::Memory(Content {
                data: shared.clone(),
                rich: None,
            });
            store.ingest(item);
        }
        store.ingest(text("5", 0));
        assert_eq!(
            store.entries.iter().map(|e| e.stamp_ms).collect::<Vec<_>>(),
            [5, 4, 3, 2]
        );
        assert!(make_entry("image/png", vec![0; MAX_ITEM + 1], 0).is_none());
        fs::remove_dir_all(dir).unwrap();
    }
}
