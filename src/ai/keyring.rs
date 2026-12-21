//! The API key, kept in the Secret Service keyring (GNOME Keyring, KWallet's
//! bridge, KeePassXC). It is never written to Sextant's settings or logs. A key
//! belongs to the host it was saved for: changing the API address never sends
//! an old key somewhere new.
//!
//! The session with the keyring is encrypted (see [`super::dh`]), as libsecret
//! does; only a service that refuses that gets the `plain` algorithm, where the
//! secret crosses the user's own session bus unencrypted. Only items in the
//! default collection are read, replaced or deleted, so an item with the same
//! attributes elsewhere never shadows the saved key.

use std::collections::HashMap;
use std::fmt;

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use super::dh::{self, Cipher, Exchange};

const SERVICE: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE_IFACE: &str = "org.freedesktop.Secret.Service";
const COLLECTION_IFACE: &str = "org.freedesktop.Secret.Collection";
const ITEM_IFACE: &str = "org.freedesktop.Secret.Item";
const SESSION_IFACE: &str = "org.freedesktop.Secret.Session";
/// The path that means "no object" and "no prompt needed".
const NONE: &str = "/";

/// An API key. Its `Debug` form hides it, so a stray `{:?}` cannot log it.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(String);

impl Key {
    /// The key typed by the user, without surrounding spaces; None when blank.
    pub fn new(text: &str) -> Option<Key> {
        let t = text.trim();
        (!t.is_empty()).then(|| Key(t.to_string()))
    }

    /// The key's text, for the request header and the keyring only.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(hidden)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyringError {
    /// No Secret Service is running on the session bus.
    Absent,
    /// The keyring is locked and only its own prompt can unlock it.
    Locked,
    /// The keyring has no default collection to keep the key in.
    NoDefault,
    /// Anything else the keyring said.
    Failed(String),
}

impl KeyringError {
    /// One plain line for the answer panel or Settings.
    pub fn message(&self) -> String {
        match self {
            KeyringError::Absent => {
                "No keyring is running, so the API key cannot be read or saved.".into()
            }
            KeyringError::Locked => "The keyring is locked. Unlock it, then try again.".into(),
            KeyringError::NoDefault => {
                "The keyring has no default collection to keep the key in.".into()
            }
            KeyringError::Failed(_) => "The keyring did not answer as expected.".into(),
        }
    }
}

/// Where API keys live. Tests use a private keyring or a stand-in.
pub trait Keyring: Send + Sync {
    /// The key saved for `host`, if there is one.
    fn get(&self, host: &str) -> Result<Option<Key>, KeyringError>;
    /// Saves `key` for `host`, replacing an earlier one.
    fn set(&self, host: &str, key: &Key) -> Result<(), KeyringError>;
    /// Deletes the key saved for `host`; fine when there is none.
    fn remove(&self, host: &str) -> Result<(), KeyringError>;
}

/// A keyring held in memory, or one that always fails, for tests of code that
/// uses keys.
#[cfg(test)]
#[derive(Default)]
pub struct MemoryKeyring {
    keys: std::sync::Mutex<HashMap<String, Key>>,
    error: Option<KeyringError>,
}

#[cfg(test)]
impl MemoryKeyring {
    pub fn failing(error: KeyringError) -> MemoryKeyring {
        MemoryKeyring {
            keys: Default::default(),
            error: Some(error),
        }
    }
}

#[cfg(test)]
impl Keyring for MemoryKeyring {
    fn get(&self, host: &str) -> Result<Option<Key>, KeyringError> {
        match &self.error {
            Some(e) => Err(e.clone()),
            None => Ok(self.keys.lock().unwrap().get(host).cloned()),
        }
    }

    fn set(&self, host: &str, key: &Key) -> Result<(), KeyringError> {
        match &self.error {
            Some(e) => Err(e.clone()),
            None => {
                self.keys.lock().unwrap().insert(host.into(), key.clone());
                Ok(())
            }
        }
    }

