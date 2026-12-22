//! Clipboard monitor over `ext-data-control-v1` or `wlr-data-control-unstable-v1`.
//!
//! Runs on its own thread with its own Wayland connection. The selection that
//! exists when the device is created is ignored; PRIMARY is never read.

use std::io::{self, Read};
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use gtk::glib;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle, event_created_child};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1 as ext_device, ext_data_control_manager_v1 as ext_manager,
    ext_data_control_offer_v1 as ext_offer,
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1 as wlr_device, zwlr_data_control_manager_v1 as wlr_manager,
    zwlr_data_control_offer_v1 as wlr_offer,
};

use super::{CHUNK, Choice, MAX_ITEM, READ_TIMEOUT, Transfer, append, note_secret};
use crate::backend::Proto;

/// Seconds between connection attempts; the last delay repeats.
const RETRY: [u64; 5] = [1, 2, 5, 10, 30];

static FAILED: AtomicBool = AtomicBool::new(false);

pub fn failed() -> bool {
    FAILED.load(Ordering::Relaxed)
}

/// Report whether the state changed, after asking the panel to show it.
fn set_failed(failed: bool) -> bool {
    let changed = FAILED.swap(failed, Ordering::Relaxed) != failed;
    if changed {
        glib::idle_add_once(|| crate::app::get().refresh());
    }
    changed
}

#[derive(Clone, PartialEq)]
enum OfferProxy {
    Ext(ext_offer::ExtDataControlOfferV1),
    Wlr(wlr_offer::ZwlrDataControlOfferV1),
}

impl OfferProxy {
    fn receive(&self, mime: String, fd: std::os::fd::BorrowedFd<'_>) {
        match self {
            Self::Ext(o) => o.receive(mime, fd),
            Self::Wlr(o) => o.receive(mime, fd),
        }
    }

    fn destroy(&self) {
        match self {
            Self::Ext(o) => o.destroy(),
            Self::Wlr(o) => o.destroy(),
        }
    }
}

struct Offer {
    proxy: OfferProxy,
    choice: Choice,
}

struct State {
    conn: Connection,
    /// Introduced by `data_offer`, not yet selected.
    pending: Option<Offer>,
    /// Offer of the active selection.
    current: Option<OfferProxy>,
    /// False until the initial selection has been seen.
    armed: bool,
    finished: bool,
}

impl State {
    fn data_offer(&mut self, proxy: OfferProxy) {
        if let Some(old) = self.pending.take() {
            old.proxy.destroy();
        }
        self.pending = Some(Offer {
            proxy,
            choice: Choice::default(),
        });
    }

    fn offer_mime(&mut self, proxy: OfferProxy, mime: &str) {
        if let Some(p) = self.pending.as_mut().filter(|p| p.proxy == proxy) {
            p.choice.consider(mime);
        }
    }

    fn selection(&mut self, id: Option<OfferProxy>) {
        let offer = match (&id, &self.pending) {
            (Some(id), Some(p)) if &p.proxy == id => self.pending.take(),
            _ => None,
        };
        if let Some(old) = self.current.take() {
            old.destroy();
        }
        let Some(offer) = offer else {
            return;
        };
        self.current = Some(offer.proxy.clone());
        if self.armed {
            self.capture(offer);
        }
    }

    fn primary_selection(&mut self, id: Option<OfferProxy>) {
        if let (Some(id), Some(p)) = (&id, &self.pending)
            && &p.proxy == id
        {
            p.proxy.destroy();
            self.pending = None;
        }
    }

    fn capture(&self, offer: Offer) {
        note_secret(offer.choice.secret);
        let Some((mime, html)) = offer.choice.pick() else {
            return;
        };
        let Some(transfer) = Transfer::begin() else {
            return;
        };
        let request = |mime| {
            let (reader, writer) = io::pipe().ok()?;
            offer.proxy.receive(mime, writer.as_fd());
            Some(reader)
        };
        let Some(reader) = request(mime.clone()) else {
            return;
        };
        let formatted = html.and_then(request);
        if self.conn.flush().is_err() {
            return;
        }
        let deadline = Instant::now() + READ_TIMEOUT;
        drop(gio::spawn_blocking(move || {
            let data = read_limited(reader, deadline, &transfer, MAX_ITEM).unwrap_or_default();
            let html = formatted
                .and_then(|pipe| read_limited(pipe, deadline, &transfer, MAX_ITEM - data.len()));
            transfer.finish(&mime, data, html);
        }));
    }
}

