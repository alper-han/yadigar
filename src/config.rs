//! Settings: read-only defaults in `config.ini`, UI choices in `state.ini`.

use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gtk::glib;

use crate::i18n::{Lang, RETENTION, TABS};

const GROUP: &str = "yadigar";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    System,
    Dark,
    Light,
}

impl ThemeMode {
    pub fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "system" => Some(Self::System),
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// `system` or a language code.
    pub language: &'static str,
    pub theme: ThemeMode,
    pub theme_file: Option<PathBuf>,
    pub retention: u32,
    pub tab: u32,
    pub session_only: bool,
    pub force_session: bool,
    /// Publish the last copy again when its application closes.
    pub keep_clipboard: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: "system",
            theme: ThemeMode::System,
            theme_file: None,
            retention: 0,
            tab: 0,
            session_only: false,
            force_session: false,
            keep_clipboard: false,
        }
    }
}

fn app_dir(base: PathBuf) -> PathBuf {
    base.join("yadigar")
}

pub fn config_file() -> PathBuf {
    app_dir(glib::user_config_dir()).join("config.ini")
}

pub fn state_file() -> PathBuf {
    app_dir(glib::user_state_dir()).join("state.ini")
}

pub fn data_dir() -> PathBuf {
    app_dir(glib::user_data_dir())
}

/// Used only without a Secret Service. Kept apart from the encrypted favorites.
pub fn key_file() -> PathBuf {
    app_dir(glib::user_state_dir()).join("favorites.key")
}

/// User theme: `theme_file` from config.ini, else `<config>/yadigar/theme.css`.
pub fn theme_css(settings: &Settings) -> PathBuf {
    settings
        .theme_file
        .clone()
        .unwrap_or_else(|| app_dir(glib::user_config_dir()).join("theme.css"))
}

fn private_flag() -> PathBuf {
    app_dir(glib::user_runtime_dir()).join("private")
}

const SETTINGS_LIMIT: usize = 64 * 1024;

/// Keep GLib from treating an embedded NUL as the end of a valid INI file.
pub fn read_keyfile(path: &Path, limit: usize) -> io::Result<glib::KeyFile> {
    let data = read_regular(path, limit)?;
    if data.contains(&0) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let text = std::str::from_utf8(&data).map_err(io::Error::other)?;
    let file = glib::KeyFile::new();
    file.load_from_data(text, glib::KeyFileFlags::NONE)
        .map_err(io::Error::other)?;
    Ok(file)
}

fn value(file: Option<&glib::KeyFile>, key: &str) -> Option<String> {
    file?.string(GROUP, key).ok().map(|s| s.trim().to_owned())
}

fn parse_language(s: &str) -> Option<&'static str> {
    if s == "system" {
        return Some("system");
    }
    Lang::from_code(s).map(Lang::code)
}

fn parse_retention(s: &str) -> Option<u32> {
    s.parse()
        .ok()
        .filter(|v| RETENTION.iter().any(|(m, ..)| m == v))
}

