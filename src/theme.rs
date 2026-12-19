//! Built-in palettes, the system color scheme/accent and the user theme file.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::config::{Settings, ThemeMode, theme_css};

const STYLE: &str = include_str!("../data/style.css");

const NAMES: [&str; 10] = [
    "bg",
    "surface",
    "surface-high",
    "fg",
    "muted",
    "accent",
    "accent-2",
    "accent-3",
    "error",
    "on-accent",
];
const DARK: [&str; 10] = [
    "#1e1e2e", "#2a2b3c", "#383a4f", "#e6e6f0", "#a9abc4", "#cba6f7", "#89b4fa", "#94e2d5",
    "#f38ba8", "#1e1e2e",
];
const LIGHT: [&str; 10] = [
    "#f4f4f8", "#e8e8f0", "#dcdce8", "#1e1e2e", "#5c5f77", "#8839ef", "#1e66f5", "#179299",
    "#d20f39", "#ffffff",
];

pub struct Theme {
    palette: gtk::CssProvider,
    accent: gtk::CssProvider,
    user: gtk::CssProvider,
    mode: Cell<ThemeMode>,
    /// Portal `color-scheme`: 0 none, 1 dark, 2 light.
    scheme: Cell<u32>,
    portal_accent: Cell<Option<(f64, f64, f64)>>,
    portal: RefCell<Option<gio::DBusProxy>>,
    on_change: RefCell<Option<Box<dyn Fn()>>>,
}

fn palette_css(colors: &[&str; 10]) -> String {
    let mut css = String::from(":root {\n");
    for (name, value) in NAMES.iter().zip(colors) {
        css.push_str(&format!("  --yd-{name}: {value};\n"));
    }
    css.push_str("}\n");
    css
}

fn add(display: &gdk::Display, provider: &gtk::CssProvider, priority: u32) {
    gtk::style_context_add_provider_for_display(display, provider, priority);
}

impl Theme {
    pub fn new(display: &gdk::Display) -> Rc<Self> {
        let style = gtk::CssProvider::new();
        style.load_from_string(STYLE);
        let theme = Rc::new(Self {
            palette: gtk::CssProvider::new(),
            accent: gtk::CssProvider::new(),
            user: gtk::CssProvider::new(),
            mode: Cell::new(ThemeMode::System),
            scheme: Cell::new(0),
            portal_accent: Cell::new(None),
            portal: RefCell::new(None),
            on_change: RefCell::new(None),
        });
        let app = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION;
        add(display, &theme.palette, app);
        add(display, &style, app);
        add(display, &theme.accent, app + 1);
        add(display, &theme.user, gtk::STYLE_PROVIDER_PRIORITY_USER);
        theme.connect_portal();
        theme
    }

    /// Called after the scheme or accent changes (to redraw highlighted code).
    pub fn set_on_change(&self, f: impl Fn() + 'static) {
        *self.on_change.borrow_mut() = Some(Box::new(f));
    }

    pub fn is_dark(&self) -> bool {
        match self.mode.get() {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::System => self.scheme.get() != 2,
        }
    }

    /// Apply the theme settings and (re)load the user theme file.
    pub fn apply(&self, settings: &Settings) {
        let was_dark = self.is_dark();
        self.mode.set(settings.theme);
        let path = theme_css(settings);
        if path.is_file() {
            self.user.load_from_path(&path);
        } else {
            self.user.load_from_string("");
        }
        self.refresh(was_dark);
    }

    fn refresh(&self, was_dark: bool) {
        self.palette
            .load_from_string(&palette_css(if self.is_dark() { &DARK } else { &LIGHT }));
        let accent = match (self.mode.get(), self.portal_accent.get()) {
            (ThemeMode::System, Some((r, g, b))) => format!(
                ":root {{ --yd-accent: rgb({}, {}, {}); }}",
                (r * 255.0).round(),
                (g * 255.0).round(),
                (b * 255.0).round()
            ),
            _ => String::new(),
        };
        self.accent.load_from_string(&accent);
        if was_dark != self.is_dark()
            && let Some(f) = self.on_change.borrow().as_ref()
        {
            f();
        }
    }

    fn setting(&self, key: &str, value: &glib::Variant) {
        let was_dark = self.is_dark();
        let changed = match key {
            "color-scheme" => {
                let scheme = value.get::<u32>().unwrap_or(0);
                self.scheme.replace(scheme) != scheme
            }
            "accent-color" => {
                let accent = value
                    .get::<(f64, f64, f64)>()
                    .filter(|(r, g, b)| [r, g, b].iter().all(|c| (0.0..=1.0).contains(*c)));
                self.portal_accent.replace(accent) != accent
            }
            _ => false,
        };
        if changed && self.mode.get() == ThemeMode::System {
            self.refresh(was_dark);
        }
    }

    fn connect_portal(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let proxy = gio::DBusProxy::for_bus_future(
                gio::BusType::Session,
                gio::DBusProxyFlags::DO_NOT_LOAD_PROPERTIES,
                None,
                "org.freedesktop.portal.Desktop",
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.Settings",
            )
            .await
            .ok()?;
            let signal_weak = weak.clone();
            proxy.connect_local("g-signal", false, move |args| {
                let theme = signal_weak.upgrade()?;
                let signal = args.get(2)?.get::<String>().ok()?;
                let params = args.get(3)?.get::<glib::Variant>().ok()?;
                if signal == "SettingChanged" && params.n_children() == 3 {
                    let ns = params.child_value(0);
                    let key = params.child_value(1);
                    let value = params.child_value(2).as_variant()?;
                    if ns.str()? == "org.freedesktop.appearance" {
                        theme.setting(key.str()?, &value);
                    }
                }
                None
            });
            weak.upgrade()?.portal.replace(Some(proxy.clone()));
            for key in ["color-scheme", "accent-color"] {
                read_one(&weak, &proxy, key).await;
            }
            Some(())
        });
    }
}

async fn read_one(theme: &Weak<Theme>, proxy: &gio::DBusProxy, key: &str) {
    let args = ("org.freedesktop.appearance", key).to_variant();
    let Ok(reply) = proxy
        .call_future("ReadOne", Some(&args), gio::DBusCallFlags::NONE, 1000)
        .await
    else {
        return;
    };
    if let (Some(theme), Some(value)) = (theme.upgrade(), reply.child_value(0).as_variant()) {
        theme.setting(key, &value);
    }
}
