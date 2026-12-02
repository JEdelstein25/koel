//! The parts of web-auth/webauthn-lib 5.3 that laravel/passkeys uses, ported so that Rust reads
//! and writes what PHP does: the credential a browser sends (`PublicKeyCredential` as
//! `WebAuthn::fromJson` reads it), the registration and request options (`toBrowserArray`), the
//! `passkeys.credential` JSON (`CredentialRecord`), and the creation and request ceremonies
//! (`CeremonyStepManagerFactory` with "none" attestation, ES256 and RS256, and allowed origins).
//!
//! Every way a ceremony fails is a [`VerificationError`]: PHP's `WebauthnException`, which
//! koel's passkey service turns into one message per ceremony, or another exception (cose-lib's
//! `InvalidArgumentException`), which it doesn't catch. A credential that can't be read at all is
//! [`InvalidData`].

pub mod cbor;
pub mod cose;

use base64::Engine;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use cbor::Cbor;

/// A ceremony check that failed.
#[derive(Debug)]
pub enum VerificationError {
    /// PHP's `WebauthnException`.
    Ceremony(String),
    /// Any other exception, which koel answers with a 500.
    Unexpected(String),
}

impl VerificationError {
    pub fn new(message: impl Into<String>) -> Self {
        Self::Ceremony(message.into())
    }

    pub fn unexpected(message: impl Into<String>) -> Self {
        Self::Unexpected(message.into())
    }
}

/// A credential that can't be deserialized (any exception `WebAuthn::fromJson` throws).
#[derive(Debug)]
pub struct InvalidData;

type Checked<T = ()> = Result<T, VerificationError>;

const FLAG_UP: u8 = 0b0000_0001;
const FLAG_UV: u8 = 0b0000_0100;
const FLAG_BE: u8 = 0b0000_1000;
const FLAG_BS: u8 = 0b0001_0000;
const FLAG_AT: u8 = 0b0100_0000;
const FLAG_ED: u8 = 0b1000_0000;

// ------------------------------------------------------------------ base64

const LENIENT: GeneralPurposeConfig = GeneralPurposeConfig::new()
    .with_decode_padding_mode(DecodePaddingMode::Indifferent)
    .with_decode_allow_trailing_bits(true);
const URL_SAFE_LENIENT: GeneralPurpose = GeneralPurpose::new(&alphabet::URL_SAFE, LENIENT);
const STANDARD_LENIENT: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, LENIENT);
const URL_SAFE_NO_PADDING: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::RequireNone)
        .with_decode_allow_trailing_bits(true),
);

