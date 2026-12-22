//! The key of the keyring vault, kept by the desktop's Secret Service.
//!
//! Every call is asynchronous: a slow, locked or missing service never delays
//! the panel or recording. Nothing here unlocks a keyring or shows a prompt.

use std::collections::HashMap;

use gtk::glib::variant::{ObjectPath, ToVariant};
use gtk::{gio, glib};

use crate::vault::{KEY_BYTES, hex};

pub const NAME: &str = "org.freedesktop.secrets";
const PATH: &str = "/org/freedesktop/secrets";
pub const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const QUERY_MS: i32 = 5_000;
/// The service may ask the user whether Yadigar can use the key.
const SECRET_MS: i32 = 120_000;

/// Why the key is not available.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unavailable {
    /// No Secret Service on this session bus.
    Absent,
    /// Locked, or without a default keyring.
    Locked,
    /// Installed but not answering in time.
    NoAnswer,
    /// The service or the user declined. Do not ask again by ourselves.
    Refused,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Lookup {
    /// Keys stored by Yadigar; empty when only their presence was checked.
    Found(Vec<Vec<u8>>),
    /// No key is visible; a new one would go into this collection. `None`
    /// without a default keyring, for example after it was deleted.
    Missing(Option<String>),
}

fn unavailable(error: &glib::Error) -> Unavailable {
    use gio::{DBusError, IOErrorEnum};
    match (error.kind::<DBusError>(), error.kind::<IOErrorEnum>()) {
        (Some(DBusError::ServiceUnknown | DBusError::NameHasNoOwner), _) => Unavailable::Absent,
        (Some(DBusError::NoReply | DBusError::Timeout | DBusError::TimedOut), _)
        | (_, Some(IOErrorEnum::TimedOut)) => Unavailable::NoAnswer,
        _ => Unavailable::Locked,
    }
}

fn refused(error: &glib::Error) -> Unavailable {
    let remote = gio::DBusError::remote_error(error);
    match remote.as_deref() {
        Some("org.freedesktop.Secret.Error.IsLocked") => Unavailable::Locked,
        _ => match unavailable(error) {
            Unavailable::Absent => Unavailable::Absent,
            _ => Unavailable::Refused,
        },
    }
}

