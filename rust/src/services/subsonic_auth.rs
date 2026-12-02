//! `App\Services\Subsonic\AuthenticationService` and its authenticators: Subsonic API keys, their
//! lookup hash, and sign-in with an API key (`apiKey`), a username and salted token (`u`+`t`+`s`)
//! or a username and password (`u`+`p`). The last two compare against the plaintext key, which
//! the `users.subsonic_api_key` column holds encrypted with `APP_KEY` the way PHP's `encrypted`
//! cast writes it (`tests/it/crypt.rs` proves the payloads match PHP's both ways).

use hmac::{Hmac, KeyInit, Mac};
use laravel::crypt::Encrypted;
use laravel::model::{Draft, FillValue};
use md5::{Digest, Md5};

use crate::helpers::{TestableIdentifier, Uuid, lower_hex};
use crate::http::subsonic::SubsonicError;
use crate::models::User;
use crate::repositories::users;

/// `ApiKeyAuthenticator::hash`: HMAC-SHA256 of the key, keyed with `APP_KEY` exactly as it is
/// written, `base64:` prefix included, not with the decoded key bytes.
pub fn hash_api_key(api_key: &str) -> String {
    let app_key = laravel::config().app.key.clone().unwrap_or_default();
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(app_key.as_bytes()).expect("HMAC takes a key of any length");
    mac.update(api_key.as_bytes());

    mac.finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `ApiKeyAuthenticator::attempt` for a key the request carries: the user whose key hash matches,
/// or a wrong-credentials error.
pub async fn user_by_api_key(api_key: &str) -> laravel::Result<User> {
    users::find_one_by_subsonic_api_key_hash(&hash_api_key(api_key))
        .await?
        .ok_or_else(|| SubsonicError::invalid_credentials(None).into())
}

/// `TokenAuthenticator::attempt` for a request with a username and token: the user with that email
/// whose key, followed by the salt, has the token as its MD5 (in either case). No salt is a
/// missing parameter.
pub async fn user_by_token(username: &str, token: &str, salt: &str) -> laravel::Result<User> {
    // PHP's truthiness, which takes "0" for false...
    if salt.is_empty() || salt == "0" {
        return Err(SubsonicError::required_parameter_missing(None).into());
    }

    let user = users::find_one_by_email(username).await?;
    let matches = user.as_ref().and_then(plaintext_key).is_some_and(|key| {
        let expected = lower_hex(&Md5::digest(format!("{key}{salt}")));
        hash_equals(expected.as_bytes(), token.to_lowercase().as_bytes())
    });

    user.filter(|_| matches)
        .ok_or_else(|| SubsonicError::invalid_credentials(None).into())
}

/// `PasswordAuthenticator::attempt` for a request with a username and password (already decoded
/// from `enc:` hex): the user with that email whose key is the password.
pub async fn user_by_password(username: &str, password: &[u8]) -> laravel::Result<User> {
    let user = users::find_one_by_email(username).await?;
    let matches = user
        .as_ref()
        .and_then(plaintext_key)
        .is_some_and(|key| hash_equals(key.as_bytes(), password));

    user.filter(|_| matches)
        .ok_or_else(|| SubsonicError::invalid_credentials(None).into())
}

/// The user's plaintext key, when PHP would take it as set (not null, empty or "0").
fn plaintext_key(user: &User) -> Option<&str> {
    user.subsonic_api_key
        .as_deref()
        .map(String::as_str)
        .filter(|key| !key.is_empty() && *key != "0")
}

/// `hash_equals()`.
fn hash_equals(known: &[u8], given: &[u8]) -> bool {
    known.len() == given.len()
        && known
            .iter()
            .zip(given)
            .fold(0, |difference, (a, b)| difference | (a ^ b))
            == 0
}

/// `AuthenticationService::assignApiKey($user, save: false)` as `UserObserver::creating` calls it:
/// a new user without a key gets a new UUID key and its lookup hash.
pub async fn assign_api_key_when_missing(user: &mut Draft<User>) -> laravel::Result<()> {
    let has_key = user
        .get(User::subsonic_api_key)
        .is_some_and(|key| key.as_deref().is_some_and(|key| !key.is_empty() && key != "0"));
    if has_key {
        return Ok(());
    }

    let api_key = Uuid::generate();
    let hash = hash_api_key(&api_key);
    let encrypted = <String as FillValue<Option<Encrypted<String>>>>::fill(api_key).await?;
    user.set(User::subsonic_api_key, encrypted);
    user.set(User::subsonic_api_key_hash, Some(hash));

    Ok(())
}

/// `AuthenticationService::assignApiKey($user)` as `RegenerateSubsonicApiKeyController` calls it:
/// gives the user a new UUID key and its lookup hash and saves them quietly. PHP reads the key
/// back from the same encrypted column, so it signs in with it on either backend.
pub async fn regenerate_api_key(user: &mut User) -> laravel::Result<()> {
    let api_key = Uuid::generate();
    let hash = hash_api_key(&api_key);
    laravel::model::update!(user {
        subsonic_api_key: api_key.as_str(),
        subsonic_api_key_hash: hash,
    })
    .quietly()
    .await
}