/// `Base64UrlSafe::encodeUnpadded`.
pub fn b64u(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// `Base64UrlSafe::decodeNoPadding`: URL-safe, padding refused.
pub fn b64u_decode(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PADDING.decode(text).ok()
}

/// webauthn-lib's `Base64::decode`: URL-safe, else standard, padded or not.
fn lenient_decode(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_LENIENT
        .decode(text)
        .or_else(|_| STANDARD_LENIENT.decode(text))
        .ok()
}

fn equal(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

// ------------------------------------------------------------------ the credential a browser sends

/// `CollectedClientData`: the decoded `clientDataJSON`.
#[derive(Debug)]
pub struct ClientData {
    raw: Vec<u8>,
    kind: String,
    challenge: Vec<u8>,
    pub origin: String,
    top_origin: Option<String>,
}

/// `AttestedCredentialData`.
#[derive(Debug)]
struct AttestedCredential {
    aaguid: [u8; 16],
    credential_id: Vec<u8>,
    public_key: Vec<u8>,
}

/// `AuthenticatorData`.
#[derive(Debug)]
struct AuthenticatorData {
    raw: Vec<u8>,
    rp_id_hash: Vec<u8>,
    flags: u8,
    sign_count: u32,
    attested: Option<AttestedCredential>,
}

impl AuthenticatorData {
    const fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

/// `AuthenticatorAttestationResponse`, with the "none" attestation statement, the only format
/// laravel/passkeys registers.
#[derive(Debug)]
pub struct AttestationResponse {
    client_data: ClientData,
    auth_data: AuthenticatorData,
    transports: Value,
}

/// `AuthenticatorAssertionResponse`.
#[derive(Debug)]
pub struct AssertionResponse {
    client_data: ClientData,
    auth_data: AuthenticatorData,
    signature: Vec<u8>,
    user_handle: Option<Vec<u8>>,
}

#[derive(Debug)]
pub enum Response {
    Attestation(AttestationResponse),
    Assertion(AssertionResponse),
}

/// `PublicKeyCredential`.
#[derive(Debug)]
pub struct Credential {
    pub raw_id: Vec<u8>,
    pub response: Response,
}

impl Credential {
    /// `WebAuthn::fromJson($json, PublicKeyCredential::class)`.
    pub fn from_json(value: &Value) -> Result<Self, InvalidData> {
        fn text<'a>(object: &'a Map<String, Value>, key: &str) -> Result<&'a str, InvalidData> {
            object.get(key).and_then(Value::as_str).ok_or(InvalidData)
        }
        let object = value.as_object().ok_or(InvalidData)?;

        let id = b64u_decode(text(object, "id")?).ok_or(InvalidData)?;
        let raw_id = lenient_decode(text(object, "rawId")?).ok_or(InvalidData)?;
        if !equal(&id, &raw_id) {
            return Err(InvalidData);
        }

        let response = object.get("response").and_then(Value::as_object).ok_or(InvalidData)?;
        let client_data = || ClientData::from_bytes(b64u_decode(text(response, "clientDataJSON")?).ok_or(InvalidData)?);

        let response = if response.contains_key("attestationObject") {
            let client_data = client_data()?;
            let attestation = lenient_decode(text(response, "attestationObject")?).ok_or(InvalidData)?;
            let transports = match response.get("transports") {
                None | Some(Value::Null) => json!([]),
                Some(transports @ (Value::Array(_) | Value::Object(_))) => transports.clone(),
                Some(_) => return Err(InvalidData),
            };

            Response::Attestation(AttestationResponse {
                client_data,
                auth_data: attestation_auth_data(&attestation)?,
                transports,
            })
        } else if response.contains_key("signature") {
            let auth_data = lenient_decode(text(response, "authenticatorData")?).ok_or(InvalidData)?;
            let signature = lenient_decode(text(response, "signature")?).ok_or(InvalidData)?;
            let user_handle = match response.get("userHandle") {
                None | Some(Value::Null) => None,
                Some(Value::String(handle)) if handle.is_empty() => None,
                Some(Value::String(handle)) => Some(lenient_decode(handle).ok_or(InvalidData)?),
                Some(_) => return Err(InvalidData),
            };

            Response::Assertion(AssertionResponse {
                client_data: client_data()?,
                auth_data: AuthenticatorData::from_bytes(auth_data)?,
                signature,
                user_handle,
            })
        } else {
            return Err(InvalidData);
        };

        Ok(Self { raw_id, response })
    }

    pub fn client_data(&self) -> &ClientData {
        match &self.response {
            Response::Attestation(response) => &response.client_data,
            Response::Assertion(response) => &response.client_data,
        }
    }
}

impl ClientData {
    fn from_bytes(raw: Vec<u8>) -> Result<Self, InvalidData> {
        let data: Value = serde_json::from_slice(&raw).map_err(|_| InvalidData)?;
        let field = |key: &str| data.get(key).filter(|value| !value.is_null());

        let kind = match field("type") {
            Some(Value::String(kind)) if !kind.is_empty() => kind.clone(),
            _ => return Err(InvalidData),
        };
        let challenge = match field("challenge") {
            None => Vec::new(),
            Some(Value::String(challenge)) => b64u_decode(challenge).ok_or(InvalidData)?,
            Some(_) => return Err(InvalidData),
        };
        if challenge.is_empty() {
            return Err(InvalidData);
        }
        let origin = match field("origin") {
            Some(Value::String(origin)) if !origin.is_empty() => origin.clone(),
            _ => return Err(InvalidData),
        };
        let top_origin = match field("topOrigin") {
            None => None,
            Some(Value::String(top_origin)) => Some(top_origin.clone()),
            Some(_) => return Err(InvalidData),
        };
        if field("crossOrigin").is_some_and(|cross_origin| !cross_origin.is_boolean()) {
            return Err(InvalidData);
        }

        Ok(Self {
            raw,
            kind,
            challenge,
            origin,
            top_origin,
        })
    }
}

/// `AttestationObjectDenormalizer` and the "none" `AttestationStatementSupport`'s `load`: the
/// authenticator data of an attestation object whose format is "none" with an empty statement.
fn attestation_auth_data(bytes: &[u8]) -> Result<AuthenticatorData, InvalidData> {
    let object = cbor::decode_all(bytes).map_err(|_| InvalidData)?;
    let auth_data = match object.text_entry("authData") {
        Some(Cbor::Bytes(bytes)) => bytes.clone(),
        Some(Cbor::Text(text)) => text.clone().into_bytes(),
        _ => return Err(InvalidData),
    };
    if !matches!(object.text_entry("fmt"), Some(Cbor::Text(format)) if format == "none") {
        return Err(InvalidData);
    }
    match object.text_entry("attStmt") {
        None | Some(Cbor::Null) => {}
        Some(Cbor::Map(entries)) if entries.is_empty() => {}
        Some(Cbor::Array(items)) if items.is_empty() => {}
        Some(_) => return Err(InvalidData),
    }

    AuthenticatorData::from_bytes(auth_data)
}

impl AuthenticatorData {
    /// `AuthenticatorDataDenormalizer`.
    fn from_bytes(raw: Vec<u8>) -> Result<Self, InvalidData> {
        let mut cursor = Cursor(raw.as_slice());

        let rp_id_hash = cursor.take(32)?.to_vec();
        let flags = cursor.take(1)?[0];
        let sign_count = u32::from_be_bytes(cursor.take(4)?.try_into().map_err(|_| InvalidData)?);

        let attested = if flags & FLAG_AT != 0 {
            let aaguid: [u8; 16] = cursor.take(16)?.try_into().map_err(|_| InvalidData)?;
            let length = cursor.take(2)?;
            let credential_id = cursor
                .take(usize::from(u16::from_be_bytes([length[0], length[1]])))?
                .to_vec();
            let public_key = cursor.map()?.to_vec();

            Some(AttestedCredential {
                aaguid,
                credential_id,
                public_key,
            })
        } else {
            None
        };
        if flags & FLAG_ED != 0 {
            cursor.map()?;
        }
        if !cursor.0.is_empty() {
            return Err(InvalidData);
        }

        Ok(Self {
            raw,
            rp_id_hash,
            flags,
            sign_count,
            attested,
        })
    }
}

/// Reads authenticator data front to back (`StringStream`).
struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], InvalidData> {
        if self.0.len() < count {
            return Err(InvalidData);
        }
        let (taken, rest) = self.0.split_at(count);
        self.0 = rest;

        Ok(taken)
    }

    /// The bytes of the CBOR map that comes next.
    fn map(&mut self) -> Result<&'a [u8], InvalidData> {
        let (item, read) = cbor::decode(self.0).map_err(|_| InvalidData)?;
        if !matches!(item, Cbor::Map(_)) {
            return Err(InvalidData);
        }

        self.take(read)
    }
}

