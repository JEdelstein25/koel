//! Credential public keys (COSE, RFC 9052) and the two signature algorithms webauthn-lib's
//! `CeremonyStepManagerFactory` registers: ES256 and RS256 (web-auth/cose-lib).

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

/// A credential public key as webauthn-lib's `getCoseKey` reads it: one CBOR map, nothing after.
fn key(public_key: &[u8]) -> Result<Cbor, VerificationError> {
    let key =
        cbor::decode_all(public_key).map_err(|_| VerificationError::new("Invalid key. Presence of extra bytes."))?;
    if !matches!(key, Cbor::Map(_)) || key.int_entry(KEY_TYPE).is_none() {
        return Err(VerificationError::new("Invalid attestation object. Unexpected object."));
    }

    Ok(key)
}

/// The key's `alg`, which registration checks against the offered algorithms.
pub fn algorithm(public_key: &[u8]) -> Result<i128, VerificationError> {
    key(public_key)?
        .int_entry(ALGORITHM)
        .and_then(Cbor::as_int)
        .ok_or_else(|| VerificationError::new("Invalid key: the algorithm is not defined."))
}

/// Whether `signature` signs `data` with the key, by the key's algorithm.
pub fn verify(public_key: &[u8], data: &[u8], signature: &[u8]) -> Result<bool, VerificationError> {
    let key = key(public_key)?;
    let bytes = |label: i128| match key.int_entry(label) {
        Some(Cbor::Bytes(bytes)) => Ok(bytes.as_slice()),
        _ => Err(VerificationError::new("Invalid key.")),
    };
    let kty = key.int_entry(KEY_TYPE).and_then(Cbor::as_int);

    match key.int_entry(ALGORITHM).and_then(Cbor::as_int) {
        Some(ES256) => {
            if kty != Some(EC2) || key.int_entry(-1).and_then(Cbor::as_int) != Some(P256) {
                return Err(VerificationError::new("This key cannot be used with this algorithm"));
            }
            let (x, y) = (bytes(-2)?, bytes(-3)?);
            if x.len() != 32 || y.len() != 32 {
                return Ok(false);
            }
            let point = [&[0x04], x, y].concat();
            let Ok(verifying_key) = p256::ecdsa::VerifyingKey::from_sec1_bytes(&point) else {
                return Ok(false);
            };
            // `CoseSignatureFixer`: authenticators send DER; 64 bytes are already `r || s`.
            let signature = if signature.len() == 64 {
                p256::ecdsa::Signature::from_slice(signature)
            } else {
                p256::ecdsa::Signature::from_der(signature)
            };

            Ok(signature.is_ok_and(|signature| verifying_key.verify(data, &signature).is_ok()))
        }
        Some(RS256) => {
            if kty != Some(RSA) {
                return Err(VerificationError::new("This key cannot be used with this algorithm"));
            }
            let (n, e) = (bytes(-1)?, bytes(-2)?);
            let Ok(public_key) =
                rsa::PublicKey::new(BoxedUint::from_be_slice_vartime(n), BoxedUint::from_be_slice_vartime(e))
            else {
                return Ok(false);
            };
            let verifying_key = rsa::pkcs1v15::VerifyingKey::<sha2::Sha256>::new(public_key);
            let Ok(signature) = rsa::pkcs1v15::Signature::try_from(signature) else {
                return Ok(false);
            };

            Ok(verifying_key.verify(data, &signature).is_ok())
        }
        _ => Err(VerificationError::new(
            "Invalid algorithm identifier. Should refer to a signature algorithm",
        )),
    }
}
