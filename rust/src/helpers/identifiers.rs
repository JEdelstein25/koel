//! Identifiers that tests can freeze to a known value.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use laravel::config::{Env, Section};
use laravel::context::Context;

/// An identifier generator whose value a test can freeze.
///
/// The frozen value belongs to the application: every request, command, and job it runs sees it,
/// and tests running alongside, each with its own application, don't. Outside the application,
/// [`generate`](Self::generate) always makes a new identifier.
pub trait TestableIdentifier {
    /// The key the frozen value is kept under.
    const KEY: &'static str;

    fn new_identifier() -> String;

    /// The frozen value, or a new identifier.
    fn generate() -> String {
        Context::current()
            .and_then(|_| frozen().get(Self::KEY))
            .filter(|value| !value.is_empty())
            .unwrap_or_else(Self::new_identifier)
    }

    /// Freezes the identifier to `value`, or to a new identifier, and returns it.
    ///
    /// # Panics
    ///
    /// Panics outside the application.
    fn freeze(value: Option<&str>) -> String {
        let value = value.map_or_else(Self::new_identifier, str::to_owned);
        frozen().set(Self::KEY, Some(value.clone()));

        value
    }

    /// # Panics
    ///
    /// Panics outside the application.
    fn unfreeze() {
        frozen().set(Self::KEY, None);
    }
}

/// The frozen identifiers of one application. They live in its configuration, the application-wide
/// state that helpers reach without `.await`; nothing is read from the environment.
#[derive(Clone, Debug, Section)]
pub struct FrozenIdentifiers {
    #[env(with = no_frozen_identifiers)]
    values: Arc<Mutex<HashMap<&'static str, String>>>,
}

impl FrozenIdentifiers {
    fn get(&self, key: &str) -> Option<String> {
        self.values
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .cloned()
    }

    fn set(&self, key: &'static str, value: Option<String>) {
        let mut values = self.values.lock().unwrap_or_else(PoisonError::into_inner);

        match value {
            Some(value) => values.insert(key, value),
            None => values.remove(key),
        };
    }
}

#[allow(clippy::unnecessary_wraps, reason = "the config section derive expects an Option")]
fn no_frozen_identifiers(_: &Env) -> Option<Arc<Mutex<HashMap<&'static str, String>>>> {
    Some(Arc::default())
}

fn frozen() -> FrozenIdentifiers {
    laravel::config().section::<FrozenIdentifiers>().clone()
}

/// A random (version 4) UUID, such as `0b9d3a52-5e8c-4f43-9a61-2c7e8a1f4d90`.
pub struct Uuid;

impl Uuid {
    /// Matches a UUID in koel's lowercase form.
    pub const REGEX: &str = "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";
}

impl TestableIdentifier for Uuid {
    const KEY: &'static str = "uuid";

    fn new_identifier() -> String {
        laravel::str::uuid().to_string()
    }
}

/// A lowercase ULID, such as `01k7xrwx0e4cmfrgz8f5t0xfjn`.
pub struct Ulid;

impl TestableIdentifier for Ulid {
    const KEY: &'static str = "ulid";

    fn new_identifier() -> String {
        laravel::str::ulid().to_string().to_lowercase()
    }
}
