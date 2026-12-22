//! Menus: the in-panel item menu and the header popovers (pause, retention,
//! clear, settings).

use std::rc::Rc;

use gtk::prelude::*;

use super::icon;
use super::panel::Panel;
use crate::actions::CopyMode;
use crate::app;
use crate::backend::Backend;
use crate::classify::Kind;
use crate::config::{Pause, ThemeMode};
use crate::i18n::{Lang, Msg, RETENTION, tr};
use crate::store::Entry;

fn row(
    close: impl Fn() + 'static,
    icon_name: &str,
    text: &str,
    action: impl Fn() + 'static,
) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 11);
    content.append(&icon(icon_name, 19));
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    content.append(&label);
    let button = gtk::Button::new();
    button.set_child(Some(&content));
    button.connect_clicked(move |_| {
        close();
        action();
    });
    button
}

fn popdown(popover: &gtk::Popover) -> impl Fn() + 'static {
    let popover = popover.downgrade();
    move || {
        if let Some(p) = popover.upgrade() {
            p.popdown();
        }
    }
}

fn heading(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("yd-menu-heading");
    label.set_xalign(0.0);
    label
}

fn column(popover: &gtk::Popover) -> gtk::Box {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.set_size_request(218, -1);
    popover.set_child(Some(&column));
    column
}

type ItemAction = fn(&Rc<Panel>, &str);

/// Item menu rows for `entry`, appended to `column`; returns the rows in order.
pub fn fill_item(panel: &Rc<Panel>, column: &gtk::Box, entry: &Entry) -> Vec<gtk::Button> {
    while let Some(child) = column.first_child() {
        column.remove(&child);
    }
    let lang = app::get().lang();
    let kind = entry.summary.kind;
    let mut actions: Vec<(&str, Msg, ItemAction)> = vec![
        ("content_copy", Msg::Copy, |p, k| {
            p.copy(k, CopyMode::Default)
        }),
        ("visibility", Msg::MenuPreview, |p, k| {
            p.open_preview(k, false)
        }),
    ];
    if entry.summary.html {
        actions.push(("html", Msg::MenuFormatted, |p, k| {
            p.copy(k, CopyMode::Formatted)
        }));
    }
    for mode in entry.copy_modes() {
        match mode {
            CopyMode::Clean => {
                actions.push(("link", Msg::MenuClean, |p, k| p.copy(k, CopyMode::Clean)))
            }
            CopyMode::OneLine => actions.push(("notes", Msg::MenuOneLine, |p, k| {
                p.copy(k, CopyMode::OneLine)
            })),
            CopyMode::Json => {
                actions.push(("code", Msg::MenuJson, |p, k| p.copy(k, CopyMode::Json)))
            }
            _ => {}
        }
    }
    match kind {
        Kind::Url if entry.summary.target.is_some() => {
            actions.push(("open_in_new", Msg::MenuBrowser, |p, k| p.open(k)))
        }
        Kind::Email if entry.summary.target.is_some() => {
            actions.push(("open_in_new", Msg::MenuMail, |p, k| p.open(k)))
        }
        _ => {}
    }
    if kind.is_file() {
        actions.push(("folder_open", Msg::MenuLocation, |p, k| p.open(k)));
        actions.push(("link", Msg::MenuPath, |p, k| p.copy(k, CopyMode::Path)));
    } else if kind != Kind::Image {
        actions.push(("qr_code", Msg::MenuQr, |p, k| p.open_preview(k, true)));
    }
    if entry.pinned {
        actions.push(("star", Msg::MenuUnpin, |p, k| p.set_pinned(k, false)));
        actions.push(("edit", Msg::MenuTitle, |p, k| p.edit_title(k)));
    } else {
        actions.push(("star", app::get().star_label(), |p, k| {
            p.set_pinned(k, true)
        }));
    }
    actions.push(("delete", Msg::Delete, |p, k| p.delete(k)));

    actions
        .into_iter()
        .map(|(icon_name, msg, action)| {
            let close = Rc::downgrade(panel);
            let run = Rc::downgrade(panel);
            let key = entry.key.clone();
            let button = row(
                move || {
                    if let Some(p) = close.upgrade() {
                        p.close_menu();
                    }
                },
                icon_name,
                tr(lang, msg),
                move || {
                    if let Some(p) = run.upgrade() {
                        action(&p, &key);
                    }
                },
            );
            button.set_focusable(false);
            column.append(&button);
            button
        })
        .collect()
}