fn parse_switch(s: &str) -> Option<bool> {
    match s {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// state.ini wins over config.ini; invalid values fall back to the default.
pub fn parse(config: Option<&glib::KeyFile>, state: Option<&glib::KeyFile>) -> Settings {
    fn pick<T>(
        config: Option<&glib::KeyFile>,
        state: Option<&glib::KeyFile>,
        key: &str,
        parse: impl Fn(&str) -> Option<T>,
    ) -> Option<T> {
        value(state, key)
            .and_then(|v| parse(&v))
            .or_else(|| value(config, key).and_then(|v| parse(&v)))
    }
    let default = Settings::default();
    let force_session = value(config, "favorites").is_some_and(|v| v != "disk");
    Settings {
        force_session,
        session_only: force_session || value(state, "favorites").is_some_and(|v| v != "disk"),
        language: pick(config, state, "language", parse_language).unwrap_or(default.language),
        theme: pick(config, state, "theme", ThemeMode::parse).unwrap_or(default.theme),
        theme_file: value(config, "theme_file")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute()),
        retention: pick(config, state, "retention", parse_retention).unwrap_or(default.retention),
        tab: value(state, "tab")
            .and_then(|v| v.parse().ok())
            .filter(|&t| t < TABS.len() as u32)
            .unwrap_or(default.tab),
        keep_clipboard: pick(config, state, "keep_clipboard", parse_switch)
            .unwrap_or(default.keep_clipboard),
    }
}

pub fn load() -> Settings {
    load_from(&config_file(), &state_file())
}

fn load_from(path: &Path, state: &Path) -> Settings {
    // Home Manager supplies a read-only symlink; mutable state is never a link.
    let config = path
        .canonicalize()
        .and_then(|p| read_keyfile(&p, SETTINGS_LIMIT));
    let state = read_keyfile(state, SETTINGS_LIMIT);
    let mut settings = parse(config.as_ref().ok(), state.as_ref().ok());
    if config.is_err_and(|e| e.kind() != io::ErrorKind::NotFound || path.is_symlink()) {
        settings.force_session = true;
    }
    if settings.force_session || state.is_err_and(|e| e.kind() != io::ErrorKind::NotFound) {
        // A damaged preference file must not silently turn persistence back on.
        settings.session_only = true;
    }
    settings
}

/// Record link and target separately: a newer symlink must not mask a target update.
pub type Fingerprint = [(Option<SystemTime>, Option<SystemTime>); 3];

fn mtime(p: &Path) -> (Option<SystemTime>, Option<SystemTime>) {
    let Ok(link) = fs::symlink_metadata(p) else {
        return (None, None);
    };
    let target = link
        .is_symlink()
        .then(|| fs::metadata(p).ok()?.modified().ok())
        .flatten();
    (link.modified().ok(), target)
}

pub fn state_fingerprint() -> (Option<SystemTime>, Option<SystemTime>) {
    mtime(&state_file())
}

pub fn fingerprint(settings: &Settings) -> Fingerprint {
    [
        mtime(&config_file()),
        state_fingerprint(),
        mtime(&theme_css(settings)),
    ]
}

pub fn private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    let flags = rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::NOFOLLOW;
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)?;
    if dir.metadata()?.mode() & 0o777 != 0o700 {
        dir.set_permissions(Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Replace `path` atomically with a 0600 file holding `data`.
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    write_private_with(path, |file| file.write_all(data))
}

pub fn write_private_with(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    private_dir(parent)?;
    let tmp = parent.join(format!(".{}.tmp", glib::uuid_string_random()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = write(&mut file)
        .and_then(|()| file.sync_data())
        .and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Never block on a FIFO or trust a size read before opening the file.
pub fn open_regular(path: &Path) -> io::Result<(File, u64)> {
    let before = path.symlink_metadata()?;
    if !before.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let flags =
        rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::NOCTTY | rustix::fs::OFlags::NOFOLLOW;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || (meta.dev(), meta.ino()) != (before.dev(), before.ino()) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((file, meta.len()))
}

pub fn read_regular(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let (file, len) = open_regular(path)?;
    if len > limit as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

/// Store one UI choice in state.ini.
pub fn save_state(key: &str, value: &str) -> io::Result<()> {
    let path = state_file();
    let file = match read_keyfile(&path, SETTINGS_LIMIT) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => glib::KeyFile::new(),
        Err(e) => return Err(e),
    };
    file.set_string(GROUP, key, value);
    let data = file.to_data();
    if data.len() > SETTINGS_LIMIT {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    write_private(&path, data.as_bytes())
}

/// Fail closed: anything but a clean "does not exist" counts as private.
pub fn is_private_at(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(e) => e.kind() != io::ErrorKind::NotFound,
    }
}

pub fn is_private() -> bool {
    is_private_at(&private_flag())
}

/// How private mode ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pause {
    /// When the user resumes recording.
    Open,
    /// At this `glib::monotonic_time`: changing the clock never ends it early.
    Until(i64),
    /// After the next copy, which is not recorded either.
    Next,
}

pub const PAUSE_MAX_MIN: u32 = 1440;
const MINUTE_US: i64 = 60_000_000;

impl Pause {
    pub fn minutes(n: u32) -> Self {
        Self::Until(glib::monotonic_time() + i64::from(n) * MINUTE_US)
    }
}

/// Unclear content never ends private mode.
fn pause_at(path: &Path, now: i64) -> Option<Pause> {
    if !is_private_at(path) {
        return None;
    }
    let text = read_regular(path, 64).unwrap_or_default();
    let text = std::str::from_utf8(&text).unwrap_or_default().trim_end();
    if text == "next" {
        return Some(Pause::Next);
    }
    let end = text.strip_prefix("until ").and_then(|t| t.parse().ok());
    match end {
        Some(end) if end <= now => None,
        Some(end) if end - now <= i64::from(PAUSE_MAX_MIN) * MINUTE_US => Some(Pause::Until(end)),
        _ => Some(Pause::Open),
    }
}

/// How the current pause ends; `None` when it is over or there is none.
pub fn pause() -> Option<Pause> {
    pause_at(&private_flag(), glib::monotonic_time())
}

fn set_private_at(path: &Path, pause: Option<Pause>) -> io::Result<()> {
    match pause {
        Some(Pause::Open) => write_private(path, b""),
        Some(Pause::Until(end)) => write_private(path, format!("until {end}\n").as_bytes()),
        Some(Pause::Next) => write_private(path, b"next\n"),
        None => match fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        },
    }
}

pub fn set_private(pause: Option<Pause>) -> io::Result<()> {
    set_private_at(&private_flag(), pause)
}

#[cfg(test)]
pub fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yadigar-{}", glib::uuid_string_random()));
    DirBuilder::new().mode(0o700).create(&dir).unwrap();
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyfile(text: &str) -> glib::KeyFile {
        let file = glib::KeyFile::new();
        file.load_from_data(text, glib::KeyFileFlags::NONE).unwrap();
        file
    }

    #[test]
    fn invalid_state_must_not_be_interpreted_as_a_valid_prefix() {
        let dir = temp_dir();
        let state = dir.join("state.ini");
        fs::write(&state, b"[yadigar]\nretention=15\n\0tab=1\n").unwrap();
        assert!(
            matches!(read_keyfile(&state, SETTINGS_LIMIT), Err(e) if e.kind() == io::ErrorKind::InvalidData)
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn private_flag_presence() {
        let dir = temp_dir();
        let flag = dir.join("private");
        assert!(!is_private_at(&flag));
        write_private(&flag, b"").unwrap();
        assert!(is_private_at(&flag));
        assert!(is_private_at(&flag.join("not-a-directory")));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_pause_ends_only_as_written() {
        let dir = temp_dir();
        let flag = dir.join("private");
        let now = 5 * MINUTE_US;
        assert_eq!(pause_at(&flag, now), None);
        for pause in [Pause::Open, Pause::Until(now + 1), Pause::Next] {
            set_private_at(&flag, Some(pause)).unwrap();
            assert_eq!(pause_at(&flag, now), Some(pause));
        }
        let limit = now + i64::from(PAUSE_MAX_MIN) * MINUTE_US;
        for (text, expected) in [
            (format!("until {limit}"), Some(Pause::Until(limit))),
            (format!("until {}", limit + 1), Some(Pause::Open)),
            (format!("until {}", i64::MAX), Some(Pause::Open)),
            (format!("until {now}"), None),
            (format!("until {}", i64::MIN), None),
            ("until soon".to_owned(), Some(Pause::Open)),
            ("until 1 2".to_owned(), Some(Pause::Open)),
            ("later".to_owned(), Some(Pause::Open)),
            ("next".repeat(99), Some(Pause::Open)),
        ] {
            fs::write(&flag, &text).unwrap();
            assert_eq!(pause_at(&flag, now), expected, "{text}");
            // An expired pause still records nothing until it is lifted.
            assert!(is_private_at(&flag));
        }
        set_private_at(&flag, None).unwrap();
        set_private_at(&flag, None).unwrap();
        assert_eq!(pause_at(&flag, now), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn private_writes_do_not_follow_links_or_leave_partial_files() {
        use std::os::unix::fs::symlink;
        let dir = temp_dir();
        let other = dir.join("other");
        fs::write(&other, b"untouched").unwrap();
        let path = dir.join("state.ini");
        symlink(&other, &path).unwrap();
        symlink(&other, dir.join("state.ini.tmp")).unwrap();
        assert!(read_regular(&path, 32).is_err());
        write_private(&path, b"new").unwrap();
        assert_eq!(fs::read(&other).unwrap(), b"untouched");
        assert_eq!(read_regular(&path, 3).unwrap(), b"new");
        assert!(read_regular(&path, 2).is_err());
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
        assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
        fs::create_dir(dir.join("blocked")).unwrap();
        assert!(write_private(&dir.join("blocked"), b"must not survive").is_err());
        assert!(dir.read_dir().unwrap().all(|file| {
            let file = file.unwrap();
            file.file_name() == "state.ini.tmp"
                || file.path().extension().is_none_or(|ext| ext != "tmp")
        }));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unreadable_preferences_do_not_enable_persistence() {
        let dir = temp_dir();
        let config = dir.join("config.ini");
        let state = dir.join("state.ini");
        assert!(!load_from(&config, &state).session_only);
        fs::write(&state, b"[yadigar]\0favorites=session").unwrap();
        assert!(load_from(&config, &state).session_only);
        fs::write(&state, b"[yadigar]\nfavorites=disk\n").unwrap();
        std::os::unix::fs::symlink(dir.join("missing"), &config).unwrap();
        let settings = load_from(&config, &state);
        assert!(settings.force_session && settings.session_only);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn session_policy_cannot_be_overridden_by_old_preferences() {
        let policy = keyfile("[yadigar]\nfavorites=session\n");
        let disk = keyfile("[yadigar]\nfavorites=disk\n");
        let s = parse(Some(&policy), Some(&disk));
        assert!(s.session_only && s.force_session);
        let s = parse(None, Some(&policy));
        assert!(s.session_only && !s.force_session);
        assert!(!parse(None, Some(&disk)).session_only);
    }

    #[test]
    fn state_overrides_config_and_invalid_values_fall_back() {
        let config = keyfile(
            "[yadigar]\nlanguage=tr\ntheme=light\nretention=60\ntheme_file=/x/t.css\ntab=3\nkeep_clipboard=on\n",
        );
        let state = keyfile("[yadigar]\ntheme=dark\nretention=7\ntab=2\nkeep_clipboard=yes\n");
        let s = parse(Some(&config), Some(&state));
        assert_eq!(s.language, "tr");
        assert_eq!(s.theme, ThemeMode::Dark);
        assert_eq!(s.retention, 60);
        assert_eq!(s.tab, 2);
        assert_eq!(s.theme_file, Some(PathBuf::from("/x/t.css")));
        assert!(s.keep_clipboard);
        let off = keyfile("[yadigar]\nkeep_clipboard=off\n");
        assert!(!parse(Some(&config), Some(&off)).keep_clipboard);
        let s = parse(Some(&keyfile("[yadigar]\ntab=4\nlanguage=de\n")), None);
        assert_eq!(s, Settings::default());
    }
}