/// Whole payload within 10 s and 32 MiB, else `None`.
fn read_limited(
    mut reader: io::PipeReader,
    deadline: Instant,
    transfer: &Transfer<'_>,
    limit: usize,
) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    let mut buf = [0u8; CHUNK];
    while transfer.current() {
        let left = deadline.checked_duration_since(Instant::now())?;
        let timeout = Timespec::try_from(left).ok()?;
        let mut fds = [PollFd::new(&reader, PollFlags::IN)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => return None,
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => return None,
        }
        match reader.read(&mut buf) {
            Ok(0) => return (!data.is_empty()).then_some(data),
            Ok(n) => append(&mut data, &buf[..n], limit)?,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    None
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// Dispatch impls for one data-control protocol; both share the same shape.
macro_rules! data_control {
    ($variant:ident, $manager_ty:ty, $manager:ident, $device_ty:ty, $device:ident, $offer_ty:ty, $offer:ident) => {
        impl Dispatch<$manager_ty, ()> for State {
            fn event(
                _: &mut Self,
                _: &$manager_ty,
                _: $manager::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }

        impl Dispatch<$offer_ty, ()> for State {
            fn event(
                state: &mut Self,
                proxy: &$offer_ty,
                event: $offer::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                if let $offer::Event::Offer { mime_type } = event {
                    state.offer_mime(OfferProxy::$variant(proxy.clone()), &mime_type);
                }
            }
        }

        impl Dispatch<$device_ty, ()> for State {
            fn event(
                state: &mut Self,
                _: &$device_ty,
                event: $device::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                match event {
                    $device::Event::DataOffer { id } => state.data_offer(OfferProxy::$variant(id)),
                    $device::Event::Selection { id } => {
                        state.selection(id.map(OfferProxy::$variant))
                    }
                    $device::Event::PrimarySelection { id } => {
                        state.primary_selection(id.map(OfferProxy::$variant))
                    }
                    $device::Event::Finished => state.finished = true,
                    _ => {}
                }
            }

            event_created_child!(State, $device_ty, [
                $device::EVT_DATA_OFFER_OPCODE => ($offer_ty, ()),
            ]);
        }
    };
}

data_control!(
    Ext,
    ext_manager::ExtDataControlManagerV1,
    ext_manager,
    ext_device::ExtDataControlDeviceV1,
    ext_device,
    ext_offer::ExtDataControlOfferV1,
    ext_offer
);
data_control!(
    Wlr,
    wlr_manager::ZwlrDataControlManagerV1,
    wlr_manager,
    wlr_device::ZwlrDataControlDeviceV1,
    wlr_device,
    wlr_offer::ZwlrDataControlOfferV1,
    wlr_offer
);

fn run(proto: Proto, connected: impl FnOnce()) -> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
    let qh = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=9, ())?;
    match proto {
        Proto::Ext => {
            let manager: ext_manager::ExtDataControlManagerV1 = globals.bind(&qh, 1..=1, ())?;
            manager.get_data_device(&seat, &qh, ());
        }
        Proto::Wlr => {
            // Version 1 never reports PRIMARY.
            let manager: wlr_manager::ZwlrDataControlManagerV1 = globals.bind(&qh, 1..=1, ())?;
            manager.get_data_device(&seat, &qh, ());
        }
    }
    let mut state = State {
        conn: conn.clone(),
        pending: None,
        current: None,
        armed: false,
        finished: false,
    };
    queue.roundtrip(&mut state)?;
    state.armed = true;
    connected();
    while !state.finished {
        queue.blocking_dispatch(&mut state)?;
    }
    Err("data control device finished".into())
}

/// The monitor has its own connection: it can end while the panel keeps running.
fn watch(proto: Proto) {
    let mut attempt = 0;
    loop {
        let result = run(proto, || {
            attempt = 0;
            if set_failed(false) {
                eprintln!("yadigar: clipboard monitor reconnected");
            }
        });
        if let Err(e) = result
            && set_failed(true)
        {
            eprintln!("yadigar: clipboard monitor stopped: {e}");
        }
        thread::sleep(Duration::from_secs(RETRY[attempt]));
        attempt = (attempt + 1).min(RETRY.len() - 1);
    }
}

pub fn start(proto: Proto) {
    let spawned = thread::Builder::new()
        .name("yadigar-watch".into())
        .spawn(move || watch(proto));
    if let Err(e) = spawned {
        set_failed(true);
        eprintln!("yadigar: clipboard monitor: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn partial_or_late_transfers_are_not_published() {
        let gate = super::super::Gate::default();
        let transfer = gate.acquire().unwrap();
        let (read, mut write) = io::pipe().unwrap();
        write.write_all(b"partial").unwrap();
        assert!(read_limited(read, Instant::now(), &transfer, MAX_ITEM).is_none());
        let (read, mut write) = io::pipe().unwrap();
        write.write_all(b"complete").unwrap();
        drop(write);
        assert_eq!(
            read_limited(read, Instant::now() + READ_TIMEOUT, &transfer, MAX_ITEM).unwrap(),
            b"complete"
        );
        let (read, mut write) = io::pipe().unwrap();
        write.write_all(b"cleared").unwrap();
        drop(write);
        gate.invalidate();
        assert!(read_limited(read, Instant::now() + READ_TIMEOUT, &transfer, MAX_ITEM).is_none());
    }
}
