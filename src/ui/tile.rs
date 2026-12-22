//! Grid cells: one-column rows and square image tiles.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::panel::Panel;
use super::{icon, name_button};
use crate::actions::CopyMode;
use crate::app;
use crate::classify::{Kind, human};
use crate::i18n::{Lang, Msg, isolate, tr, trn};
use crate::preview;
use crate::store::Entry;

const ROW_HEIGHT: i32 = 66;
const SQUARE_HEIGHT: i32 = 116;
/// Ctrl+1 to Ctrl+9 copy the first items.
pub(super) const NUMBERED: u32 = 9;

fn kind_icon(kind: Kind) -> &'static str {
    match kind {
        Kind::Text => "notes",
        Kind::Color => "palette",
        Kind::Code => "code",
        Kind::Email => "alternate_email",
        Kind::Html => "html",
        Kind::Url => "link",
        Kind::Video => "movie",
        Kind::Audio => "graphic_eq",
        Kind::File => "draft",
        Kind::Folder => "folder",
        Kind::Image => "image",
    }
}

fn accent_class(kind: Kind) -> Option<&'static str> {
    match kind {
        Kind::Url | Kind::Email => Some("yd-a3"),
        Kind::Code | Kind::Folder => Some("yd-a2"),
        _ => None,
    }
}

pub fn age(lang: Lang, stamp_ms: i64, now_ms: i64) -> String {
    let minutes = now_ms.saturating_sub(stamp_ms).max(0) as u64 / 60_000;
    if minutes < 1 {
        tr(lang, Msg::AgeNow).to_owned()
    } else if minutes < 60 {
        trn(lang, Msg::AgeMin, minutes)
    } else if minutes < 1440 {
        trn(lang, Msg::AgeHour, minutes / 60)
    } else {
        glib::DateTime::from_unix_local(stamp_ms / 1000)
            .and_then(|d| d.format(tr(lang, Msg::AgeDate)))
            .map(|s| s.to_string())
            .unwrap_or_default()
    }
}

pub(super) fn entry_of(item: Option<glib::Object>) -> Option<Rc<Entry>> {
    let boxed = item?.downcast::<glib::BoxedAnyObject>().ok()?;
    let entry = boxed.borrow::<Rc<Entry>>().clone();
    Some(entry)
}

fn star_button() -> (gtk::Button, gtk::Image) {
    let image = icon("star", 20);
    let button = gtk::Button::new();
    button.set_child(Some(&image));
    button.add_css_class("yd-icon");
    button.add_css_class("yd-star");
    button.set_focusable(false);
    button.set_focus_on_click(false);
    button.set_valign(gtk::Align::Center);
    (button, image)
}

fn set_star(button: &gtk::Button, image: &gtk::Image, pinned: bool) {
    name_button(
        button,
        tr(
            app::get().lang(),
            if pinned {
                Msg::MenuUnpin
            } else {
                app::get().star_label()
            },
        ),
    );
    image.set_icon_name(Some(if pinned {
        "yd-star-filled-symbolic"
    } else {
        "yd-star-symbolic"
    }));
    if pinned {
        button.add_css_class("yd-on");
    } else {
        button.remove_css_class("yd-on");
    }
}

/// Shared per-cell state: the bound entry and its list position.
struct Bound {
    panel: Weak<Panel>,
    item: glib::WeakRef<gtk::ListItem>,
    entry: RefCell<Option<Rc<Entry>>>,
    pressed: Cell<bool>,
}

impl Bound {
    fn shows(&self, key: &str) -> bool {
        self.entry.borrow().as_ref().is_some_and(|e| e.key == key)
    }

    fn select(&self) -> Option<Rc<Panel>> {
        let panel = self.panel.upgrade()?;
        if let Some(item) = self.item.upgrade() {
            panel.select(item.position());
        }
        Some(panel)
    }

