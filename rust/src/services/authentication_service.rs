//! Port of app/Services/Auth/AuthenticationService.php: password and one-time-token logins,
//! logging out, and changing a password (`UserService::changePassword`).
//!
//! One-time tokens live in the Rust cache, as the audio-token link does (`token_manager`), so a
//! token issued by one backend works only on that backend (section #2's decision on #176).

use laravel::cache;
use laravel::hash;
use laravel::model::update;
use laravel::time::SignedDuration;

use crate::models::User;
use crate::repositories::users;
use crate::services::security_notice_service;
use crate::services::token_manager::{self, CompositeToken};

/// How long a one-time token works (PHP: `60 * 10`).
const ONE_TIME_TOKEN_TTL: SignedDuration = SignedDuration::from_secs(600);

/// The user with this email and password, or `None`, as PHP's `authenticate` throws
/// `InvalidCredentialsException`. A hash made with other bcrypt rounds is made again with the
/// configured ones.
pub async fn authenticate(email: &str, password: &str) -> laravel::Result<Option<User>> {
    let Some(mut user) = users::find_one_by_email(email).await? else {
        return Ok(None);
    };
    let Some(hash) = user.password.clone().filter(|hash| !hash.as_ref().is_empty()) else {
        return Ok(None);
    };
    if !hash::check(password, &hash).await {
        return Ok(None);
    }

    if hash::needs_rehash(&hash) {
        update!(user { password: password }).await?;
    }

    Ok(Some(user))
}

/// A new composite token for the user, or Laravel's "Unauthenticated." for a user whose account
/// is being deleted (PHP's `logUserIn`).
pub async fn log_user_in(user: &User) -> laravel::Result<CompositeToken> {
    if user.is_pending_deletion() {
        return Err(crate::http::errors::unauthenticated());
    }

    token_manager::create_composite_token(user).await
}

/// A token that logs the user in once within ten minutes (PHP's `Str::random(24)`).
pub async fn generate_one_time_token(user: &User) -> laravel::Result<String> {
    let token = laravel::str::random(24);
    cache::put(&one_time_token_key(&token), user.id, ONE_TIME_TOKEN_TTL).await?;

    Ok(token)
}

/// Logs in the user a one-time token names, using up the token. `None` when the token is unknown
/// or expired (PHP's `InvalidLoginTokenException`).
pub async fn login_via_one_time_token(token: &str) -> laravel::Result<Option<CompositeToken>> {
    if token.is_empty() {
        return Ok(None);
    }
    let Some(user_id) = cache::pull::<i64>(&one_time_token_key(token)).await? else {
        return Ok(None);
    };
    let Some(user) = User::find(user_id).await? else {
        laravel::abort!(404, "No query results for model [App\\Models\\User] {user_id}");
    };

    log_user_in(&user).await.map(Some)
}

/// Sets the user's password and tells them by mail (PHP's `UserService::changePassword`).
pub async fn change_password(user: &mut User, new_password: &str) -> laravel::Result<()> {
    update!(user { password: new_password }).await?;
    security_notice_service::notify_password_changed(user).await;

    Ok(())
}

fn one_time_token_key(token: &str) -> String {
    format!("koel.one-time-token.{token}")
}
