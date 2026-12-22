//! Primary-instance state, commands and history operations.

mod backup;
mod keys;

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::actions::{self, CopyMode};
use crate::backend::Backend;
use crate::capture;
use crate::config::{self, Pause, Settings, ThemeMode};
use crate::i18n::{self, Lang};
use crate::store::{self, Content, Entry, Store};
use crate::theme::Theme;
use crate::transform;
use crate::ui::Ui;
use keys::Keys;

/// How long a deletion can be undone while the panel stays open.
const UNDO_SECONDS: u32 = 10;

pub struct App {
    pub gtk: gtk::Application,
    pub backend: Backend,
    pub store: RefCell<Store>,
    settings: RefCell<Settings>,
    lang: Cell<Lang>,
    fingerprint: Cell<config::Fingerprint>,
    prune_timer: RefCell<Option<glib::SourceId>>,
    pending: RefCell<Option<gio::Cancellable>>,
    saving: Cell<bool>,
    pub theme: Rc<Theme>,
    ui: RefCell<Option<Rc<Ui>>>,
    keys: Keys,
    /// Number and key of the last recorded copy.
    last_copy: RefCell<Option<(u64, String)>>,
    /// Number of the change that left the clipboard without an owner.
    closed: Cell<u64>,
    /// Ends the time to undo a deletion.
    undo_timer: RefCell<Option<glib::SourceId>>,
    /// Ends a pause that lasts for a while.
    pause_timer: RefCell<Option<glib::SourceId>>,
    _hold: gio::ApplicationHoldGuard,
}

thread_local! {
    static APP: OnceCell<Rc<App>> = const { OnceCell::new() };
}

pub fn get() -> Rc<App> {
    try_get().expect("yadigar app started")
}

fn try_get() -> Option<Rc<App>> {
    APP.with(|a| a.get().cloned())
}

pub fn startup(gtk_app: &gtk::Application, backend: Backend) {
    // Do this before reading any clipboard data, including saved favorites.
    if let Err(e) =
        rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)
    {
        eprintln!("yadigar: could not disable core dumps: {e}");
    }
    gio::resources_register_include!("yadigar.gresource").expect("bundled resources");
    let display = gdk::Display::default().expect("display");
    gtk::IconTheme::for_display(&display).add_resource_path("/io/github/alper_han/yadigar/icons");

    let settings = config::load();
    let theme = Theme::new(&display);
    theme.apply(&settings);
    theme.set_on_change(|| {
        if let Some(app) = try_get()
            && let Some(ui) = app.ui.borrow().as_ref()
        {
            ui.theme_changed();
        }
    });
    let app = Rc::new(App {
        gtk: gtk_app.clone(),
        backend,
        store: RefCell::new(Store::load(
            config::data_dir(),
            config::key_file(),
            settings.session_only,
        )),
        keys: Keys::default(),
        pending: RefCell::default(),
        saving: Cell::new(false),
        lang: Cell::new(language(&settings)),
        fingerprint: Cell::new(config::fingerprint(&settings)),
        settings: RefCell::new(settings),
        theme,
        ui: RefCell::new(None),
        _hold: gtk_app.hold(),
        prune_timer: RefCell::default(),
        last_copy: RefCell::default(),
        closed: Cell::new(0),
        undo_timer: RefCell::default(),
        pause_timer: RefCell::default(),
    });
    APP.with(|a| {
        let _ = a.set(app.clone());
    });
    // Favorites are written in the background. Finish them also when systemd
    // or the session ends the program.
    glib_unix::unix_signal_add_local_once(rustix::process::Signal::TERM.as_raw(), || {
        get().gtk.quit()
    });
    gtk_app.connect_shutdown(|_| get().store.borrow_mut().flush());
    app.start_keys();

    // A pause may be older than this process.
    match config::pause() {
        // Over. When its file cannot be removed, nothing is recorded.
        None => drop(config::set_private(None)),
        Some(Pause::Next) if backend == Backend::FocusOnly => {
            drop(config::set_private(Some(Pause::Open)));
        }
        Some(_) => app.follow_pause(),
    }
    match backend {
        Backend::Wayland(proto) => capture::wayland::start(proto),
        Backend::X11 | Backend::FocusOnly => capture::gdk::start(&display, backend),
    }
}

