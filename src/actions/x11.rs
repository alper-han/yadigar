//! GDK's X11 selection stream buffers a whole write before beginning INCR.
//! A single large write can therefore exceed XChangeProperty's request limit.
use std::cell::OnceCell;
use std::pin::Pin;

use gtk::gdk::subclass::prelude::*;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const CHUNK: usize = 64 * 1024;

#[derive(Default)]
pub struct Transfer {
    data: OnceCell<(gdk::ContentFormats, glib::Bytes)>,
}

#[glib::object_subclass]
impl ObjectSubclass for Transfer {
    const NAME: &'static str = "YadigarTransfer";
    type Type = Provider;
    type ParentType = gdk::ContentProvider;
}

impl ObjectImpl for Transfer {}

impl ContentProviderImpl for Transfer {
    fn formats(&self) -> gdk::ContentFormats {
        self.data.get().unwrap().0.clone()
    }

    fn write_mime_type_future(
        &self,
        _: &str,
        stream: &gio::OutputStream,
        priority: glib::Priority,
    ) -> Pin<Box<dyn Future<Output = Result<(), glib::Error>>>> {
        let bytes = self.data.get().unwrap().1.clone();
        let stream = stream.clone();
        Box::pin(async move {
            let mut offset = 0;
            while offset < bytes.len() {
                let end = (offset + CHUNK).min(bytes.len());
                let chunk = glib::Bytes::from_bytes(&bytes, offset..end);
                offset += stream.write_bytes_future(&chunk, priority).await? as usize;
            }
            Ok(())
        })
    }
}

glib::wrapper! {
    pub struct Provider(ObjectSubclass<Transfer>) @extends gdk::ContentProvider;
}

pub(super) fn offer(mime: &str, bytes: &glib::Bytes) -> gdk::ContentProvider {
    if bytes.len() <= CHUNK
        || !gdk::Display::default().is_some_and(|d| d.type_().name() == "GdkX11Display")
    {
        return gdk::ContentProvider::for_bytes(mime, bytes);
    }
    let provider: Provider = glib::Object::new();
    provider
        .imp()
        .data
        .set((gdk::ContentFormats::new(&[mime]), bytes.clone()))
        .unwrap();
    provider.upcast()
}
