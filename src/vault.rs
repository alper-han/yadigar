//! Encrypted favorite files. Each vault has its own key, directory and index.
//!
//! A file is a header (magic, random nonce) and 64 KiB chunks sealed with
//! XChaCha20-Poly1305 in the STREAM construction. The file name is
//! authenticated too, so files cannot be swapped, reordered or truncated.
//! Backups use the same chunks.

use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use aead_stream::{DecryptorBE32, EncryptorBE32, Nonce, StreamBE32};
use chacha20poly1305::XChaCha20Poly1305;
use gtk::glib;

use crate::classify::DESCRIBE_BYTES;
use crate::config;
use crate::normalize::MAX_ITEM;

pub const KEY_BYTES: usize = 32;
const MAGIC: &[u8; 4] = b"YDG1";
const NONCE: usize = 19;
const HEADER: usize = MAGIC.len() + NONCE;
const TAG: usize = 16;
/// Part of the file format: never change it. The first chunk must be enough
/// to list and search a favorite.
const CHUNK: usize = 64 * 1024;
const _: () = assert!(CHUNK >= DESCRIBE_BYTES);
const INDEX: &str = "index";

type Cipher = StreamBE32<XChaCha20Poly1305>;
type StreamNonce = Nonce<XChaCha20Poly1305, Cipher>;

/// Who keeps the key of a vault.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Keeper {
    /// The desktop's Secret Service.
    Keyring,
    /// A private file next to the settings.
    File,
}

impl Keeper {
    fn dir(self, root: &Path) -> PathBuf {
        root.join(match self {
            Self::Keyring => "vault-keyring",
            Self::File => "vault-local",
        })
    }

    /// Whether favorites were saved with this keeper. Fail closed: anything
    /// but a clean "does not exist" must not be replaced with a new vault.
    pub fn has_vault(self, root: &Path) -> bool {
        match self.dir(root).join(INDEX).symlink_metadata() {
            Ok(_) => true,
            Err(e) => e.kind() != io::ErrorKind::NotFound,
        }
    }
}

pub struct Vault {
    pub keeper: Keeper,
    /// Kept to put it back when it is deleted from the keyring meanwhile.
    pub key: [u8; KEY_BYTES],
    dir: PathBuf,
    /// Held while files are written, so that an older index never wins.
    writing: Mutex<()>,
    queued: Mutex<Queue>,
    /// Where to write the key of a new vault, before its first favorite.
    new_key_file: Mutex<Option<PathBuf>>,
}

/// Work for the disk.
#[derive(Default)]
struct Queue {
    index: Option<String>,
    /// Files that must be complete before the index lists them.
    add: Vec<(String, glib::Bytes)>,
    /// Files the queued index no longer lists, removed once it is written.
    remove: Vec<String>,
    /// Files of the batch being written now.
    busy: Option<Vec<String>>,
    failed: Failed,
}

/// Files that could not be added, and files that could not be removed.
#[derive(Debug, Default)]
pub struct Failed {
    /// The index on disk is still an older one.
    pub index: bool,
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

impl fmt::Debug for Vault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Vault({:?})", self.keeper)
    }
}

pub fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    // Requests of up to 256 bytes are never cut short.
    if rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty())? != N {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(bytes)
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let digit = |n: u8| char::from(DIGITS[usize::from(n)]);
    bytes
        .iter()
        .flat_map(|byte| [digit(byte >> 4), digit(byte & 15)])
        .collect()
}

pub fn new_key() -> io::Result<[u8; KEY_BYTES]> {
    random()
}

