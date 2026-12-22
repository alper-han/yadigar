//! Favorites in one file, encrypted with a password.
//!
//! A backup is a magic number, the salt of the password and a sealed stream
//! like that of a vault file. The stream holds the length of an index, the
//! index, and the items in its order.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use argon2::{Algorithm, Argon2, Params, Version};
use gtk::glib;

use crate::config;
use crate::normalize::MAX_ITEM;
use crate::store::{Backup, Entry};
use crate::vault::{KEY_BYTES, Opener, Sealer, invalid, payload_len, random};

const MAGIC: &[u8; 4] = b"YDB1";
const SALT: usize = 16;
/// Authenticated with each chunk: a vault file never passes for a backup.
const NAME: &str = "backup";

type Key = [u8; KEY_BYTES];

/// Part of the file format: never change the numbers.
fn derive(password: &[u8], salt: &[u8; SALT]) -> io::Result<Key> {
    let params = Params::new(64 * 1024, 3, 1, Some(KEY_BYTES)).map_err(io::Error::other)?;
    let mut key = [0; KEY_BYTES];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password, salt, &mut key)
        .map_err(io::Error::other)?;
    Ok(key)
}

/// Write a new file, and never replace one. Slow, so for a worker.
pub fn write(path: &Path, password: &[u8], favorites: &[Entry]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    let result = write_to(&mut file, password, favorites).and_then(|()| file.sync_all());
    if result.is_err() {
        let _ = std::fs::remove_file(path);
    }
    result
}

