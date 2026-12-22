//! Shared selection policy, transfer budget and privacy boundary.

pub mod gdk;
pub mod wayland;

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use gtk::glib;

use crate::config;
use crate::normalize::MAX_ITEM;
use crate::store::{make_entry, make_rich_entry};

pub const OWN_OFFER: &str = "application/x-yadigar-origin";
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const CHUNK: usize = 64 * 1024;
const MAX_TRANSFERS: usize = 4;
const PREFS: &[&str] = &[
    "x-special/gnome-copied-files",
    "text/uri-list",
    "image/png",
    "image/jpeg",
    "image/webp",
    "image/gif",
    "image/bmp",
    "image/tiff",
    "text/plain;charset=utf-8",
    "text/plain",
    "utf8_string",
    "text/plain;charset=utf-16",
    "text/plain;charset=utf-16le",
    "text/plain;charset=utf-16be",
    "text/plain;charset=iso-8859-1",
    "text/plain;charset=windows-1252",
    "string",
    "text",
];

/// Keep the exact spelling required by the source, but compare normalized MIME names.
#[derive(Default)]
struct Choice {
    best: Option<(usize, String)>,
    html: Option<String>,
    skip: Option<Skip>,
}

/// Why a copy is not recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Skip {
    /// Yadigar published it.
    Own,
    /// The owner asks clipboard managers to leave it alone.
    Secret,
}

impl Choice {
    fn consider(&mut self, mime: &str) {
        if self.skip.is_some() || mime.len() > 255 || !mime.is_ascii() {
            return;
        }
        let mut normalized = mime.to_ascii_lowercase();
        normalized.retain(|c| !c.is_ascii_whitespace());
        let skip = match normalized.as_str() {
            "x-kde-passwordmanagerhint" => Some(Skip::Secret),
            OWN_OFFER => Some(Skip::Own),
            _ => None,
        };
        if skip.is_some() {
            self.skip = skip;
            self.best = None;
            self.html = None;
        } else if matches!(normalized.as_str(), "text/html" | "text/html;charset=utf-8") {
            if self.html.is_none() || normalized == "text/html" {
                self.html = Some(mime.to_owned());
            }
        } else if let Some(rank) = PREFS.iter().position(|&p| p == normalized)
            && self.best.as_ref().is_none_or(|(best, _)| rank < *best)
        {
            self.best = Some((rank, mime.to_owned()));
        }
    }

    // Request both representations from the same owner, never as two history items.
    fn pick(self) -> Option<(String, Option<String>)> {
        match self.best {
            Some((rank, mime)) => {
                let text = PREFS[rank].starts_with("text/plain")
                    || matches!(PREFS[rank], "utf8_string" | "string" | "text");
                Some((mime, self.html.filter(|_| text)))
            }
            None => self.html.map(|mime| (mime, None)),
        }
    }
}

pub fn now_ms() -> i64 {
    glib::real_time() / 1000
}

/// Changes of the clipboard's owner, counted also when none is left.
static COPY: AtomicU64 = AtomicU64::new(0);
/// Some applications empty the clipboard just before they fill it again.
const SETTLE: Duration = Duration::from_millis(100);

pub fn current_copy() -> u64 {
    COPY.load(Ordering::Acquire)
}

fn next_copy() -> u64 {
    COPY.fetch_add(1, Ordering::AcqRel) + 1
}

#[derive(Default)]
struct Gate {
    epoch: AtomicU64,
    active: AtomicUsize,
}

static GATE: Gate = Gate {
    epoch: AtomicU64::new(0),
    active: AtomicUsize::new(0),
};

impl Gate {
    fn acquire(&self) -> Option<Transfer<'_>> {
        let epoch = self.epoch.load(Ordering::Acquire);
        self.active
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < MAX_TRANSFERS).then_some(n + 1)
            })
            .ok()?;
        Some(Transfer {
            gate: self,
            epoch,
            copy: current_copy(),
            stamp: now_ms(),
        })
    }

    fn invalidate(&self) {
        self.epoch.fetch_add(1, Ordering::Release);
    }
}

/// Clear and private-mode changes invalidate reads already queued for delivery.
pub fn invalidate() {
    GATE.invalidate();
    forget_secret();
}

/// The last copy was not recorded because it is marked as secret.
static SECRET: AtomicBool = AtomicBool::new(false);

pub fn secret_skipped() -> bool {
    SECRET.load(Ordering::Relaxed)
}

/// The panel tells about a secret only once.
pub fn forget_secret() {
    SECRET.store(false, Ordering::Relaxed);
}

/// The next copy is not recorded, and ends private mode.
static NEXT: AtomicBool = AtomicBool::new(false);
/// Some applications publish the same copy twice in a row.
const REPEAT: Duration = Duration::from_secs(1);

pub fn skip_next(skip: bool) {
    NEXT.store(skip, Ordering::Relaxed);
}