    fn remove(&self, host: &str) -> Result<(), KeyringError> {
        match &self.error {
            Some(e) => Err(e.clone()),
            None => {
                self.keys.lock().unwrap().remove(host);
                Ok(())
            }
        }
    }
}

/// The user's Secret Service, on the session bus or on `address`.
pub struct SecretService {
    address: Option<String>,
}

impl SecretService {
    /// The keyring on this session's bus.
    pub fn session() -> SecretService {
        SecretService { address: None }
    }

    /// A keyring on the bus at `address`; for tests with a private bus.
    #[cfg(test)]
    pub fn at(address: &str) -> SecretService {
        SecretService {
            address: Some(address.to_string()),
        }
    }

    fn connect(&self) -> Result<Connection, KeyringError> {
        let built = match &self.address {
            None => Connection::session(),
            Some(a) => {
                zbus::blocking::connection::Builder::address(a.as_str()).and_then(|b| b.build())
            }
        };
        built.map_err(|e| {
            log_error("connect", &e);
            KeyringError::Absent
        })
    }
}

fn log_error(what: &str, e: &zbus::Error) {
    crate::ipc::log(&format!("keyring: {what} failed: {e}"));
}

fn attributes(host: &str) -> HashMap<&str, &str> {
    HashMap::from([
        ("application", "cosmic-ext-sextant"),
        ("service", "ai-api-key"),
        ("host", host),
    ])
}

/// A bus error that means nothing owns the Secret Service's name.
fn is_absent(e: &zbus::Error) -> bool {
    match e {
        zbus::Error::MethodError(name, _, _) => matches!(
            name.as_str(),
            "org.freedesktop.DBus.Error.ServiceUnknown"
                | "org.freedesktop.DBus.Error.NameHasNoOwner"
        ),
        zbus::Error::NameTaken => false,
        _ => false,
    }
}

fn failed(what: &str, e: zbus::Error) -> KeyringError {
    if is_absent(&e) {
        return KeyringError::Absent;
    }
    log_error(what, &e);
    KeyringError::Failed(what.to_string())
}

/// How a session protects secrets on the bus.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Algorithm {
    Encrypted,
    Plain,
}

/// One open session with the service; closed on drop.
struct Session {
    conn: Connection,
    service: Proxy<'static>,
    path: OwnedObjectPath,
    cipher: Option<Cipher>,
}

impl Session {
    /// Encrypted when the service allows it, else plain.
    fn open(conn: Connection) -> Result<Session, KeyringError> {
        Session::open_with(conn, &[Algorithm::Encrypted, Algorithm::Plain])
    }

    /// The first of `algorithms` the service accepts.
    fn open_with(conn: Connection, algorithms: &[Algorithm]) -> Result<Session, KeyringError> {
        let service = Proxy::new(&conn, SERVICE, SERVICE_PATH, SERVICE_IFACE)
            .map_err(|e| failed("proxy", e))?;
        let mut last = KeyringError::Failed("open session".into());
        for algorithm in algorithms {
            let attempt = match algorithm {
                Algorithm::Plain => service
                    .call("OpenSession", &("plain", Value::from("")))
                    .map(|(_, path): (OwnedValue, OwnedObjectPath)| (path, None)),
                Algorithm::Encrypted => {
                    let Some(exchange) = Exchange::new() else {
                        continue;
                    };
                    service
                        .call::<_, _, (OwnedValue, OwnedObjectPath)>(
                            "OpenSession",
                            &(dh::ALGORITHM, Value::from(exchange.public())),
                        )
                        .map(|(theirs, path)| {
                            let cipher = Vec::<u8>::try_from(theirs)
                                .ok()
                                .and_then(|t| exchange.finish(&t));
                            (path, cipher)
                        })
                }
            };
            match attempt {
                Ok((path, cipher)) if *algorithm == Algorithm::Plain || cipher.is_some() => {
                    return Ok(Session {
                        conn,
                        service,
                        path,
                        cipher,
                    });
                }
                Ok(_) => last = KeyringError::Failed("open session".into()),
                Err(e) => {
                    if is_absent(&e) {
                        return Err(KeyringError::Absent);
                    }
                    last = failed("open session", e);
                }
            }
        }
        Err(last)
    }

