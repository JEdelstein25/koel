//! JSON that koel keeps in plain text columns.

use std::fmt;
use std::ops::{Deref, DerefMut};

use laravel::db::{AnyRow, Decode, Nullable, Value};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// A value that a PHP cast keeps as JSON in a text column, such as `playlists.rules` or
/// `podcasts.metadata`. The framework's `Json` reads only native JSON columns, and koel's are
/// `text` on PostgreSQL.
///
/// It reads the way koel's casts do, which never fail: SQL NULL and text that doesn't decode into
/// `T` read as `T::default()`. It writes what PHP's `json_encode` writes ([`json_encode`]), and
/// writes SQL NULL when `T` serializes to `null`, such as a `None`.
///
/// [`json_encode`]: crate::helpers::json_encode
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JsonText<T>(pub T);

impl<T> JsonText<T> {
    pub fn into_inner(self) -> T {
        self.0
    }
}

impl<T: Serialize> JsonText<T> {
    /// The text PHP's `json_encode` gives for the value, or `None` for `null`.
    pub fn encode(&self) -> Option<String> {
        let json = serde_json::to_value(&self.0).ok()?;

        (!json.is_null()).then(|| crate::helpers::json_encode(&json))
    }
}

impl<T> Deref for JsonText<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> DerefMut for JsonText<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

impl<T: fmt::Debug> fmt::Debug for JsonText<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl<T> From<T> for JsonText<T> {
    fn from(value: T) -> Self {
        Self(value)
    }
}

impl<T: DeserializeOwned + Default> Decode for JsonText<T> {
    const NULLABLE: bool = true;

    fn decode(row: &AnyRow, index: usize) -> laravel::Result<Self> {
        let text = Option::<String>::decode(row, index)?;

        Ok(Self(
            text.and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default(),
        ))
    }
}

impl<T> Nullable for JsonText<T> {
    fn null() -> Value<'static> {
        Value::Text(None)
    }
}

impl<T: Serialize> From<JsonText<T>> for Value<'_> {
    fn from(value: JsonText<T>) -> Self {
        Value::Text(value.encode().map(Into::into))
    }
}

impl<'a, T: Serialize> From<&'a JsonText<T>> for Value<'a> {
    fn from(value: &'a JsonText<T>) -> Self {
        Value::Text(value.encode().map(Into::into))
    }
}

impl<'a, T: Serialize> From<&&'a JsonText<T>> for Value<'a> {
    fn from(value: &&'a JsonText<T>) -> Self {
        Value::Text(value.encode().map(Into::into))
    }
}
