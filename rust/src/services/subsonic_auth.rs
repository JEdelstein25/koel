//! `App\Services\Subsonic\AuthenticationService` and its `ApiKeyAuthenticator`: Subsonic API keys,
//! their lookup hash, and API-key sign-in. Token (`u`+`t`+`s`) and password (`u`+`p`) sign-in stay
//! in PHP until the legacy authentication task ports them (`app::http::subsonic` sends those
//! requests on).

use hmac::{Hmac, KeyInit, Mac};
use laravel::crypt::Encrypted;
use laravel::model::{Draft, FillValue};

use crate::helpers::{TestableIdentifier, Uuid};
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