/// The chosen language. Also sets the direction of existing and new widgets.
fn language(settings: &Settings) -> Lang {
    let lang = i18n::detect(settings.language, &glib::language_names());
    gtk::Widget::set_default_direction(if lang.rtl() {
        gtk::TextDirection::Rtl
    } else {
        gtk::TextDirection::Ltr
    });
    lang
}

/// New item from a monitor (main thread).
pub fn on_captured(entry: Entry, copy: u64) {
    let Some(app) = try_get() else {
        return;
    };
    app.cancel_pending();
    // A large copy may arrive after a later small one.
    let last = app.last_copy.borrow().as_ref().map_or(0, |(last, _)| *last);
    if copy >= last {
        app.last_copy.replace(Some((copy, entry.key.clone())));
    }
    app.store.borrow_mut().ingest(entry);
    app.favorites_changed();
    app.keep_copy();
}

/// The clipboard has no owner since change number `copy` (main thread).
pub fn on_closed(copy: u64) {
    if let Some(app) = try_get() {
        app.closed.set(copy);
        app.keep_copy();
    }
}

/// Whether the latest change is the loss of the last recorded copy's owner.
fn restores(closed: u64, last: u64, current: u64) -> bool {
    closed == last + 1 && closed == current
}

impl App {
    pub fn lang(&self) -> Lang {
        self.lang.get()
    }

    pub fn star_label(&self) -> i18n::Msg {
        if self.settings.borrow().session_only {
            i18n::Msg::StarSession
        } else {
            i18n::Msg::StarDisk
        }
    }

    pub fn settings(&self) -> Settings {
        self.settings.borrow().clone()
    }

    pub fn keeps_clipboard(&self) -> bool {
        self.settings.borrow().keep_clipboard
    }

    /// The last recorded copy, if its application closed and took it along.
    fn lost_copy(&self) -> Option<Rc<Entry>> {
        let last = self.last_copy.borrow();
        let (copy, key) = last.as_ref()?;
        (self.keeps_clipboard() && restores(self.closed.get(), *copy, capture::current_copy()))
            .then(|| self.store.borrow().get(key).cloned())?
    }

    /// Offer a lost copy again. Its end may be known before its content is.
    fn keep_copy(self: &Rc<Self>) {
        let Some(entry) = self.lost_copy() else {
            return;
        };
        if let Some(content) = entry.resident() {
            actions::keep(&entry, content, self.backend);
            return;
        }
        let app = self.clone();
        glib::spawn_future_local(async move {
            let work = (*entry).clone();
            let content = gio::spawn_blocking(move || work.content()).await;
            if let Ok(Ok(content)) = content
                && app.lost_copy().is_some_and(|lost| lost.key == entry.key)
            {
                actions::keep(&entry, &content, app.backend);
            }
        });
    }

    fn prune(&self) -> bool {
        let retention = self.settings.borrow().retention;
        let mut timer = self.prune_timer.borrow_mut();
        let mut store = self.store.borrow_mut();
        let changed = retention != 0 && store.prune(capture::now_ms(), retention);
        if retention == 0 || !store.has_session_items() {
            if let Some(source) = timer.take() {
                source.remove();
            }
        } else if timer.is_none() {
            // Keep a bounded delay after suspend or a wall-clock change.
            *timer = Some(glib::timeout_add_seconds_local(30, || {
                let app = get();
                if app.prune() {
                    app.refresh();
                }
                glib::ControlFlow::Continue
            }));
        }
        changed
    }

    /// Redraw the panel if it exists.
    pub fn refresh(&self) {
        if let Some(ui) = self.ui.borrow().as_ref() {
            ui.refresh();
        }
    }

    fn ui(&self) -> Rc<Ui> {
        self.ui
            .borrow_mut()
            .get_or_insert_with(|| Ui::new(&self.gtk, self.backend))
            .clone()
    }

    fn visible(&self) -> bool {
        self.ui.borrow().as_ref().is_some_and(|ui| ui.is_visible())
    }

    /// Re-read config/state/theme files if any changed.
    fn reload_if_changed(&self) {
        let fresh = config::fingerprint(&self.settings.borrow());
        if fresh == self.fingerprint.get() {
            return;
        }
        let settings = config::load();
        self.apply_session_only(settings.session_only);
        self.fingerprint.set(config::fingerprint(&settings));
        self.lang.set(language(&settings));
        self.theme.apply(&settings);
        *self.settings.borrow_mut() = settings;
    }

    fn apply_session_only(&self, on: bool) {
        if self.settings.borrow().session_only == on {
            return;
        }
        self.settings.borrow_mut().session_only = on;
        self.store.borrow_mut().set_session_only(on);
        get().start_keys();
    }

