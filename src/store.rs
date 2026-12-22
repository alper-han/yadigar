//! In-memory session history plus favorites saved in encrypted vaults.

mod entry;

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gtk::{gio, glib};
use memchr::memmem::Finder;

use crate::i18n::Lang;
use crate::vault::{self, Keeper, Vault};
pub use entry::{Backup, Content, Entry, Source, join, make_entry, make_rich_entry};
use entry::{Saved, clean_title, fold, read_favorite};

const MAX_TOTAL: usize = 512 * 1024 * 1024;
const MAX_COUNT: usize = 750;
const FAVORITE_BYTES: usize = 8 * 1024 * 1024;

/// Which copy stays of a favorite saved in both vaults.
#[derive(Clone, Copy, Debug)]
enum Keep {
    Loaded,
    Known,
    /// Neither copy is readable.
    Both,
}

/// A vault opened with the right key, and its favorites.
pub struct Loaded {
    vault: Arc<Vault>,
    entries: Vec<Entry>,
    /// The index still lists favorites that cannot be used.
    dropped: bool,
    compared: HashMap<String, Keep>,
}

impl Loaded {
    /// Read both copies of favorites that the other vault has too, and prefer
    /// ours. Reading can take long, so this runs on a worker.
    pub fn compare(&mut self, known: Vec<Entry>) {
        for known in known {
            let ours = self.entries.iter().find(|e| e.key == known.key);
            let keep = if ours.is_some_and(|entry| entry.content().is_ok()) {
                Keep::Loaded
            } else if known.content().is_ok() {
                Keep::Known
            } else {
                Keep::Both
            };
            self.compared.insert(known.key, keep);
        }
    }
}

/// Open a vault; safe off the main thread. Fails without touching any file
/// when the key does not fit.
pub fn load_vault(root: &Path, keeper: Keeper, key: &[u8]) -> io::Result<Loaded> {
    let vault = Arc::new(Vault::new(root, keeper, key)?);
    let mut loaded = Loaded {
        vault: vault.clone(),
        entries: Vec::new(),
        dropped: false,
        compared: HashMap::new(),
    };
    let Some(text) = vault.read_index()? else {
        return Ok(loaded);
    };
    let index = glib::KeyFile::new();
    if !text.is_empty() {
        index
            .load_from_data(&text, glib::KeyFileFlags::NONE)
            .map_err(io::Error::other)?;
    }
    let mut remaining = FAVORITE_BYTES;
    for group in index.groups() {
        if !glib::uuid_string_is_valid(&group) {
            loaded.dropped = true;
            continue;
        }
        match read_favorite(&vault, &group, &index)? {
            Some(mut entry) => {
                if entry.over_budget(&mut remaining) {
                    entry.keep_on_disk();
                }
                loaded.entries.push(entry);
            }
            None => {
                vault.remove(&group)?;
                loaded.dropped = true;
            }
        }
    }
    vault.sweep(|name| index.has_group(name));
    Ok(loaded)
}

/// Write queued favorites; safe off the main thread.
fn flush(vault: &Vault) {
    if let Err(e) = vault.flush() {
        eprintln!("yadigar: could not save favorites: {e}");
    }
}

#[derive(Debug)]
enum Slot {
    /// No key at hand. Saved favorites, if any, stay on disk but are hidden.
    Closed,
    Open(Arc<Vault>),
    /// The key is missing or wrong, or the index is unreadable. Never written.
    Broken,
}

pub struct Store {
    dir: PathBuf,
    key_file: PathBuf,
    /// Newest first.
    entries: Vec<Rc<Entry>>,
    keyring: Slot,
    file: Slot,
    session_only: bool,
    /// Deleted moments ago, last one at the end. Nothing changes on disk until
    /// `forget_deleted`: a crash rather brings a favorite back than loses it.
    deleted: Vec<Rc<Entry>>,
    /// Favorites no longer listed whose files still exist, to bring them back
    /// if removing them fails.
    removing: Vec<Rc<Entry>>,
    /// Previous names of favorites, to return to if the new ones are not saved.
    renamed: Vec<(Saved, Option<String>)>,
    failed: bool,
}

