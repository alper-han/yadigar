//! Clipboard monitor through GDK, for X11/XWayland and focus-only Wayland.

use std::cell::{Cell, RefCell};
use std::sync::atomic::Ordering;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use super::{
    CHUNK, Choice, GATE, MAX_ITEM, READ_TIMEOUT, SETTLE, Transfer, append, next_copy, note_copy,
    note_secret,
};
use crate::backend::Backend;

/// GDK leaves out X11 targets without a slash, so ask for this one by name.
/// xclip answers any request with its data: read it all and check the value.
const SECRET_HINT: &str = "x-kde-passwordManagerHint";
const SECRET: &[u8] = b"secret";
/// A living owner that takes longer keeps the clipboard.
const OWNER_TIMEOUT: Duration = Duration::from_secs(2);

async fn read_all(
    clipboard: &gdk::Clipboard,
    mime: &str,
    transfer: &Transfer<'_>,
    limit: usize,
) -> Option<Vec<u8>> {
    let (stream, _) = clipboard
        .read_future(&[mime], glib::Priority::DEFAULT)
        .await
        .ok()?;
    let mut data = Vec::new();
    while transfer.current() {
        let chunk = stream
            .read_bytes_future(CHUNK, glib::Priority::DEFAULT)
            .await
            .ok()?;
        if chunk.is_empty() {
            return (!data.is_empty()).then_some(data);
        }
        append(&mut data, &chunk, limit)?;
    }
    None
}

/// GDK reports a lost owner like a new one: without formats. When none follow,
/// ask for some, which fails at once without an owner.
async fn watch_owner(clipboard: gdk::Clipboard, copy: u64) {
    glib::timeout_future(SETTLE).await;
    if !crate::app::get().keeps_clipboard() {
        return;
    }
    let any = clipboard.read_future(
        &["TARGETS", "UTF8_STRING", "STRING"],
        glib::Priority::DEFAULT,
    );
    if let Ok(Err(_)) = glib::future_with_timeout(OWNER_TIMEOUT, any).await {
        crate::app::on_closed(copy);
    }
}

pub fn start(display: &gdk::Display, backend: Backend) {
    let owner_epoch = Cell::new(None);
    // Never read a replacement selection with the previous owner's MIME policy.
    let pending = RefCell::new(None::<glib::JoinHandle<()>>);
    display.clipboard().connect_changed(move |clipboard| {
        if let Some(task) = pending.take() {
            task.abort();
        }
        if clipboard.is_local() {
            next_copy();
            return;
        }
        let formats = clipboard.formats();
        let types = formats.mime_types();
        if backend == Backend::X11 {
            // GDK reports an empty claim on owner change, then loads TARGETS
            // asynchronously. The initial claim predates this connection: do
            // not read its TARGETS, or those from before a clear/privacy change.
            let epoch = GATE.epoch.load(Ordering::Acquire);
            if types.is_empty() {
                owner_epoch.set(Some(epoch));
                let closed = watch_owner(clipboard.clone(), next_copy());
                pending.replace(Some(glib::spawn_future_local(closed)));
                return;
            }
            if owner_epoch.get() != Some(epoch) {
                return;
            }
        }
        let mut choice = Choice::default();
        for mime in types {
            choice.consider(&mime);
        }
        note_copy(&choice);
        let Some((mime, html)) = choice.pick() else {
            return;
        };
        let Some(transfer) = Transfer::begin() else {
            return;
        };
        let clipboard = clipboard.clone();
        pending.replace(Some(glib::spawn_future_local(async move {
            let deadline = std::time::Instant::now() + READ_TIMEOUT;
            let left = || deadline.saturating_duration_since(std::time::Instant::now());
            if backend == Backend::X11 {
                let mark = read_all(&clipboard, SECRET_HINT, &transfer, MAX_ITEM);
                match glib::future_with_timeout(left(), mark).await {
                    Ok(Some(mark)) if mark == SECRET => return note_secret(true),
                    Ok(_) => {}
                    // Without an answer the copy may be a secret.
                    Err(_) => return,
                }
            }
            let read = read_all(&clipboard, &mime, &transfer, MAX_ITEM);
            let data = glib::future_with_timeout(left(), read)
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
            let formatted = if let Some(html) = html.filter(|_| transfer.current()) {
                let read = read_all(&clipboard, &html, &transfer, MAX_ITEM - data.len());
                glib::future_with_timeout(left(), read).await.ok().flatten()
            } else {
                None
            };
            drop(gio::spawn_blocking(move || {
                transfer.finish(&mime, data, formatted)
            }));
        })));
    });
}