    /// Left click copies, or marks with Ctrl; right click opens the item menu.
    fn attach_clicks(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>) {
        let click = gtk::GestureClick::new();
        click.set_button(0);
        let cell = Rc::downgrade(self);
        let target = widget.as_ref().downgrade();
        // Claim presses outside the tile's buttons so the list item's own
        // selection gesture does not swallow the release.
        click.connect_pressed(move |gesture, _, x, y| {
            let (Some(cell), Some(target)) = (cell.upgrade(), target.upgrade()) else {
                return;
            };
            cell.pressed.set(false);
            if over_button(&target, x, y) {
                return;
            }
            gesture.set_state(gtk::EventSequenceState::Claimed);
            cell.pressed
                .set(gesture.current_button() == gdk::BUTTON_PRIMARY);
            if gesture.current_button() != gdk::BUTTON_SECONDARY {
                return;
            }
            let entry = cell.entry.borrow().clone();
            if let (Some(entry), Some(panel)) = (entry, cell.select()) {
                panel.show_menu(&entry, &target, x, y);
            }
        });
        let cell = Rc::downgrade(self);
        click.connect_stopped(move |_| {
            if let Some(cell) = cell.upgrade() {
                cell.pressed.set(false);
            }
        });
        let cell = Rc::downgrade(self);
        let target = widget.as_ref().downgrade();
        click.connect_released(move |gesture, _, x, y| {
            let (Some(cell), Some(target)) = (cell.upgrade(), target.upgrade()) else {
                return;
            };
            if !cell.pressed.replace(false)
                || gesture.current_button() != gdk::BUTTON_PRIMARY
                || !target.contains(x, y)
                || over_button(&target, x, y)
            {
                return;
            }
            let entry = cell.entry.borrow().clone();
            if let (Some(entry), Some(panel)) = (entry, cell.select()) {
                let keys = gesture.current_event_state();
                if keys.contains(gdk::ModifierType::CONTROL_MASK) {
                    panel.toggle_mark(&entry);
                } else {
                    panel.copy(&entry.key, CopyMode::Default);
                }
            }
        });
        widget.add_controller(click);
    }

    fn connect_star(self: &Rc<Self>, button: &gtk::Button) {
        let cell = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            let Some(cell) = cell.upgrade() else {
                return;
            };
            let Some((key, pinned)) = cell
                .entry
                .borrow()
                .as_ref()
                .map(|e| (e.key.clone(), e.pinned))
            else {
                return;
            };
            if let Some(panel) = cell.select() {
                panel.set_pinned(&key, !pinned);
            }
        });
    }
}

fn over_button(widget: &gtk::Widget, x: f64, y: f64) -> bool {
    widget
        .pick(x, y, gtk::PickFlags::DEFAULT)
        .is_some_and(|w| w.ancestor(gtk::Button::static_type()).is_some())
}

/// Request the thumbnail of `entry` for whichever widget still shows it.
fn load_thumbnail(cell: &Rc<Bound>, entry: &Entry, picture: &gtk::Picture, glyph: &gtk::Image) {
    let alive_cell = Rc::downgrade(cell);
    let alive_key = entry.key.clone();
    let alive = move || alive_cell.upgrade().is_some_and(|c| c.shows(&alive_key));
    let picture = picture.downgrade();
    let glyph = glyph.downgrade();
    preview::thumbnail(entry, alive, move |texture| {
        if let (Some(picture), Some(glyph)) = (picture.upgrade(), glyph.upgrade()) {
            picture.set_paintable(Some(texture));
            picture.set_visible(true);
            glyph.set_visible(false);
        }
    });
}

/// The number that copies an item with Ctrl, visible while Ctrl is held.
fn number_label(item: &gtk::ListItem) -> gtk::Label {
    let label = gtk::Label::builder()
        .accessible_role(gtk::AccessibleRole::Presentation)
        .can_target(false)
        .css_classes(["yd-number"])
        .build();
    let weak = label.downgrade();
    item.connect_position_notify(move |item| {
        if let Some(label) = weak.upgrade() {
            let number = item.position().saturating_add(1);
            label.set_visible(number <= NUMBERED);
            if number <= NUMBERED {
                label.set_text(&number.to_string());
            }
        }
    });
    label
}

pub(super) struct RowWidgets {
    cell: Rc<Bound>,
    mark: gtk::Label,
    badge: gtk::Overlay,
    swatch: gtk::DrawingArea,
    glyph: gtk::Image,
    thumb: gtk::Picture,
    title: gtk::Label,
    sub: gtk::Label,
    star: gtk::Button,
    star_icon: gtk::Image,
    more: gtk::Button,
    color: Rc<Cell<[u8; 4]>>,
}