/// Keys are stored as text, which every Secret Service implementation keeps intact.
fn from_hex(text: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(text).ok()?;
    if text.len() != 2 * KEY_BYTES || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

fn attributes() -> HashMap<&'static str, &'static str> {
    HashMap::from([("application", crate::APP_ID), ("purpose", "favorites-key")])
}

pub struct Client {
    connection: gio::DBusConnection,
    name: Option<&'static str>,
    flags: gio::DBusCallFlags,
}

impl Client {
    /// `start` allows D-Bus to launch an installed but idle service.
    pub fn new(connection: gio::DBusConnection, start: bool) -> Self {
        Self {
            connection,
            name: Some(NAME),
            flags: if start {
                gio::DBusCallFlags::NONE
            } else {
                gio::DBusCallFlags::NO_AUTO_START
            },
        }
    }

    async fn call(
        &self,
        target: (&str, &str, &str),
        arguments: glib::Variant,
        reply: &str,
        timeout: i32,
    ) -> Result<glib::Variant, glib::Error> {
        let (path, interface, method) = target;
        self.connection
            .call_future(
                self.name,
                path,
                interface,
                method,
                Some(&arguments),
                Some(glib::VariantTy::new(reply).expect("reply type")),
                self.flags,
                timeout,
            )
            .await
    }

    async fn property(
        &self,
        path: &str,
        interface: &str,
        name: &str,
    ) -> Result<glib::Variant, Unavailable> {
        let reply = self
            .call(
                (path, "org.freedesktop.DBus.Properties", "Get"),
                (interface, name).to_variant(),
                "(v)",
                QUERY_MS,
            )
            .await
            .map_err(|e| unavailable(&e))?;
        reply.child_value(0).as_variant().ok_or(Unavailable::Locked)
    }

    async fn locked(&self, collection: &str) -> Result<bool, Unavailable> {
        let locked = self.property(collection, COLLECTION, "Locked").await?;
        Ok(locked.get() != Some(false))
    }

    /// Find our key. With `presence` only check that it is still unlocked.
    /// Also tells whether another key may be out of sight in a locked keyring.
    pub async fn lookup(&self, presence: bool) -> Result<(Lookup, bool), Unavailable> {
        // Some services show an unlock dialog when nothing they could search is
        // unlocked, and some do not list the items of a locked keyring.
        let collections = self.property(PATH, SERVICE, "Collections").await?;
        let (mut any_locked, mut any_unlocked) = (false, false);
        for collection in collections.get::<Vec<ObjectPath>>().unwrap_or_default() {
            if self.locked(collection.as_str()).await? {
                any_locked = true;
            } else {
                any_unlocked = true;
            }
        }
        if !any_unlocked {
            return Err(Unavailable::Locked);
        }
        let reply = self
            .call(
                (PATH, SERVICE, "SearchItems"),
                (attributes(),).to_variant(),
                "(aoao)",
                QUERY_MS,
            )
            .await
            .map_err(|e| unavailable(&e))?;
        let (unlocked, locked) = reply
            .get::<(Vec<ObjectPath>, Vec<ObjectPath>)>()
            .ok_or(Unavailable::Locked)?;
        if !unlocked.is_empty() {
            let mut keys = Vec::new();
            if !presence {
                let session = self.open_session().await?;
                for item in &unlocked {
                    keys.extend(self.secret(item.as_str(), &session).await?);
                }
            }
            return Ok((Lookup::Found(keys), any_locked));
        }
        if !locked.is_empty() {
            return Err(Unavailable::Locked);
        }

        let reply = self
            .call(
                (PATH, SERVICE, "ReadAlias"),
                ("default",).to_variant(),
                "(o)",
                QUERY_MS,
            )
            .await
            .map_err(|e| unavailable(&e))?;
        let collection = reply
            .child_value(0)
            .str()
            .filter(|path| *path != "/")
            .map(str::to_owned);
        if let Some(collection) = &collection
            && self.locked(collection).await?
        {
            return Err(Unavailable::Locked);
        }
        Ok((Lookup::Missing(collection), any_locked))
    }

    /// Whether the key in use is still in the unlocked keyring.
    pub async fn check(&self, key: &[u8]) -> Result<(), Unavailable> {
        match self.lookup(true).await {
            Ok((Lookup::Found(_), _)) | Err(Unavailable::NoAnswer) => Ok(()),
            Err(why) => Err(why),
            Ok((Lookup::Missing(_), true)) => Err(Unavailable::Locked),
            // Deleted from the keyring, so ours is the last copy: never let go
            // of it. Whatever goes wrong here, the next check tries again.
            Ok((Lookup::Missing(collection), false)) => {
                if let Some(collection) = collection
                    && let Err(why) = self.store(&collection, key).await
                {
                    eprintln!("yadigar: could not put the favorites key back: {why:?}");
                }
                Ok(())
            }
        }
    }

    async fn open_session(&self) -> Result<ObjectPath, Unavailable> {
        // The bus is private to the user; anyone able to watch it could also
        // ask the service for the secret.
        let reply = self
            .call(
                (PATH, SERVICE, "OpenSession"),
                ("plain", "".to_variant()).to_variant(),
                "(vo)",
                QUERY_MS,
            )
            .await
            .map_err(|e| unavailable(&e))?;
        reply.child_value(1).get().ok_or(Unavailable::Locked)
    }

    async fn secret(
        &self,
        item: &str,
        session: &ObjectPath,
    ) -> Result<Option<Vec<u8>>, Unavailable> {
        let reply = self
            .call(
                (item, ITEM, "GetSecret"),
                (session,).to_variant(),
                "((oayays))",
                SECRET_MS,
            )
            .await
            .map_err(|e| refused(&e))?;
        let value = reply.child_value(0).child_value(2);
        Ok(value.fixed_array::<u8>().ok().and_then(from_hex))
    }

    /// Store a new key, and only report success after reading it back.
    pub async fn store(&self, collection: &str, key: &[u8]) -> Result<(), Unavailable> {
        let session = self.open_session().await?;
        let properties = HashMap::from([
            (
                "org.freedesktop.Secret.Item.Label",
                "Yadigar favorites".to_variant(),
            ),
            (
                "org.freedesktop.Secret.Item.Attributes",
                attributes().to_variant(),
            ),
        ]);
        let secret = (
            session.clone(),
            Vec::<u8>::new(),
            hex(key).into_bytes(),
            "text/plain",
        );
        let reply = self
            .call(
                (collection, COLLECTION, "CreateItem"),
                (properties, secret, false).to_variant(),
                "(oo)",
                SECRET_MS,
            )
            .await
            .map_err(|e| refused(&e))?;
        let (item, prompt) = reply
            .get::<(ObjectPath, ObjectPath)>()
            .ok_or(Unavailable::Refused)?;
        if item.as_str() == "/" {
            let target = (prompt.as_str(), "org.freedesktop.Secret.Prompt", "Dismiss");
            let _ = self.call(target, ().to_variant(), "()", QUERY_MS).await;
            return Err(Unavailable::Refused);
        }
        match self.secret(item.as_str(), &session).await? {
            Some(stored) if stored == key => Ok(()),
            _ => Err(Unavailable::Refused),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::os::unix::net::UnixStream;
    use std::rc::Rc;

    use gtk::prelude::*;

    const XML: &str = r#"<node>
      <interface name="org.freedesktop.Secret.Service">
        <method name="SearchItems"><arg type="a{ss}" direction="in"/>
          <arg type="ao" direction="out"/><arg type="ao" direction="out"/></method>
        <method name="ReadAlias"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
        <method name="OpenSession"><arg type="s" direction="in"/><arg type="v" direction="in"/>
          <arg type="v" direction="out"/><arg type="o" direction="out"/></method>
        <property name="Collections" type="ao" access="read"/>
      </interface>
      <interface name="org.freedesktop.Secret.Collection">
        <method name="CreateItem"><arg type="a{sv}" direction="in"/><arg type="(oayays)" direction="in"/>
          <arg type="b" direction="in"/><arg type="o" direction="out"/><arg type="o" direction="out"/></method>
        <property name="Locked" type="b" access="read"/>
      </interface>
      <interface name="org.freedesktop.Secret.Item">
        <method name="GetSecret"><arg type="o" direction="in"/><arg type="(oayays)" direction="out"/></method>
      </interface>
      <interface name="org.freedesktop.Secret.Prompt"><method name="Dismiss"/></interface>
    </node>"#;

    #[derive(Default)]
    struct Fake {
        locked: bool,
        /// Locked items are not even listed, as with some services.
        discreet: bool,
        /// The key is in a second, locked keyring.
        elsewhere: bool,
        /// Every keyring is gone, or hidden because it is locked.
        no_collection: bool,
        /// Only the default keyring is gone.
        no_default: bool,
        refuse: bool,
        prompt: bool,
        item: Option<Vec<u8>>,
        calls: Vec<String>,
    }

    fn path(text: &str) -> ObjectPath {
        text.to_owned().try_into().unwrap()
    }

    fn answer(fake: &mut Fake, method: &str, args: &glib::Variant) -> Result<glib::Variant, ()> {
        fake.calls.push(method.to_owned());
        Ok(match method {
            "SearchItems" => {
                assert_eq!(args.child_value(0).n_children(), 2);
                let found: Vec<_> = fake.item.iter().map(|_| path("/item")).collect();
                match (fake.locked || fake.elsewhere, fake.discreet) {
                    (false, _) => (found, Vec::<ObjectPath>::new()),
                    (true, false) => (Vec::new(), found),
                    (true, true) => (Vec::new(), Vec::new()),
                }
                .to_variant()
            }
            "ReadAlias" if fake.no_collection || fake.no_default => (path("/"),).to_variant(),
            "ReadAlias" => (path("/collection"),).to_variant(),
            "OpenSession" => ("".to_variant(), path("/session")).to_variant(),
            "GetSecret" | "CreateItem" if fake.refuse => return Err(()),
            "GetSecret" => {
                let value = fake.item.clone().unwrap();
                ((path("/session"), Vec::<u8>::new(), value, "text/plain"),).to_variant()
            }
            "CreateItem" if fake.prompt => (path("/"), path("/prompt")).to_variant(),
            "CreateItem" => {
                let value = args.child_value(1).child_value(2);
                fake.item = Some(value.fixed_array::<u8>().unwrap().to_vec());
                (path("/item"), path("/")).to_variant()
            }
            "Dismiss" => ().to_variant(),
            _ => unreachable!("{method}"),
        })
    }

    fn connect(
        stream: UnixStream,
        guid: Option<&str>,
        role: gio::DBusConnectionFlags,
    ) -> gio::DBusConnection {
        let socket = gio::Socket::from_fd(stream.into()).unwrap();
        gio::DBusConnection::new_sync(
            &socket.connection_factory_create_connection(),
            guid,
            role | gio::DBusConnectionFlags::DELAY_MESSAGE_PROCESSING,
            None,
            None::<&gio::Cancellable>,
        )
        .unwrap()
    }

    /// Run `test` against a fake service on a private peer-to-peer connection.
    fn with_service<T>(fake: Fake, test: impl AsyncFnOnce(&Client, &RefCell<Fake>) -> T) -> T {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let (ours, theirs) = UnixStream::pair().unwrap();
                let server = std::thread::spawn(|| {
                    let role = gio::DBusConnectionFlags::AUTHENTICATION_SERVER;
                    connect(theirs, Some("0123456789abcdef0123456789abcdef"), role)
                });
                let role = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT;
                let connection = connect(ours, None, role);
                let server = server.join().unwrap();
                let fake = Rc::new(RefCell::new(fake));
                let node = gio::DBusNodeInfo::for_xml(XML).unwrap();
                for (path, interface) in [
                    (PATH, SERVICE),
                    ("/collection", COLLECTION),
                    ("/other", COLLECTION),
                    ("/item", ITEM),
                    ("/prompt", "org.freedesktop.Secret.Prompt"),
                ] {
                    let info = node.lookup_interface(interface).unwrap();
                    let (calls, state) = (fake.clone(), fake.clone());
                    server
                        .register_object(path, &info)
                        .method_call(move |_, _, _, _, method, args, invocation| {
                            match answer(&mut calls.borrow_mut(), method, &args) {
                                Ok(reply) => invocation.return_value(Some(&reply)),
                                Err(()) => invocation
                                    .return_dbus_error("org.example.Denied", "not allowed"),
                            }
                        })
                        .property(move |_, _, path, _, name| {
                            let state = state.borrow();
                            match (name, path) {
                                ("Collections", _) if state.no_collection => {
                                    Vec::<ObjectPath>::new().to_variant()
                                }
                                ("Collections", _) if state.elsewhere => {
                                    vec![self::path("/collection"), self::path("/other")]
                                        .to_variant()
                                }
                                ("Collections", _) => vec![self::path("/collection")].to_variant(),
                                (_, "/other") => true.to_variant(),
                                _ => state.locked.to_variant(),
                            }
                        })
                        .build()
                        .unwrap();
                }
                server.start_message_processing();
                connection.start_message_processing();
                let client = Client {
                    connection,
                    name: None,
                    flags: gio::DBusCallFlags::NONE,
                };
                context.block_on(test(&client, &fake))
            })
            .unwrap()
    }

    const KEY: [u8; KEY_BYTES] = [0xa5; KEY_BYTES];

    fn stored() -> Option<Vec<u8>> {
        Some(hex(&KEY).into_bytes())
    }

    #[test]
    fn a_new_key_is_stored_once_and_found_again() {
        with_service(Fake::default(), async |client, fake| {
            let missing = (Lookup::Missing(Some("/collection".into())), false);
            assert_eq!(client.lookup(false).await, Ok(missing));
            assert_eq!(client.store("/collection", &KEY).await, Ok(()));
            assert_eq!(
                client.lookup(false).await,
                Ok((Lookup::Found(vec![KEY.to_vec()]), false))
            );
            fake.borrow_mut().calls.clear();
            assert_eq!(
                client.lookup(true).await,
                Ok((Lookup::Found(vec![]), false))
            );
            assert_eq!(fake.borrow().calls, ["SearchItems"]);
        });
    }

    #[test]
    fn a_locked_keyring_is_never_mistaken_for_an_empty_one() {
        for (discreet, no_collection) in [(false, false), (true, false), (true, true)] {
            let fake = Fake {
                locked: true,
                discreet,
                no_collection,
                item: stored(),
                ..Fake::default()
            };
            with_service(fake, async |client, fake| {
                assert_eq!(client.lookup(false).await, Err(Unavailable::Locked));
                assert_eq!(client.lookup(true).await, Err(Unavailable::Locked));
                // Even a search could make the service ask for a password.
                assert!(fake.borrow().calls.is_empty());
            });
        }
    }

    #[test]
    fn a_key_in_another_locked_keyring_is_not_reported_as_lost() {
        for discreet in [false, true] {
            let fake = Fake {
                elsewhere: true,
                discreet,
                item: stored(),
                ..Fake::default()
            };
            let expected = if discreet {
                Ok((Lookup::Missing(Some("/collection".into())), true))
            } else {
                Err(Unavailable::Locked)
            };
            with_service(fake, async |client, _| {
                assert_eq!(client.lookup(false).await, expected);
            });
        }
    }

    #[test]
    fn a_deleted_key_is_put_back_and_never_given_up() {
        with_service(Fake::default(), async |client, fake| {
            assert_eq!(client.check(&KEY).await, Ok(()));
            assert_eq!(fake.borrow().item, stored());
        });
        // Not possible right now: the default keyring is gone, or refuses.
        for (no_default, refuse, prompt) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            let fake = Fake {
                no_default,
                refuse,
                prompt,
                ..Fake::default()
            };
            with_service(fake, async |client, fake| {
                assert_eq!(client.check(&KEY).await, Ok(()));
                assert_eq!(fake.borrow().item, None);
                *fake.borrow_mut() = Fake::default();
                assert_eq!(client.check(&KEY).await, Ok(()));
                assert_eq!(fake.borrow().item, stored());
            });
        }
        // A locked keyring hides favorites instead.
        for (locked, elsewhere) in [(true, false), (false, true)] {
            let fake = Fake {
                locked,
                elsewhere,
                discreet: true,
                ..Fake::default()
            };
            with_service(fake, async |client, _| {
                assert_eq!(client.check(&KEY).await, Err(Unavailable::Locked));
            });
        }
    }

    #[test]
    fn refusals_and_prompts_are_reported_and_not_repeated() {
        let refuse = || Fake {
            refuse: true,
            ..Fake::default()
        };
        let known = Fake {
            item: stored(),
            ..refuse()
        };
        with_service(known, async |client, _| {
            assert_eq!(client.lookup(false).await, Err(Unavailable::Refused));
        });
        with_service(refuse(), async |client, _| {
            let result = client.store("/collection", &KEY).await;
            assert_eq!(result, Err(Unavailable::Refused));
        });
        let prompt = Fake {
            prompt: true,
            ..Fake::default()
        };
        with_service(prompt, async |client, fake| {
            let result = client.store("/collection", &KEY).await;
            assert_eq!(result, Err(Unavailable::Refused));
            assert_eq!(fake.borrow().calls.last().unwrap(), "Dismiss");
        });
    }

    #[test]
    fn foreign_secrets_are_not_used_as_keys() {
        for item in [&b"short"[..], &[b'z'; 2 * KEY_BYTES], &KEY] {
            let fake = Fake {
                item: Some(item.to_vec()),
                ..Fake::default()
            };
            with_service(fake, async |client, _| {
                assert_eq!(
                    client.lookup(false).await,
                    Ok((Lookup::Found(vec![]), false))
                );
            });
        }
        assert_eq!(from_hex(hex(&KEY).as_bytes()).unwrap(), KEY);
    }
}
