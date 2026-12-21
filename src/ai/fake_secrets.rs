//! A stand-in Secret Service on a private bus, for the cases a real keyring
//! daemon cannot be made to produce: a refused encryption algorithm, a save that
//! wants a prompt, no default collection.

use std::sync::{Arc, Mutex};

use zbus::fdo;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

#[derive(Default, Clone, Copy)]
pub struct FakeOptions {
    pub refuse_encryption: bool,
    pub create_prompt: bool,
    pub no_default: bool,
}

pub struct FakeSecrets {
    _conn: zbus::blocking::Connection,
    asked: Arc<Mutex<Vec<String>>>,
}

fn path(p: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(p).unwrap()
}

struct Service {
    opts: FakeOptions,
    asked: Arc<Mutex<Vec<String>>>,
}

#[zbus::interface(name = "org.freedesktop.Secret.Service")]
impl Service {
    fn open_session(
        &self,
        algorithm: String,
        _input: OwnedValue,
    ) -> fdo::Result<(OwnedValue, OwnedObjectPath)> {
        self.asked.lock().unwrap().push(algorithm.clone());
        if algorithm != "plain" {
            let _ = self.opts.refuse_encryption;
            return Err(fdo::Error::NotSupported("only plain".into()));
        }
        let empty = OwnedValue::try_from(Value::from("")).unwrap();
        Ok((empty, path("/fake/session")))
    }

    fn read_alias(&self, _name: String) -> OwnedObjectPath {
        if self.opts.no_default {
            path("/")
        } else {
            path("/fake/collection")
        }
    }

    fn search_items(
        &self,
        _attributes: std::collections::HashMap<String, String>,
    ) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
        (Vec::new(), Vec::new())
    }
}

struct Collection(FakeOptions);

#[zbus::interface(name = "org.freedesktop.Secret.Collection")]
impl Collection {
    #[zbus(property)]
    fn locked(&self) -> bool {
        false
    }

    fn create_item(
        &self,
        _properties: std::collections::HashMap<String, OwnedValue>,
        _secret: (OwnedObjectPath, Vec<u8>, Vec<u8>, String),
        _replace: bool,
    ) -> (OwnedObjectPath, OwnedObjectPath) {
        let prompt = if self.0.create_prompt {
            "/fake/prompt"
        } else {
            "/"
        };
        (path("/"), path(prompt))
    }
}

struct Session;

#[zbus::interface(name = "org.freedesktop.Secret.Session")]
impl Session {
    fn close(&self) {}
}

impl FakeSecrets {
    pub fn start(address: &str, opts: FakeOptions) -> FakeSecrets {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let conn = zbus::blocking::connection::Builder::address(address)
            .unwrap()
            .name("org.freedesktop.secrets")
            .unwrap()
            .serve_at(
                "/org/freedesktop/secrets",
                Service {
                    opts,
                    asked: asked.clone(),
                },
            )
            .unwrap()
            .serve_at("/fake/collection", Collection(opts))
            .unwrap()
            .serve_at("/fake/session", Session)
            .unwrap()
            .build()
            .unwrap();
        FakeSecrets { _conn: conn, asked }
    }

    /// The algorithms clients asked for, in order.
    pub fn algorithms(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}
