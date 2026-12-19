//! The window: a layer-shell overlay on wlroots/KWin-style compositors,
//! otherwise a small undecorated window (GNOME, X11).

mod menus;
mod panel;
mod tile;

use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::app;
use crate::backend::Backend;
use panel::Panel;

pub const PANEL_SIZE: (i32, i32) = (704, 632);

pub fn uses_layer_shell(backend: Backend) -> bool {
    matches!(backend, Backend::Wayland(_)) && gtk4_layer_shell::is_supported()
}

pub fn icon(name: &str, size: i32) -> gtk::Image {
    let image = gtk::Image::from_icon_name(&format!("yd-{name}-symbolic"));
    image.set_pixel_size(size);
    image
}

fn name_button(button: &impl IsA<gtk::Widget>, text: &str) {
    button.set_tooltip_text(Some(text));
    button
        .as_ref()
        .update_property(&[gtk::accessible::Property::Label(text)]);
}

pub struct Ui {
    window: gtk::ApplicationWindow,
    panel: Rc<Panel>,
}

impl Ui {
    pub fn new(gtk_app: &gtk::Application, backend: Backend) -> Rc<Self> {
        let layer = uses_layer_shell(backend);
        let window = gtk::ApplicationWindow::builder()
            .application(gtk_app)
            .title("Yadigar")
            .hide_on_close(true)
            .build();
        window.add_css_class("yd-window");
        let panel = Panel::new();

        if layer {
            window.init_layer_shell();
            window.set_layer(Layer::Overlay);
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                window.set_anchor(edge, true);
            }
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::Exclusive);
            window.set_namespace(Some("yadigar"));

            let scrim = gtk::Box::new(gtk::Orientation::Vertical, 0);
            scrim.add_css_class("yd-scrim");
            scrim.set_hexpand(true);
            scrim.set_vexpand(true);
            let click = gtk::GestureClick::new();
            click.set_button(0);
            click.connect_released(|_, _, _, _| app::get().hide());
            scrim.add_controller(click);

            let overlay = gtk::Overlay::new();
            overlay.set_child(Some(&scrim));
            panel.root.set_halign(gtk::Align::Center);
            panel.root.set_valign(gtk::Align::Center);
            overlay.add_overlay(&panel.root);
            window.set_child(Some(&overlay));
        } else {
            window.set_decorated(false);
            window.set_resizable(false);
            window.set_child(Some(&panel.root));
            let weak = Rc::downgrade(&panel);
            window.connect_is_active_notify(move |window| {
                if !window.is_active()
                    && window.is_visible()
                    && weak.upgrade().is_some_and(|p| !p.popover_open())
                {
                    app::get().hide();
                }
            });
        }
        // Apply the same monitor bounds to X11 windows and Wayland overlays.
        let weak = Rc::downgrade(&panel);
        window.connect_map(move |window| {
            let Some(panel) = weak.upgrade() else { return };
            let (mut w, mut h) = PANEL_SIZE;
            if let Some(surface) = window.surface()
                && let Some(monitor) = WidgetExt::display(window).monitor_at_surface(&surface)
            {
                let geometry = monitor.geometry();
                w = (geometry.width() - 32).clamp(320, w);
                h = (geometry.height() - 32).clamp(320, h);
            }
            panel.fit(w, h);
            if !layer {
                window.set_default_size(w, h);
            }
        });

        // Also run cleanup for native window-manager close requests.
        let weak = Rc::downgrade(&panel);
        window.connect_hide(move |_| {
            app::get().cancel_pending();
            if let Some(panel) = weak.upgrade() {
                panel.on_hide();
            }
        });

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&panel);
        keys.connect_key_pressed(move |_, key, _, state| {
            weak.upgrade()
                .map_or(glib::Propagation::Proceed, |p| p.key_pressed(key, state))
        });
        let weak = Rc::downgrade(&panel);
        keys.connect_key_released(move |_, key, _, _| {
            if let Some(p) = weak.upgrade() {
                p.key_released(key);
            }
        });
        window.add_controller(keys);

        Rc::new(Self { window, panel })
    }

    pub fn show(&self) {
        self.panel.on_show();
        self.window.present();
        self.panel.focus_search();
    }

    pub fn hide(&self) {
        self.window.set_visible(false);
    }

    pub fn is_visible(&self) -> bool {
        self.window.is_visible()
    }

    pub fn fail(&self) {
        self.panel.fail();
    }

    pub fn refresh(&self) {
        self.panel.refresh();
    }

    pub fn relabel(&self) {
        self.panel.relabel();
    }

    pub fn theme_changed(&self) {
        self.panel.theme_changed();
    }
}