// ------------------------------------------------------------------ options

/// `PublicKeyCredentialUserEntity`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UserEntity {
    pub id: Vec<u8>,
    pub name: String,
    pub display_name: String,
}

/// `PublicKeyCredentialCreationOptions` as `GenerateRegistrationOptions` makes them: ES256 and
/// RS256, a required discoverable credential with user verification, and no attestation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreationOptions {
    pub challenge: Vec<u8>,
    pub timeout: u64,
    pub rp_id: String,
    pub user: UserEntity,
    pub exclude_credentials: Vec<Vec<u8>>,
}

/// `PublicKeyCredentialRequestOptions` as `GenerateVerificationOptions` makes them, with user
/// verification required.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestOptions {
    pub challenge: Vec<u8>,
    pub timeout: u64,
    pub rp_id: String,
    pub allow_credentials: Vec<Vec<u8>>,
}

fn descriptors(ids: &[Vec<u8>]) -> Value {
    ids.iter()
        .map(|id| json!({ "type": "public-key", "id": b64u(id) }))
        .collect()
}

impl CreationOptions {
    /// `WebAuthn::toBrowserArray($options)`.
    pub fn to_browser(&self) -> Value {
        json!({
            "challenge": b64u(&self.challenge),
            "timeout": self.timeout,
            "rp": { "id": self.rp_id, "name": self.rp_id },
            "user": {
                "id": b64u(&self.user.id),
                "name": self.user.name,
                "displayName": self.user.display_name,
            },
            "pubKeyCredParams": [
                { "type": "public-key", "alg": cose::ES256 as i64 },
                { "type": "public-key", "alg": cose::RS256 as i64 },
            ],
            "authenticatorSelection": {
                "requireResidentKey": true,
                "userVerification": "required",
                "residentKey": "required",
            },
            "attestation": "none",
            "excludeCredentials": descriptors(&self.exclude_credentials),
        })
    }
}

