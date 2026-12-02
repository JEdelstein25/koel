//! Port of app/Services/Auth/TokenManager.php: issuing and revoking koel's Sanctum tokens.
//!
//! Tokens are rows of `personal_access_tokens` in Sanctum's format, so PHP accepts the tokens Rust
//! issues and the other way round. The link from an API token to the audio token issued with it
//! (PHP's `app.composite-tokens.{token}` cache entry) is kept in the Rust cache store, which PHP
//! can't read: a session that signs in on one backend signs out on the same one (finding "Short-lived
//! auth state lives in PHP's cache" on #2).

use laravel::cache;
use laravel::model::create;
use laravel::time::SignedDuration;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::models::{PersonalAccessToken, User};

/// How long Laravel's cache stores keep a value stored `forever` (`DatabaseStore::forever`).
const FOREVER: SignedDuration = SignedDuration::from_secs(315_360_000);

/// Sanctum's `NewAccessToken`: the row and the plain-text token `{id}|{secret}`, which only its
/// creator ever sees.
#[derive(Clone)]
pub struct NewAccessToken {
    pub access_token: PersonalAccessToken,
    pub plain_text_token: String,
}

/// app/Values/CompositeToken.php: an API token and the audio token issued with it, as the login
/// endpoints return them.
#[derive(Clone, Debug, Serialize)]
pub struct CompositeToken {
    pub token: String,
    #[serde(rename = "audio-token")]
    pub audio_token: String,
}

/// Sanctum's `createToken`, named after the app (`Koel`): a token with `abilities`, such as
/// `["*"]` for the API or `["audio"]` for audio.
pub async fn create_token(user: &User, abilities: &[&str]) -> laravel::Result<NewAccessToken> {
    let secret = token_string();
    let abilities = crate::helpers::json_encode(&serde_json::json!(abilities));

    let access_token = create!(PersonalAccessToken {
        tokenable_type: PersonalAccessToken::USER_TYPE,
        tokenable_id: user.id,
        name: &laravel::config().app.name,
        token: sha256(&secret),
        abilities: Some(abilities),
    })
    .await?;
    let plain_text_token = format!("{}|{secret}", access_token.id);

    Ok(NewAccessToken {
        access_token,
        plain_text_token,
    })
}

/// An API token and an audio token, linked so signing out revokes both.
pub async fn create_composite_token(user: &User) -> laravel::Result<CompositeToken> {
    let token = CompositeToken {
        token: create_token(user, &["*"]).await?.plain_text_token,
        audio_token: create_token(user, &["audio"]).await?.plain_text_token,
    };

    cache::put(&link_key(&token.token), &token.audio_token, FOREVER).await?;

    Ok(token)
}

/// Revokes an API token and the audio token issued with it (PHP's `deleteCompositionToken`).
pub async fn delete_composite_token(plain_text_api_token: &str) -> laravel::Result<()> {
    if let Some(audio_token) = cache::get::<String>(&link_key(plain_text_api_token))
        .await?
        .filter(|token| !token.is_empty())
    {
        delete_token_by_plain_text_token(&audio_token).await?;
        cache::forget(&link_key(plain_text_api_token)).await?;
    }

    delete_token_by_plain_text_token(plain_text_api_token).await
}

/// Revokes every token of the user.
pub async fn destroy_tokens(user: &User) -> laravel::Result<()> {
    PersonalAccessToken::of(user).delete().await?;
    Ok(())
}

/// Revokes every token of the user except the API token in use and the audio token issued with it.
pub async fn destroy_other_sessions(user: &User, current_plain_text_api_token: &str) -> laravel::Result<()> {
    let current_audio_token = cache::get::<String>(&link_key(current_plain_text_api_token)).await?;

    let mut current_ids = Vec::new();
    for token in [Some(current_plain_text_api_token.to_owned()), current_audio_token]
        .into_iter()
        .flatten()
        .filter(|token| !token.is_empty())
    {
        if let Some(row) = PersonalAccessToken::find_token(&token).await? {
            current_ids.push(row.id);
        }
    }

    let mut others = PersonalAccessToken::of(user);
    if !current_ids.is_empty() {
        others = others.filter(PersonalAccessToken::id.is_not_in(current_ids));
    }
    others.delete().await?;
    Ok(())
}

/// Revokes one token, if it exists.
pub async fn delete_token_by_plain_text_token(plain_text_token: &str) -> laravel::Result<()> {
    if let Some(token) = PersonalAccessToken::find_token(plain_text_token).await? {
        token.delete().await?;
    }
    Ok(())
}

/// The owner of a token, whatever its abilities.
pub async fn user_from_plain_text_token(plain_text_token: &str) -> laravel::Result<Option<User>> {
    let Some(token) = PersonalAccessToken::find_token(plain_text_token).await? else {
        return Ok(None);
    };
    if token.tokenable_type != PersonalAccessToken::USER_TYPE {
        return Ok(None);
    }

    User::find(token.tokenable_id).await
}

/// Replaces an API token with a new one for the same user, moving the audio token's link to the new
/// token (after a password change, so other sessions' API tokens stop working).
pub async fn refresh_api_token(current_plain_text_token: &str) -> laravel::Result<NewAccessToken> {
    let user = user_from_plain_text_token(current_plain_text_token)
        .await?
        .ok_or_else(|| laravel::Error::msg("the API token to refresh belongs to no user"))?;
    let new_token = create_token(&user, &["*"]).await?;

    if let Some(audio_token) = cache::pull::<String>(&link_key(current_plain_text_token))
        .await?
        .filter(|token| !token.is_empty())
    {
        cache::put(&link_key(&new_token.plain_text_token), &audio_token, FOREVER).await?;
    }

    delete_token_by_plain_text_token(current_plain_text_token).await?;

    Ok(new_token)
}

/// The cache key of the audio token linked to an API token, PHP's.
fn link_key(plain_text_api_token: &str) -> String {
    format!("app.composite-tokens.{plain_text_api_token}")
}

/// Sanctum's `generateTokenString` (with no `sanctum.token_prefix`): 40 random letters and digits,
/// then their CRC32 as 8 hex digits.
fn token_string() -> String {
    let entropy = laravel::str::random(40);
    let crc = crc32fast::hash(entropy.as_bytes());

    format!("{entropy}{crc:08x}")
}

fn sha256(value: &str) -> String {
    Sha256::digest(value.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
