//! Panel contents: header, search, tabs, item grid, hints and preview page.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use super::{icon, menus, name_button, tile};
use crate::actions::CopyMode;
use crate::app;
use crate::classify::Kind;
use crate::config::{self, Pause};
use crate::i18n::{Lang, Msg, RETENTION, TABS, tr, trn};
use crate::preview::{self, Body};
use crate::store::Entry;

const HINTS: [(&str, Msg); 5] = [
    ("Tab", Msg::HintSwitch),
    ("Enter", Msg::Copy),
    ("Space", Msg::HintPreview),
    ("Del", Msg::Delete),
    ("Esc", Msg::Close),
];
const TAB_ICONS: [&str; 5] = ["notes", "image", "link", "folder", "star"];
const IMAGES_TAB: usize = 1;
const FAVORITES_TAB: usize = 4;

/// A key and what it does, for the footer.
fn key_hint(key: &str) -> (gtk::Box, gtk::Label) {
    let item = gtk::Box::new(gtk::Orientation::Horizontal, 7);
    let key_label = gtk::Label::new(Some(key));
    key_label.add_css_class("yd-key");
    let text = gtk::Label::new(None);
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    text.add_css_class("yd-hint");
    item.append(&key_label);
    item.append(&text);
    (item, text)
}

/// The number of a pressed key. Layouts like French have other signs or
/// accents on the number row, so its position counts there.
fn number(key: gdk::Key, event: Option<&gdk::KeyEvent>) -> Option<u32> {
    let number = match key.to_unicode() {
        Some(sign) if sign.is_ascii_alphanumeric() => sign.to_digit(10)?,
        _ => event?.keycode().checked_sub(9)?,
    };
    (1..=tile::NUMBERED).contains(&number).then_some(number)
}

/// Local time of day at a `glib::monotonic_time`.
fn clock(at: i64) -> String {
    let left = (at - glib::monotonic_time()) as f64 / 1e6;
    glib::DateTime::now_local()
        .and_then(|now| now.add_seconds(left))
        .and_then(|time| time.format("%H:%M"))
        .map(|time| time.to_string())
        .unwrap_or_default()
}

struct Chip {
    button: gtk::MenuButton,
    image: gtk::Image,
    label: gtk::Label,
}

fn chip_content(icon_name: &str) -> (gtk::Box, gtk::Image, gtk::Label) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let image = icon(icon_name, 18);
    let label = gtk::Label::new(None);
    row.append(&image);
    row.append(&label);
    (row, image, label)
}

fn plain_button(child: &impl IsA<gtk::Widget>, class: &str) -> gtk::Button {
    let button = gtk::Button::new();
    button.set_child(Some(child));
    button.add_css_class(class);
    button.set_focusable(false);
    button.set_focus_on_click(false);
    button
}

fn menu_button(
    child: &impl IsA<gtk::Widget>,
    class: &str,
    popover: &gtk::Popover,
    fill: fn(&gtk::Popover),
) -> gtk::MenuButton {
    let button = gtk::MenuButton::new();
    button.set_child(Some(child));
    button.add_css_class(class);
    button.set_focusable(false);
    button.set_focus_on_click(false);
    button.set_always_show_arrow(false);
    button.set_popover(Some(popover));
    // Populate before GTK measures and focuses the first popup, not on show.
    let popover = popover.clone();
    button.set_create_popup_func(move |_| fill(&popover));
    button
}

pub fn menu_popover() -> gtk::Popover {
    let popover = gtk::Popover::new();
    popover.add_css_class("yd-menu");
    popover.set_has_arrow(false);
    popover
}

struct Tab {
    button: gtk::Button,
    glyph: gtk::Image,
    name: gtk::Label,
    count: gtk::Label,
}

struct PreviewPage {
    root: gtk::Box,
    title: gtk::Label,
    copy_label: gtk::Label,
    body: gtk::Box,
    key: RefCell<Option<String>>,
    qr: Cell<bool>,
    cancel: RefCell<Option<gio::Cancellable>>,
    close: gtk::Button,
}

/// Asks for the name of a favorite, above the list.
struct Naming {
    layer: gtk::Box,
    frame: gtk::Box,
    text: gtk::Text,
    save: gtk::Button,
    save_label: gtk::Label,
    cancel: gtk::Button,
    cancel_label: gtk::Label,
    key: RefCell<String>,
}

impl Naming {
    fn new() -> Self {
        let layer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        layer.set_visible(false);
        let frame = gtk::Box::new(gtk::Orientation::Vertical, 10);
        frame.add_css_class("yd-menu-box");
        frame.add_css_class("yd-naming");
        frame.set_halign(gtk::Align::Center);
        frame.set_valign(gtk::Align::Center);
        frame.set_vexpand(true);
        frame.set_size_request(290, -1);
        let field = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        field.add_css_class("yd-search");
        let text = gtk::Text::builder()
            .hexpand(true)
            .valign(gtk::Align::Center)
            .max_length(100)
            .truncate_multiline(true)
            .build();
        field.append(&text);
        frame.append(&field);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        buttons.set_homogeneous(true);
        let (save_hint, save_label) = key_hint("Enter");
        let save = plain_button(&save_hint, "yd-action");
        let (cancel_hint, cancel_label) = key_hint("Esc");
        let cancel = plain_button(&cancel_hint, "yd-action");
        buttons.append(&save);
        buttons.append(&cancel);
        frame.append(&buttons);
        layer.append(&frame);
        Self {
            layer,
            frame,
            text,
            save,
            save_label,
            cancel,
            cancel_label,
            key: RefCell::default(),
        }
    }
}

/// Close something drawn above the panel with a click beside its `frame`.
fn close_outside(
    layer: &impl IsA<gtk::Widget>,
    frame: &gtk::Box,
    panel: Weak<Panel>,
    close: fn(&Panel),
) {
    let outside = gtk::GestureClick::new();
    outside.set_button(0);
    let (weak, frame) = (layer.as_ref().downgrade(), frame.clone());
    outside.connect_pressed(move |gesture, _, x, y| {
        let (Some(p), Some(layer)) = (panel.upgrade(), weak.upgrade()) else {
            return;
        };
        let inside = layer
            .pick(x, y, gtk::PickFlags::DEFAULT)
            .is_some_and(|w| w == frame || w.is_ancestor(&frame));
        if !inside {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            close(&p);
        }
    });
    layer.add_controller(outside);
}