    pub fn show(&self) {
        self.reload_if_changed();
        self.prune();
        get().recheck_keys();
        let ui = self.ui();
        ui.show();
        self.report_failure();
    }

    pub fn hide(&self) {
        if let Some(ui) = self.ui.borrow().as_ref() {
            ui.hide();
        }
    }

    pub fn toggle(&self) {
        if self.visible() {
            self.hide();
        } else {
            self.show();
        }
    }

    fn fail(&self) {
        if let Some(ui) = self.ui.borrow().as_ref() {
            ui.fail();
        }
    }

    fn update_setting(&self, key: &str, value: &str, apply: impl FnOnce(&mut Settings)) {
        apply(&mut self.settings.borrow_mut());
        self.save_setting(key, value);
    }

    fn save_setting(&self, key: &str, value: &str) -> bool {
        if let Err(e) = config::save_state(key, value) {
            eprintln!("yadigar: could not save {key}: {e}");
            self.fail();
            return false;
        }
        // Saving a tab must not acknowledge a pending external config/theme update.
        let mut previous = self.fingerprint.get();
        previous[1] = config::state_fingerprint();
        self.fingerprint.set(previous);
        true
    }

    pub fn set_tab(&self, tab: u32) {
        if self.settings.borrow().tab != tab {
            self.update_setting("tab", &tab.to_string(), |s| s.tab = tab);
        }
    }

    pub fn set_retention(&self, minutes: u32) {
        self.update_setting("retention", &minutes.to_string(), |s| s.retention = minutes);
        self.prune();
        self.refresh();
    }

    pub fn set_language(&self, code: &'static str) {
        self.update_setting("language", code, |s| s.language = code);
        self.lang.set(language(&self.settings()));
        if let Some(ui) = self.ui.borrow().as_ref() {
            ui.relabel();
        }
    }

    pub fn set_theme(&self, mode: ThemeMode) {
        self.update_setting("theme", mode.key(), |s| s.theme = mode);
        self.theme.apply(&self.settings());
    }

    pub fn set_keep_clipboard(&self, on: bool) {
        let value = if on { "on" } else { "off" };
        self.update_setting("keep_clipboard", value, |s| s.keep_clipboard = on);
    }

    pub fn set_session_only(&self, on: bool) {
        if self.settings.borrow().force_session || self.settings.borrow().session_only == on {
            return;
        }
        let mode = if on { "session" } else { "disk" };
        if !self.save_setting("favorites", mode) {
            return;
        }
        self.cancel_pending();
        self.apply_session_only(on);
        self.prune();
        self.refresh();
    }

    fn set_private(&self, pause: Option<Pause>) -> bool {
        self.cancel_pending();
        let ok = config::set_private(pause).is_ok();
        capture::invalidate();
        self.follow_pause();
        self.refresh();
        ok
    }

    /// Pause or resume recording from the panel.
    pub fn pause(&self, pause: Option<Pause>) {
        if !self.set_private(pause) {
            self.fail();
        }
    }

    /// End the current pause in time, or with the next copy.
    fn follow_pause(&self) {
        let pause = config::pause();
        let timer = match pause {
            Some(Pause::Until(end)) => {
                let left = end.saturating_sub(glib::monotonic_time()).max(0);
                let left = std::time::Duration::from_micros(left as u64);
                Some(glib::timeout_add_local_once(left, || {
                    let app = get();
                    app.pause_timer.take();
                    app.set_private(None);
                }))
            }
            _ => None,
        };
        if let Some(previous) = self.pause_timer.replace(timer) {
            previous.remove();
        }
        capture::skip_next(pause == Some(Pause::Next));
    }

    /// The copy to skip has come, unless the pause changed meanwhile.
    pub fn skipped(&self) {
        if config::pause() == Some(Pause::Next) {
            self.set_private(None);
        }
    }

    pub fn clear(&self) {
        self.cancel_pending();
        capture::invalidate();
        self.store.borrow_mut().clear_unpinned();
        self.prune();
        self.refresh();
    }

    pub fn cancel_pending(&self) {
        if let Some(cancel) = self.pending.take() {
            cancel.cancel();
        }
    }

