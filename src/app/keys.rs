//! Finds the keyring's key for saved favorites, and follows the keyring.

use std::cell::{Cell, RefCell};
use std::io;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use super::{App, get};
use crate::i18n::Msg;
use crate::keyring::{self, Client, Lookup, Unavailable};
use crate::store::{Loaded, load_vault};
use crate::vault::{self, Keeper};

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum KeyState {
    #[default]
    Pending,
    Ready,
    Unavailable(Unavailable),
}

/// The search for the keyring's key. One check runs at a time.
#[derive(Default)]
pub(super) struct Keys {
    state: Cell<KeyState>,
    busy: Cell<bool>,
    again: Cell<bool>,
    watches: RefCell<Vec<gio::SignalSubscription>>,
}

enum KeyResult {
    Unchanged,
    Opened(Loaded),
    Broken(io::Error),
    Unavailable(Unavailable),
}

/// How favorites starred now are protected.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Protection {
    Session,
    Pending,
    Keyring,
    /// A key file, because there is no keyring.
    Basic,
    /// A key file, because the keyring is locked or declined.
    Locked,
    /// Like `Locked`, and some favorites wait for the keyring.
    Hidden,
    /// Saved favorites exist, but their key or index is missing or damaged.
    Lost,
}

impl Protection {
    pub fn name(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Pending => "pending",
            Self::Keyring => "keyring",
            Self::Basic => "basic",
            Self::Locked => "locked",
            Self::Hidden => "hidden",
            Self::Lost => "lost",
        }
    }

    pub fn notice(self) -> Option<Msg> {
        match self {
            Self::Session | Self::Pending | Self::Keyring => None,
            Self::Basic => Some(Msg::KeyAbsent),
            Self::Locked => Some(Msg::KeyLocked),
            Self::Hidden => Some(Msg::KeyHidden),
            Self::Lost => Some(Msg::KeyLost),
        }
    }
}

/// Open the keyring's vault with the first key that fits. Runs on a worker.
fn open_vault(dir: PathBuf, keys: Vec<Vec<u8>>, any_locked: bool) -> KeyResult {
    let mut error = io::ErrorKind::NotFound.into();
    for key in keys {
        match load_vault(&dir, Keeper::Keyring, &key) {
            Ok(loaded) => return KeyResult::Opened(loaded),
            Err(e) => error = e,
        }
    }
    if any_locked {
        KeyResult::Unavailable(Unavailable::Locked)
    } else {
        KeyResult::Broken(error)
    }
}

impl App {
    /// Look for a keyring, and follow it from now on.
    pub(super) fn start_keys(self: &Rc<Self>) {
        if self.settings.borrow().session_only {
            return;
        }
        self.keys.state.set(KeyState::Pending);
        let Some(connection) = self.gtk.dbus_connection() else {
            let absent = KeyState::Unavailable(Unavailable::Absent);
            self.keys.state.set(absent);
            return;
        };
        if self.keys.watches.borrow().is_empty() {
            // Never unwatched: the primary instance follows the bus until it quits.
            gio::bus_watch_name_on_connection(
                &connection,
                keyring::NAME,
                gio::BusNameWatcherFlags::NONE,
                |_, _, _| get().check_keys(false),
                |_, _| get().check_keys(false),
            );
            *self.keys.watches.borrow_mut() = [
                (keyring::SERVICE, None),
                ("org.freedesktop.DBus.Properties", Some("PropertiesChanged")),
            ]
            .map(|(interface, signal)| {
                connection.subscribe_to_signal(
                    Some(keyring::NAME),
                    Some(interface),
                    signal,
                    None,
                    None,
                    gio::DBusSignalFlags::NONE,
                    |_| get().check_keys(false),
                )
            })
            .into();
        }
        self.check_keys(true);
    }

    /// Some services send no signals: notice a changed lock when the panel opens.
    pub(super) fn recheck_keys(self: &Rc<Self>) {
        if matches!(
            self.keys.state.get(),
            KeyState::Ready | KeyState::Unavailable(Unavailable::Locked | Unavailable::NoAnswer)
        ) {
            self.check_keys(false);
        }
    }

