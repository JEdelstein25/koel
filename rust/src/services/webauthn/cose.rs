//! Credential public keys (COSE, RFC 9052) and the two signature algorithms webauthn-lib's
//! `CeremonyStepManagerFactory` registers: ES256 and RS256 (web-auth/cose-lib).
//!
//! cose-lib rejects a key or signature it can't use with an `InvalidArgumentException`, which isn't
//! one of webauthn-lib's exceptions, so koel answers it with a 500: those are
//! [`VerificationError::unexpected`]. It reads the key as spomky-labs/cbor-php normalizes it: integers
//! become numeric strings, and map keys that are canonical decimal strings become integer keys, the
//! last one winning.

use p256::ecdsa::signature::Verifier;
use rsa::BoxedUint;

use super::VerificationError;
use super::cbor::{self, Cbor};

pub const ES256: i128 = -7;
pub const RS256: i128 = -257;

const KEY_TYPE: i128 = 1;
const ALGORITHM: i128 = 3;
const EC2: i128 = 2;
const RSA: i128 = 3;
const P256: i128 = 1;
/// cose-lib's `CoseSignatureFixer::ES256_SIGNATURE_LENGTH`: `r || s`.
const ES256_SIGNATURE_LENGTH: usize = 64;

/// A credential public key as webauthn-lib's `getCoseKey` reads it: one CBOR map, nothing after,
/// with a `kty` (`Key::create`).
fn key(public_key: &[u8]) -> Result<Key, VerificationError> {
    let key =
        cbor::decode_all(public_key).map_err(|_| VerificationError::new("Invalid key. Presence of extra bytes."))?;
    let Cbor::Map(entries) = key else {
        return Err(VerificationError::new("Invalid attestation object. Unexpected object."));
    };
    let key = Key(entries);
    if key.get(KEY_TYPE).is_none() {
        return Err(VerificationError::unexpected("Invalid key: the type is not defined"));
    }

    Ok(key)
}

/// The key's `alg` (`Key::alg()`), which registration checks against the offered algorithms.
pub fn algorithm(public_key: &[u8]) -> Result<i128, VerificationError> {
    key(public_key)?.algorithm()
}

/// Whether `signature` signs `data` with the key, by the key's algorithm (`CheckSignature`).
pub fn verify(public_key: &[u8], data: &[u8], signature: &[u8]) -> Result<bool, VerificationError> {
    let key = key(public_key)?;

    match key.algorithm()? {
        ES256 => {
            // `CoseSignatureFixer`: authenticators send DER; 64 bytes are already `r || s`.
            let signature = if signature.len() == ES256_SIGNATURE_LENGTH {
                signature.to_vec()
            } else {
                signature_from_asn1(signature)?
            };
            // `Ec2Key::create` and `ECDSA::handleKey`.
            if !key.has_type(EC2, "EC") {
                return Err(VerificationError::unexpected(
                    "Invalid EC2 key. The key type does not correspond to an EC2 key",
                ));
            }
            let (Some(x), Some(y)) = (key.string(-2), key.string(-3)) else {
                return Err(VerificationError::unexpected(
                    "Invalid EC2 key. The curve or the \"x/y\" coordinates are missing",
                ));
            };
            if key.integer_entry(-1) != Some(P256) && key.string(-1).as_deref() != Some(b"P-256") {
                return Err(VerificationError::unexpected(
                    "This key cannot be used with this algorithm",
                ));
            }
            if x.len() != 32
                || y.len() != 32
                || key.get(-4).is_some_and(|d| key_string(d).is_none_or(|d| d.len() != 32))
            {
                return Err(VerificationError::unexpected("Invalid length for x coordinate"));
            }

            let point = [&[0x04], x.as_slice(), y.as_slice()].concat();
            let Ok(verifying_key) = p256::ecdsa::VerifyingKey::from_sec1_bytes(&point) else {
                return Ok(false);
            };
            // `ECDSA::verify`: an `r` or `s` of zero, or not below the order, is an invalid signature.
            let Ok(signature) = p256::ecdsa::Signature::from_slice(&signature) else {
                return Ok(false);
            };

            Ok(verifying_key.verify(data, &signature).is_ok())
        }
        RS256 => {
            // `RsaKey::create`.
            if !key.has_type(RSA, "RSA") {
                return Err(VerificationError::unexpected(
                    "Invalid RSA key. The key type does not correspond to a RSA key",
                ));
            }
            let (Some(n), Some(e)) = (key.string(-1), key.string(-2)) else {
                return Err(VerificationError::unexpected(
                    "Invalid RSA key. The modulus or the exponent is missing",
                ));
            };
            if n.is_empty() || e.is_empty() || n.iter().all(|&byte| byte == 0) {
                return Err(VerificationError::unexpected(
                    "Invalid RSA key. The modulus shall not be zero",
                ));
            }

            let Ok(public_key) = rsa::PublicKey::new(
                BoxedUint::from_be_slice_vartime(&n),
                BoxedUint::from_be_slice_vartime(&e),
            ) else {
                return Ok(false);
            };
            let verifying_key = rsa::pkcs1v15::VerifyingKey::<sha2::Sha256>::new(public_key);
            let Ok(signature) = rsa::pkcs1v15::Signature::try_from(signature) else {
                return Ok(false);
            };

            Ok(verifying_key.verify(data, &signature).is_ok())
        }
        // `Manager::get`.
        _ => Err(VerificationError::unexpected("Unsupported algorithm")),
    }
}

/// A COSE key's entries, looked up as the PHP array cbor-php normalizes the map to.
struct Key(Vec<(Cbor, Cbor)>);

impl Key {
    fn get(&self, label: i128) -> Option<&Cbor> {
        self.0
            .iter()
            .rev()
            .find(|(key, _)| array_key(key) == Some(label))
            .map(|(_, value)| value)
    }