impl RequestOptions {
    /// `WebAuthn::toBrowserArray($options)`.
    pub fn to_browser(&self) -> Value {
        json!({
            "challenge": b64u(&self.challenge),
            "timeout": self.timeout,
            "rpId": self.rp_id,
            "allowCredentials": descriptors(&self.allow_credentials),
            "userVerification": "required",
        })
    }
}

/// 32 random bytes (`random_bytes(32)`).
pub fn challenge() -> Vec<u8> {
    let mut bytes = vec![0; 32];
    getrandom::fill(&mut bytes).expect("the operating system's random number generator works");
    bytes
}

// ------------------------------------------------------------------ the stored credential

/// `CredentialRecord`, stored in `passkeys.credential` by its normalizer.
#[derive(Clone, Debug, PartialEq)]
pub struct CredentialRecord {
    pub id: Vec<u8>,
    pub kind: String,
    pub transports: Value,
    pub attestation_type: String,
    pub trust_path: Value,
    pub aaguid: String,
    pub public_key: Vec<u8>,
    pub user_handle: Vec<u8>,
    pub counter: u64,
    pub other_ui: Option<Value>,
    pub backup_eligible: Option<bool>,
    pub backup_status: Option<bool>,
    pub uv_initialized: Option<bool>,
}

impl CredentialRecord {
    /// `CredentialRecordDenormalizer`.
    pub fn from_json(value: &Value) -> laravel::Result<Self> {
        let invalid = || laravel::Error::msg("the stored passkey credential can't be read");
        let text = |key: &str| value.get(key).and_then(Value::as_str).ok_or_else(invalid);
        let bytes = |key: &str| lenient_decode(text(key)?).ok_or_else(invalid);
        let flag = |key: &str| match value.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Bool(flag)) => Ok(Some(*flag)),
            Some(_) => Err(invalid()),
        };

        Ok(Self {
            id: bytes("publicKeyCredentialId")?,
            kind: text("type")?.to_owned(),
            transports: value
                .get("transports")
                .filter(|t| t.is_array() || t.is_object())
                .cloned()
                .ok_or_else(invalid)?,
            attestation_type: text("attestationType")?.to_owned(),
            trust_path: match value.get("trustPath").and_then(|path| path.get("x5c")) {
                Some(certificates) => json!({ "x5c": certificates }),
                None => json!([]),
            },
            aaguid: normalize_uuid(text("aaguid")?).ok_or_else(invalid)?,
            public_key: bytes("credentialPublicKey")?,
            user_handle: bytes("userHandle")?,
            counter: value.get("counter").and_then(Value::as_u64).ok_or_else(invalid)?,
            other_ui: value.get("otherUI").filter(|ui| !ui.is_null()).cloned(),
            backup_eligible: flag("backupEligible")?,
            backup_status: flag("backupStatus")?,
            uv_initialized: flag("uvInitialized")?,
        })
    }

    /// The normalizer's array, without nulls, as `json_decode(WebAuthn::toJson($source), true)`.
    pub fn to_json(&self) -> Value {
        let mut record = Map::new();
        record.insert("publicKeyCredentialId".into(), b64u(&self.id).into());
        record.insert("type".into(), self.kind.clone().into());
        record.insert("transports".into(), self.transports.clone());
        record.insert("attestationType".into(), self.attestation_type.clone().into());
        record.insert("trustPath".into(), self.trust_path.clone());
        record.insert("aaguid".into(), self.aaguid.clone().into());
        record.insert("credentialPublicKey".into(), b64u(&self.public_key).into());
        record.insert("userHandle".into(), b64u(&self.user_handle).into());
        record.insert("counter".into(), self.counter.into());
        if let Some(other_ui) = &self.other_ui {
            record.insert("otherUI".into(), other_ui.clone());
        }
        for (key, flag) in [
            ("backupEligible", self.backup_eligible),
            ("backupStatus", self.backup_status),
            ("uvInitialized", self.uv_initialized),
        ] {
            if let Some(flag) = flag {
                record.insert(key.into(), flag.into());
            }
        }

        Value::Object(record)
    }
}

