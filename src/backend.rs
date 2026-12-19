//! Display backend and clipboard capture selection, done before GTK starts.

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::ExtDataControlManagerV1;
use wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_manager_v1::ZwlrDataControlManagerV1;

use gtk::gdk;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proto {
    Ext,
    Wlr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// Native Wayland with a data-control clipboard monitor.
    Wayland(Proto),
    /// X11 or XWayland; GDK reports clipboard changes.
    X11,
    /// Wayland without data-control: only changes seen while focused.
    FocusOnly,
}

impl Backend {
    pub fn capture_name(self) -> &'static str {
        match self {
            Self::Wayland(Proto::Ext) => "ext-data-control",
            Self::Wayland(Proto::Wlr) => "wlr-data-control",
            Self::X11 => "x11",
            Self::FocusOnly => "focus-only",
        }
    }
}

struct Probe;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Probe {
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

fn probe_wayland() -> Option<Option<Proto>> {
    let conn = Connection::connect_to_env().ok()?;
    let (globals, _queue) = registry_queue_init::<Probe>(&conn).ok()?;
    let has = |name: &str| {
        globals
            .contents()
            .with_list(|l| l.iter().any(|g| g.interface == name))
    };
    Some(if has(ExtDataControlManagerV1::interface().name) {
        Some(Proto::Ext)
    } else if has(ZwlrDataControlManagerV1::interface().name) {
        Some(Proto::Wlr)
    } else {
        None
    })
}

fn env_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

/// Pick the backend and restrict GDK to it; `None` when there is no display.
pub fn select() -> Option<Backend> {
    let forced = std::env::var("YADIGAR_BACKEND").unwrap_or_default();
    let x11 = || {
        gdk::set_allowed_backends("x11");
        Backend::X11
    };
    match forced.as_str() {
        "x11" => return env_set("DISPLAY").then(x11),
        "wayland" => {
            let backend = probe_wayland()?.map_or(Backend::FocusOnly, Backend::Wayland);
            if backend == Backend::FocusOnly {
                warn_focus_only();
            }
            gdk::set_allowed_backends("wayland");
            return Some(backend);
        }
        _ => {}
    }
    if env_set("WAYLAND_DISPLAY") {
        match probe_wayland() {
            Some(Some(proto)) => {
                gdk::set_allowed_backends("wayland");
                return Some(Backend::Wayland(proto));
            }
            Some(None) if !env_set("DISPLAY") => {
                warn_focus_only();
                gdk::set_allowed_backends("wayland");
                return Some(Backend::FocusOnly);
            }
            _ => {}
        }
    }
    env_set("DISPLAY").then(x11)
}

fn warn_focus_only() {
    eprintln!(
        "yadigar: compositor offers no data-control protocol; only changes visible while focused can be recorded"
    );
}
