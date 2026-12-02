//! PHP's `Crypt::encrypt` for strings.
//!
//! `laravel::crypt` reads and writes PHP's payloads (AES-256-CBC, the base64 JSON of `iv`, `value`,
//! `mac` and `tag`), and its `encrypt_string` is PHP's `Crypt::encryptString`, which the `encrypted`
//! cast uses, so `Encrypted<String>` holds those columns. PHP's `Crypt::encrypt` instead encrypts the
//! value's `serialize()`, where `laravel::crypt::encrypt` encrypts JSON; `EncryptedValueCast`
//! (`licenses.key`) uses it. [`SerializedString`] is that column's value. `tests/it/crypt.rs` proves
//! both formats against PHP.

use std::ops::Deref;

use laravel::crypt::{Encryptable, Encrypter};

/// A string that PHP's `Crypt::encrypt` encrypted as its `serialize()` (`s:5:"hello";`), for an
/// `Encrypted<SerializedString>` column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SerializedString(pub String);

impl SerializedString {
    /// PHP's `Crypt::encrypt($string)`.
    pub fn encrypt(&self, encrypter: &Encrypter) -> laravel::Result<String> {
        Ok(encrypter.encrypt_string(&format!("s:{}:\"{}\";", self.0.len(), self.0))?)
    }

    /// PHP's `Crypt::decrypt`, for a payload that holds a serialized string.
    pub fn decrypt(payload: &str, encrypter: &Encrypter) -> laravel::Result<Self> {
        Ok(Self::decrypt_with_key(payload, encrypter)?.0)
    }

    fn decrypt_with_key(payload: &str, encrypter: &Encrypter) -> laravel::Result<(Self, usize)> {
        let (serialized, key) = encrypter.decrypt_string_with_key(payload)?;
        let value = unserialize_string(&serialized)
            .ok_or_else(|| laravel::Error::msg("the decrypted value isn't a serialized PHP string"))?;

        Ok((Self(value.to_owned()), key))
    }
}

/// The string in `s:<byte length>:"<bytes>";`, the only form `serialize()` gives a string.
fn unserialize_string(serialized: &str) -> Option<&str> {
    let (length, rest) = serialized.strip_prefix("s:")?.split_once(':')?;
    let length: usize = length.parse().ok()?;
    let rest = rest.strip_prefix('"')?;
    let value = rest.get(..length)?;

    (rest.get(length..)? == "\";").then_some(value)
}

impl Deref for SerializedString {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl From<&str> for SerializedString {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl Encryptable for SerializedString {
    fn __encrypt(&self, encrypter: &Encrypter) -> laravel::Result<String> {
        self.encrypt(encrypter)
    }

    fn __decrypt(payload: &str, encrypter: &Encrypter) -> laravel::Result<(Self, bool)> {
        let (value, key) = Self::decrypt_with_key(payload, encrypter)?;

        Ok((value, key > 0))
    }

    fn __same(&self, other: &Self) -> bool {
        self == other
    }
}