    fn check_keys(self: &Rc<Self>, start: bool) {
        let Some(connection) = self.gtk.dbus_connection() else {
            return;
        };
        if self.settings.borrow().session_only {
            return;
        }
        if self.keys.busy.replace(true) {
            self.keys.again.set(true);
            return;
        }
        let app = self.clone();
        glib::spawn_future_local(async move {
            let mut client = Client::new(connection.clone(), start);
            loop {
                app.keys.again.set(false);
                let result = app.find_key(&client).await;
                if app.settings.borrow().session_only {
                    break;
                }
                app.apply_key(result);
                if !app.keys.again.get() {
                    break;
                }
                client = Client::new(connection.clone(), false);
            }
            app.keys.busy.set(false);
        });
    }

    async fn find_key(&self, client: &Client) -> KeyResult {
        let open = self.store.borrow().keyring_key();
        if let Some(key) = open {
            return match client.check(&key).await {
                Ok(()) => KeyResult::Unchanged,
                Err(why) => KeyResult::Unavailable(why),
            };
        }
        // Once declined, wait for the keyring to be locked and unlocked or
        // restarted, rather than asking the user over and over.
        let refused = self.keys.state.get() == KeyState::Unavailable(Unavailable::Refused);
        let (found, any_locked) = match client.lookup(refused).await {
            Ok(_) if refused => return KeyResult::Unchanged,
            Ok(found) => found,
            Err(why) => return KeyResult::Unavailable(why),
        };
        let dir = self.store.borrow().dir().to_owned();
        let has_vault = Keeper::Keyring.has_vault(&dir);
        let keys = match found {
            Lookup::Found(keys) if keys.is_empty() && !has_vault => {
                return KeyResult::Unavailable(Unavailable::Refused);
            }
            Lookup::Found(keys) => keys,
            Lookup::Missing(None) => return KeyResult::Unavailable(Unavailable::Locked),
            // Never replace a key that saved favorites still need.
            Lookup::Missing(_) if has_vault => Vec::new(),
            Lookup::Missing(Some(collection)) => {
                let key = match vault::new_key() {
                    Ok(key) => key,
                    Err(e) => return KeyResult::Broken(e),
                };
                if let Err(why) = client.store(&collection, &key).await {
                    return KeyResult::Unavailable(why);
                }
                vec![key.to_vec()]
            }
        };
        let opened = gio::spawn_blocking(move || open_vault(dir, keys, any_locked)).await;
        match opened {
            Ok(KeyResult::Opened(loaded)) => self.compare(loaded).await,
            Ok(result) => result,
            Err(_) => KeyResult::Unchanged,
        }
    }

    /// Read favorites that the other vault has too. That can take long, so look
    /// again afterwards: another one may have been starred meanwhile.
    async fn compare(&self, mut loaded: Loaded) -> KeyResult {
        loop {
            let known = self.store.borrow().duplicates(&loaded);
            if known.is_empty() {
                return KeyResult::Opened(loaded);
            }
            let compared = gio::spawn_blocking(move || {
                loaded.compare(known);
                loaded
            });
            match compared.await {
                Ok(result) => loaded = result,
                Err(_) => return KeyResult::Unchanged,
            }
        }
    }

    fn apply_key(&self, result: KeyResult) {
        let state = match result {
            KeyResult::Unchanged => return,
            KeyResult::Opened(loaded) => {
                self.store.borrow_mut().attach(loaded);
                KeyState::Ready
            }
            KeyResult::Broken(error) => {
                self.store.borrow_mut().set_broken(Keeper::Keyring, &error);
                KeyState::Unavailable(Unavailable::Locked)
            }
            KeyResult::Unavailable(why) => {
                self.store.borrow_mut().detach(Keeper::Keyring);
                KeyState::Unavailable(why)
            }
        };
        self.keys.state.set(state);
        self.prune();
        self.refresh();
    }

    pub fn protection(&self) -> Protection {
        if self.settings.borrow().session_only {
            return Protection::Session;
        }
        let store = self.store.borrow();
        match self.keys.state.get() {
            _ if store.broken() => Protection::Lost,
            KeyState::Pending => Protection::Pending,
            KeyState::Ready => Protection::Keyring,
            KeyState::Unavailable(_) if store.hidden() => Protection::Hidden,
            KeyState::Unavailable(Unavailable::Absent) => Protection::Basic,
            KeyState::Unavailable(_) => Protection::Locked,
        }
    }
}