    /// A value PHP holds as a string (`is_string`), as its bytes.
    fn string(&self, label: i128) -> Option<Vec<u8>> {
        self.get(label).and_then(key_string)
    }

    /// `Key::normalizeIntegerEntries`: an integer, or a string of digits read as one.
    fn integer_entry(&self, label: i128) -> Option<i128> {
        let text = self.string(label)?;
        let text = std::str::from_utf8(&text).ok()?;
        let digits = text.strip_prefix('-').unwrap_or(text);
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }

        text.parse().ok()
    }

    fn has_type(&self, kty: i128, name: &str) -> bool {
        self.integer_entry(KEY_TYPE) == Some(kty) || self.string(KEY_TYPE).as_deref() == Some(name.as_bytes())
    }

    /// `Key::alg()`: an integer, or a string `FILTER_VALIDATE_INT` accepts.
    fn algorithm(&self) -> Result<i128, VerificationError> {
        let Some(value) = self.get(ALGORITHM) else {
            return Err(VerificationError::unexpected("The key has no data at index 3"));
        };
        key_string(value)
            .and_then(|text| filter_validate_int(&text))
            .ok_or_else(|| {
                VerificationError::unexpected(
                    "Invalid key: the \"alg\" parameter must be an integer algorithm identifier",
                )
            })
    }
}

/// What cbor-php's `normalize()` makes a string: byte and text strings, and integers, which it
/// renders in decimal.
fn key_string(value: &Cbor) -> Option<Vec<u8>> {
    match value {
        Cbor::Bytes(bytes) => Some(bytes.clone()),
        Cbor::Text(text) => Some(text.clone().into_bytes()),
        Cbor::Unsigned(_) | Cbor::Negative(_) => value.as_int().map(|n| n.to_string().into_bytes()),
        _ => None,
    }
}

/// The integer key PHP gives a normalized map key: a canonical decimal string becomes an integer.
fn array_key(key: &Cbor) -> Option<i128> {
    let text = key_string(key)?;
    let text = std::str::from_utf8(&text).ok()?;
    let digits = text.strip_prefix('-').unwrap_or(text);
    let canonical = (digits == "0" && text == "0")
        || digits.starts_with(|c: char| ('1'..='9').contains(&c)) && digits.bytes().all(|byte| byte.is_ascii_digit());

    canonical.then(|| text.parse().ok()).flatten()
}

/// PHP's `filter_var($value, FILTER_VALIDATE_INT)`: surrounding whitespace, an optional sign, and
/// no leading zeros.
fn filter_validate_int(text: &[u8]) -> Option<i128> {
    let text = std::str::from_utf8(text)
        .ok()?
        .trim_matches([' ', '\t', '\n', '\r', '\x0b']);
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    let valid = (digits == "0")
        || digits.starts_with(|c: char| ('1'..='9').contains(&c)) && digits.bytes().all(|byte| byte.is_ascii_digit());
    if !valid {
        return None;
    }

    text.parse::<i64>().ok().map(i128::from)
}

/// cose-lib's `ECSignature::fromAsn1` for ES256: a DER `Ecdsa-Sig-Value` as `r || s`, or the
/// `InvalidArgumentException` it throws.
fn signature_from_asn1(der: &[u8]) -> Result<Vec<u8>, VerificationError> {
    let fail = |message: &str| Err(VerificationError::unexpected(format!("Invalid data. {message}")));
    let mut position = 0;

    if der.first() != Some(&0x30) {
        return fail("Should start with a sequence.");
    }
    position += 1;
    let length = asn1_length(der, &mut position)?;
    if length != der.len() - position {
        return fail("Sequence length mismatch.");
    }

    let mut raw = Vec::with_capacity(ES256_SIGNATURE_LENGTH);
    for _ in 0..2 {
        let integer = asn1_integer(der, &mut position)?;
        raw.extend(std::iter::repeat_n(0, 32 - integer.len()));
        raw.extend_from_slice(integer);
    }

    Ok(raw)
}

fn asn1_length(der: &[u8], position: &mut usize) -> Result<usize, VerificationError> {
    let mut next = || {
        let byte = der.get(*position).copied();
        *position += 1;
        byte.ok_or_else(|| VerificationError::unexpected("Invalid data. Truncated length."))
    };

    match next()? {
        first if first < 0x80 => Ok(usize::from(first)),
        0x81 => match next()? {
            value if value < 0x80 => Err(VerificationError::unexpected(
                "Invalid data. Non-minimal length encoding.",
            )),
            value => Ok(usize::from(value)),
        },
        _ => Err(VerificationError::unexpected(
            "Invalid data. Unsupported length encoding.",
        )),
    }
}

fn asn1_integer<'a>(der: &'a [u8], position: &mut usize) -> Result<&'a [u8], VerificationError> {
    let fail = |message: &str| Err(VerificationError::unexpected(format!("Invalid data. {message}")));

    if der.get(*position) != Some(&0x02) {
        return fail("Should contain an integer.");
    }
    *position += 1;
    let length = asn1_length(der, position)?;
    if length == 0 {
        return fail("Empty integer.");
    }
    let Some(mut content) = der.get(*position..*position + length) else {
        return fail("Truncated integer.");
    };
    *position += length;

    if content[0] >= 0x80 {
        return fail("Negative integer.");
    }
    if content[0] == 0 {
        if content.len() == 1 {
            return Err(VerificationError::unexpected(
                "Invalid signature. R and S must be positive integers.",
            ));
        }
        if content[1] < 0x80 {
            return fail("Non-minimal integer.");
        }
        content = &content[1..];
    }
    if content.len() > 32 {
        return fail("The integer is too large for the curve.");
    }

    Ok(content)
}