    /// The `(parameters, value)` that carry `secret` over this session.
    fn wrap(&self, secret: &[u8]) -> Result<(Vec<u8>, Vec<u8>), KeyringError> {
        match &self.cipher {
            None => Ok((Vec::new(), secret.to_vec())),
            Some(c) => c
                .encrypt(secret)
                .ok_or_else(|| KeyringError::Failed("encrypt".into())),
        }
    }

    fn unwrap(&self, parameters: &[u8], value: &[u8]) -> Option<Vec<u8>> {
        match &self.cipher {
            None => Some(value.to_vec()),
            Some(c) => c.decrypt(parameters, value),
        }
    }

    fn proxy(
        &self,
        path: &ObjectPath<'_>,
        iface: &'static str,
    ) -> Result<Proxy<'static>, KeyringError> {
        Proxy::new(&self.conn, SERVICE, path.to_owned(), iface).map_err(|e| failed("proxy", e))
    }

    /// Unlocks `objects`; Locked when the keyring wants its own prompt.
    fn unlock(&self, objects: &[OwnedObjectPath]) -> Result<Vec<OwnedObjectPath>, KeyringError> {
        let (done, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) = self
            .service
            .call("Unlock", &(objects,))
            .map_err(|e| failed("unlock", e))?;
        no_prompt(&prompt)?;
        Ok(done)
    }

    /// The collection new keys go to.
    fn default_collection(&self) -> Result<OwnedObjectPath, KeyringError> {
        let path: OwnedObjectPath = self
            .service
            .call("ReadAlias", &("default",))
            .map_err(|e| failed("find the default keyring", e))?;
        if path.as_str() == NONE {
            return Err(KeyringError::NoDefault);
        }
        Ok(path)
    }

    /// The items saved for `host` in `collection`, unlocked when they can be.
    fn find(
        &self,
        host: &str,
        collection: &OwnedObjectPath,
    ) -> Result<Vec<OwnedObjectPath>, KeyringError> {
        let (open, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = self
            .service
            .call("SearchItems", &(attributes(host),))
            .map_err(|e| failed("search", e))?;
        let prefix = format!("{}/", collection.as_str());
        let ours = |v: Vec<OwnedObjectPath>| -> Vec<OwnedObjectPath> {
            v.into_iter()
                .filter(|p| p.as_str().starts_with(&prefix))
                .collect()
        };
        let (mut all, locked) = (ours(open), ours(locked));
        if !locked.is_empty() {
            all.extend(self.unlock(&locked)?);
        }
        Ok(all)
    }
}

/// Ok when the service needs no prompt; Locked when only a prompt would do.
fn no_prompt(prompt: &OwnedObjectPath) -> Result<(), KeyringError> {
    if prompt.as_str() == NONE {
        Ok(())
    } else {
        Err(KeyringError::Locked)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(p) = Proxy::new(&self.conn, SERVICE, self.path.clone(), SESSION_IFACE) {
            let _: Result<(), _> = p.call("Close", &());
        }
    }
}

type RawSecret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

impl Keyring for SecretService {
    fn get(&self, host: &str) -> Result<Option<Key>, KeyringError> {
        self.get_with(host, &[Algorithm::Encrypted, Algorithm::Plain])
    }

    fn set(&self, host: &str, key: &Key) -> Result<(), KeyringError> {
        self.set_with(host, key, &[Algorithm::Encrypted, Algorithm::Plain])
    }