impl Store {
    /// Never access the data directory or a key in session-only mode.
    /// Favorites kept by the keyring arrive later, through `attach`.
    pub fn load(dir: PathBuf, key_file: PathBuf, session_only: bool) -> Self {
        let mut store = Self {
            dir,
            key_file,
            entries: Vec::new(),
            keyring: Slot::Closed,
            file: Slot::Closed,
            session_only,
            deleted: Vec::new(),
            removing: Vec::new(),
            renamed: Vec::new(),
            failed: false,
        };
        if session_only {
            return store;
        }
        if store.dir.join("favorites.ini").exists() {
            eprintln!("yadigar: unencrypted favorites of version 0.1.0 are not used");
        }
        let loaded = match vault::read_key_file(&store.key_file) {
            Ok(Some(key)) => load_vault(&store.dir, Keeper::File, &key),
            Ok(None) if !Keeper::File.has_vault(&store.dir) => return store,
            Ok(None) => Err(io::ErrorKind::NotFound.into()),
            Err(e) => Err(e),
        };
        match loaded {
            Ok(loaded) => store.attach(loaded),
            Err(e) => store.set_broken(Keeper::File, &e),
        }
        store
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn slot(&mut self, keeper: Keeper) -> &mut Slot {
        match keeper {
            Keeper::Keyring => &mut self.keyring,
            Keeper::File => &mut self.file,
        }
    }

    /// The key of the keyring's vault while it is open.
    pub fn keyring_key(&self) -> Option<[u8; vault::KEY_BYTES]> {
        match &self.keyring {
            Slot::Open(vault) => Some(vault.key),
            _ => None,
        }
    }

    /// Saved favorites whose key is missing or wrong.
    pub fn broken(&self) -> bool {
        matches!(self.keyring, Slot::Broken) || matches!(self.file, Slot::Broken)
    }

    /// Favorites that wait for the keyring.
    pub fn hidden(&self) -> bool {
        matches!(self.keyring, Slot::Closed) && Keeper::Keyring.has_vault(&self.dir)
    }

    pub fn set_broken(&mut self, keeper: Keeper, error: &io::Error) {
        eprintln!("yadigar: saved favorites ({keeper:?}) cannot be opened: {error}");
        self.detach(keeper);
        *self.slot(keeper) = Slot::Broken;
    }

    /// Favorites of the other vault that `loaded` has too, not compared yet.
    pub fn duplicates(&self, loaded: &Loaded) -> Vec<Entry> {
        self.entries
            .iter()
            .filter(|e| {
                e.keeper().is_some_and(|k| k != loaded.vault.keeper)
                    && !loaded.compared.contains_key(&e.key)
                    && loaded.entries.iter().any(|new| new.key == e.key)
            })
            .map(|e| (**e).clone())
            .collect()
    }

    /// Show the favorites of an opened vault. Files change in the background.
    pub fn attach(&mut self, loaded: Loaded) {
        if self.session_only {
            return;
        }
        self.forget_deleted();
        let vault = loaded.vault;
        let mut changed = loaded.dropped;
        let (mut drop_loaded, mut drop_known) = (Vec::new(), Vec::new());
        let mut named_known = None;
        *self.slot(vault.keeper) = Slot::Open(vault.clone());
        for mut entry in loaded.entries {
            if let Some(i) = self.position(&entry.key) {
                // The same content was copied again, or starred once more
                // while the keyring was away. Only drop a saved copy when the
                // other one has been verified. The copy that stays takes over a
                // name that only the other one has.
                if self.entries[i].pinned {
                    match loaded.compared.get(&entry.key) {
                        Some(Keep::Loaded) => {
                            let known = &self.entries[i];
                            drop_known.extend(known.saved.clone());
                            if entry.title.is_none() && known.title.is_some() {
                                entry.set_title(known.title.clone());
                                changed = true;
                            }
                        }
                        Some(Keep::Known) => {
                            let known = &mut self.entries[i];
                            if known.title.is_none() && entry.title.is_some() {
                                Rc::make_mut(known).set_title(entry.title.take());
                                named_known = known.saved.as_ref().map(|s| s.vault.clone());
                            }
                            drop_loaded.extend(entry.saved.map(|saved| saved.name));
                            continue;
                        }
                        Some(Keep::Both) | None => {
                            self.insert_sorted(Rc::new(entry));
                            continue;
                        }
                    }
                }
                let known = self.entries.remove(i).stamp_ms;
                if known > entry.stamp_ms {
                    entry.stamp_ms = known;
                    changed = true;
                }
            }
            self.insert_sorted(Rc::new(entry));
        }
        if let Some(vault) = named_known {
            self.save_order(&vault, Vec::new());
        }
        if changed || !drop_loaded.is_empty() {
            self.save_order(&vault, drop_loaded);
        }
        if let Some(vault) = drop_known.first().map(|saved| saved.vault.clone()) {
            self.save_order(&vault, drop_known.into_iter().map(|s| s.name).collect());
        }
    }

    /// Forget a vault's key and hide its favorites. No favorite on disk changes.
    pub fn detach(&mut self, keeper: Keeper) {
        if let Slot::Open(vault) = self.slot(keeper) {
            let vault = vault.clone();
            self.forget_deleted();
            flush(&vault);
            self.settle();
            flush(&vault);
            self.entries.retain(|e| e.keeper() != Some(keeper));
        }
        *self.slot(keeper) = Slot::Closed;
    }

    pub fn set_session_only(&mut self, session_only: bool) {
        if self.session_only == session_only {
            return;
        }
        self.flush();
        let mut next = Self::load(self.dir.clone(), self.key_file.clone(), session_only);
        let saved: std::collections::HashSet<_> =
            next.entries.iter().map(|e| e.key.as_str()).collect();
        self.entries.retain_mut(|entry| {
            if (entry.pinned && !self.session_only) || saved.contains(entry.key.as_str()) {
                return false;
            }
            if entry.pinned {
                // Never convert temporary stars to persistent favorites implicitly.
                Rc::make_mut(entry).unstar();
            }
            true
        });
        next.entries.append(&mut self.entries);
        next.entries.sort_by_key(|e| std::cmp::Reverse(e.stamp_ms));
        next.trim();
        next.failed = self.failed;
        *self = next;
    }

    /// The vault for new favorites: the keyring's when available, otherwise
    /// the one with a key file, which is created for the first favorite.
    fn writable(&mut self) -> io::Result<Arc<Vault>> {
        if let Slot::Open(vault) = &self.keyring {
            return Ok(vault.clone());
        }
        match &self.file {
            Slot::Open(vault) => Ok(vault.clone()),
            Slot::Closed if !Keeper::File.has_vault(&self.dir) => {
                let vault = Arc::new(Vault::create(&self.dir, &self.key_file)?);
                self.file = Slot::Open(vault.clone());
                Ok(vault)
            }
            _ => Err(io::ErrorKind::PermissionDenied.into()),
        }
    }

    /// The current index text of `vault`.
    fn index(&self, vault: &Vault) -> String {
        let index = glib::KeyFile::new();
        for entry in self.entries.iter().chain(&self.deleted) {
            if entry.keeper() == Some(vault.keeper) {
                entry.list_in(&index);
            }
        }
        index.to_data().to_string()
    }

    /// Queue the current index, with a file to write before it and files to
    /// remove after it.
    fn queue(&self, vault: &Vault, add: Option<(String, glib::Bytes)>, remove: Vec<String>) {
        vault.queue(self.index(vault), add, remove);
    }

    fn save_order(&self, vault: &Vault, remove: Vec<String>) {
        self.queue(vault, None, remove);
        drop(self.save());
    }

    fn vaults(&self) -> impl Iterator<Item = &Arc<Vault>> {
        [&self.keyring, &self.file]
            .into_iter()
            .filter_map(|slot| match slot {
                Slot::Open(vault) => Some(vault),
                _ => None,
            })
    }

    /// Write queued favorites in the background: the GTK thread never waits
    /// for the disk. `settle` applies the outcome. `None` without any work.
    pub fn save(&self) -> Option<gio::JoinHandle<()>> {
        let vaults: Vec<_> = self.vaults().filter(|v| v.unsaved()).cloned().collect();
        (!vaults.is_empty())
            .then(|| gio::spawn_blocking(move || vaults.iter().for_each(|vault| flush(vault))))
    }

    /// Apply the outcome of finished writes: withdraw stars that could not be
    /// saved, bring back favorites that could not be removed, and free the
    /// memory of large saved ones. A name that was not saved is taken back too.
    /// Returns whether any entry changed.
    pub fn settle(&mut self) -> bool {
        let mut changed = false;
        let vaults: Vec<_> = self.vaults().cloned().collect();
        for vault in vaults {
            // Ask before taking failures: once all is written, none is missed.
            let written = !vault.unsaved();
            let failed = vault.take_failed();
            let mut renamed = Vec::new();
            if written || failed.index {
                (renamed, self.renamed) = std::mem::take(&mut self.renamed)
                    .into_iter()
                    .partition(|(saved, _)| Arc::ptr_eq(&saved.vault, &vault));
            }
            if !failed.index {
                renamed.clear();
            }
            if failed.add.is_empty() && failed.remove.is_empty() && renamed.is_empty() {
                continue;
            }
            for name in &failed.add {
                self.removing.retain(|e| !e.is_saved_as(name));
                let mut entries = self.entries.iter_mut().chain(&mut self.deleted);
                if let Some(entry) = entries.find(|e| e.is_saved_as(name)) {
                    Rc::make_mut(entry).unstar();
                    self.failed = true;
                    changed = true;
                }
            }
            // From the last name back to the first.
            for (saved, title) in renamed.into_iter().rev() {
                let mut entries = self.entries.iter_mut().chain(&mut self.deleted);
                if let Some(entry) = entries.find(|e| e.is_saved_as(&saved.name)) {
                    Rc::make_mut(entry).set_title(title);
                    self.failed = true;
                    changed = true;
                }
            }
            let mut again = Vec::new();
            for name in failed.remove {
                let Some(at) = self.removing.iter().position(|e| e.is_saved_as(&name)) else {
                    continue;
                };
                let known = self.position(&self.removing[at].key);
                if let Some(i) = known.filter(|&i| self.entries[i].pinned) {
                    // Starred again. Retry only along with that new file.
                    if self.entries[i].unsettled() {
                        again.push(name);
                    }
                    continue;
                }
                let mut entry = self.removing.swap_remove(at);
                if let Some(i) = known {
                    let stamp_ms = self.entries.remove(i).stamp_ms;
                    if stamp_ms > entry.stamp_ms {
                        Rc::make_mut(&mut entry).stamp_ms = stamp_ms;
                    }
                }
                self.insert_sorted(entry);
                self.failed = true;
                changed = true;
            }
            // The index on disk may differ from what is listed again.
            self.queue(&vault, None, again);
        }
        self.removing.retain(|e| e.unsettled());
        let mut remaining = FAVORITE_BYTES;
        for entry in self.entries.iter_mut().filter(|e| e.saved.is_some()) {
            if !entry.unsettled() && entry.over_budget(&mut remaining) {
                Rc::make_mut(entry).keep_on_disk();
                changed = true;
            }
        }
        changed
    }

    /// Whether a star or a removal had to be undone since the last call.
    pub fn take_failure(&mut self) -> bool {
        std::mem::take(&mut self.failed)
    }

    /// Finish writing favorites, before a vault is closed.
    pub fn flush(&mut self) {
        self.forget_deleted();
        self.vaults().for_each(|vault| flush(vault));
        self.settle();
        self.vaults().for_each(|vault| flush(vault));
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
        let vault = entry.saved.as_ref().map(|saved| saved.vault.clone());
        self.insert_sorted(entry);
        if let Some(vault) = vault {
            self.save_order(&vault, Vec::new());
        }
    }

    /// The same content comes back another way: give up on undoing its deletion.
    fn replace_deleted(&mut self, key: &str) {
        if let Some(i) = self.deleted.iter().position(|e| e.key == key) {
            let deleted = self.deleted.remove(i);
            self.remove_saved(deleted);
        }
    }

    /// Add a captured item; a repeat only refreshes the stamp.
    pub fn ingest(&mut self, entry: Entry) {
        self.replace_deleted(&entry.key);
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

    /// Oldest unpinned items go first past 750 items or 512 MiB of memory.
    fn trim(&mut self) {
        let mut count = 0;
        let mut total = 0;
        self.entries.retain(|e| {
            if e.pinned {
                return true;
            }
            count += 1;
            total += e.footprint();
            count <= MAX_COUNT && total <= MAX_TOTAL
        });
    }

    /// Take an item off the list. `undo_delete` can bring it back.
    pub fn delete(&mut self, key: &str) {
        if let Some(i) = self.position(key) {
            let entry = self.entries.remove(i);
            self.deleted.push(entry);
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.deleted.is_empty()
    }

    /// Bring back the item deleted last, and return its key.
    pub fn undo_delete(&mut self) -> Option<String> {
        let entry = self.deleted.pop()?;
        let key = entry.key.clone();
        if self.position(&key).is_some() {
            // An older file of the same favorite could not be removed.
            self.remove_saved(entry);
        } else {
            self.insert_sorted(entry);
            self.trim();
        }
        Some(key)
    }

    /// Give up deleted items for good. Returns whether there were any.
    pub fn forget_deleted(&mut self) -> bool {
        let deleted = std::mem::take(&mut self.deleted);
        let any = !deleted.is_empty();
        for entry in deleted {
            self.remove_saved(entry);
        }
        any
    }

    /// Star an item now. Its file is written by `save`.
    pub fn pin(&mut self, key: &str) -> io::Result<()> {
        let Some(i) = self.position(key) else {
            return Ok(());
        };
        if self.entries[i].pinned {
            return Ok(());
        }
        if self.session_only {
            let mut bytes = self.entries[i].footprint();
            for (n, favorite) in self.entries.iter().filter(|item| item.pinned).enumerate() {
                bytes += favorite.footprint();
                if n + 1 >= MAX_COUNT || bytes > MAX_TOTAL {
                    return Err(io::ErrorKind::StorageFull.into());
                }
            }
            Rc::make_mut(&mut self.entries[i]).pinned = true;
            return Ok(());
        }
        let vault = self.writable()?;
        let entry = Rc::make_mut(&mut self.entries[i]);
        let file = entry.save_in(vault.clone());
        entry.pinned = file.is_some();
        self.queue(
            &vault,
            Some(file.ok_or(io::ErrorKind::InvalidData)?),
            Vec::new(),
        );
        Ok(())
    }

    pub fn favorites(&self) -> Vec<Entry> {
        let starred = self.entries.iter().filter(|e| e.pinned);
        starred.map(|e| (**e).clone()).collect()
    }

    /// Star an item of a backup. Returns false for a present favorite, which only
    /// takes over a missing name.
    pub fn restore(&mut self, mut entry: Entry) -> io::Result<bool> {
        let key = entry.key.clone();
        let title = entry.title.take().unwrap_or_default();
        let known = self.get(&key).cloned();
        if let Some(favorite) = known.as_ref().filter(|e| e.pinned) {
            if favorite.title.is_none() {
                self.set_title(&key, &title);
            }
            return Ok(false);
        }
        if known.is_none() {
            self.replace_deleted(&key);
            self.insert_sorted(Rc::new(entry));
        }
        if let Err(e) = self.pin(&key) {
            if known.is_none() {
                self.entries.retain(|e| e.key != key);
            }
            return Err(e);
        }
        self.set_title(&key, &title);
        Ok(true)
    }

    /// Queue the removal of a favorite's file, once it is no longer listed.
    fn remove_saved(&mut self, favorite: Rc<Entry>) {
        if let Some(saved) = &favorite.saved {
            self.queue(&saved.vault, None, vec![saved.name.clone()]);
            self.removing.push(favorite);
        }
    }

    pub fn unpin(&mut self, key: &str, source: Source) {
        let Some(i) = self.position(key).filter(|&i| self.entries[i].pinned) else {
            return;
        };
        let favorite = self.entries[i].clone();
        let entry = Rc::make_mut(&mut self.entries[i]);
        entry.unstar();
        entry.source = source;
        self.remove_saved(favorite);
        self.trim();
    }

    /// Name a favorite; an empty name takes the old one away. Saved by `save`.
    pub fn set_title(&mut self, key: &str, title: &str) {
        let title = clean_title(title);
        let known = self.position(key).map(|i| &mut self.entries[i]);
        let Some(entry) = known.filter(|e| e.pinned && e.title != title) else {
            return;
        };
        let previous = Rc::make_mut(entry).set_title(title);
        if let Some(saved) = entry.saved.clone() {
            self.queue(&saved.vault, None, Vec::new());
            self.renamed.push((saved, previous));
        }
    }

    pub fn clear_unpinned(&mut self) {
        self.entries.retain(|e| e.pinned);
        self.deleted.retain(|e| e.pinned);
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

    /// Visit items that contain every word of `query`, counting all tabs at once.
    pub fn sections(
        &self,
        query: &str,
        lang: Lang,
        mut visit: impl FnMut(usize, &Rc<Entry>),
    ) -> [usize; 5] {
        let query = fold(query);
        let words: Vec<_> = query.split_whitespace().map(Finder::new).collect();
        let mut counts = [0; 5];
        for e in &self.entries {
            if !words.is_empty() && !e.matches(&words, lang) {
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

#[cfg(test)]
mod tests {
    use super::entry::{PACK_BYTES, key_of, tests::noise};
    use super::*;
    use crate::classify::{DESCRIBE_BYTES, Kind};
    use crate::config;
    use crate::normalize::{MAX_ITEM, PLAIN_UTF8};
    use std::fs;

    const KEYRING: [u8; vault::KEY_BYTES] = [1; vault::KEY_BYTES];

    fn text(s: &str, stamp: i64) -> Entry {
        make_entry("text/plain", s.as_bytes().to_vec(), stamp).unwrap()
    }

    fn open(dir: &Path, session_only: bool) -> Store {
        Store::load(dir.to_owned(), dir.join("key"), session_only)
    }

    fn star(store: &mut Store, entry: Entry) -> String {
        let key = entry.key.clone();
        store.ingest(entry);
        store.pin(&key).unwrap();
        store.flush();
        assert!(store.get(&key).unwrap().pinned);
        key
    }

    fn file_of(store: &Store, key: &str) -> PathBuf {
        let saved = store.get(key).unwrap().saved.as_ref().unwrap();
        store
            .dir
            .join(match saved.vault.keeper {
                Keeper::Keyring => "vault-keyring",
                Keeper::File => "vault-local",
            })
            .join(&saved.name)
    }

    /// Every file below `dir`, with its content.
    fn snapshot(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        for item in dir.read_dir().unwrap() {
            let path = item.unwrap().path();
            if path.is_dir() {
                files.append(&mut snapshot(&path));
            } else {
                files.insert(path.clone(), fs::read(path).unwrap());
            }
        }
        files
    }

    #[test]
    fn nothing_about_a_favorite_is_readable_on_disk() {
        let dir = config::temp_dir();
        let mut store = open(&dir, false);
        let secret = "correct horse battery staple";
        let html = b"<b>correct horse battery staple</b>";
        star(&mut store, text(secret, 1));
        let rich = make_rich_entry(PLAIN_UTF8, b"rich words".to_vec(), html.to_vec(), 2).unwrap();
        star(&mut store, rich);
        let large = format!("{secret}{}", "x".repeat(3 * DESCRIBE_BYTES));
        let named = star(&mut store, text(&large, 3));
        store.set_title(&named, "private name");
        store.flush();

        let mut needles: Vec<Vec<u8>> = [
            "horse",
            "rich words",
            "text/plain",
            "yadigar",
            "private name",
            "stamp",
        ]
        .map(|s| s.as_bytes().to_vec())
        .into();
        for data in [secret.as_bytes(), large.as_bytes()] {
            for digest in [
                key_of(PLAIN_UTF8, data),
                glib::compute_checksum_for_data(glib::ChecksumType::Sha256, data)
                    .unwrap()
                    .to_string(),
            ] {
                let raw = (0..64)
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&digest[i..i + 2], 16).unwrap())
                    .collect();
                needles.push(digest.into_bytes());
                needles.push(raw);
            }
        }
        let files = snapshot(&dir);
        assert_eq!(files.len(), 5, "key, index and three favorites");
        for (path, data) in &files {
            for needle in &needles {
                assert!(memchr::memmem::find(data, needle).is_none(), "{path:?}");
                let name = path.file_name().unwrap().as_encoded_bytes();
                assert!(memchr::memmem::find(name, needle).is_none(), "{path:?}");
            }
        }
        assert_eq!(open(&dir, false).counts()[4], 3);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn favorites_keep_their_names() {
        let dir = config::temp_dir();
        let mut store = open(&dir, false);
        let title = |store: &Store, key: &str| store.get(key).unwrap().title.clone();
        let small = star(&mut store, text("small", 1));
        let large = star(&mut store, text(&"x".repeat(2 * DESCRIBE_BYTES), 2));
        store.ingest(text("plain", 3));
        let plain = text("plain", 3).key;
        store.set_title(&small, "  Çay\n\tlistesi ");
        store.set_title(&large, &"n".repeat(300));
        store.set_title(&plain, "no star, no name");
        assert_eq!(title(&store, &plain), None);
        store.flush();
        assert!(!store.take_failure());

        let mut store = open(&dir, false);
        assert_eq!(title(&store, &small).as_deref(), Some("Çay listesi"));
        assert_eq!(title(&store, &large).unwrap().chars().count(), 200);
        for (query, found) in [
            ("listesi çay", 1),
            ("small", 1),
            ("çay small", 1),
            ("cay", 0),
        ] {
            assert_eq!(store.sections(query, Lang::Tr, |_, _| {})[4], found);
        }
        // Searched before: the new name must be found, not the old one.
        store.set_title(&small, "Kahve");
        assert_eq!(store.sections("kahve", Lang::Tr, |_, _| {})[4], 1);
        assert_eq!(store.sections("çay", Lang::Tr, |_, _| {})[4], 0);
        store.set_title(&large, " ");
        store.delete(&small);
        assert_eq!(store.undo_delete().as_ref(), Some(&small));
        store.flush();
        let mut store = open(&dir, false);
        assert_eq!(title(&store, &small).as_deref(), Some("Kahve"));
        assert_eq!(title(&store, &large), None);

        // A name goes with its star.
        store.unpin(&small, store.get(&small).unwrap().reload().unwrap());
        assert_eq!(title(&store, &small), None);
        assert_eq!(store.sections("kahve", Lang::Tr, |_, _| {}), [0; 5]);
        store.pin(&small).unwrap();
        store.flush();
        assert_eq!(title(&open(&dir, false), &small), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_name_that_is_not_saved_returns_to_the_old_one() {
        let dir = config::temp_dir();
        let mut store = open(&dir, false);
        let title = |store: &Store, key: &str| store.get(key).unwrap().title.clone();
        let key = star(&mut store, text("item", 1));
        store.set_title(&key, "saved");
        store.flush();
        let index = dir.join("vault-local").join("index");
        let written = fs::read(&index).unwrap();
        fs::remove_file(&index).unwrap();
        fs::create_dir(&index).unwrap();
        store.set_title(&key, "first");
        store.set_title(&key, "second");
        assert_eq!(title(&store, &key).as_deref(), Some("second"));
        store.flush();
        assert!(store.take_failure());
        assert_eq!(title(&store, &key).as_deref(), Some("saved"));
        assert!(!store.settle(), "one failure is told once");
        // Nothing of the failure is left for the next name.
        fs::remove_dir(&index).unwrap();
        fs::write(&index, written).unwrap();
        store.set_title(&key, "third");
        store.flush();
        assert!(!store.take_failure());
        assert_eq!(title(&open(&dir, false), &key).as_deref(), Some("third"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn merging_vaults_keeps_a_name_that_one_copy_has() {
        for (strong_name, basic_name, damaged, expected) in [
            ("strong", "", false, "strong"),
            ("", "basic", false, "basic"),
            ("strong", "basic", false, "strong"),
            ("strong", "", true, "strong"),
            ("strong", "basic", true, "basic"),
        ] {
            let dir = config::temp_dir();
            let mut store = open(&dir, false);
            store.attach(load_vault(&dir, Keeper::Keyring, &KEYRING).unwrap());
            let image = || make_entry("image/png", noise(2 * DESCRIBE_BYTES), 1).unwrap();
            let key = star(&mut store, image());
            store.set_title(&key, strong_name);
            let strong = file_of(&store, &key);
            store.detach(Keeper::Keyring);
            star(&mut store, image());
            store.set_title(&key, basic_name);
            store.flush();
            if damaged {
                let mut bytes = fs::read(&strong).unwrap();
                *bytes.last_mut().unwrap() ^= 1;
                fs::write(&strong, bytes).unwrap();
            }
            let mut loaded = load_vault(&dir, Keeper::Keyring, &KEYRING).unwrap();
            loaded.compare(store.duplicates(&loaded));
            store.attach(loaded);
            store.flush();
            let mut reopened = open(&dir, false);
            reopened.attach(load_vault(&dir, Keeper::Keyring, &KEYRING).unwrap());
            for store in [&store, &reopened] {
                assert_eq!(store.counts()[4], 1);
                assert_eq!(store.get(&key).unwrap().title.as_deref(), Some(expected));
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn favorites_hide_without_the_keyring_and_return_with_it() {
        let dir = config::temp_dir();
        let mut store = open(&dir, false);
        store.attach(load_vault(&dir, Keeper::Keyring, &KEYRING).unwrap());
        let strong = star(&mut store, text("strong", 1));
        assert!(file_of(&store, &strong).starts_with(dir.join("vault-keyring")));
        assert!(!dir.join("key").exists());
        let before = snapshot(&dir);

        store.detach(Keeper::Keyring);
        assert!(store.get(&strong).is_none() && store.hidden() && !store.broken());
        assert_eq!(snapshot(&dir), before);
        let basic = star(&mut store, text("basic", 2));
        assert!(file_of(&store, &basic).starts_with(dir.join("vault-local")));

        let mut store = open(&dir, false);
        assert!(store.hidden() && store.get(&strong).is_none());
        assert!(store.get(&basic).unwrap().pinned);
        store.attach(load_vault(&dir, Keeper::Keyring, &KEYRING).unwrap());
        assert!(!store.hidden());
        for key in [&strong, &basic] {
            assert!(store.get(key).unwrap().pinned);
        }
        // Each vault keeps its own index.
        store.touch(&basic, 9);
        store.touch(&strong, 8);
        store.flush();
        let mut store = open(&dir, false);
        store.attach(load_vault(&dir, Keeper::Keyring, &KEYRING).unwrap());
        assert_eq!(store.get(&basic).unwrap().stamp_ms, 9);
        assert_eq!(store.get(&strong).unwrap().stamp_ms, 8);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn content_starred_in_both_vaults_is_merged_without_losing_it() {
        let break_end = |path: &Path| {
            // The head stays intact, so only a full read can notice.
            let mut bytes = fs::read(path).unwrap();
            *bytes.last_mut().unwrap() ^= 1;
            fs::write(path, bytes).unwrap();
        };
        let data = noise(2 * DESCRIBE_BYTES);
        let image = |stamp| make_entry("image/png", data.clone(), stamp).unwrap();
        for damaged in 0..3 {
            let dir = config::temp_dir();
            let mut store = open(&dir, false);
            store.attach(load_vault(&dir, Keeper::Keyring, &KEYRING).unwrap());
            let key = star(&mut store, image(1));
            let strong = file_of(&store, &key);
            store.detach(Keeper::Keyring);
            star(&mut store, image(5));
            let basic = file_of(&store, &key);
            if damaged > 0 {
                break_end(&strong);
            }
            if damaged > 1 {
                break_end(&basic);
            }
            let mut loaded = load_vault(&dir, Keeper::Keyring, &KEYRING).unwrap();
            loaded.compare(store.duplicates(&loaded));
            assert!(store.duplicates(&loaded).is_empty());
            store.attach(loaded);
            store.flush();
            let kept = (strong.exists(), basic.exists());
            if damaged == 2 {
                assert_eq!(kept, (true, true));
                assert_eq!(store.counts()[4], 2);
                fs::remove_dir_all(dir).unwrap();
                continue;
            }
            assert_eq!(kept, (damaged == 0, damaged == 1));
            assert_eq!(store.counts()[4], 1);
            // Both indexes on disk agree with the files.
            let mut reopened = open(&dir, false);
            assert_eq!(reopened.counts()[4], damaged);
            reopened.attach(load_vault(&dir, Keeper::Keyring, &KEYRING).unwrap());
            for store in [&store, &reopened] {
                assert_eq!(store.counts()[4], 1);
                let entry = store.get(&key).unwrap();
                assert_eq!(entry.stamp_ms, 5);
                assert_eq!(entry.content().unwrap().data.as_ref(), data);
            }
            store.delete(&key);
            store.flush();
            assert!(!strong.exists() && !basic.exists());
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn favorites_starred_during_a_comparison_are_never_removed_unread() {
        let dir = config::temp_dir();
        let mut store = open(&dir, false);
        store.attach(load_vault(&dir, Keeper::Keyring, &KEYRING).unwrap());
        let key = star(&mut store, text("same", 1));
        store.detach(Keeper::Keyring);
        let loaded = load_vault(&dir, Keeper::Keyring, &KEYRING).unwrap();
        assert!(store.duplicates(&loaded).is_empty());
        star(&mut store, text("same", 2));
        let basic = file_of(&store, &key);
        assert_eq!(store.duplicates(&loaded).len(), 1);
        store.attach(loaded);
        store.flush();
        assert!(basic.exists());
        assert_eq!(store.counts()[4], 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn compressed_favorites_survive_a_restart() {
        let dir = config::temp_dir();
        let words = "Merhaba dünya, bugün hava güzel.\n".repeat(8192);
        // The start does not compress, so its first block is as large as they get.
        let mut mixed = noise(3 * DESCRIBE_BYTES);
        mixed.resize(20 * DESCRIBE_BYTES, 0);
        let html = words.as_bytes().to_vec();
        for entry in [
            text(&words[..words.floor_char_boundary(PACK_BYTES + 9)], 1),
            text(&words, 2),
            make_entry("image/bmp", mixed, 3).unwrap(),
            make_rich_entry(PLAIN_UTF8, b"plain".to_vec(), html, 4).unwrap(),
        ] {
            assert!(entry.resident().is_none());
            let (summary, size) = (entry.summary.clone(), entry.size());
            let expected = entry.content().unwrap();
            let mut store = open(&dir, false);
            let key = star(&mut store, entry);
            let path = file_of(&store, &key);
            assert!((path.metadata().unwrap().len() as usize) < size / 4);
            let mut store = open(&dir, false);
            let saved = store.get(&key).unwrap();
            assert_eq!((&saved.summary, saved.size()), (&summary, size));
            assert_eq!(saved.in_memory().is_some(), size <= DESCRIBE_BYTES);
            assert_eq!(saved.content().unwrap().stored(), expected.stored());
            store.unpin(&key, saved.reload().unwrap());
            store.flush();
            let entry = store.get(&key).unwrap();
            assert!(entry.footprint() < size / 2 && !path.exists());
            assert_eq!(entry.content().unwrap().stored(), expected.stored());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_wrong_or_lost_key_never_changes_saved_favorites() {
        let dir = config::temp_dir();
        let mut store = open(&dir, false);
        star(&mut store, text("basic", 1));
        store.attach(load_vault(&dir, Keeper::Keyring, &KEYRING).unwrap());
        star(&mut store, text("strong", 2));
        let before = snapshot(&dir);

        let error = load_vault(&dir, Keeper::Keyring, &[2; vault::KEY_BYTES]).err();
        store.set_broken(Keeper::Keyring, &error.unwrap());
        assert!(store.broken() && !store.hidden() && store.keyring_key().is_none());
        assert_eq!(snapshot(&dir), before);

        let key = fs::read(dir.join("key")).unwrap();
        for replacement in [None, Some(vec![3; vault::KEY_BYTES]), Some(vec![3; 5])] {
            fs::remove_file(dir.join("key")).unwrap_or_default();
            if let Some(bytes) = &replacement {
                fs::write(dir.join("key"), bytes).unwrap();
            }
            let mut store = open(&dir, false);
            assert!(store.broken());
            let new = text("new", 3);
            let new_key = new.key.clone();
            store.ingest(new);
            assert!(store.pin(&new_key).is_err());
            assert_eq!(fs::read(dir.join("key")).ok(), replacement);
            fs::write(dir.join("key"), &key).unwrap();
            assert_eq!(snapshot(&dir), before);
        }
        assert_eq!(open(&dir, false).counts()[4], 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn session_star_count_limit_keeps_the_first_star_off_disk() {
        let dir = config::temp_dir();
        let mut store = open(&dir, true);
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
        let mut store = open(&dir, true);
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
        let mut store = open(&dir, false);
        let key = star(&mut store, text(&original, 1));
        let mut item = store.get(&key).unwrap().clone();
        assert!(item.in_memory().is_some());
        assert!(item.over_budget(&mut 1));
        Rc::make_mut(&mut item).keep_on_disk();
        assert!(item.in_memory().is_none());
        assert!(item.matches(&[Finder::new("ö")], Lang::Tr));
        assert_eq!(item.content().unwrap().data.as_ref(), original.as_bytes());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn session_stars_never_load_overwrite_or_migrate_disk_data() {
        let dir = config::temp_dir();
        let mut store = open(&dir, true);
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
        assert!(open(&dir, false).get(&key).is_none());
        store.pin(&key).unwrap();
        store.flush();
        let saved = snapshot(&dir);
        store.set_session_only(true);
        assert!(store.get(&key).is_none());
        store.ingest(text("session", 4));
        store.pin(&key).unwrap();
        store.delete(&key);
        assert_eq!(snapshot(&dir), saved);
        assert!(open(&dir, true).get(&key).is_none());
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
            let mut store = open(&dir, false);
            let plain = format!("Başlık\nAranan\n{}", "a".repeat(len));
            let html = vec![b'z'; DESCRIBE_BYTES];
            let entry =
                make_rich_entry(PLAIN_UTF8, plain.as_bytes().to_vec(), html.clone(), 1).unwrap();
            let summary = entry.summary.clone();
            let key = star(&mut store, entry);
            assert!(store.get(&key).unwrap().in_memory().is_none());
            let mut store = open(&dir, false);
            let saved = store.get(&key).unwrap();
            assert_eq!(saved.summary, summary);
            assert!(saved.in_memory().is_none());
            assert!(saved.matches(&[Finder::new("aranan")], Lang::Tr));
            let content = saved.content().unwrap();
            assert_eq!(content.formatted().as_ref(), html);
            let path = file_of(&store, &key);
            assert!(path.exists());
            store.unpin(&key, saved.reload().unwrap());
            store.flush();
            assert!(!path.exists());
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
        let mut store = open(&dir, false);
        let bytes = vec![b'a'; DESCRIBE_BYTES + 1];
        let key = star(&mut store, make_entry(PLAIN_UTF8, bytes, 1).unwrap());
        let store = open(&dir, false);
        let path = file_of(&store, &key);
        let entry = store.get(&key).unwrap();
        let sealed = fs::read(&path).unwrap();
        let mut tampered = sealed.clone();
        *tampered.last_mut().unwrap() ^= 1;
        fs::write(&path, tampered).unwrap();
        assert!(entry.content().is_err());
        fs::remove_file(&path).unwrap();
        assert!(entry.content().is_err());
        let other = dir.join("other");
        fs::write(&other, sealed).unwrap();
        std::os::unix::fs::symlink(other, &path).unwrap();
        assert!(entry.content().is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rich_favorites_keep_native_text_and_original_formatting_together() {
        let dir = config::temp_dir();
        let mut store = open(&dir, false);
        let message = "zekayı kısınca kota da kısılıyor";
        let html = b"<li><div>different HTML content</div></li>";
        let entry =
            make_rich_entry(PLAIN_UTF8, message.as_bytes().to_vec(), html.to_vec(), 1).unwrap();
        let key = star(&mut store, entry);
        let store = open(&dir, false);
        let entry = store.get(&key).unwrap();
        assert_eq!(entry.summary.kind, Kind::Text);
        assert_eq!(entry.summary.label, message);
        assert!(entry.summary.html);
        let content = entry.content().unwrap();
        assert_eq!(content.data.as_ref(), message.as_bytes());
        assert_eq!(content.formatted().as_ref(), html);
        assert!(entry.matches(&[Finder::new("kota")], Lang::Tr));
        assert!(!entry.matches(&[Finder::new("different")], Lang::En));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn dedupes_and_caps_history() {
        let mut store = open(&config::temp_dir(), false);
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
        let mut store = open(&config::temp_dir(), false);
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
    fn search_finds_words_in_any_order() {
        let mut store = open(&config::temp_dir(), false);
        store.ingest(text("Fatura: mart 2026, ödendi", 1));
        store.ingest(text("https://example.org/invoice", 2));
        for (query, texts, links) in [
            ("mart fatura", 1, 0),
            ("  2026   ÖDENDİ ", 1, 0),
            ("fatura nisan", 0, 0),
            ("fatura: mart", 1, 0),
            ("invoice example", 0, 1),
            ("   ", 1, 1),
        ] {
            let counts = store.sections(query, Lang::Tr, |_, _| {});
            assert_eq!(counts, [texts, 0, links, 0, 0], "{query:?}");
        }
        // One word may come from the text, another from the line below it.
        store.ingest(text("bir\niki\nüç", 3));
        assert_eq!(store.sections("satır iki", Lang::Tr, |_, _| {})[0], 1);
        fs::remove_dir_all(store.dir).unwrap();
    }

    #[test]
    fn deleted_items_return_until_they_are_forgotten() {
        let dir = config::temp_dir();
        let mut store = open(&dir, false);
        let kept = star(&mut store, text("kept", 1));
        let favorite = star(&mut store, text("favorite", 2));
        let path = file_of(&store, &favorite);
        store.ingest(text("plain", 3));
        let plain = text("plain", 3).key;

        // Another write meanwhile, then a crash: the favorite is still saved.
        store.delete(&favorite);
        store.delete(&plain);
        assert!(store.can_undo() && store.counts() == [1, 0, 0, 0, 1]);
        store.touch(&kept, 4);
        store.vaults().for_each(|vault| vault.flush().unwrap());
        assert_eq!(open(&dir, false).counts()[4], 2);

        // The last one returns first, each to its place.
        assert_eq!(store.undo_delete().as_ref(), Some(&plain));
        assert_eq!(store.undo_delete().as_ref(), Some(&favorite));
        assert!(store.undo_delete().is_none() && !store.can_undo());
        let order: Vec<_> = store.entries.iter().map(|e| e.key.clone()).collect();
        assert_eq!(order, [kept.as_str(), &plain, &favorite]);
        assert!(store.get(&favorite).unwrap().pinned);
        store.flush();
        assert_eq!(open(&dir, false).counts()[4], 2);

        // Clearing the history also gives up its deleted items.
        store.delete(&favorite);
        store.delete(&plain);
        store.clear_unpinned();
        assert_eq!(store.undo_delete().as_ref(), Some(&favorite));
        assert!(!store.can_undo());

        // The same content copied again is a new item, not the old favorite.
        store.delete(&favorite);
        store.ingest(text("favorite", 5));
        assert!(!store.can_undo() && !store.get(&favorite).unwrap().pinned);
        store.flush();
        assert!(!path.exists());

        store.delete(&kept);
        store.flush();
        assert!(!store.can_undo());
        assert_eq!(open(&dir, false).counts()[4], 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_star_that_fails_after_a_deletion_returns_as_an_ordinary_item() {
        let dir = config::temp_dir();
        let mut store = open(&dir, false);
        star(&mut store, text("first", 1));
        let index = dir.join("vault-local").join("index");
        fs::remove_file(&index).unwrap();
        fs::create_dir(&index).unwrap();
        let item = text("item", 2);
        let key = item.key.clone();
        store.ingest(item);
        store.pin(&key).unwrap();
        store.delete(&key);
        store
            .vaults()
            .for_each(|vault| drop(vault.flush().unwrap_err()));
        assert!(store.settle() && store.take_failure());
        assert_eq!(store.undo_delete(), Some(key.clone()));
        let entry = store.get(&key).unwrap();
        assert!(!entry.pinned && entry.content().is_ok());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn prune_keeps_favorites() {
        let dir = config::temp_dir();
        let mut store = open(&dir, false);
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
        let mut store = open(&dir, false);
        let a = text("https://example.org/demo", 7);
        let b = text("second", 8);
        let (ka, kb) = (a.key.clone(), b.key.clone());
        store.ingest(a);
        store.ingest(b);
        store.pin(&ka).unwrap();
        store.pin(&kb).unwrap();
        store.flush();
        let (a, b) = (file_of(&store, &ka), file_of(&store, &kb));
        assert!(a.is_file());
        fs::write(&b, b"tampered").unwrap();

        let store = open(&dir, false);
        let entry = store.get(&ka).unwrap();
        assert!(entry.pinned);
        assert_eq!(entry.stamp_ms, 7);
        assert_eq!(entry.summary.kind, Kind::Url);
        assert!(store.get(&kb).is_none());
        assert!(!b.exists());
        assert_eq!(store.counts(), [0, 0, 1, 0, 1]);

        let mut store = store;
        store.unpin(&ka, store.get(&ka).unwrap().reload().unwrap());
        store.flush();
        assert!(!a.exists());
        assert!(open(&dir, false).get(&ka).is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_index_writes_leave_items_and_payloads_intact() {
        let dir = config::temp_dir();
        let mut store = open(&dir, false);
        star(&mut store, text("first", 1));
        let item = text("keep", 2);
        let key = item.key.clone();
        store.ingest(item);
        let vault = dir.join("vault-local");
        let index = vault.join("index");
        fs::rename(&index, dir.join("saved")).unwrap();
        fs::create_dir(&index).unwrap();
        store.pin(&key).unwrap();
        store.flush();
        assert!(store.take_failure() && !store.take_failure());
        assert!(!store.get(&key).unwrap().pinned);
        assert!(store.get(&key).unwrap().in_memory().is_some());
        assert_eq!(vault.read_dir().unwrap().count(), 2, "index and first");
        fs::remove_dir(&index).unwrap();
        store.pin(&key).unwrap();
        store.flush();
        assert!(!store.take_failure());
        let path = file_of(&store, &key);
        let written = fs::read(&index).unwrap();
        fs::remove_file(&index).unwrap();
        fs::create_dir(&index).unwrap();
        store.unpin(&key, store.get(&key).unwrap().reload().unwrap());
        assert!(!store.get(&key).unwrap().pinned);
        store.flush();
        assert!(store.take_failure() && store.get(&key).unwrap().pinned);
        store.delete(&key);
        assert!(store.get(&key).is_none());
        store.flush();
        assert!(store.take_failure() && store.get(&key).unwrap().pinned);
        assert!(path.is_file());

        // Starred again while the first file cannot go: one stays a favorite.
        store.delete(&key);
        store.ingest(text("keep", 9));
        store.pin(&key).unwrap();
        store.flush();
        let entry = store.get(&key).unwrap();
        assert!(entry.pinned && entry.content().is_ok());
        assert_eq!(entry.stamp_ms, 9);
        assert_eq!(file_of(&store, &key), path);
        fs::remove_dir(&index).unwrap();
        fs::write(&index, written).unwrap();
        assert_eq!(open(&dir, false).counts()[4], 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn changes_during_a_write_keep_the_last_choice() {
        let large = noise(2 * DESCRIBE_BYTES);
        let image = || make_entry("image/png", large.clone(), 1).unwrap();
        let key = image().key;
        let vault = |store: &Store| store.vaults().next().unwrap().clone();

        // Nothing was written yet when the star goes away again.
        let dir = config::temp_dir();
        let mut store = open(&dir, false);
        store.ingest(image());
        store.pin(&key).unwrap();
        assert!(snapshot(&dir).is_empty(), "the GTK thread writes nothing");
        store.unpin(&key, store.get(&key).unwrap().in_memory().unwrap());
        store.flush();
        assert!(!store.take_failure() && !store.get(&key).unwrap().pinned);
        assert_eq!(snapshot(&dir).len(), 2, "key and index");

        // Written, but the result has not arrived when it is deleted.
        store.pin(&key).unwrap();
        let path = file_of(&store, &key);
        vault(&store).flush().unwrap();
        assert!(path.is_file() && store.get(&key).unwrap().resident().is_some());
        store.clear_unpinned();
        store.delete(&key);
        assert!(!store.settle() && path.is_file());
        store.flush();
        assert!(store.get(&key).is_none() && !path.exists());

        // The write fails after the user gave the star up: not an error.
        let index = dir.join("vault-local").join("index");
        fs::remove_file(&index).unwrap();
        fs::create_dir(&index).unwrap();
        store.ingest(image());
        store.pin(&key).unwrap();
        vault(&store).flush().unwrap_err();
        store.unpin(&key, store.get(&key).unwrap().in_memory().unwrap());
        store.flush();
        assert!(!store.take_failure() && !store.get(&key).unwrap().pinned);

        // A new policy or a closing keyring waits for the star, and an item
        // that cannot be saved stays in the history.
        store.pin(&key).unwrap();
        store.set_session_only(true);
        assert!(store.take_failure() && !store.get(&key).unwrap().pinned);
        store.set_session_only(false);
        fs::remove_dir(&index).unwrap();
        store.attach(load_vault(&dir, Keeper::Keyring, &KEYRING).unwrap());
        store.pin(&key).unwrap();
        store.detach(Keeper::Keyring);
        assert!(store.get(&key).is_none() && store.hidden());
        store.attach(load_vault(&dir, Keeper::Keyring, &KEYRING).unwrap());
        let entry = store.get(&key).unwrap();
        assert!(entry.pinned && entry.in_memory().is_none());
        assert_eq!(entry.content().unwrap().data.as_ref(), large);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_item_stays_when_the_key_file_cannot_be_written() {
        let dir = config::temp_dir();
        let mut store = open(&dir, false);
        fs::create_dir(dir.join("key")).unwrap();
        let item = text("item", 1);
        let key = item.key.clone();
        store.ingest(item);
        store.pin(&key).unwrap();
        store.flush();
        assert!(store.take_failure() && !store.get(&key).unwrap().pinned);
        assert!(!Keeper::File.has_vault(&dir));
        fs::remove_dir(dir.join("key")).unwrap();
        store.pin(&key).unwrap();
        store.flush();
        assert!(!store.take_failure());
        assert!(open(&dir, false).get(&key).unwrap().pinned);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unreadable_index_is_not_overwritten() {
        let dir = config::temp_dir();
        star(&mut open(&dir, false), text("old", 1));
        fs::write(dir.join("vault-local").join("index"), b"broken index").unwrap();
        let before = snapshot(&dir);
        let mut store = open(&dir, false);
        assert!(store.broken());
        let item = text("new", 1);
        let key = item.key.clone();
        store.ingest(item);
        assert!(store.pin(&key).is_err());
        assert_eq!(snapshot(&dir), before);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn leftovers_of_a_crash_are_removed_only_with_a_readable_index() {
        let dir = config::temp_dir();
        let mut store = open(&dir, false);
        let key = star(&mut store, text("kept", 1));
        let kept = file_of(&store, &key);
        let vault = dir.join("vault-local");
        let id = glib::uuid_string_random();
        let leftovers = [vault.join(id.as_str()), vault.join(format!(".{id}.tmp"))];
        let other = vault.join("notes.txt");
        for path in leftovers.iter().chain([&other]) {
            fs::write(path, b"left").unwrap();
        }
        let index = fs::read(vault.join("index")).unwrap();
        fs::write(vault.join("index"), b"broken").unwrap();
        assert!(open(&dir, false).broken());
        assert!(leftovers.iter().all(|path| path.exists()));
        fs::write(vault.join("index"), index).unwrap();
        assert!(open(&dir, false).get(&key).unwrap().pinned);
        assert!(!leftovers.iter().any(|path| path.exists()));
        assert!(kept.exists() && other.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn closing_an_absent_keyring_leaves_the_other_vault_to_the_background() {
        let dir = config::temp_dir();
        let mut store = open(&dir, false);
        let item = text("item", 1);
        let key = item.key.clone();
        store.ingest(item);
        store.pin(&key).unwrap();
        store.detach(Keeper::Keyring);
        assert!(snapshot(&dir).is_empty() && store.get(&key).unwrap().pinned);
        // Neither does looking for the keyring again end the time to undo.
        store.delete(&key);
        store.detach(Keeper::Keyring);
        assert_eq!(store.undo_delete().as_ref(), Some(&key));
        store.flush();
        assert!(open(&dir, false).get(&key).unwrap().pinned);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn byte_limit_and_late_arrivals_keep_the_newest_items() {
        let dir = config::temp_dir();
        let mut store = open(&dir, false);
        let shared = glib::Bytes::from_owned(vec![0u8; MAX_ITEM]);
        let newest = (MAX_TOTAL / MAX_ITEM) as i64 + 1;
        for stamp in [2, 1, 4, 3].into_iter().chain(5..=newest) {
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
            (2..=newest).rev().collect::<Vec<_>>()
        );
        assert!(make_entry("image/png", vec![0; MAX_ITEM + 1], 0).is_none());
        fs::remove_dir_all(dir).unwrap();
    }
}