impl RowWidgets {
    fn bind(self: &Rc<Self>, entry: Option<Rc<Entry>>) {
        self.cell.pressed.set(false);
        self.cell.entry.replace(entry.clone());
        let Some(entry) = entry else {
            self.thumb.set_paintable(None::<&gdk::Paintable>);
            self.title.set_text("");
            self.sub.set_text("");
            self.mark.set_visible(false);
            return;
        };
        let app = app::get();
        let lang = app.lang();
        name_button(&self.more, tr(lang, Msg::ItemMenu));
        let s = &entry.summary;
        for class in ["yd-a2", "yd-a3", "yd-swatch", "yd-thumb"] {
            self.badge.remove_css_class(class);
        }
        if let Some(class) = accent_class(s.kind) {
            self.badge.add_css_class(class);
        }
        self.glyph
            .set_icon_name(Some(&format!("yd-{}-symbolic", kind_icon(s.kind))));
        self.glyph.set_visible(true);
        self.thumb.set_paintable(None::<&gdk::Paintable>);
        self.thumb.set_visible(false);
        match s.color {
            Some(rgba) => {
                self.color.set(rgba);
                self.swatch.set_visible(true);
                self.swatch.queue_draw();
                self.glyph.set_visible(false);
                self.badge.add_css_class("yd-swatch");
            }
            None => self.swatch.set_visible(false),
        }
        if s.kind == Kind::Image {
            self.badge.add_css_class("yd-thumb");
            load_thumbnail(&self.cell, &entry, &self.thumb, &self.glyph);
        }
        self.title
            .set_text(entry.title.as_ref().unwrap_or(&s.label));
        if s.kind == Kind::Code && entry.title.is_none() {
            self.title.add_css_class("yd-mono");
        } else {
            self.title.remove_css_class("yd-mono");
        }
        self.update_detail(&entry, lang);
        self.update_mark();
        set_star(&self.star, &self.star_icon, entry.pinned);
    }

    /// The place of this item among the marked ones.
    pub(super) fn update_mark(&self) {
        let panel = self.cell.panel.upgrade();
        let entry = self.cell.entry.borrow();
        let place = panel
            .zip(entry.as_ref())
            .and_then(|(panel, entry)| panel.mark_of(&entry.key));
        self.mark.set_visible(place.is_some());
        if let Some(place) = place {
            self.mark.set_text(&place.to_string());
        }
    }

    fn update_detail(&self, entry: &Entry, lang: Lang) {
        let s = &entry.summary;
        let kind = isolate(lang, tr(lang, s.kind.msg()).to_owned());
        // Below a name, what it stands for says more than its size.
        let detail = if entry.title.is_some() && s.kind != Kind::Image {
            isolate(lang, s.label.clone())
        } else {
            s.detail.render(lang)
        };
        let mut parts = vec![kind, detail];
        if s.kind == Kind::Image && matches!(s.detail, crate::classify::Detail::Dimensions(..)) {
            parts.push(isolate(lang, human(entry.size() as u64)));
        }
        parts.push(age(lang, entry.stamp_ms, crate::capture::now_ms()));
        parts.retain(|p| !p.is_empty());
        // Pango takes the direction from the first letter, even an isolated one.
        let mark = if lang.rtl() { "\u{200f}" } else { "" };
        self.sub.set_text(&format!("{mark}{}", parts.join("  ·  ")));
    }
}