/// The key file, or `None` when it does not exist.
pub fn read_key_file(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match config::read_regular(path, KEY_BYTES) {
        Ok(key) if key.len() == KEY_BYTES => Ok(Some(key)),
        Ok(_) => Err(invalid()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn write_key_file(path: &Path, key: &[u8; KEY_BYTES]) -> io::Result<()> {
    config::write_private(path, key)?;
    if read_key_file(path)?.as_deref() != Some(key) {
        return Err(invalid());
    }
    Ok(())
}

/// Payload size of a sealed file of `len` bytes, with its magic number.
pub fn payload_len(len: u64) -> Option<usize> {
    let body = usize::try_from(len).ok()?.checked_sub(HEADER)?;
    let last = body % (CHUNK + TAG);
    if body == 0 || (last > 0 && last < TAG) {
        return None;
    }
    Some(body - body.div_ceil(CHUNK + TAG) * TAG)
}

/// Seals what is written to it, after a random nonce.
pub struct Sealer<'a, W> {
    out: W,
    stream: EncryptorBE32<XChaCha20Poly1305>,
    name: &'a str,
    chunk: Vec<u8>,
}

impl<'a, W: Write> Sealer<'a, W> {
    pub fn new(mut out: W, key: &[u8; KEY_BYTES], name: &'a str) -> io::Result<Self> {
        let nonce: [u8; NONCE] = random()?;
        out.write_all(&nonce)?;
        Ok(Self {
            out,
            stream: EncryptorBE32::new(key.into(), &nonce.into()),
            name,
            chunk: Vec::with_capacity(CHUNK + TAG),
        })
    }

    /// Without this the file counts as cut off.
    pub fn finish(mut self) -> io::Result<()> {
        self.stream
            .encrypt_last_in_place(self.name.as_bytes(), &mut self.chunk)
            .map_err(|_| invalid())?;
        self.out.write_all(&self.chunk)
    }
}

impl<W: Write> Write for Sealer<'_, W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        // A full chunk may be the last one, so it waits for more data.
        if self.chunk.len() == CHUNK && !data.is_empty() {
            self.stream
                .encrypt_next_in_place(self.name.as_bytes(), &mut self.chunk)
                .map_err(|_| invalid())?;
            self.out.write_all(&self.chunk)?;
            self.chunk.clear();
        }
        let taken = data.len().min(CHUNK - self.chunk.len());
        self.chunk.extend_from_slice(&data[..taken]);
        Ok(taken)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// Reads what a `Sealer` wrote. Only authenticated bytes are returned.
pub struct Opener<'a, R> {
    input: R,
    /// Gone after the last chunk.
    stream: Option<DecryptorBE32<XChaCha20Poly1305>>,
    name: &'a str,
    /// Payload not read yet.
    left: usize,
    chunk: Vec<u8>,
    /// Start of the unread part of `chunk`, for `Read`.
    at: usize,
}

impl<'a, R: Read> Opener<'a, R> {
    /// `size` is the length of the payload.
    pub fn new(
        mut input: R,
        key: &[u8; KEY_BYTES],
        name: &'a str,
        size: usize,
    ) -> io::Result<Self> {
        let mut nonce = [0; NONCE];
        input.read_exact(&mut nonce)?;
        let nonce = StreamNonce::from(nonce);
        Ok(Self {
            input,
            stream: Some(DecryptorBE32::new(key.into(), &nonce)),
            name,
            left: size,
            chunk: Vec::with_capacity(size.min(CHUNK) + TAG),
            at: 0,
        })
    }

    pub fn next_chunk(&mut self) -> io::Result<Option<&[u8]>> {
        let Some(mut stream) = self.stream.take() else {
            return Ok(None);
        };
        self.at = 0;
        self.chunk.resize(self.left.min(CHUNK) + TAG, 0);
        // An error leaves no stream, and nothing to read in the chunk.
        let sealed = self.input.read_exact(&mut self.chunk);
        let name = self.name.as_bytes();
        let opened = sealed.and_then(|()| {
            if self.left <= CHUNK {
                stream.decrypt_last_in_place(name, &mut self.chunk)
            } else {
                let opened = stream.decrypt_next_in_place(name, &mut self.chunk);
                self.stream = Some(stream);
                opened
            }
            .map_err(|_| invalid())
        });
        if let Err(e) = opened {
            self.stream = None;
            self.chunk.clear();
            return Err(e);
        }
        self.left -= self.chunk.len();
        Ok(Some(&self.chunk))
    }
}

impl<R: Read> Read for Opener<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.at == self.chunk.len() && self.next_chunk()?.is_none() {
            return Ok(0);
        }
        let taken = buf.len().min(self.chunk.len() - self.at);
        buf[..taken].copy_from_slice(&self.chunk[self.at..][..taken]);
        self.at += taken;
        Ok(taken)
    }
}

impl Vault {
    pub fn new(root: &Path, keeper: Keeper, key: &[u8]) -> io::Result<Self> {
        Ok(Self {
            keeper,
            key: key.try_into().map_err(|_| invalid())?,
            dir: keeper.dir(root),
            writing: Mutex::new(()),
            queued: Mutex::default(),
            new_key_file: Mutex::default(),
        })
    }

    /// A vault with a new key, which is written to `key_file` together with
    /// the first favorite.
    pub fn create(root: &Path, key_file: &Path) -> io::Result<Self> {
        let mut vault = Self::new(root, Keeper::File, &new_key()?)?;
        vault.new_key_file = Mutex::new(Some(key_file.to_owned()));
        Ok(vault)
    }

    pub fn write(&self, name: &str, data: &[u8]) -> io::Result<()> {
        config::write_private_with(&self.dir.join(name), |file| {
            file.write_all(MAGIC)?;
            let mut sealer = Sealer::new(file, &self.key, name)?;
            sealer.write_all(data)?;
            sealer.finish()
        })
    }