/// Every new copy passes here before it is read.
fn note_copy(choice: &Choice) {
    if choice.skip == Some(Skip::Own) {
        return;
    }
    if NEXT.swap(false, Ordering::Relaxed) {
        glib::timeout_add_once(REPEAT, || {
            // Not when the user asked once more meanwhile.
            if !NEXT.load(Ordering::Relaxed) {
                crate::app::get().skipped();
            }
        });
    }
    note_secret(choice.skip == Some(Skip::Secret));
}

/// Every new copy decides whether the panel tells about a secret.
fn note_secret(secret: bool) {
    let secret = secret && !config::is_private();
    if SECRET.swap(secret, Ordering::Relaxed) != secret {
        glib::idle_add_once(|| crate::app::get().refresh());
    }
}

struct Transfer<'a> {
    gate: &'a Gate,
    epoch: u64,
    copy: u64,
    stamp: i64,
}

impl Drop for Transfer<'_> {
    fn drop(&mut self) {
        self.gate.active.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Transfer<'_> {
    fn current(&self) -> bool {
        self.epoch == self.gate.epoch.load(Ordering::Acquire)
    }
}

impl Transfer<'static> {
    fn begin() -> Option<Self> {
        let transfer = GATE.acquire()?;
        (!config::is_private()).then_some(transfer)
    }

    fn finish(self, mime: &str, data: Vec<u8>, html: Option<Vec<u8>>) {
        if !self.current() {
            return;
        }
        let entry = match html {
            Some(html) => make_rich_entry(mime, data, html, self.stamp),
            None => make_entry(mime, data, self.stamp),
        };
        if let Some(entry) = entry {
            glib::idle_add_once(move || {
                if self.current() && !config::is_private() {
                    crate::app::on_captured(entry, self.copy);
                }
            });
        }
    }
}

/// Reject an over-limit chunk before Vec growth can double the allocation.
fn append(data: &mut Vec<u8>, chunk: &[u8], limit: usize) -> Option<()> {
    if chunk.len() > limit - data.len() {
        return None;
    }
    data.extend_from_slice(chunk);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(mimes: &[&str]) -> Option<String> {
        let mut choice = Choice::default();
        for m in mimes {
            choice.consider(m);
        }
        choice.pick().map(|(mime, _)| mime)
    }

    #[test]
    fn rich_selection_prefers_native_text_regardless_of_offer_order() {
        for formats in [
            ["text/html", "UTF8_STRING", "text/plain; charset=UTF-8"],
            ["text/plain; charset=UTF-8", "UTF8_STRING", "text/html"],
        ] {
            let mut choice = Choice::default();
            for mime in formats {
                choice.consider(mime);
            }
            assert_eq!(
                choice.pick(),
                Some(("text/plain; charset=UTF-8".into(), Some("text/html".into())))
            );
        }
        assert_eq!(pick(&["text/html", "x-kde-passwordManagerHint"]), None);
        assert_eq!(pick(&[OWN_OFFER, "text/html", "text/plain"]), None);
        assert_eq!(pick(&["text/html"]).as_deref(), Some("text/html"));
    }

    #[test]
    fn hints_override_all_formats_in_either_order() {
        for hint in ["x-kde-passwordManagerHint", OWN_OFFER] {
            assert_eq!(pick(&[hint, "text/plain"]), None);
            assert_eq!(pick(&["image/png", hint]), None);
        }
        assert_eq!(pick(&["application/x-foo"]), None);
        assert_eq!(
            pick(&["UTF8_STRING", "text/plain; charset=UTF-8", "image/svg+xml"]).as_deref(),
            Some("text/plain; charset=UTF-8")
        );
        assert_eq!(
            pick(&["text/plain", "Image/PNG", "text/html"]).as_deref(),
            Some("Image/PNG")
        );
        for (mime, skip) in [
            ("x-kde-passwordManagerHint", Some(Skip::Secret)),
            (OWN_OFFER, Some(Skip::Own)),
            ("text/plain", None),
        ] {
            let mut choice = Choice::default();
            choice.consider(mime);
            assert_eq!(choice.skip, skip);
        }
    }

    #[test]
    fn in_flight_reads_are_bounded_and_cannot_cross_a_clear() {
        let gate = Gate::default();
        let mut outstanding: Vec<_> = (0..MAX_TRANSFERS)
            .map(|_| gate.acquire().unwrap())
            .collect();
        assert!(gate.acquire().is_none());
        gate.invalidate();
        assert!(outstanding.iter().all(|t| !t.current()));
        outstanding.pop();
        assert!(gate.acquire().unwrap().current());
    }

    #[test]
    fn transfer_accepts_exact_limit_but_not_one_byte_more() {
        let mut data = vec![0; MAX_ITEM];
        data.pop();
        assert_eq!(append(&mut data, &[1], MAX_ITEM), Some(()));
        assert_eq!(append(&mut data, &[2], MAX_ITEM), None);
        assert_eq!(data.len(), MAX_ITEM);
        assert_eq!(data.last(), Some(&1));
    }
}