fn build_row(panel: Weak<Panel>, item: &gtk::ListItem) -> Rc<RowWidgets> {
    let root = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    root.add_css_class("yd-tile");
    root.set_size_request(-1, ROW_HEIGHT);
    root.set_cursor_from_name(Some("pointer"));

    let badge = gtk::Overlay::new();
    badge.add_css_class("yd-badge");
    badge.set_size_request(42, 42);
    badge.set_valign(gtk::Align::Center);
    badge.set_margin_start(10);
    badge.set_overflow(gtk::Overflow::Hidden);
    let color = Rc::new(Cell::new([0u8; 4]));
    let swatch = gtk::DrawingArea::new();
    let draw_color = color.clone();
    swatch.set_draw_func(move |_, cr, w, h| {
        let [r, g, b, a] = draw_color.get();
        let (w, h, radius) = (f64::from(w), f64::from(h), 12.0);
        cr.new_sub_path();
        cr.arc(w - radius, radius, radius, -90f64.to_radians(), 0.0);
        cr.arc(w - radius, h - radius, radius, 0.0, 90f64.to_radians());
        cr.arc(
            radius,
            h - radius,
            radius,
            90f64.to_radians(),
            180f64.to_radians(),
        );
        cr.arc(
            radius,
            radius,
            radius,
            180f64.to_radians(),
            270f64.to_radians(),
        );
        cr.close_path();
        cr.set_source_rgba(
            f64::from(r) / 255.0,
            f64::from(g) / 255.0,
            f64::from(b) / 255.0,
            f64::from(a) / 255.0,
        );
        let _ = cr.fill();
    });
    swatch.set_visible(false);
    let thumb = gtk::Picture::new();
    thumb.set_content_fit(gtk::ContentFit::Cover);
    thumb.set_can_shrink(true);
    thumb.set_visible(false);
    let glyph = icon("notes", 23);
    glyph.set_halign(gtk::Align::Center);
    glyph.set_valign(gtk::Align::Center);
    badge.set_child(Some(&swatch));
    badge.add_overlay(&thumb);
    badge.add_overlay(&glyph);
    let mark = gtk::Label::builder()
        .css_classes(["yd-mark"])
        .can_target(false)
        .visible(false)
        .build();
    badge.add_overlay(&mark);
    badge.add_overlay(&number_label(item));
    root.append(&badge);

    let texts = gtk::Box::new(gtk::Orientation::Vertical, 4);
    texts.set_hexpand(true);
    texts.set_valign(gtk::Align::Center);
    let title = gtk::Label::new(None);
    title.add_css_class("yd-row-title");
    title.set_xalign(0.0);
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title.set_single_line_mode(true);
    let sub = gtk::Label::new(None);
    sub.add_css_class("yd-sub");
    sub.set_xalign(0.0);
    sub.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    sub.set_single_line_mode(true);
    texts.append(&title);
    texts.append(&sub);
    root.append(&texts);

    let (star, star_icon) = star_button();
    root.append(&star);
    let more = gtk::Button::new();
    more.set_child(Some(&icon("more_horiz", 20)));
    more.add_css_class("yd-icon");
    more.set_focusable(false);
    more.set_focus_on_click(false);
    more.set_valign(gtk::Align::Center);
    more.set_margin_end(8);
    root.append(&more);

    let cell = Rc::new(Bound {
        panel,
        item: item.downgrade(),
        entry: RefCell::new(None),
        pressed: Cell::new(false),
    });
    cell.attach_clicks(&root);
    cell.connect_star(&star);
    let more_cell = Rc::downgrade(&cell);
    more.connect_clicked(move |button| {
        let Some(cell) = more_cell.upgrade() else {
            return;
        };
        let Some(entry) = cell.entry.borrow().clone() else {
            return;
        };
        if let Some(panel) = cell.select() {
            panel.show_menu(&entry, button, 0.0, f64::from(button.height()));
        }
    });
    item.set_child(Some(&root));
    let list = cell.panel.upgrade();
    let widgets = Rc::new(RowWidgets {
        cell,
        mark,
        badge,
        swatch,
        glyph,
        thumb,
        title,
        sub,
        star,
        star_icon,
        more,
        color,
    });
    if let Some(panel) = list {
        panel.add_row(&widgets);
    }
    // Only mapped rows need age updates; never rebuild the history on a timer.
    let timer = Rc::new(RefCell::new(None::<glib::SourceId>));
    let active = timer.clone();
    let weak = Rc::downgrade(&widgets);
    root.connect_map(move |_| {
        let weak = weak.clone();
        active.replace(Some(glib::timeout_add_seconds_local(60, move || {
            let Some(row) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if let Some(entry) = row.cell.entry.borrow().as_ref() {
                row.update_detail(entry, app::get().lang());
            }
            glib::ControlFlow::Continue
        })));
    });
    root.connect_unmap(move |_| {
        if let Some(source) = timer.take() {
            source.remove();
        }
    });
    widgets
}