    /// At least the first `want` bytes, one chunk or more, and the full
    /// payload size. Only authenticated chunks are returned.
    pub fn read_head(&self, name: &str, want: usize) -> io::Result<(Vec<u8>, usize)> {
        let (mut file, len) = config::open_regular(&self.dir.join(name))?;
        let size = payload_len(len).ok_or_else(invalid)?;
        if size > MAX_ITEM {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let mut magic = [0; MAGIC.len()];
        file.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(invalid());
        }
        let mut opener = Opener::new(file, &self.key, name, size)?;
        let mut data = Vec::with_capacity(size.min(want.max(CHUNK)));
        while let Some(chunk) = opener.next_chunk()? {
            data.extend_from_slice(chunk);
            if data.len() >= want {
                break;
            }
        }
        Ok((data, size))
    }

    pub fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        self.read_head(name, usize::MAX).map(|(data, _)| data)
    }

    pub fn remove(&self, name: &str) -> io::Result<()> {
        match std::fs::remove_file(self.dir.join(name)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    /// Remove files left behind by a crash: half-written ones, and favorites
    /// missing from the index. Only before anything is queued.
    pub fn sweep(&self, listed: impl Fn(&str) -> bool) {
        let Ok(files) = self.dir.read_dir() else {
            return;
        };
        for file in files.flatten() {
            let name = file.file_name();
            let Some(name) = name.to_str() else { continue };
            let partial = name
                .strip_prefix('.')
                .and_then(|name| name.strip_suffix(".tmp"));
            let id = partial.unwrap_or(name);
            if glib::uuid_string_is_valid(id) && (partial.is_some() || !listed(name)) {
                let _ = self.remove(name);
            }
        }
    }

    /// Remember a new index without disk I/O, until `flush`, with a file to
    /// write before it and files to remove after it.
    pub fn queue(
        &self,
        index: String,
        add: Option<(String, glib::Bytes)>,
        mut remove: Vec<String>,
    ) {
        let mut queued = lock(&self.queued);
        queued.index = Some(index);
        // What was not written yet needs no file at all.
        remove.retain(|name| {
            let before = queued.add.len();
            queued.add.retain(|(added, _)| added != name);
            queued.add.len() == before
        });
        queued.remove.append(&mut remove);
        queued.add.extend(add);
    }

    /// Whether something waits to be written, or is being written.
    pub fn unsaved(&self) -> bool {
        let queued = lock(&self.queued);
        queued.index.is_some() || queued.busy.is_some()
    }

    /// Whether the outcome for a file is open, or a failure was not taken yet.
    pub fn pending(&self, name: &str) -> bool {
        let queued = lock(&self.queued);
        let has = |names: &[String]| names.iter().any(|n| n == name);
        queued.add.iter().any(|(added, _)| added == name)
            || has(&queued.remove)
            || queued.busy.as_deref().is_some_and(has)
            || has(&queued.failed.add)
            || has(&queued.failed.remove)
    }

    pub fn take_failed(&self) -> Failed {
        std::mem::take(&mut lock(&self.queued).failed)
    }

    /// Write everything queued, after waiting for a write in progress. The
    /// queue itself stays available meanwhile: the GTK thread uses it.
    pub fn flush(&self) -> io::Result<()> {
        let _writing = lock(&self.writing);
        let (index, add, remove) = {
            let mut queued = lock(&self.queued);
            let Some(index) = queued.index.take() else {
                return Ok(());
            };
            let add = std::mem::take(&mut queued.add);
            let remove = std::mem::take(&mut queued.remove);
            let names = add.iter().map(|(name, _)| name).chain(&remove);
            queued.busy = Some(names.cloned().collect());
            (index, add, remove)
        };
        let mut failed = Failed::default();
        let mut result = self.commit(&index, &add);
        if result.is_ok() {
            for name in remove {
                if let Err(e) = self.remove(&name) {
                    failed.remove.push(name);
                    result = Err(e);
                }
            }
        } else {
            failed.index = true;
            for (name, _) in add {
                let _ = self.remove(&name);
                failed.add.push(name);
            }
            failed.remove = remove;
        }
        let mut queued = lock(&self.queued);
        queued.busy = None;
        queued.failed.index |= failed.index;
        queued.failed.add.append(&mut failed.add);
        queued.failed.remove.append(&mut failed.remove);
        result
    }

    fn commit(&self, index: &str, add: &[(String, glib::Bytes)]) -> io::Result<()> {
        if index.len() > MAX_ITEM {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let mut new_key_file = lock(&self.new_key_file);
        if let Some(path) = &*new_key_file {
            write_key_file(path, &self.key)?;
            *new_key_file = None;
        }
        for (name, data) in add {
            self.write(name, data)?;
        }
        self.write(INDEX, index.as_bytes())
    }

    /// The decrypted index, or `None` for a vault that was never written.
    pub fn read_index(&self) -> io::Result<Option<String>> {
        match self.read(INDEX) {
            Ok(data) => String::from_utf8(data).map(Some).map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const KEY: [u8; KEY_BYTES] = [7; KEY_BYTES];

    fn vault(root: &Path) -> Vault {
        Vault::new(root, Keeper::File, &KEY).unwrap()
    }

    #[test]
    fn chunk_boundaries_round_trip_and_heads_match() {
        let dir = config::temp_dir();
        let vault = vault(&dir);
        for len in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK, 3 * CHUNK + 5] {
            let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            vault.write("item", &data).unwrap();
            let sealed = fs::metadata(vault.dir.join("item")).unwrap().len();
            assert_eq!(payload_len(sealed), Some(len));
            assert_eq!(vault.read("item").unwrap(), data);
            let (head, size) = vault.read_head("item", 0).unwrap();
            assert_eq!((head.as_slice(), size), (&data[..len.min(CHUNK)], len));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn altered_truncated_swapped_or_foreign_files_are_rejected() {
        let dir = config::temp_dir();
        let vault = vault(&dir);
        let data = vec![b'a'; 2 * CHUNK + 10];
        vault.write("item", &data).unwrap();
        let path = vault.dir.join("item");
        let sealed = fs::read(&path).unwrap();
        for at in [
            0,
            MAGIC.len(),
            HEADER,
            HEADER + CHUNK + TAG,
            sealed.len() - 1,
        ] {
            let mut bad = sealed.clone();
            bad[at] ^= 1;
            fs::write(&path, bad).unwrap();
            assert!(vault.read("item").is_err(), "byte {at}");
        }
        // Dropping whole chunks leaves a plausible length but no final chunk.
        for len in [
            0,
            HEADER,
            HEADER + 5,
            HEADER + CHUNK + TAG,
            sealed.len() - 1,
        ] {
            fs::write(&path, &sealed[..len]).unwrap();
            assert!(vault.read("item").is_err(), "length {len}");
        }
        fs::write(vault.dir.join("other"), &sealed).unwrap();
        assert!(vault.read("other").is_err());
        fs::write(&path, &sealed).unwrap();
        let foreign = Vault::new(&dir, Keeper::File, &[8; KEY_BYTES]).unwrap();
        assert!(foreign.read("item").is_err() && foreign.read_head("item", 0).is_err());
        assert_eq!(vault.read("item").unwrap(), data);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn queued_changes_are_written_later_and_the_newest_index_wins() {
        let dir = config::temp_dir();
        let vault = vault(&dir);
        let item = |name: &str| Some((name.to_owned(), glib::Bytes::from_static(b"item")));
        vault.queue("first".into(), item("old"), vec![]);
        assert!(vault.unsaved() && vault.pending("old") && vault.read("old").is_err());
        vault.flush().unwrap();
        assert!(!vault.unsaved() && !vault.pending("old"));
        vault.queue("second".into(), item("new"), vec!["old".into()]);
        vault.queue("third".into(), item("brief"), vec![]);
        // Removed before it was written: never touches the disk.
        vault.queue("fourth".into(), None, vec!["brief".into()]);
        assert!(!vault.pending("brief") && vault.pending("old"));
        assert_eq!(vault.read_index().unwrap().unwrap(), "first");
        assert!(vault.read("old").is_ok());
        vault.flush().unwrap();
        assert_eq!(vault.read_index().unwrap().unwrap(), "fourth");
        assert!(vault.read("new").is_ok());
        assert!(vault.read("old").is_err() && vault.read("brief").is_err());

        // Concurrent flushes: the last queued text always ends up on disk.
        std::thread::scope(|scope| {
            for n in 0..50 {
                vault.queue(n.to_string(), None, vec![]);
                scope.spawn(|| vault.flush().unwrap());
            }
        });
        assert_eq!(vault.read_index().unwrap().unwrap(), "49");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn equal_content_never_produces_equal_files() {
        let dir = config::temp_dir();
        let vault = vault(&dir);
        vault.write("item", b"same").unwrap();
        let first = fs::read(vault.dir.join("item")).unwrap();
        vault.write("item", b"same").unwrap();
        assert_ne!(first, fs::read(vault.dir.join("item")).unwrap());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn key_files_are_private_and_never_guessed() {
        use std::os::unix::fs::MetadataExt;
        let dir = config::temp_dir();
        let path = dir.join("state").join("key");
        assert!(read_key_file(&path).unwrap().is_none());
        let key = new_key().unwrap();
        write_key_file(&path, &key).unwrap();
        assert_eq!(read_key_file(&path).unwrap().unwrap(), key);
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
        fs::write(&path, &key[..KEY_BYTES - 1]).unwrap();
        assert!(read_key_file(&path).is_err());
        assert_ne!(new_key().unwrap(), new_key().unwrap());
        fs::remove_dir_all(dir).unwrap();
    }
}
