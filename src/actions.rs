//! Publishing clipboard formats and launching explicitly requested actions.

mod x11;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::backend::Backend;
use crate::capture::{OWN_OFFER, wayland};
use crate::classify::{self, Kind};
use crate::normalize::{GNOME_FILES, PLAIN_UTF8, uri_list_entries};
use crate::store::{Content, Entry};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyMode {
    Default,
    Formatted,
    Path,
    /// Links without tracking parameters.
    Clean,
    OneLine,
    /// Indented.
    Json,
}

impl CopyMode {
    /// Whether the text must be made first, by `transform::apply`.
    pub fn transforms(self) -> bool {
        matches!(self, Self::Clean | Self::OneLine | Self::Json)
    }
}

/// A GNOME file offer must not discard non-file URIs or replay a cut.
fn gnome_copy(data: &[u8]) -> Option<String> {
    let mut out = String::from("copy");
    for uri in uri_list_entries(std::str::from_utf8(data).ok()?) {
        if !uri.starts_with("file://") {
            return None;
        }
        out.push('\n');
        out.push_str(uri);
    }
    Some(out)
}

/// A MIME type and what to send for it.
pub type Format = (String, glib::Bytes);

/// GDK's locale-dependent string serializer can escape non-ASCII characters
/// for clients requesting bare text/plain. Publish the same UTF-8 bytes for both.
fn text(bytes: &glib::Bytes) -> [Format; 2] {
    [PLAIN_UTF8, "text/plain"].map(|mime| (mime.to_owned(), bytes.clone()))
}

fn formats(entry: &Entry, content: &Content, mode: CopyMode) -> Option<Vec<Format>> {
    let original = || (entry.mime.clone(), content.data.clone());
    let mut formats = Vec::with_capacity(5);
    if mode == CopyMode::Path {
        let paths = classify::uri_text(&content.data, true)?;
        formats.extend(text(&glib::Bytes::from_owned(paths)));
    } else if entry.summary.kind == Kind::Image {
        formats.push(original());
    } else {
        if entry.mime == "text/uri-list" {
            if let Some(gnome) = gnome_copy(&content.data) {
                formats.push((GNOME_FILES.to_owned(), glib::Bytes::from_owned(gnome)));
            }
            formats.push(original());
        } else if mode == CopyMode::Formatted && entry.summary.html {
            formats.push(("text/html".to_owned(), content.formatted()));
        }
        if entry.mime == PLAIN_UTF8 {
            formats.extend(text(&content.data));
        } else {
            let plain = classify::plain_text(&entry.mime, &content.data)?;
            if !plain.is_empty() {
                formats.extend(text(&glib::Bytes::from_owned(plain.into_owned())));
            } else if formats.is_empty() {
                return None;
            }
        }
    }
    Some(formats)
}

/// Marks an offer as ours, so that only this one is ignored.
fn own_offer() -> Format {
    (OWN_OFFER.to_owned(), glib::Bytes::from_static(b"1"))
}

fn publish(formats: impl IntoIterator<Item = Format>) -> bool {
    let offers: Vec<_> = formats
        .into_iter()
        .chain([own_offer()])
        .map(|(mime, bytes)| x11::offer(&mime, &bytes))
        .collect();
    let provider = gdk::ContentProvider::new_union(&offers);
    gdk::Display::default().is_some_and(|d| d.clipboard().set_content(Some(&provider)).is_ok())
}

pub fn copy(entry: &Entry, content: &Content, mode: CopyMode) -> bool {
    formats(entry, content, mode).is_some_and(publish)
}

/// Take over a copy with everything it had to offer. The panel may be closed.
pub fn keep(entry: &Entry, content: &Content, backend: Backend) -> bool {
    let Some(mut formats) = formats(entry, content, CopyMode::Formatted) else {
        return false;
    };
    match backend {
        Backend::Wayland(_) => {
            formats.push(own_offer());
            wayland::publish(formats)
        }
        Backend::X11 | Backend::FocusOnly => publish(formats),
    }
}

pub fn copy_text(bytes: &glib::Bytes) -> bool {
    publish(text(bytes))
}

pub fn open(entry: &Entry, content: &Content) -> bool {
    let Some(target) = classify::open_target(&entry.summary, &content.data) else {
        return false;
    };
    let context = gdk::Display::default().map(|d| d.app_launch_context());
    // Keep the package's runtime defaults local to Yadigar, not desktop handlers.
    if let Some(context) = &context {
        for (marker, vars) in [
            (
                "YADIGAR_SOFTWARE_RENDERING",
                ["GSK_RENDERER", "GDK_DISABLE"],
            ),
            (
                "YADIGAR_MALLOC_DEFAULTS",
                ["MALLOC_ARENA_MAX", "MALLOC_MMAP_THRESHOLD_"],
            ),
        ] {
            if std::env::var_os(marker).is_some() {
                context.unsetenv(marker);
                for name in vars {
                    context.unsetenv(name);
                }
            }
        }
        if std::env::var_os("YADIGAR_APPIMAGE").as_deref() == Some("1".as_ref()) {
            for name in [
                "GSETTINGS_SCHEMA_DIR",
                "GDK_PIXBUF_MODULE_FILE",
                "GIO_LAUNCH_DESKTOP",
            ] {
                let saved = format!("YADIGAR_APPIMAGE_OLD_{name}");
                if let Some(value) = std::env::var_os(&saved) {
                    context.setenv(name, value);
                } else {
                    context.unsetenv(name);
                }
                context.unsetenv(&saved);
            }
            for name in ["YADIGAR_APPIMAGE", "APPDIR", "APPIMAGE", "ARGV0", "OWD"] {
                context.unsetenv(name);
            }
        }
    }
    gio::AppInfo::launch_default_for_uri(&target, context.as_ref()).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::make_entry;

    #[test]
    fn cut_is_republished_as_copy_without_losing_encoded_paths() {
        let entry =
            make_entry(GNOME_FILES, b"cut\nfile:///a%20b\nfile:///c\n".to_vec(), 0).unwrap();
        assert_eq!(
            gnome_copy(&entry.content().unwrap().data).as_deref(),
            Some("copy\nfile:///a%20b\nfile:///c")
        );
        assert!(gnome_copy(b"file:///a\r\nhttps://example.org\r\n").is_none());
    }
}