struct SquareWidgets {
    cell: Rc<Bound>,
    picture: gtk::Picture,
    glyph: gtk::Image,
    strip: gtk::Label,
    star: gtk::Button,
    star_icon: gtk::Image,
}

impl SquareWidgets {
    fn bind(self: &Rc<Self>, entry: Option<Rc<Entry>>) {
        self.cell.pressed.set(false);
        self.cell.entry.replace(entry.clone());
        self.picture.set_paintable(None::<&gdk::Paintable>);
        self.picture.set_visible(false);
        self.glyph.set_visible(true);
        let Some(entry) = entry else {
            self.strip.set_text("");
            return;
        };
        let lang = app::get().lang();
        let mut lines: Vec<_> = entry.title.iter().cloned().collect();
        lines.push(entry.summary.detail.render(lang));
        if matches!(
            entry.summary.detail,
            crate::classify::Detail::Dimensions(..)
        ) {
            lines.push(isolate(lang, human(entry.size() as u64)));
        }
        self.strip.set_text(&lines.join("\n"));
        set_star(&self.star, &self.star_icon, entry.pinned);
        if entry.summary.kind == Kind::Image {
            load_thumbnail(&self.cell, &entry, &self.picture, &self.glyph);
        }
    }
}

fn build_square(panel: Weak<Panel>, item: &gtk::ListItem) -> Rc<SquareWidgets> {
    let root = gtk::Overlay::new();
    root.add_css_class("yd-tile");
    root.add_css_class("yd-square");
    root.set_size_request(-1, SQUARE_HEIGHT);
    root.set_overflow(gtk::Overflow::Hidden);
    root.set_cursor_from_name(Some("pointer"));

    let glyph = icon("image", 30);
    glyph.add_css_class("yd-empty-icon");
    root.set_child(Some(&glyph));
    let picture = gtk::Picture::new();
    picture.set_content_fit(gtk::ContentFit::Cover);
    picture.set_can_shrink(true);
    picture.set_visible(false);
    root.add_overlay(&picture);

    let strip = gtk::Label::new(None);
    strip.add_css_class("yd-strip");
    strip.set_justify(gtk::Justification::Center);
    strip.set_ellipsize(gtk::pango::EllipsizeMode::End);
    strip.set_valign(gtk::Align::End);
    strip.set_halign(gtk::Align::Fill);
    strip.set_margin_start(6);
    strip.set_margin_end(6);
    strip.set_margin_bottom(6);
    root.add_overlay(&strip);

    let (star, star_icon) = star_button();
    star.add_css_class("yd-float");
    star.set_halign(gtk::Align::End);
    star.set_valign(gtk::Align::Start);
    star.set_margin_top(6);
    star.set_margin_end(6);
    root.add_overlay(&star);

    let number = number_label(item);
    number.set_halign(gtk::Align::Start);
    number.set_valign(gtk::Align::Start);
    number.set_margin_top(6);
    number.set_margin_start(6);
    root.add_overlay(&number);

    let cell = Rc::new(Bound {
        panel,
        item: item.downgrade(),
        entry: RefCell::new(None),
        pressed: Cell::new(false),
    });
    cell.attach_clicks(&root);
    cell.connect_star(&star);
    item.set_child(Some(&root));
    Rc::new(SquareWidgets {
        cell,
        picture,
        glyph,
        strip,
        star,
        star_icon,
    })
}

pub fn setup_factory(factory: &gtk::SignalListItemFactory, panel: Weak<Panel>, square: bool) {
    factory.connect_setup(move |_, object| {
        let Some(item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        item.set_activatable(false);
        item.set_focusable(false);
        if square {
            let widgets = build_square(panel.clone(), item);
            item.connect_item_notify(move |item| widgets.bind(entry_of(item.item())));
        } else {
            let widgets = build_row(panel.clone(), item);
            item.connect_item_notify(move |item| widgets.bind(entry_of(item.item())));
        }
    });
}