pub struct Panel {
    pub root: gtk::Overlay,
    heading: gtk::Label,
    header_state: Cell<Option<(Lang, Option<Pause>, u32)>>,
    notice: gtk::Label,
    private: Chip,
    pause_pop: gtk::Popover,
    close: gtk::Button,
    retention_button: gtk::MenuButton,
    clear_button: gtk::MenuButton,
    retention_label: gtk::Label,
    retention_pop: gtk::Popover,
    clear_label: gtk::Label,
    clear_pop: gtk::Popover,
    settings_pop: gtk::Popover,
    settings_button: gtk::MenuButton,
    search: gtk::Text,
    search_clear: gtk::Button,
    tabs: Vec<Tab>,
    stack: gtk::Stack,
    grid: gtk::GridView,
    model: gio::ListStore,
    selection: gtk::SingleSelection,
    row_factory: gtk::SignalListItemFactory,
    square_factory: gtk::SignalListItemFactory,
    empty_icon: gtk::Image,
    empty_label: gtk::Label,
    hints: gtk::Box,
    hint_labels: Vec<gtk::Label>,
    error: gtk::Label,
    error_msg: Cell<Msg>,
    marks: gtk::Box,
    marked_label: gtk::Label,
    together: gtk::Button,
    together_label: gtk::Label,
    unmark: gtk::Button,
    unmark_label: gtk::Label,
    /// Keys of the items to copy together, in that order.
    marked: RefCell<Vec<String>>,
    rows: RefCell<Vec<Weak<tile::RowWidgets>>>,
    undo: gtk::Box,
    undo_button: gtk::Button,
    undo_label: gtk::Label,
    deleted_label: gtk::Label,
    menu_layer: gtk::Fixed,
    menu_box: gtk::Box,
    menu_rows: RefCell<Vec<gtk::Button>>,
    menu_index: Cell<usize>,
    naming: Naming,
    preview: PreviewPage,
    tab: Cell<usize>,
    delete_down: Cell<bool>,
}