/// `Uuid::fromString(..)->toRfc4122()`: lowercase with dashes.
fn normalize_uuid(text: &str) -> Option<String> {
    let hex: String = text
        .trim_start_matches("urn:uuid:")
        .trim_matches(|c| c == '{' || c == '}')
        .chars()
        .filter(|c| *c != '-')
        .collect();
    if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let bytes: Vec<u8> = (0..16)
        .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16))
        .collect::<Result<_, _>>()
        .ok()?;

    Some(format_uuid(&bytes))
}

fn format_uuid(bytes: &[u8]) -> String {
    let hex = crate::helpers::lower_hex(bytes);

    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

// ------------------------------------------------------------------ the ceremonies

/// The creation ceremony (`AuthenticatorAttestationResponseValidator::check` with
/// `creationCeremony()`): the record of the new credential.
pub fn check_attestation(
    response: &AttestationResponse,
    options: &CreationOptions,
    allowed_origins: &[String],
) -> Checked<CredentialRecord> {
    let auth_data = &response.auth_data;
    let attested = auth_data
        .attested
        .as_ref()
        .ok_or_else(|| VerificationError::new("Not attested credential data"))?;

    check_client_data(&response.client_data, &options.challenge, allowed_origins)?;
    check_authenticator_data(auth_data, &options.rp_id)?;

    let algorithm = cose::algorithm(&attested.public_key)?;
    if algorithm != cose::ES256 && algorithm != cose::RS256 {
        return Err(VerificationError::new(format!("Invalid algorithm. Got {algorithm}")));
    }
    if attested.credential_id.len() > 1023 {
        return Err(VerificationError::new("Credential ID too long."));
    }

    Ok(CredentialRecord {
        id: attested.credential_id.clone(),
        kind: "public-key".into(),
        transports: response.transports.clone(),
        attestation_type: "none".into(),
        trust_path: json!([]),
        aaguid: format_uuid(&attested.aaguid),
        public_key: attested.public_key.clone(),
        user_handle: options.user.id.clone(),
        counter: u64::from(auth_data.sign_count),
        other_ui: None,
        backup_eligible: Some(auth_data.has(FLAG_BE)),
        backup_status: Some(auth_data.has(FLAG_BS)),
        uv_initialized: Some(auth_data.has(FLAG_UV)),
    })
}

/// The request ceremony (`AuthenticatorAssertionResponseValidator::check` with
/// `requestCeremony()`), which updates the record's counter and flags.
pub fn check_assertion(
    record: &mut CredentialRecord,
    response: &AssertionResponse,
    options: &RequestOptions,
    allowed_origins: &[String],
) -> Checked {
    let auth_data = &response.auth_data;

    if !options.allow_credentials.is_empty() && !options.allow_credentials.iter().any(|id| equal(id, &record.id)) {
        return Err(VerificationError::new("The credential ID is not allowed."));
    }
    // laravel/passkeys passes the record's own user handle, so only the response's is checked.
    if let Some(handle) = &response.user_handle
        && !equal(&record.user_handle, handle)
    {
        return Err(VerificationError::new("Invalid user handle"));
    }
    check_client_data(&response.client_data, &options.challenge, allowed_origins)?;
    check_authenticator_data(auth_data, &options.rp_id)?;

    let signed = [
        auth_data.raw.as_slice(),
        Sha256::digest(&response.client_data.raw).as_slice(),
    ]
    .concat();
    if !cose::verify(&record.public_key, &signed, &response.signature)? {
        return Err(VerificationError::new("Invalid signature."));
    }

    let counter = u64::from(auth_data.sign_count);
    if (counter != 0 || record.counter != 0) && counter <= record.counter {
        return Err(VerificationError::new("Invalid counter."));
    }

    record.counter = counter;
    record.backup_eligible = Some(auth_data.has(FLAG_BE));
    record.backup_status = Some(auth_data.has(FLAG_BS));
    if record.uv_initialized == Some(false) {
        record.uv_initialized = Some(auth_data.has(FLAG_UV));
    }

    Ok(())
}

/// The client data type, challenge, origin and top origin steps.
fn check_client_data(client_data: &ClientData, challenge: &[u8], allowed_origins: &[String]) -> Checked {
    if !matches!(client_data.kind.as_str(), "webauthn.get" | "webauthn.create") {
        return Err(VerificationError::new("The client data type is not supported."));
    }
    if challenge.is_empty() || !equal(challenge, &client_data.challenge) {
        return Err(VerificationError::new("Invalid challenge."));
    }
    check_allowed_origins(&client_data.origin, allowed_origins)?;
    // Without a `TopOriginValidator`, any top origin fails, cross-origin or not.
    if client_data.top_origin.is_some() {
        return Err(VerificationError::new("A cross-origin response was received."));
    }

    Ok(())
}

/// The relying party ID hash, user presence and verification, and backup bits steps.
fn check_authenticator_data(auth_data: &AuthenticatorData, rp_id: &str) -> Checked {
    if !equal(&Sha256::digest(rp_id.as_bytes()), &auth_data.rp_id_hash) {
        return Err(VerificationError::new("rpId hash mismatch."));
    }
    if !auth_data.has(FLAG_UP) {
        return Err(VerificationError::new("User was not present"));
    }
    if !auth_data.has(FLAG_UV) {
        return Err(VerificationError::new("User authentication required."));
    }
    if !auth_data.has(FLAG_BE) && auth_data.has(FLAG_BS) {
        return Err(VerificationError::new(
            "Backup up bit is set but the backup is not eligible.",
        ));
    }

    Ok(())
}

/// `CheckAllowedOrigins` without subdomains: the origin, or its scheme, host and non-default
/// port, is one of the allowed origins.
fn check_allowed_origins(origin: &str, allowed_origins: &[String]) -> Checked {
    let mut full = Vec::new();
    let mut raw = Vec::new();
    for allowed in allowed_origins {
        match Origin::parse(allowed) {
            Some(parsed) if parsed.scheme.is_some() && parsed.host.is_some() => {
                full.push(parsed.without_default_port())
            }
            Some(parsed) if parsed.scheme.is_some() => raw.push(allowed.as_str()),
            // A host alone is taken as HTTPS.
            parsed => full.push(format!(
                "https://{}",
                parsed.and_then(|parsed| parsed.host).unwrap_or_else(|| allowed.clone())
            )),
        }
    }

    if raw.contains(&origin) {
        return Ok(());
    }
    let normalized = Origin::parse(origin)
        .filter(|parsed| parsed.scheme.is_some() && parsed.host.is_some())
        .map(|parsed| parsed.without_default_port());
    if normalized.is_some_and(|normalized| full.contains(&normalized)) {
        return Ok(());
    }

    Err(VerificationError::new(
        "Invalid origin. Not in the list of allowed origins.",
    ))
}

/// A URL's scheme, host and port, as `parse_url` and Laravel's `Uri` read them (host and scheme in
/// lowercase).
#[derive(Debug, Default)]
pub struct Origin {
    pub scheme: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
}

impl Origin {
    pub fn parse(url: &str) -> Option<Self> {
        let (scheme, rest) = match url.split_once("://") {
            Some((scheme, rest))
                if !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) =>
            {
                (Some(scheme.to_ascii_lowercase()), rest)
            }
            _ => match url.strip_prefix("//") {
                Some(rest) => (None, rest),
                None => {
                    return Some(Self {
                        scheme: url.split_once(':').map(|(scheme, _)| scheme.to_ascii_lowercase()),
                        ..Self::default()
                    });
                }
            },
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let authority = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
        let (host, port) = if authority.starts_with('[') {
            let end = authority.find(']')?;
            let port = authority[end + 1..].strip_prefix(':');
            (&authority[..=end], port)
        } else {
            match authority.rsplit_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (authority, None),
            }
        };
        let port = match port {
            None | Some("") => None,
            Some(port) => Some(port.parse().ok()?),
        };

        Some(Self {
            scheme,
            host: (!host.is_empty()).then(|| host.to_ascii_lowercase()),
            port,
        })
    }

    /// `scheme://host[:port]` with the port as written (koel's `PasskeyService::originOf`).
    pub fn with_port(&self) -> String {
        let base = format!(
            "{}://{}",
            self.scheme.as_deref().unwrap_or_default(),
            self.host.as_deref().unwrap_or_default()
        );

        match self.port {
            Some(port) => format!("{base}:{port}"),
            None => base,
        }
    }

    /// `scheme://host[:port]` without the scheme's default port (webauthn-lib's `buildOrigin`).
    pub fn without_default_port(&self) -> String {
        let default = match self.scheme.as_deref() {
            Some("https") => Some(443),
            Some("http") => Some(80),
            _ => None,
        };
        if self.port.is_some() && self.port == default {
            return Self {
                port: None,
                scheme: self.scheme.clone(),
                host: self.host.clone(),
            }
            .with_port();
        }

        self.with_port()
    }
}