    /// Small items stay synchronous. A late read must never overwrite a
    /// newer clipboard, or launch a handler after the user dismissed the panel.
    fn with_entry<T: Send + 'static>(
        self: &Rc<Self>,
        key: &str,
        ready: impl FnOnce(&Entry) -> Option<T>,
        load: impl FnOnce(&Entry) -> std::io::Result<T> + Send + 'static,
        action: impl FnOnce(&App, &Entry, T) -> bool + 'static,
    ) -> bool {
        let Some(entry) = self.store.borrow().get(key).cloned() else {
            return false;
        };
        if let Some(loaded) = ready(&entry) {
            self.cancel_pending();
            return action(self, &entry, loaded);
        }
        let work = (*entry).clone();
        self.in_background(
            move || load(&work),
            move |app, loaded| {
                app.store.borrow().get(&entry.key).is_none()
                    || loaded.is_some_and(|loaded| action(app, &entry, loaded))
            },
        );
        true
    }

    /// Load on a worker, then act unless something else was asked meanwhile.
    fn in_background<T: Send + 'static>(
        self: &Rc<Self>,
        load: impl FnOnce() -> std::io::Result<T> + Send + 'static,
        action: impl FnOnce(&Rc<App>, Option<T>) -> bool + 'static,
    ) {
        self.cancel_pending();
        let cancel = gio::Cancellable::new();
        self.pending.replace(Some(cancel.clone()));
        let app = self.clone();
        glib::spawn_future_local(async move {
            let worker = cancel.clone();
            let result = gio::spawn_blocking(move || {
                if worker.is_cancelled() {
                    None
                } else {
                    load().ok()
                }
            })
            .await;
            if cancel.is_cancelled() {
                return;
            }
            app.pending.take();
            if app.visible() && !action(&app, result.ok().flatten()) {
                app.ui().fail();
            }
        });
    }

    fn with_content(
        self: &Rc<Self>,
        key: &str,
        action: impl FnOnce(&App, &Entry, Content) -> bool + 'static,
    ) -> bool {
        self.with_entry(key, |e| e.resident().cloned(), Entry::content, action)
    }

    pub fn copy(self: &Rc<Self>, key: &str, mode: CopyMode) -> bool {
        if mode.transforms() {
            return self.with_entry(
                key,
                |_| None,
                move |entry| {
                    let text = transform::apply(entry, &entry.content()?, mode);
                    let text = text.ok_or(std::io::ErrorKind::InvalidData)?;
                    Ok(glib::Bytes::from_owned(text))
                },
                |app, entry, text| actions::copy_text(&text) && app.copied(entry),
            );
        }
        self.with_content(key, move |app, entry, content| {
            actions::copy(entry, &content, mode) && app.copied(entry)
        })
    }

    /// Copy several items as one, which becomes a new item.
    pub fn copy_together(self: &Rc<Self>, keys: &[String]) -> bool {
        let store = self.store.borrow();
        let entries: Option<Vec<_>> = keys
            .iter()
            .map(|key| store.get(key).map(|entry| (**entry).clone()))
            .collect();
        drop(store);
        let Some(entries) = entries else {
            return false;
        };
        let now = capture::now_ms();
        self.in_background(
            move || store::join(&entries, now),
            |app, joined| {
                let Some((entry, content)) = joined else {
                    return false;
                };
                if !actions::copy(&entry, &content, CopyMode::Default) {
                    return false;
                }
                // Our own copies are not captured.
                if !config::is_private() {
                    app.store.borrow_mut().ingest(entry);
                }
                app.hide();
                app.favorites_changed();
                true
            },
        );
        true
    }

    fn copied(&self, entry: &Entry) -> bool {
        self.store.borrow_mut().touch(&entry.key, capture::now_ms());
        self.hide();
        true
    }

    pub fn open(self: &Rc<Self>, key: &str) -> bool {
        self.with_content(key, |app, entry, content| {
            let opened = actions::open(entry, &content);
            if opened {
                app.hide();
            }
            opened
        })
    }

    /// Delete an item. It can return for a while, but only in this panel.
    pub fn delete(self: &Rc<Self>, key: &str) {
        self.store.borrow_mut().delete(key);
        self.favorites_changed();
        let timer = glib::timeout_add_seconds_local_once(UNDO_SECONDS, || {
            let app = get();
            app.undo_timer.take();
            app.forget_deleted();
        });
        if let Some(previous) = self.undo_timer.replace(Some(timer)) {
            previous.remove();
        }
    }

    /// Bring back the item deleted last, and return its key.
    pub fn undo_delete(self: &Rc<Self>) -> Option<String> {
        let key = self.store.borrow_mut().undo_delete()?;
        self.favorites_changed();
        Some(key)
    }

    pub fn forget_deleted(self: &Rc<Self>) {
        if let Some(timer) = self.undo_timer.take() {
            timer.remove();
        }
        let forgotten = self.store.borrow_mut().forget_deleted();
        if forgotten {
            self.favorites_changed();
        }
    }

    pub fn set_pinned(self: &Rc<Self>, key: &str, pinned: bool) -> bool {
        if !pinned {
            return self.with_entry(
                key,
                Entry::in_memory,
                Entry::reload,
                |app, entry, source| {
                    app.store.borrow_mut().unpin(&entry.key, source);
                    get().favorites_changed();
                    true
                },
            );
        }
        let ok = self.store.borrow_mut().pin(key).is_ok();
        self.favorites_changed();
        ok
    }

    pub fn set_title(self: &Rc<Self>, key: &str, title: &str) {
        self.store.borrow_mut().set_title(key, title);
        self.favorites_changed();
    }

    /// Show a change at once and save it in the background.
    fn favorites_changed(self: &Rc<Self>) {
        self.prune();
        self.refresh();
        if self.saving.replace(true) {
            return;
        }
        let app = self.clone();
        glib::spawn_future_local(async move {
            loop {
                let job = app.store.borrow().save();
                let idle = job.is_none();
                if let Some(job) = job {
                    let _ = job.await;
                }
                let changed = app.store.borrow_mut().settle();
                if changed {
                    app.prune();
                    app.refresh();
                }
                if app.visible() {
                    app.report_failure();
                }
                if idle && !changed {
                    break;
                }
            }
            app.saving.set(false);
        });
    }

    /// Tell about a change of favorites that was undone, once the panel is open.
    fn report_failure(&self) {
        if self.store.borrow_mut().take_failure() {
            self.ui().fail();
        }
    }

    pub fn status(&self) -> String {
        let counts = self.store.borrow().counts();
        let capture = if capture::wayland::failed() {
            "unavailable"
        } else {
            self.backend.capture_name()
        };
        let shell = if crate::ui::uses_layer_shell(self.backend) {
            "layer"
        } else {
            "window"
        };
        format!(
            "capture={} shell={shell} private={} retention={} texts={} images={} links={} files={} favorites={} protection={}",
            capture,
            if config::is_private() { "on" } else { "off" },
            self.settings.borrow().retention,
            counts[0],
            counts[1],
            counts[2],
            counts[3],
            counts[4],
            self.protection().name(),
        )
    }
}