/// Icon, text, and the pause as of the click.
type PauseRow = (&'static str, Msg, fn() -> Pause);

pub fn fill_pause(popover: &gtk::Popover) {
    let app = app::get();
    let lang = app.lang();
    let column = column(popover);
    column.append(&heading(tr(lang, Msg::PauseHeading)));
    let choices: [PauseRow; 5] = [
        ("visibility_off", Msg::PauseOpen, || Pause::Open),
        ("timer", Msg::Pause5, || Pause::minutes(5)),
        ("timer", Msg::RetLong15, || Pause::minutes(15)),
        ("timer", Msg::RetLong60, || Pause::minutes(60)),
        ("content_copy", Msg::PauseNext, || Pause::Next),
    ];
    for (icon_name, msg, pause) in choices {
        // There, the next copy cannot be told from the last one.
        if msg == Msg::PauseNext && app.backend == Backend::FocusOnly {
            continue;
        }
        column.append(&row(
            popdown(popover),
            icon_name,
            tr(lang, msg),
            move || app::get().pause(Some(pause())),
        ));
    }
}

pub fn fill_retention(popover: &gtk::Popover) {
    let app = app::get();
    let lang = app.lang();
    let current = app.settings().retention;
    let column = column(popover);
    for (minutes, _, long) in RETENTION {
        let icon_name = if minutes == current { "check" } else { "timer" };
        column.append(&row(
            popdown(popover),
            icon_name,
            tr(lang, long),
            move || app::get().set_retention(minutes),
        ));
    }
}

pub fn fill_clear(popover: &gtk::Popover) {
    let lang = app::get().lang();
    let column = column(popover);
    column.append(&row(
        popdown(popover),
        "close",
        tr(lang, Msg::Cancel),
        || {},
    ));
    column.append(&row(
        popdown(popover),
        "delete_sweep",
        tr(lang, Msg::ClearConfirm),
        || app::get().clear(),
    ));
}

pub fn fill_settings(popover: &gtk::Popover) {
    let app = app::get();
    let lang = app.lang();
    let settings = app.settings();
    let column = column(popover);
    // GTK does not count the scrollbar in the width of the menu.
    column.set_margin_end(14);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .overlay_scrolling(false)
        .propagate_natural_width(true)
        .propagate_natural_height(true)
        .max_content_height(440)
        .build();
    popover.set_child(Some(&scroll));
    scroll.set_child(Some(&column));
    column.append(&heading(tr(lang, Msg::Theme)));
    for (mode, msg) in [
        (ThemeMode::System, Msg::System),
        (ThemeMode::Dark, Msg::Dark),
        (ThemeMode::Light, Msg::Light),
    ] {
        let icon_name = if settings.theme == mode {
            "check"
        } else {
            "palette"
        };
        column.append(&row(
            popdown(popover),
            icon_name,
            tr(lang, msg),
            move || app::get().set_theme(mode),
        ));
    }
    column.append(&heading(tr(lang, Msg::TabFavorites)));
    for (session, msg) in [(true, Msg::SessionOnly), (false, Msg::LocalDisk)] {
        if !session && settings.force_session {
            continue;
        }
        let icon = if settings.session_only == session {
            "check"
        } else {
            "star"
        };
        column.append(&row(popdown(popover), icon, tr(lang, msg), move || {
            app::get().set_session_only(session)
        }));
    }
    if app.backend != Backend::FocusOnly {
        column.append(&heading(tr(lang, Msg::KeepHeading)));
        for (keep, msg) in [(true, Msg::KeepOn), (false, Msg::KeepOff)] {
            let icon = if settings.keep_clipboard == keep {
                "check"
            } else {
                "content_paste"
            };
            column.append(&row(popdown(popover), icon, tr(lang, msg), move || {
                app::get().set_keep_clipboard(keep)
            }));
        }
    }
    column.append(&heading(tr(lang, Msg::Language)));
    let languages = Lang::ALL.iter().map(|l| (l.code(), l.name()));
    for (code, name) in std::iter::once(("system", tr(lang, Msg::System))).chain(languages) {
        let icon_name = if settings.language == code {
            "check"
        } else {
            "notes"
        };
        column.append(&row(popdown(popover), icon_name, name, move || {
            app::get().set_language(code)
        }));
    }
}