    fn remove(&self, host: &str) -> Result<(), KeyringError> {
        let s = Session::open(self.connect()?)?;
        let default = s.default_collection()?;
        for item in s.find(host, &default)? {
            let proxy = s.proxy(&item, ITEM_IFACE)?;
            let prompt: OwnedObjectPath =
                proxy.call("Delete", &()).map_err(|e| failed("delete", e))?;
            no_prompt(&prompt)?;
        }
        Ok(())
    }
}

impl SecretService {
    fn get_with(&self, host: &str, algorithms: &[Algorithm]) -> Result<Option<Key>, KeyringError> {
        let s = Session::open_with(self.connect()?, algorithms)?;
        let default = s.default_collection()?;
        let items = s.find(host, &default)?;
        if items.is_empty() {
            return Ok(None);
        }
        let secrets: HashMap<OwnedObjectPath, RawSecret> = s
            .service
            .call("GetSecrets", &(&items, &s.path))
            .map_err(|e| failed("read", e))?;
        Ok(items
            .iter()
            .find_map(|i| secrets.get(i))
            .and_then(|(_, parameters, value, _)| s.unwrap(parameters, value))
            .and_then(|plain| Key::new(&String::from_utf8_lossy(&plain))))
    }

    fn set_with(
        &self,
        host: &str,
        key: &Key,
        algorithms: &[Algorithm],
    ) -> Result<(), KeyringError> {
        let s = Session::open_with(self.connect()?, algorithms)?;
        let default = s.default_collection()?;
        let collection = s.proxy(&default, COLLECTION_IFACE)?;
        let locked: bool = collection
            .get_property("Locked")
            .map_err(|e| failed("check the lock", e))?;
        if locked {
            s.unlock(std::slice::from_ref(&default))?;
        }
        create_item(&s, &default, host, key)
    }
}