/// Run one command line in the primary instance.
pub fn command(command: crate::Command, line: &gio::ApplicationCommandLine) -> glib::ExitCode {
    use crate::Command;
    let app = get();
    match command {
        Command::Toggle => app.toggle(),
        Command::Show => app.show(),
        Command::Hide => app.hide(),
        Command::Daemon if line.is_remote() => {
            line.printerr_literal("yadigar: another instance won the startup race\n");
            return glib::ExitCode::from(3);
        }
        Command::Daemon => {}
        // These desktops tell about the same copy whenever the panel opens.
        Command::Private(crate::Private::Next) if app.backend == Backend::FocusOnly => {
            line.printerr_literal(
                "yadigar: this desktop does not tell about new copies in the background\n",
            );
            return glib::ExitCode::FAILURE;
        }
        Command::Private(private) => {
            if !app.set_private(private.pause()) {
                line.printerr_literal("yadigar: could not change private mode\n");
                return glib::ExitCode::FAILURE;
            }
        }
        Command::Backup | Command::Restore => {
            let path = line.arguments().get(2).map(std::path::PathBuf::from);
            match path.filter(|path| path.is_absolute()) {
                Some(path) => app.run_backup(command == Command::Restore, path, line),
                None => return glib::ExitCode::from(2),
            }
        }
        Command::Clear => app.clear(),
        Command::Status => line.print_literal(&format!("{}\n", app.status())),
        Command::Quit => {
            app.hide();
            app.gtk.quit();
        }
    }
    glib::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_recorded_copy_returns() {
        assert!(restores(5, 4, 5));
        // A secret, or a copy in private mode, came after the recorded one.
        assert!(!restores(6, 4, 6));
        // Another application copied something meanwhile.
        assert!(!restores(5, 4, 6));
        // The owner is still there.
        assert!(!restores(3, 4, 4));
    }
}