fn write_to(file: &mut File, password: &[u8], favorites: &[Entry]) -> io::Result<()> {
    let salt = random()?;
    file.write_all(MAGIC)?;
    file.write_all(&salt)?;
    let mut out = Sealer::new(file, &derive(password, &salt)?, NAME)?;
    let index = glib::KeyFile::new();
    for (n, favorite) in favorites.iter().enumerate() {
        favorite.back_up_in(&index, &n.to_string());
    }
    let index = index.to_data();
    if index.len() > MAX_ITEM {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    out.write_all(&(index.len() as u32).to_le_bytes())?;
    out.write_all(index.as_bytes())?;
    for favorite in favorites {
        let content = favorite.content().map_err(|e| {
            let name = favorite.title.as_ref().unwrap_or(&favorite.summary.label);
            io::Error::other(format!("cannot read the favorite “{name}”: {e}"))
        })?;
        out.write_all(content.stored())?;
    }
    out.finish()
}

/// Reads a backup that has been checked as a whole.
pub struct Reader {
    stream: Opener<'static, File>,
    items: std::vec::IntoIter<Backup>,
}

impl Reader {
    /// Slow, and `next` too, so for a worker.
    pub fn open(path: &Path, password: &[u8]) -> io::Result<Self> {
        if !path.symlink_metadata()?.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        let (mut file, len) = config::open_regular(path)?;
        let mut head = [0; MAGIC.len() + SALT];
        file.read_exact(&mut head)?;
        let (magic, salt) = head.split_first_chunk().expect("longer");
        if magic != MAGIC {
            return Err(invalid());
        }
        let key = derive(password, salt.try_into().expect("the rest"))?;
        // Read everything once: a damaged backup must not change anything.
        let mut check = Self::start(file.try_clone()?, len, &key)?;
        while let Some(item) = check.items.next() {
            if !item.fits(&check.data(&item)?) {
                return Err(invalid());
            }
        }
        if check.stream.read(&mut [0])? > 0 {
            return Err(invalid());
        }
        Self::start(file, len, &key)
    }

    /// Read the index, and stop before the first item.
    fn start(mut file: File, len: u64, key: &Key) -> io::Result<Self> {
        let sealed = MAGIC.len() + SALT;
        file.seek(SeekFrom::Start(sealed as u64))?;
        // Only the salt makes it longer than a vault file.
        let size = len
            .checked_sub(SALT as u64)
            .and_then(payload_len)
            .ok_or_else(invalid)?;
        let mut stream = Opener::new(file, key, NAME, size)?;
        let mut len = [0; 4];
        stream.read_exact(&mut len)?;
        let text = read(&mut stream, u32::from_le_bytes(len) as usize)?;
        let index = glib::KeyFile::new();
        index
            .load_from_data(
                std::str::from_utf8(&text).map_err(|_| invalid())?,
                glib::KeyFileFlags::NONE,
            )
            .map_err(|_| invalid())?;
        let items: Option<Vec<_>> = index
            .groups()
            .iter()
            .map(|group| Backup::listed(&index, group))
            .collect();
        Ok(Self {
            stream,
            items: items.ok_or_else(invalid)?.into_iter(),
        })
    }

    fn data(&mut self, item: &Backup) -> io::Result<Vec<u8>> {
        read(&mut self.stream, item.size)
    }

    pub fn next(&mut self) -> io::Result<Option<Entry>> {
        let Some(item) = self.items.next() else {
            return Ok(None);
        };
        let data = self.data(&item)?;
        if !item.fits(&data) {
            return Err(invalid());
        }
        item.into_entry(data).map(Some).ok_or_else(invalid)
    }
}

fn read(stream: &mut impl Read, len: usize) -> io::Result<Vec<u8>> {
    if len > MAX_ITEM {
        return Err(invalid());
    }
    let mut data = vec![0; len];
    stream.read_exact(&mut data)?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::normalize::PLAIN_UTF8;
    use crate::store::{Store, make_entry, make_rich_entry};
    use std::fs;

    fn favorites(store: &mut Store) -> Vec<Entry> {
        let noise = random::<256>().unwrap().repeat(300);
        let rich = b"<b>rich</b> <i>words</i>".to_vec();
        for entry in [
            make_entry(PLAIN_UTF8, "İlk satır\n".into(), 1),
            make_rich_entry(PLAIN_UTF8, b"rich words".to_vec(), rich, 2),
            make_entry("image/png", noise, 3),
            make_entry(PLAIN_UTF8, b"compressed ".repeat(20_000), 4),
            make_entry("text/uri-list", b"file:///a%20b\r\n".to_vec(), 5),
        ] {
            let entry = entry.unwrap();
            let key = entry.key.clone();
            store.ingest(entry);
            store.pin(&key).unwrap();
            store.set_title(&key, "Adı = [ç]");
        }
        store.flush();
        store.favorites()
    }

    fn open(dir: &Path) -> Store {
        Store::load(dir.to_owned(), dir.join("key"), false)
    }

    #[test]
    fn favorites_return_from_a_backup_once() {
        let dir = config::temp_dir();
        let path = dir.join("backup.ydb");
        let mut store = open(&dir.join("old"));
        let saved = favorites(&mut store);
        write(&path, b"pass", &saved).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert!(memchr::memmem::find(&bytes, b"rich words").is_none());
        let mode = std::os::unix::fs::MetadataExt::mode(&path.metadata().unwrap());
        assert_eq!(mode & 0o777, 0o600);
        // An existing file is never replaced or removed.
        let error = write(&path, b"other", &saved).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), bytes);

        let mut store = open(&dir.join("new"));
        for again in [false, true] {
            let mut reader = Reader::open(&path, b"pass").unwrap();
            for known in &saved {
                let entry = reader.next().unwrap().unwrap();
                assert!(!entry.pinned);
                assert_eq!(store.restore(entry).unwrap(), !again, "{}", known.mime);
            }
            assert!(reader.next().unwrap().is_none());
            store.flush();
            assert!(!store.take_failure());
        }
        let mut store = open(&dir.join("new"));
        assert_eq!(store.favorites().len(), saved.len());
        for known in &saved {
            let entry = store.get(&known.key).unwrap();
            assert!(entry.pinned);
            assert_eq!(
                (&entry.title, entry.stamp_ms),
                (&known.title, known.stamp_ms)
            );
            assert_eq!(entry.summary, known.summary);
            let (new, old) = (entry.content().unwrap(), known.content().unwrap());
            assert_eq!(new.stored(), old.stored());
        }

        // What is there keeps its own name, and takes over one it has not.
        let (named, unnamed) = (&saved[0].key, &saved[1].key);
        store.set_title(named, "mine");
        store.set_title(unnamed, "");
        store.delete(&saved[2].key);
        store.unpin(&saved[3].key, saved[3].reload().unwrap());
        let mut reader = Reader::open(&path, b"pass").unwrap();
        let mut added = 0;
        while let Some(entry) = reader.next().unwrap() {
            added += usize::from(store.restore(entry).unwrap());
        }
        assert_eq!(added, 2);
        assert!(!store.can_undo(), "the deleted one is back");
        store.flush();
        let store = open(&dir.join("new"));
        assert_eq!(store.favorites().len(), saved.len());
        assert_eq!(store.get(named).unwrap().title.as_deref(), Some("mine"));
        assert_eq!(store.get(unnamed).unwrap().title, saved[1].title);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_wrong_password_or_a_damaged_file_opens_nothing() {
        let dir = config::temp_dir();
        let path = dir.join("backup.ydb");
        let saved = favorites(&mut open(&dir.join("old")));
        write(&path, b"pass", &saved).unwrap();
        let bytes = fs::read(&path).unwrap();
        let damaged = |error: io::Error| {
            matches!(
                error.kind(),
                io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
            )
        };
        assert!(damaged(Reader::open(&path, b"Pass").err().unwrap()));
        let sealed = MAGIC.len() + SALT;
        for at in [0, 4, sealed, sealed + 19, sealed + 100_000, bytes.len() - 1] {
            let mut bad = bytes.clone();
            bad[at] ^= 1;
            fs::write(&path, bad).unwrap();
            assert!(
                damaged(Reader::open(&path, b"pass").err().unwrap()),
                "byte {at}"
            );
        }
        let chunk = 64 * 1024 + 16;
        for len in [
            0,
            3,
            sealed,
            sealed + 19,
            sealed + 19 + chunk,
            bytes.len() - 1,
        ] {
            fs::write(&path, &bytes[..len]).unwrap();
            assert!(
                damaged(Reader::open(&path, b"pass").err().unwrap()),
                "length {len}"
            );
        }
        fs::write(&path, [&bytes[..], b"more"].concat()).unwrap();
        assert!(Reader::open(&path, b"pass").is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_backup_that_fails_leaves_no_file() {
        let dir = config::temp_dir();
        let path = dir.join("backup.ydb");
        let mut store = open(&dir.join("old"));
        favorites(&mut store);
        // Large favorites are only on disk. The error tells which one is lost.
        store.set_title(&store.favorites()[1].key.clone(), "The lost one");
        fs::remove_dir_all(dir.join("old")).unwrap();
        let error = write(&path, b"pass", &store.favorites()).unwrap_err();
        assert!(error.to_string().contains("“The lost one”"), "{error}");
        assert!(!path.exists());
        let error = Reader::open(&dir, b"pass").err().unwrap();
        assert_eq!(error.to_string(), "not a regular file");
        fs::remove_dir_all(dir).unwrap();
    }
}