/// Saves `key` for `host` in `collection`, replacing the item with the same attributes there.
fn create_item(
    s: &Session,
    collection: &OwnedObjectPath,
    host: &str,
    key: &Key,
) -> Result<(), KeyringError> {
    let props = HashMap::from([
        (
            "org.freedesktop.Secret.Item.Label",
            Value::from("Sextant: API key for Ask AI"),
        ),
        (
            "org.freedesktop.Secret.Item.Attributes",
            Value::from(
                attributes(host)
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect::<HashMap<String, String>>(),
            ),
        ),
    ]);
    let (parameters, value) = s.wrap(key.expose().as_bytes())?;
    let secret: (&ObjectPath<'_>, Vec<u8>, Vec<u8>, &str) =
        (&s.path, parameters, value, "text/plain");
    let (_, prompt): (OwnedObjectPath, OwnedObjectPath) = s
        .proxy(collection, COLLECTION_IFACE)?
        .call("CreateItem", &(props, secret, true))
        .map_err(|e| failed("save", e))?;
    no_prompt(&prompt)
}

// One-line results for Settings.

/// What the keyring holds for `host`, in one line.
pub fn status_line(keyring: &dyn Keyring, host: &str) -> String {
    match keyring.get(host) {
        Ok(Some(_)) => format!("A key is saved for {host}."),
        Ok(None) => format!("No key is saved for {host}."),
        Err(e) => e.message(),
    }
}

/// Saves the typed key for `host` and says what happened.
pub fn save_line(keyring: &dyn Keyring, host: Option<&str>, typed: &str) -> String {
    let Some(host) = host else {
        return "Set a valid API address first.".into();
    };
    let Some(key) = Key::new(typed) else {
        return "Paste the key first.".into();
    };
    match keyring.set(host, &key) {
        Ok(()) => format!("Key saved for {host}."),
        Err(e) => e.message(),
    }
}

/// Deletes the key for `host` and says what happened.
pub fn remove_line(keyring: &dyn Keyring, host: Option<&str>) -> String {
    let Some(host) = host else {
        return "Set a valid API address first.".into();
    };
    match keyring.remove(host) {
        Ok(()) => format!("Key removed for {host}."),
        Err(e) => e.message(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::fake_secrets::{FakeOptions, FakeSecrets};
    use super::super::private_bus::PrivateBus;
    use super::*;

    fn key(s: &str) -> Key {
        Key::new(s).unwrap()
    }

    #[test]
    fn a_saved_key_is_read_back_for_its_host_only() {
        let bus = PrivateBus::with_keyring(Some("pw"));
        let kr = bus.service();
        assert_eq!(kr.get("api.example.test"), Ok(None));
        kr.set("api.example.test", &key("sk-test-one")).unwrap();
        assert_eq!(kr.get("api.example.test"), Ok(Some(key("sk-test-one"))));
        assert_eq!(kr.get("other.example.test"), Ok(None));
    }

    #[test]
    fn saving_again_replaces_the_key_and_remove_deletes_it() {
        let bus = PrivateBus::with_keyring(Some("pw"));
        let kr = bus.service();
        kr.set("a.test", &key("first")).unwrap();
        kr.set("a.test", &key("second")).unwrap();
        kr.set("b.test", &key("other")).unwrap();
        assert_eq!(kr.get("a.test"), Ok(Some(key("second"))));
        kr.remove("a.test").unwrap();
        assert_eq!(kr.get("a.test"), Ok(None));
        assert_eq!(kr.get("b.test"), Ok(Some(key("other"))), "other hosts stay");
        kr.remove("a.test").unwrap();
    }

    #[test]
    fn a_bus_without_a_keyring_is_absent() {
        let bus = PrivateBus::empty();
        let kr = bus.service();
        assert_eq!(kr.get("a.test"), Err(KeyringError::Absent));
        assert_eq!(kr.set("a.test", &key("k")), Err(KeyringError::Absent));
        assert_eq!(kr.remove("a.test"), Err(KeyringError::Absent));
    }

    #[test]
    fn no_bus_at_all_is_absent() {
        let kr = SecretService::at("unix:path=/nonexistent/sextant-test-bus");
        assert_eq!(kr.get("a.test"), Err(KeyringError::Absent));
    }

    #[test]
    fn a_locked_keyring_says_locked_for_reading_and_saving() {
        let mut bus = PrivateBus::with_keyring(Some("pw"));
        bus.service().set("a.test", &key("k")).unwrap();
        bus.start_keyring(None);
        let kr = bus.service();
        assert_eq!(kr.get("a.test"), Err(KeyringError::Locked));
        assert_eq!(kr.set("a.test", &key("new")), Err(KeyringError::Locked));
    }

    fn session_on(bus: &PrivateBus) -> Session {
        Session::open(bus.service().connect().unwrap()).unwrap()
    }

    #[test]
    fn a_real_keyring_gets_an_encrypted_session_and_plain_clients_interoperate() {
        let bus = PrivateBus::with_keyring(Some("pw"));
        assert!(session_on(&bus).cipher.is_some(), "no encrypted session");
        let kr = bus.service();
        kr.set_with("a.test", &key("sk-test-enc"), &[Algorithm::Encrypted])
            .unwrap();
        assert_eq!(
            kr.get_with("a.test", &[Algorithm::Plain]),
            Ok(Some(key("sk-test-enc")))
        );
        kr.set_with("b.test", &key("sk-test-plain"), &[Algorithm::Plain])
            .unwrap();
        assert_eq!(
            kr.get_with("b.test", &[Algorithm::Encrypted]),
            Ok(Some(key("sk-test-plain")))
        );
    }

    #[test]
    fn an_item_with_the_same_attributes_in_another_collection_never_wins() {
        let bus = PrivateBus::with_keyring(Some("pw"));
        let kr = bus.service();
        kr.set("a.test", &key("sk-test-mine")).unwrap();
        let s = session_on(&bus);
        let other =
            OwnedObjectPath::try_from("/org/freedesktop/secrets/collection/session").unwrap();
        create_item(&s, &other, "a.test", &key("sk-test-planted")).unwrap();
        assert_eq!(kr.get("a.test"), Ok(Some(key("sk-test-mine"))));
        kr.set("a.test", &key("sk-test-mine-2")).unwrap();
        assert_eq!(kr.get("a.test"), Ok(Some(key("sk-test-mine-2"))));
        kr.remove("a.test").unwrap();
        assert_eq!(kr.get("a.test"), Ok(None));
        let default = s.default_collection().unwrap();
        assert_eq!(s.find("a.test", &default).unwrap().len(), 0);
        assert_eq!(
            s.find("a.test", &other).unwrap().len(),
            1,
            "someone else's item stays"
        );
    }

    fn fake(opts: FakeOptions) -> (PrivateBus, FakeSecrets) {
        let bus = PrivateBus::empty();
        let f = FakeSecrets::start(&bus.address, opts);
        (bus, f)
    }

    #[test]
    fn a_save_that_wants_a_prompt_is_locked() {
        let (bus, _f) = fake(FakeOptions {
            create_prompt: true,
            ..Default::default()
        });
        assert_eq!(
            bus.service().set("a.test", &key("k")),
            Err(KeyringError::Locked)
        );
    }

    #[test]
    fn a_service_that_refuses_encryption_gets_plain_after_one_try() {
        let (bus, f) = fake(FakeOptions {
            refuse_encryption: true,
            ..Default::default()
        });
        bus.service().set("a.test", &key("k")).unwrap();
        assert_eq!(f.algorithms(), [dh::ALGORITHM, "plain"]);
    }

    #[test]
    fn a_keyring_without_a_default_collection_says_so() {
        let (bus, _f) = fake(FakeOptions {
            no_default: true,
            ..Default::default()
        });
        assert_eq!(
            bus.service().set("a.test", &key("k")),
            Err(KeyringError::NoDefault)
        );
        assert_eq!(bus.service().get("a.test"), Err(KeyringError::NoDefault));
        assert_eq!(
            KeyringError::NoDefault.message(),
            "The keyring has no default collection to keep the key in."
        );
    }

    #[test]
    fn a_key_never_shows_in_debug_output_or_messages() {
        let k = key("sk-test-secret");
        assert_eq!(format!("{k:?}"), "Key(hidden)");
        for e in [
            KeyringError::Absent,
            KeyringError::Locked,
            KeyringError::Failed("sk-test-secret".into()),
        ] {
            assert!(!e.message().contains("sk-test"));
        }
    }

    #[test]
    fn blank_keys_are_not_keys_and_spaces_are_trimmed() {
        assert_eq!(Key::new("  \n"), None);
        assert_eq!(Key::new(" abc \n").unwrap().expose(), "abc");
    }

    #[test]
    fn key_lines_say_what_the_keyring_holds_and_never_the_key() {
        let k = MemoryKeyring::default();
        assert_eq!(status_line(&k, "a.test"), "No key is saved for a.test.");
        assert_eq!(save_line(&k, Some("a.test"), "  "), "Paste the key first.");
        assert_eq!(
            save_line(&k, None, "sk-test-1"),
            "Set a valid API address first."
        );
        assert_eq!(
            save_line(&k, Some("a.test"), " sk-test-1 "),
            "Key saved for a.test."
        );
        assert_eq!(status_line(&k, "a.test"), "A key is saved for a.test.");
        assert_eq!(k.get("a.test").unwrap().unwrap().expose(), "sk-test-1");
        assert_eq!(status_line(&k, "b.test"), "No key is saved for b.test.");
        assert_eq!(remove_line(&k, Some("a.test")), "Key removed for a.test.");
        assert_eq!(status_line(&k, "a.test"), "No key is saved for a.test.");
        let locked = MemoryKeyring::failing(KeyringError::Locked);
        assert_eq!(
            status_line(&locked, "a.test"),
            "The keyring is locked. Unlock it, then try again."
        );
        assert_eq!(
            save_line(&locked, Some("a.test"), "sk-test-1"),
            "The keyring is locked. Unlock it, then try again."
        );
    }
}