impl Panel {
    pub fn new() -> Rc<Self> {
        let root = gtk::Overlay::new();
        root.add_css_class("yd-panel");
        root.set_overflow(gtk::Overflow::Hidden);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(22);
        content.set_margin_bottom(22);
        content.set_margin_start(22);
        content.set_margin_end(22);
        // An overlay child, so that long texts never widen the panel.
        root.add_overlay(&content);

        // Header
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        let heading = gtk::Label::new(None);
        heading.add_css_class("yd-heading");
        heading.set_hexpand(true);
        heading.set_ellipsize(gtk::pango::EllipsizeMode::End);
        heading.set_xalign(0.0);
        header.append(&heading);

        let (private_box, private_image, private_label) = chip_content("visibility");
        let pause_pop = menu_popover();
        let private_button = menu_button(&private_box, "yd-chip", &pause_pop, menus::fill_pause);
        header.append(&private_button);

        let retention_pop = menu_popover();
        let (retention_box, _, retention_label) = chip_content("timer");
        let retention_button = menu_button(
            &retention_box,
            "yd-chip",
            &retention_pop,
            menus::fill_retention,
        );
        header.append(&retention_button);

        let clear_pop = menu_popover();
        let (clear_box, _, clear_label) = chip_content("delete_sweep");
        let clear_button = menu_button(&clear_box, "yd-chip", &clear_pop, menus::fill_clear);
        header.append(&clear_button);

        let settings_pop = menu_popover();
        let settings_button = menu_button(
            &icon("settings", 20),
            "yd-icon",
            &settings_pop,
            menus::fill_settings,
        );
        header.append(&settings_button);

        let close_button = plain_button(&icon("close", 20), "yd-icon");
        close_button.connect_clicked(|_| app::get().hide());
        header.append(&close_button);
        content.append(&header);

        // Search
        let search_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        search_box.add_css_class("yd-search");
        search_box.append(&icon("search", 22));
        let search = gtk::Text::new();
        search.set_hexpand(true);
        search.set_enable_undo(false);
        search.set_valign(gtk::Align::Center);
        search_box.append(&search);
        let search_clear = plain_button(&icon("close", 18), "yd-icon");
        search_clear.set_valign(gtk::Align::Center);
        search_clear.set_visible(false);
        search_box.append(&search_clear);
        content.append(&search_box);

        let notice = gtk::Label::new(None);
        notice.add_css_class("yd-notice");
        notice.set_wrap(true);
        notice.set_xalign(0.0);
        notice.set_visible(false);
        content.append(&notice);

        // Tabs
        let tab_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        tab_row.set_homogeneous(true);
        tab_row.add_css_class("yd-tabs");
        let mut tabs = Vec::new();
        for icon_name in TAB_ICONS {
            let inner = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            inner.set_halign(gtk::Align::Center);
            let glyph = icon(icon_name, 19);
            glyph.set_visible(false);
            inner.append(&glyph);
            let name = gtk::Label::new(None);
            name.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let count = gtk::Label::new(Some("0"));
            count.add_css_class("yd-count");
            count.set_valign(gtk::Align::Center);
            inner.append(&name);
            inner.append(&count);
            let button = plain_button(&inner, "yd-tab");
            tab_row.append(&button);
            tabs.push(Tab {
                button,
                glyph,
                name,
                count,
            });
        }
        content.append(&tab_row);

        // Grid
        let model = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::new(Some(model.clone()));
        selection.set_autoselect(true);
        selection.set_can_unselect(false);
        let grid = gtk::GridView::new(Some(selection.clone()), None::<gtk::ListItemFactory>);
        grid.add_css_class("yd-grid");
        grid.set_focusable(false);
        grid.set_can_focus(false);
        grid.set_max_columns(1);
        let scroller = gtk::ScrolledWindow::new();
        scroller.add_css_class("yd-list");
        scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroller.set_child(Some(&grid));
        scroller.set_focusable(false);

        let empty = gtk::Box::new(gtk::Orientation::Vertical, 12);
        empty.set_valign(gtk::Align::Center);
        let empty_icon = icon("notes", 38);
        empty_icon.add_css_class("yd-empty-icon");
        let empty_label = gtk::Label::new(None);
        empty_label.add_css_class("yd-empty-label");
        empty_label.set_wrap(true);
        empty_label.set_justify(gtk::Justification::Center);
        empty.append(&empty_icon);
        empty.append(&empty_label);

        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        stack.add_named(&scroller, Some("list"));
        stack.add_named(&empty, Some("empty"));
        content.append(&stack);

        // Footer
        let sep = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        sep.add_css_class("yd-sep");
        content.append(&sep);
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let hints = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        hints.set_homogeneous(true);
        hints.set_hexpand(true);
        let mut hint_labels = Vec::new();
        for (key, _) in HINTS {
            let (item, text) = key_hint(key);
            hints.append(&item);
            hint_labels.push(text);
        }
        let error = gtk::Label::new(None);
        error.add_css_class("yd-error");
        error.set_visible(false);
        error.set_hexpand(true);
        error.set_xalign(0.0);
        error.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let undo = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let deleted_label = gtk::Label::new(None);
        deleted_label.add_css_class("yd-hint");
        deleted_label.set_hexpand(true);
        deleted_label.set_xalign(0.0);
        let (undo_hint, undo_label) = key_hint("Ctrl+Z");
        let undo_button = plain_button(&undo_hint, "yd-action");
        undo.append(&deleted_label);
        undo.append(&undo_button);
        let marks = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let marked_label = gtk::Label::new(None);
        marked_label.add_css_class("yd-hint");
        marked_label.set_hexpand(true);
        marked_label.set_xalign(0.0);
        marked_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let (together_hint, together_label) = key_hint("Enter");
        let together = plain_button(&together_hint, "yd-action");
        let (unmark_hint, unmark_label) = key_hint("Esc");
        let unmark = plain_button(&unmark_hint, "yd-action");
        marks.append(&marked_label);
        marks.append(&together);
        marks.append(&unmark);
        footer.append(&hints);
        footer.append(&error);
        footer.append(&marks);
        footer.append(&undo);
        content.append(&footer);

        // Item menu, drawn inside the panel surface (as in the original
        // shell): it behaves the same with layer-shell, X11 and XWayland.
        let menu_layer = gtk::Fixed::new();
        menu_layer.set_visible(false);
        let menu_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        menu_box.add_css_class("yd-menu-box");
        menu_box.set_size_request(232, -1);
        menu_layer.put(&menu_box, 0.0, 0.0);
        root.add_overlay(&menu_layer);

        let naming = Naming::new();
        root.add_overlay(&naming.layer);

        // Preview page
        let preview_root = gtk::Box::new(gtk::Orientation::Vertical, 18);
        preview_root.add_css_class("yd-preview");
        preview_root.set_visible(false);
        let preview_header = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        preview_header.set_margin_top(22);
        preview_header.set_margin_start(22);
        preview_header.set_margin_end(22);
        let preview_title = gtk::Label::new(None);
        preview_title.add_css_class("yd-preview-title");
        preview_title.set_hexpand(true);
        preview_title.set_xalign(0.0);
        let (copy_box, _, copy_label) = chip_content("content_copy");
        let preview_copy = plain_button(&copy_box, "yd-chip");
        preview_copy.add_css_class("yd-on");
        let preview_close = plain_button(&icon("close", 20), "yd-icon");
        preview_header.append(&preview_title);
        preview_header.append(&preview_copy);
        preview_header.append(&preview_close);
        let preview_body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        preview_body.set_vexpand(true);
        preview_body.set_margin_start(22);
        preview_body.set_margin_end(22);
        preview_body.set_margin_bottom(22);
        preview_root.append(&preview_header);
        preview_root.append(&preview_body);
        root.add_overlay(&preview_root);

        let row_factory = gtk::SignalListItemFactory::new();
        let square_factory = gtk::SignalListItemFactory::new();

        let panel = Rc::new(Self {
            root,
            heading,
            private: Chip {
                button: private_button,
                image: private_image,
                label: private_label,
            },
            pause_pop,
            close: close_button,
            header_state: Cell::new(None),
            notice,
            retention_button,
            clear_button,
            retention_label,
            retention_pop,
            clear_label,
            clear_pop,
            settings_pop,
            settings_button,
            search,
            search_clear,
            tabs,
            stack,
            grid,
            model,
            selection,
            row_factory,
            square_factory,
            empty_icon,
            empty_label,
            hints,
            hint_labels,
            error,
            error_msg: Cell::new(Msg::ActionFailed),
            marks,
            marked_label,
            together,
            together_label,
            unmark,
            unmark_label,
            marked: RefCell::default(),
            rows: RefCell::default(),
            undo,
            undo_button,
            undo_label,
            deleted_label,
            menu_layer,
            menu_box,
            menu_rows: RefCell::new(Vec::new()),
            menu_index: Cell::new(0),
            naming,
            preview: PreviewPage {
                root: preview_root,
                title: preview_title,
                copy_label,
                body: preview_body,
                key: RefCell::new(None),
                qr: Cell::new(false),
                cancel: RefCell::new(None),
                close: preview_close.clone(),
            },
            tab: Cell::new(0),
            delete_down: Cell::new(false),
        });
        panel.connect(&preview_copy, &preview_close);
        panel
    }

