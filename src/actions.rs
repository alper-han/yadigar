//! Publishing clipboard formats and launching explicitly requested actions.

mod x11;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::capture::OWN_OFFER;
use crate::classify::{self, Kind};
use crate::normalize::{GNOME_FILES, PLAIN_UTF8, uri_list_entries};
use crate::store::{Content, Entry};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyMode {
    Default,
    Formatted,
    Path,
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

fn provider(entry: &Entry, content: &Content, mode: CopyMode) -> Option<gdk::ContentProvider> {
    use gdk::ContentProvider as Provider;
    let original = || x11::offer(&entry.mime, &content.data);
    // GDK's locale-dependent string serializer can escape non-ASCII characters
    // for clients requesting bare text/plain. Publish the same UTF-8 bytes for both.
    let text = |bytes: &glib::Bytes| {
        [
            x11::offer(PLAIN_UTF8, bytes),
            x11::offer("text/plain", bytes),
        ]
    };
    let mut formats = Vec::with_capacity(5);
    if mode == CopyMode::Path {
        let paths = classify::uri_text(&content.data, true)?;
        formats.extend(text(&glib::Bytes::from_owned(paths)));
    } else if entry.summary.kind == Kind::Image {
        formats.push(original());
    } else {
        if entry.mime == "text/uri-list" {
            if let Some(gnome) = gnome_copy(&content.data) {
                formats.push(Provider::for_bytes(
                    GNOME_FILES,
                    &glib::Bytes::from_owned(gnome),
                ));
            }
            formats.push(original());
        } else if mode == CopyMode::Formatted && entry.summary.html {
            formats.push(x11::offer("text/html", &content.formatted()));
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
    // Ignore exactly this offer, not other applications copying the same text.
    formats.push(Provider::for_bytes(
        OWN_OFFER,
        &glib::Bytes::from_static(b"1"),
    ));
    Some(Provider::new_union(&formats))
}

pub fn copy(entry: &Entry, content: &Content, mode: CopyMode) -> bool {
    let Some(display) = gdk::Display::default() else {
        return false;
    };
    provider(entry, content, mode)
        .is_some_and(|p| display.clipboard().set_content(Some(&p)).is_ok())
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