    fn connect(self: &Rc<Self>, copy: &gtk::Button, close: &gtk::Button) {
        tile::setup_factory(&self.row_factory, Rc::downgrade(self), false);
        tile::setup_factory(&self.square_factory, Rc::downgrade(self), true);

        // During a pause one press resumes, without the menu.
        let resume = gtk::GestureClick::new();
        resume.set_propagation_phase(gtk::PropagationPhase::Capture);
        resume.connect_pressed(|gesture, _, _, _| {
            if config::is_private() {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                app::get().pause(None);
            }
        });
        self.private.button.add_controller(resume);

        let weak = Rc::downgrade(self);
        self.search.connect_changed(move |text| {
            if let Some(p) = weak.upgrade() {
                p.search_clear.set_visible(!text.text().is_empty());
                if p.root.is_mapped() {
                    p.populate(false);
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.search_clear.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.search.set_text("");
                p.focus_search();
            }
        });
        let weak = Rc::downgrade(self);
        self.undo_button.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.undo_delete();
            }
        });

        for (i, tab) in self.tabs.iter().enumerate() {
            let weak = Rc::downgrade(self);
            tab.button.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.switch_tab(i);
                }
            });
        }

        let weak = Rc::downgrade(self);
        copy.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.copy_preview();
            }
        });
        let weak = Rc::downgrade(self);
        close.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.close_preview();
            }
        });

        for popover in self.popovers() {
            let weak = Rc::downgrade(self);
            popover.connect_closed(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.focus_search();
                }
            });
        }

        let weak = || Rc::downgrade(self);
        close_outside(&self.menu_layer, &self.menu_box, weak(), Self::close_menu);
        let naming = &self.naming;
        close_outside(&naming.layer, &naming.frame, weak(), Self::close_naming);
        for (button, action) in [
            (&self.together, Self::copy_marked as fn(&Self)),
            (&self.unmark, Self::clear_marks),
            (&naming.save, Self::save_title),
            (&naming.cancel, Self::close_naming),
        ] {
            let weak = weak();
            button.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    action(&p);
                }
            });
        }
    }

    pub fn focus_search(&self) {
        self.search.grab_focus();
    }

    fn popovers(&self) -> [&gtk::Popover; 4] {
        [
            &self.pause_pop,
            &self.retention_pop,
            &self.clear_pop,
            &self.settings_pop,
        ]
    }

    /// A header popover is open.
    pub fn popover_open(&self) -> bool {
        self.popovers().iter().any(|p| p.is_visible())
    }

    pub fn close_popovers(&self) {
        for p in self.popovers() {
            p.popdown();
        }
        self.close_menu();
        self.close_naming();
    }

    fn lang(&self) -> Lang {
        app::get().lang()
    }

    pub fn fail(&self) {
        self.tell(Msg::ActionFailed);
    }

    /// Show an error in place of the shortcut hints until the next opening.
    fn tell(&self, msg: Msg) {
        self.error_msg.set(msg);
        self.error.set_text(tr(self.lang(), msg));
        self.show_footer(true);
    }

    /// Priority: error, marked items, undo, shortcuts.
    fn show_footer(&self, failed: bool) {
        let app = app::get();
        let count = self.marked.borrow().len();
        let marks = !failed && count > 0;
        let undo = !failed && !marks && app.store.borrow().can_undo();
        if marks {
            let text = trn(app.lang(), Msg::Marked, count as u64);
            self.marked_label.set_text(&text);
        }
        self.error.set_visible(failed);
        self.marks.set_visible(marks);
        self.undo.set_visible(undo);
        self.hints.set_visible(!failed && !marks && !undo);
    }

    // -------------------------------------------------------- marks

    pub(super) fn add_row(&self, row: &Rc<tile::RowWidgets>) {
        let mut rows = self.rows.borrow_mut();
        rows.retain(|row| row.strong_count() > 0);
        rows.push(Rc::downgrade(row));
    }

    /// Place of an item among the marked ones, from 1.
    pub(super) fn mark_of(&self, key: &str) -> Option<usize> {
        let marked = self.marked.borrow();
        marked.iter().position(|k| k == key).map(|i| i + 1)
    }

    fn marks_changed(&self) {
        for row in self.rows.borrow().iter().filter_map(Weak::upgrade) {
            row.update_mark();
        }
        self.show_footer(false);
    }

    /// Mark an item to copy it together with others. Returns whether it can be.
    pub fn toggle_mark(&self, entry: &Entry) -> bool {
        if entry.summary.kind == Kind::Image {
            self.tell(Msg::ImagesApart);
            return false;
        }
        let place = self.mark_of(&entry.key);
        let mut marked = self.marked.borrow_mut();
        match place {
            Some(place) => drop(marked.remove(place - 1)),
            None => marked.push(entry.key.clone()),
        }
        drop(marked);
        self.marks_changed();
        true
    }

    fn clear_marks(&self) {
        self.marked.take();
        self.marks_changed();
    }

    fn copy_marked(&self) {
        let marked = self.marked.borrow().clone();
        if let [key] = &marked[..] {
            self.copy(key, CopyMode::Default);
        } else if !app::get().copy_together(&marked) {
            self.fail();
        }
    }

    pub(super) fn fit(&self, width: i32, height: i32) {
        self.root.set_size_request(width, height);
        let compact = width < 640;
        let icons_only = width < 500;
        for label in [
            &self.private.label,
            &self.clear_label,
            &self.retention_label,
        ] {
            label.set_visible(!compact);
        }
        for tab in &self.tabs {
            tab.glyph.set_visible(icons_only);
            tab.name.set_visible(!icons_only);
            tab.count.set_visible(!compact);
        }
        self.unmark.set_visible(!icons_only);
        let visible = if width < 350 {
            2
        } else if width < 580 {
            3
        } else {
            HINTS.len()
        };
        for (index, label) in self.hint_labels.iter().enumerate() {
            if let Some(item) = label.parent() {
                item.set_visible(index < visible);
            }
        }
        self.set_columns();
    }

    pub fn on_show(self: &Rc<Self>) {
        self.close_popovers();
        self.close_preview();
        self.clear_marks();
        let tab = app::get().settings().tab as usize;
        self.tab.set(tab.min(TABS.len() - 1));
        self.apply_tab_layout();
        self.search.set_text("");
        self.populate(false);
        self.relabel_static();
        self.root.remove_css_class("yd-appear");
        self.root.add_css_class("yd-appear");
    }

    pub fn on_hide(&self) {
        self.delete_down.set(false);
        self.grid.remove_css_class("yd-numbered");
        self.close_popovers();
        self.close_preview();
        self.root.remove_css_class("yd-appear");
        self.search.set_text("");
        self.marked.take();
        self.model.remove_all();
        preview::clear_thumbnails();
    }

    /// Keep selection by identity; clear overlays when their entry is gone.
    pub fn refresh(&self) {
        if self.root.is_mapped() {
            let app = app::get();
            let store = app.store.borrow();
            let missing = self
                .preview
                .key
                .borrow()
                .as_ref()
                .is_some_and(|k| store.get(k).is_none());
            if missing {
                self.close_preview();
            }
            if self.menu_open() && self.selected().is_none_or(|e| store.get(&e.key).is_none()) {
                self.close_menu();
            }
            let named = store.get(&self.naming.key.borrow()).cloned();
            if !named.is_some_and(|entry| entry.pinned) {
                self.close_naming();
            }
            let marked = self.marked.borrow().len();
            self.marked.borrow_mut().retain(|k| store.get(k).is_some());
            drop(store);
            self.relabel_static();
            let failed = self.error.get_visible();
            if self.marked.borrow().len() != marked {
                self.marks_changed();
            }
            self.show_footer(failed);
            self.populate(true);
            let store = app.store.borrow();
            preview::retain_thumbnails(|key| store.get(key).is_some());
        }
    }

    pub fn relabel(&self) {
        self.relabel_static();
        self.grid.set_factory(None::<&gtk::ListItemFactory>);
        self.apply_tab_layout();
        self.populate(true);
        self.show_footer(self.error.get_visible());
        if self.preview.key.borrow().is_some() {
            let msg = if self.preview.qr.get() {
                Msg::QrCode
            } else {
                Msg::Preview
            };
            self.preview.title.set_text(tr(self.lang(), msg));
        }
    }

    pub fn theme_changed(self: &Rc<Self>) {
        let key = self.preview.key.borrow().clone();
        if let Some(key) = key
            && !self.preview.qr.get()
            && app::get()
                .store
                .borrow()
                .get(&key)
                .is_some_and(|e| e.summary.kind == Kind::Code)
        {
            self.open_preview(&key, false);
        }
    }

    fn relabel_static(&self) {
        let app = app::get();
        let lang = app.lang();
        let settings = app.settings();
        // The end of a pause, or no pause. Unclear cases count as paused.
        let pause = config::is_private().then(|| config::pause().unwrap_or(Pause::Open));
        let private = pause.is_some();
        let state = Some((lang, pause, settings.retention));
        if self.header_state.replace(state) == state {
            return;
        }
        self.heading.set_text(tr(lang, Msg::Title));
        self.private.image.set_icon_name(Some(if private {
            "yd-visibility_off-symbolic"
        } else {
            "yd-visibility-symbolic"
        }));
        self.private.label.set_text(&match pause {
            None => tr(lang, Msg::PrivateOff).to_owned(),
            Some(Pause::Open) => tr(lang, Msg::PrivateOn).to_owned(),
            Some(Pause::Until(end)) => tr(lang, Msg::PausedUntil).replace("{time}", &clock(end)),
            Some(Pause::Next) => tr(lang, Msg::PausedNext).to_owned(),
        });
        if private {
            self.private.button.add_css_class("yd-on");
        } else {
            self.private.button.remove_css_class("yd-on");
        }
        let short = RETENTION
            .iter()
            .find(|(m, ..)| *m == settings.retention)
            .map_or(Msg::RetShort0, |r| r.1);
        self.retention_label.set_text(tr(lang, short));
        self.clear_label.set_text(tr(lang, Msg::Clear));
        name_button(&self.private.button, &self.private.label.text());
        name_button(&self.retention_button, &self.retention_label.text());
        name_button(&self.clear_button, tr(lang, Msg::Clear));
        name_button(&self.settings_button, tr(lang, Msg::Settings));
        name_button(&self.search_clear, tr(lang, Msg::ClearSearch));
        name_button(&self.close, tr(lang, Msg::Close));
        name_button(&self.preview.close, tr(lang, Msg::Close));
        self.search
            .set_placeholder_text(Some(tr(lang, Msg::Search)));
        for (tab, msg) in self.tabs.iter().zip(TABS) {
            tab.name.set_text(tr(lang, msg));
            name_button(&tab.button, tr(lang, msg));
        }
        for (label, (_, msg)) in self.hint_labels.iter().zip(HINTS) {
            label.set_text(tr(lang, msg));
        }
        self.preview.copy_label.set_text(tr(lang, Msg::Copy));
        self.undo_label.set_text(tr(lang, Msg::Undo));
        self.deleted_label.set_text(tr(lang, Msg::Deleted));
        self.together_label.set_text(tr(lang, Msg::CopyTogether));
        self.unmark_label.set_text(tr(lang, Msg::Cancel));
        self.error.set_text(tr(lang, self.error_msg.get()));
    }

    fn set_columns(&self) {
        let columns = if self.tab.get() == IMAGES_TAB {
            ((self.root.width_request() - 44) / 110).clamp(2, 5) as u32
        } else {
            1
        };
        self.grid.set_max_columns(columns);
        self.grid.set_min_columns(columns);
    }

    fn apply_tab_layout(&self) {
        let tab = self.tab.get();
        let images = tab == IMAGES_TAB;
        self.set_columns();
        let factory = if images {
            &self.square_factory
        } else {
            &self.row_factory
        };
        self.grid.set_factory(Some(factory));
        for (i, t) in self.tabs.iter().enumerate() {
            if i == tab {
                t.button.add_css_class("yd-active");
            } else {
                t.button.remove_css_class("yd-active");
            }
        }
    }

    fn switch_tab(&self, index: usize) {
        if self.tab.get() == index % TABS.len() {
            return;
        }
        // Do not bind old rows to the new tab's image factory, or vice versa.
        self.model.remove_all();
        self.tab.set(index % TABS.len());
        app::get().set_tab(self.tab.get() as u32);
        self.apply_tab_layout();
        self.populate(false);
        self.grid.remove_css_class("yd-fade");
        self.grid.add_css_class("yd-fade");
        self.focus_search();
    }

    /// Recording concerns every tab, the protection of favorites only theirs.
    fn update_notice(&self, app: &app::App) {
        let lost = crate::capture::wayland::failed();
        let msg = if lost {
            Some(Msg::CaptureLost)
        } else if crate::capture::secret_skipped() {
            Some(Msg::SecretSkipped)
        } else if self.tab.get() == FAVORITES_TAB {
            app.protection().notice()
        } else {
            None
        };
        if let Some(msg) = msg {
            self.notice.set_text(tr(app.lang(), msg));
        }
        if lost {
            self.notice.add_css_class("yd-alert");
        } else {
            self.notice.remove_css_class("yd-alert");
        }
        self.notice.set_visible(msg.is_some());
    }

    /// Fill the grid for the current tab and query.
    fn populate(&self, keep: bool) {
        let app = app::get();
        let lang = app.lang();
        let tab = self.tab.get();
        self.update_notice(&app);
        let query = self.search.text();
        let mut items = Vec::new();
        let counts = app.store.borrow().sections(&query, lang, |section, entry| {
            if section == tab {
                items.push(entry.clone());
            }
        });
        for (t, count) in self.tabs.iter().zip(counts) {
            t.count.set_text(&count.to_string());
        }
        let old = self.selection.selected();
        let selected = if keep { self.selected() } else { None };
        let pos = selected.as_ref().map_or(0, |entry| {
            items
                .iter()
                .position(|e| e.key == entry.key)
                .map_or(old, |i| i as u32)
        });
        let n = items.len() as u32;
        self.update_rows(&items);
        if n == 0 {
            let (icon_name, msg) = if !query.is_empty() {
                ("search_off", Msg::EmptySearch)
            } else if tab == FAVORITES_TAB {
                (TAB_ICONS[tab], Msg::EmptyFavorites)
            } else if config::is_private() {
                (TAB_ICONS[tab], Msg::EmptyPrivate)
            } else {
                (TAB_ICONS[tab], Msg::EmptyTab)
            };
            self.empty_icon
                .set_icon_name(Some(&format!("yd-{icon_name}-symbolic")));
            self.empty_label.set_text(tr(lang, msg));
            self.stack.set_visible_child_name("empty");
            return;
        }
        self.stack.set_visible_child_name("list");
        let pos = pos.min(n - 1);
        self.selection.set_selected(pos);
        if !keep || pos != old {
            self.grid
                .scroll_to(pos, gtk::ListScrollFlags::NONE, None::<gtk::ScrollInfo>);
        }
    }

    /// Rc snapshots are immutable while visible. Retain matching rows at both
    /// ends, avoiding GTK rebinding and duplicate thumbnail work on insertion.
    fn update_rows(&self, items: &[Rc<Entry>]) {
        let old = self.model.n_items() as usize;
        let new = items.len();
        let same = |i: usize, j: usize| {
            tile::entry_of(self.model.item(i as u32)).is_some_and(|e| Rc::ptr_eq(&e, &items[j]))
        };
        let prefix = (0..old.min(new)).take_while(|&i| same(i, i)).count();
        // At capacity a new capture shifts the surviving rows right and evicts
        // the tail. Neither end matches, but the middle can stay bound.
        if old >= new && new > prefix + 1 && (prefix..new - 1).all(|i| same(i, i + 1)) {
            self.model.splice(
                (new - 1) as u32,
                (old - new + 1) as u32,
                &[] as &[glib::BoxedAnyObject],
            );
            self.model.insert(
                prefix as u32,
                &glib::BoxedAnyObject::new(items[prefix].clone()),
            );
            return;
        }
        let suffix = (0..old.min(new) - prefix)
            .take_while(|&i| same(old - i - 1, new - i - 1))
            .count();
        if prefix + suffix == old && old == new {
            return;
        }
        let changed: Vec<_> = items[prefix..new - suffix]
            .iter()
            .cloned()
            .map(glib::BoxedAnyObject::new)
            .collect();
        self.model
            .splice(prefix as u32, (old - prefix - suffix) as u32, &changed);
    }

    fn selected(&self) -> Option<Rc<Entry>> {
        tile::entry_of(self.selection.selected_item())
    }

    pub fn select(&self, position: u32) {
        self.selection.set_selected(position);
    }

    fn move_by(&self, delta: i64) {
        let n = i64::from(self.model.n_items());
        if n == 0 {
            return;
        }
        let current = i64::from(self.selection.selected()).min(n - 1);
        let next = current + delta;
        if next < 0 || next >= n {
            return;
        }
        self.reveal(next as u32);
    }

    fn reveal(&self, position: u32) {
        self.selection.set_selected(position);
        self.grid.scroll_to(
            position,
            gtk::ListScrollFlags::NONE,
            None::<gtk::ScrollInfo>,
        );
    }

    // -------------------------------------------------------- actions

    pub fn copy(&self, key: &str, mode: CopyMode) {
        if !app::get().copy(key, mode) {
            self.fail();
        }
    }

    pub fn open(&self, key: &str) {
        if !app::get().open(key) {
            self.fail();
        }
    }

    fn copy_number(&self, number: u32) {
        let position = number - 1;
        if let Some(entry) = tile::entry_of(self.model.item(position)) {
            self.reveal(position);
            self.copy(&entry.key, CopyMode::Default);
        }
    }

    pub fn delete(&self, key: &str) {
        self.error.set_visible(false);
        app::get().delete(key);
    }

    fn undo_delete(&self) {
        let Some(key) = app::get().undo_delete() else {
            return;
        };
        let position = (0..self.model.n_items())
            .find(|&i| tile::entry_of(self.model.item(i)).is_some_and(|e| e.key == key));
        if let Some(position) = position {
            self.reveal(position);
        }
    }

    pub fn set_pinned(&self, key: &str, pinned: bool) {
        if !app::get().set_pinned(key, pinned) {
            self.fail();
        }
    }

    /// Item menu for `entry` at (`x`, `y`) in `widget` coordinates, kept
    /// inside the panel.
    pub fn show_menu(
        self: &Rc<Self>,
        entry: &Entry,
        widget: &impl IsA<gtk::Widget>,
        x: f64,
        y: f64,
    ) {
        let point = widget
            .compute_point(&self.root, &gtk::graphene::Point::new(x as f32, y as f32))
            .map_or((x, y), |p| (f64::from(p.x()), f64::from(p.y())));
        let rows = menus::fill_item(self, &self.menu_box, entry);
        let (_, width, _, _) = self.menu_box.measure(gtk::Orientation::Horizontal, -1);
        let (_, height, _, _) = self.menu_box.measure(gtk::Orientation::Vertical, width);
        let max_x = f64::from(self.root.width() - width - 8).max(8.0);
        let max_y = f64::from(self.root.height() - height - 8).max(8.0);
        self.menu_layer.move_(
            &self.menu_box,
            point.0.clamp(8.0, max_x),
            point.1.clamp(8.0, max_y),
        );
        let weak = Rc::downgrade(self);
        for (i, row) in rows.iter().enumerate() {
            let motion = gtk::EventControllerMotion::new();
            let weak = weak.clone();
            motion.connect_enter(move |_, _, _| {
                if let Some(p) = weak.upgrade() {
                    p.highlight_menu_row(i);
                }
            });
            row.add_controller(motion);
        }
        *self.menu_rows.borrow_mut() = rows;
        self.highlight_menu_row(0);
        self.menu_layer.set_visible(true);
    }

    /// Item menu for the selected entry, from the keyboard (Menu, Shift+F10),
    /// at the side of the row's own menu button.
    fn show_menu_for_selected(self: &Rc<Self>) {
        if let Some(entry) = self.selected() {
            let x = if self.lang().rtl() {
                0.0
            } else {
                f64::from(self.stack.width() - 250)
            };
            self.show_menu(&entry, &self.stack, x, 8.0);
        }
    }

    fn menu_open(&self) -> bool {
        self.menu_layer.is_visible()
    }

    fn highlight_menu_row(&self, index: usize) {
        let rows = self.menu_rows.borrow();
        for (i, row) in rows.iter().enumerate() {
            if i == index {
                row.add_css_class("yd-current");
            } else {
                row.remove_css_class("yd-current");
            }
        }
        self.menu_index.set(index);
    }

    pub fn close_menu(&self) {
        if self.menu_layer.get_visible() {
            self.menu_layer.set_visible(false);
            self.menu_rows.borrow_mut().clear();
            self.focus_search();
        }
    }

    pub fn edit_title(&self, key: &str) {
        let app = app::get();
        let Some(entry) = app.store.borrow().get(key).cloned() else {
            return;
        };
        let (lang, naming) = (app.lang(), &self.naming);
        naming.key.replace(key.to_owned());
        naming.save_label.set_text(tr(lang, Msg::Save));
        naming.cancel_label.set_text(tr(lang, Msg::Cancel));
        let hint = tr(lang, Msg::TitleHint);
        naming.text.set_placeholder_text(Some(hint));
        naming.text.set_text(entry.title.as_deref().unwrap_or(""));
        naming.layer.set_visible(true);
        naming.text.grab_focus();
        naming.text.select_region(0, -1);
    }

    fn save_title(&self) {
        let key = self.naming.key.take();
        let title = self.naming.text.text();
        self.close_naming();
        app::get().set_title(&key, &title);
    }

    fn close_naming(&self) {
        // Also while the window is hidden, when nothing in it counts as visible.
        if self.naming.layer.get_visible() {
            self.naming.layer.set_visible(false);
            self.naming.key.take();
            self.naming.text.set_text("");
            self.focus_search();
        }
    }

    // -------------------------------------------------------- preview

    fn preview_open(&self) -> bool {
        self.preview.root.is_visible()
    }

    pub fn close_preview(&self) {
        if let Some(cancel) = self.preview.cancel.take() {
            cancel.cancel();
        }
        self.preview.key.replace(None);
        self.preview.root.set_visible(false);
        self.clear_body();
        self.focus_search();
    }

    fn copy_preview(&self) {
        let key = self.preview.key.borrow().clone();
        if let Some(key) = key {
            self.copy(&key, CopyMode::Default);
        }
    }

    fn clear_body(&self) {
        while let Some(child) = self.preview.body.first_child() {
            self.preview.body.remove(&child);
        }
    }

    fn set_body(&self, widget: &impl IsA<gtk::Widget>) {
        self.clear_body();
        self.preview.body.append(widget);
    }

    fn message(&self, msg: Msg) {
        let label = gtk::Label::new(Some(tr(self.lang(), msg)));
        label.add_css_class("yd-empty-label");
        label.set_vexpand(true);
        self.set_body(&label);
    }

    pub fn open_preview(self: &Rc<Self>, key: &str, qr: bool) {
        let app = app::get();
        let Some(entry) = app.store.borrow().get(key).cloned() else {
            return;
        };
        self.close_menu();
        let cancel = gio::Cancellable::new();
        if let Some(previous) = self.preview.cancel.replace(Some(cancel.clone())) {
            previous.cancel();
        }
        self.preview.key.replace(Some(key.to_owned()));
        self.preview.qr.set(qr);
        self.preview
            .title
            .set_text(tr(app.lang(), if qr { Msg::QrCode } else { Msg::Preview }));
        self.preview.root.set_visible(true);
        self.clear_body();
        let entry = (*entry).clone();
        let dark = app.theme.is_dark();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let body = preview::full(entry, dark, qr, cancel.clone()).await;
            let Some(p) = weak.upgrade() else {
                return;
            };
            if cancel.is_cancelled() {
                return;
            }
            p.show_body(body);
        });
    }

    fn show_body(&self, body: Body) {
        match body {
            Body::Nothing if self.preview.qr.get() => self.message(Msg::QrUnavailable),
            Body::Nothing => self.message(Msg::NoPreview),
            Body::Text(text) => self.set_body(&text_view(Some(&text), None)),
            Body::Markup(markup) => self.set_body(&text_view(None, Some(&markup))),
            Body::Image(texture, caption) => {
                let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
                let picture = gtk::Picture::for_paintable(&texture);
                picture.set_can_shrink(true);
                picture.set_content_fit(gtk::ContentFit::Contain);
                picture.set_vexpand(true);
                if self.preview.qr.get() {
                    picture.set_halign(gtk::Align::Center);
                    picture.add_css_class("yd-qr");
                }
                column.append(&picture);
                if let Some(caption) = caption {
                    let label = gtk::Label::new(Some(&caption));
                    label.add_css_class("yd-path");
                    label.set_wrap(true);
                    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                    label.set_xalign(0.0);
                    column.append(&label);
                }
                self.set_body(&column);
            }
        }
    }

    fn scroll_preview(&self, key: gdk::Key) {
        use gdk::Key;
        let Some(scroller) = self
            .preview
            .body
            .first_child()
            .and_then(|child| child.downcast::<gtk::ScrolledWindow>().ok())
        else {
            return;
        };
        let adjustment = scroller.vadjustment();
        let value = adjustment.value();
        adjustment.set_value(match key {
            Key::Down | Key::KP_Down => value + adjustment.step_increment(),
            Key::Up | Key::KP_Up => value - adjustment.step_increment(),
            Key::Page_Down | Key::KP_Page_Down => value + adjustment.page_increment(),
            Key::Page_Up | Key::KP_Page_Up => value - adjustment.page_increment(),
            Key::Home | Key::KP_Home => adjustment.lower(),
            Key::End | Key::KP_End => adjustment.upper() - adjustment.page_size(),
            _ => return,
        });
    }

    // -------------------------------------------------------- keys

    pub fn key_pressed(
        self: &Rc<Self>,
        key: gdk::Key,
        state: gdk::ModifierType,
        event: Option<&gdk::KeyEvent>,
    ) -> glib::Propagation {
        use gdk::Key;
        let enter = matches!(key, Key::Return | Key::KP_Enter | Key::ISO_Enter);
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        if !matches!(key, Key::Control_L | Key::Control_R) {
            // A popover may get the release of Ctrl.
            self.grid.remove_css_class("yd-numbered");
        }
        if self.popover_open() {
            if key == Key::Escape {
                self.close_popovers();
                return glib::Propagation::Stop;
            }
            return glib::Propagation::Proceed;
        }
        if self.naming.layer.is_visible() {
            match key {
                Key::Escape => self.close_naming(),
                _ if enter => self.save_title(),
                // Keep the focus: nothing below can be used now.
                Key::Tab | Key::KP_Tab | Key::ISO_Left_Tab => {}
                _ => return glib::Propagation::Proceed,
            }
            return glib::Propagation::Stop;
        }
        if self.menu_open() {
            let count = self.menu_rows.borrow().len();
            let index = self.menu_index.get();
            match key {
                Key::Escape => self.close_menu(),
                Key::Down | Key::KP_Down if count > 0 => {
                    self.highlight_menu_row((index + 1) % count)
                }
                Key::Up | Key::KP_Up if count > 0 => {
                    self.highlight_menu_row((index + count - 1) % count)
                }
                _ if enter => {
                    let row = self.menu_rows.borrow().get(index).cloned();
                    if let Some(row) = row {
                        row.emit_clicked();
                    }
                }
                _ => {}
            }
            return glib::Propagation::Stop;
        }
        if self.preview_open() {
            if key == Key::Escape || key == Key::space {
                self.close_preview();
            } else if enter {
                self.copy_preview();
            } else {
                self.scroll_preview(key);
            }
            return glib::Propagation::Stop;
        }
        if matches!(key, Key::Control_L | Key::Control_R) {
            self.grid.add_css_class("yd-numbered");
            return glib::Propagation::Proceed;
        }
        let modifiers = state & gtk::accelerator_get_default_mod_mask();
        let ctrl = gdk::ModifierType::CONTROL_MASK;
        // Also with a layout like Russian or Arabic active, which has no "p".
        let shortcut = |wanted: Key| {
            modifiers == ctrl
                && (key == wanted
                    || event.is_some_and(|e| e.matches(wanted, ctrl) != gdk::KeyMatch::None))
        };
        if shortcut(Key::p) {
            let pause = (!config::is_private()).then_some(Pause::Open);
            app::get().pause(pause);
            return glib::Propagation::Stop;
        }
        if shortcut(Key::comma) {
            self.settings_button.popup();
            return glib::Propagation::Stop;
        }
        if shortcut(Key::r) {
            self.retention_button.popup();
            return glib::Propagation::Stop;
        }
        if shortcut(Key::z) && app::get().store.borrow().can_undo() {
            self.undo_delete();
            return glib::Propagation::Stop;
        }
        if modifiers == ctrl
            && let Some(number) = number(key, event)
        {
            self.copy_number(number);
            return glib::Propagation::Stop;
        }
        if modifiers == (ctrl | gdk::ModifierType::SHIFT_MASK) && key == Key::BackSpace {
            self.clear_button.popup();
            return glib::Propagation::Stop;
        }
        if !(modifiers - gdk::ModifierType::SHIFT_MASK).is_empty() {
            return glib::Propagation::Proceed;
        }
        let images = self.tab.get() == IMAGES_TAB;
        let step = i64::from(self.grid.max_columns());
        let forward = if self.lang().rtl() { -1 } else { 1 };
        match key {
            Key::Escape if !self.marked.borrow().is_empty() => self.clear_marks(),
            Key::Escape => app::get().hide(),
            Key::Menu => self.show_menu_for_selected(),
            Key::F10 if shift => self.show_menu_for_selected(),
            Key::Tab | Key::KP_Tab if !shift => self.switch_tab(self.tab.get() + 1),
            Key::Tab | Key::KP_Tab | Key::ISO_Left_Tab => {
                self.switch_tab(self.tab.get() + TABS.len() - 1)
            }
            Key::Down | Key::KP_Down => self.move_by(step),
            Key::Up | Key::KP_Up => self.move_by(-step),
            Key::Left | Key::KP_Left if images && self.search.text().is_empty() => {
                self.move_by(-forward)
            }
            Key::Right | Key::KP_Right if images && self.search.text().is_empty() => {
                self.move_by(forward)
            }
            _ if enter && shift => {
                if let Some(entry) = self.selected()
                    && self.toggle_mark(&entry)
                {
                    self.move_by(step);
                }
            }
            _ if enter && !self.marked.borrow().is_empty() => self.copy_marked(),
            _ if enter => {
                if let Some(entry) = self.selected() {
                    self.copy(&entry.key, CopyMode::Default);
                }
            }
            Key::Delete | Key::KP_Delete if !shift => {
                let repeating = self.delete_down.replace(true);
                if !self.search.text().is_empty() {
                    return glib::Propagation::Proceed;
                }
                if !repeating && let Some(entry) = self.selected() {
                    self.delete(&entry.key);
                }
            }
            Key::space if !shift && self.search.text().is_empty() => {
                if let Some(entry) = self.selected() {
                    self.open_preview(&entry.key, false);
                }
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    pub fn key_released(&self, key: gdk::Key) {
        match key {
            gdk::Key::Delete | gdk::Key::KP_Delete => self.delete_down.set(false),
            gdk::Key::Control_L | gdk::Key::Control_R => self.grid.remove_css_class("yd-numbered"),
            _ => {}
        }
    }
}

// Pango's word fallback repeatedly measures unbreakable tokens in minified code.
fn text_view(text: Option<&str>, markup: Option<&str>) -> gtk::ScrolledWindow {
    let view = gtk::TextView::new();
    view.set_editable(false);
    view.set_cursor_visible(false);
    view.set_can_focus(false);
    view.set_focusable(false);
    view.set_wrap_mode(if markup.is_some() {
        gtk::WrapMode::Char
    } else {
        gtk::WrapMode::WordChar
    });
    let buffer = view.buffer();
    if let Some(text) = text {
        buffer.set_text(text);
    }
    if let Some(markup) = markup {
        view.set_monospace(true);
        view.set_direction(gtk::TextDirection::Ltr);
        let mut start = buffer.start_iter();
        buffer.insert_markup(&mut start, markup);
    }
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroller.set_vexpand(true);
    scroller.set_child(Some(&view));
    scroller
}
