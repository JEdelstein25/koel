//! Port of app/Services/Auth/AuthenticationService.php: password and one-time-token logins,
//! logging out, changing a password (`UserService::changePassword`), and resetting a forgotten one
//! with Laravel's password broker over `password_resets`.
//!
//! One-time tokens live in the Rust cache, as the audio-token link does (`token_manager`), so a
//! token issued by one backend works only on that backend (section #2's decision on #176).

use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use laravel::cache;
use laravel::db::{self, col};
use laravel::hash;
use laravel::mail;
use laravel::model::update;
use laravel::time::SignedDuration;
use laravel::time::civil::DateTime;
use sha2::Sha256;

use crate::mail::users::{PASSWORD_RESET_EXPIRES_IN_MINUTES, ResetPassword};
use crate::models::User;
use crate::repositories::users;
use crate::services::token_manager::{self, CompositeToken};
use crate::services::{security_notice_service, two_factor_authenticator};

/// How long a one-time token works (PHP: `60 * 10`).
const ONE_TIME_TOKEN_TTL: SignedDuration = SignedDuration::from_secs(600);

/// The least time the password broker takes, PHP's `auth.timebox_duration` default.
const BROKER_TIMEBOX: Duration = Duration::from_millis(200);

/// How long a two-factor login token works (PHP: `60 * 5`).
const TWO_FACTOR_LOGIN_TOKEN_TTL: SignedDuration = SignedDuration::from_secs(300);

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

/// The response of a login that may need the two-factor challenge (PHP's
/// `logUserInOrStartTwoFactorChallenge`): `{two_factor, login_token}` for a user with two-factor
/// on, otherwise a composite token.
pub async fn log_user_in_or_start_two_factor_challenge(user: &User) -> laravel::Result<serde_json::Value> {
    if user.has_two_factor_enabled() {
        return Ok(serde_json::json!({
            "two_factor": true,
            "login_token": generate_two_factor_login_token(user).await?,
        }));
    }

    Ok(serde_json::json!(log_user_in(user).await?))
}

/// A token that lets the user finish signing in with a two-factor code within five minutes
/// (PHP's `Str::random(32)`).
pub async fn generate_two_factor_login_token(user: &User) -> laravel::Result<String> {
    let token = laravel::str::random(32);
    cache::put(&two_factor_login_token_key(&token), user.id, TWO_FACTOR_LOGIN_TOKEN_TTL).await?;

    Ok(token)
}

/// The user a two-factor login token this backend issued names, or `None` when it is unknown or
/// expired. The model's 404 when the user is gone, as PHP's `getOne`.
pub async fn two_factor_login_user(login_token: &str) -> laravel::Result<Option<User>> {
    let Some(user_id) = cache::get::<i64>(&two_factor_login_token_key(login_token)).await? else {
        return Ok(None);
    };
    let Some(user) = User::find(user_id).await? else {
        laravel::abort!(404, "No query results for model [App\\Models\\User] {user_id}");
    };

    Ok(Some(user))
}

/// Finishes a two-factor login (PHP's `loginViaTwoFactorChallenge`): `None` for a wrong code,
/// which keeps the login token for another try; otherwise the token is used up and the user gets a
/// composite token.
pub async fn login_via_two_factor_challenge(
    login_token: &str,
    user: &mut User,
    code: &str,
) -> laravel::Result<Option<CompositeToken>> {
    if !two_factor_authenticator::verify(user, code).await? {
        return Ok(None);
    }
    cache::forget(&two_factor_login_token_key(login_token)).await?;

    log_user_in(user).await.map(Some)
}

/// Sets the user's password and tells them by mail (PHP's `UserService::changePassword`).
pub async fn change_password(user: &mut User, new_password: &str) -> laravel::Result<()> {
    update!(user { password: new_password }).await?;
    security_notice_service::notify_password_changed(user).await;

    Ok(())
}

/// PHP's `trySendResetPasswordLink`: mails the user with this email a reset link, replacing any
/// link sent before, and says whether there was one. The broker's timebox makes both answers take
/// as long.
pub async fn try_send_reset_password_link(email: &str) -> laravel::Result<bool> {
    let started = Instant::now();
    let sent = async {
        let Some(user) = users::find_one_by_email(email).await? else {
            return Ok(false);
        };
        let token = create_reset_token(&user).await?;
        // PHP's `ResetPassword` notification isn't queued: it is sent before the response.
        mail::to(user.email.as_str())
            .send(ResetPassword::new(user, &token).await?)
            .await?;

        Ok(true)
    }
    .await;

    wait_out_timebox(started).await;
    sent
}

/// PHP's `tryResetPasswordUsingBroker`: with a reset token of the user that hasn't expired, sets
/// the password (accepting a pending invitation), revokes every token of the user, uses up the
/// reset token and sends the password-changed notice. A failure waits out the timebox; a reset
/// returns at once, as Laravel's broker does.
pub async fn try_reset_password(email: &str, password: &str, token: &str) -> laravel::Result<bool> {
    let started = Instant::now();

    let mut user = match users::find_one_by_email(email).await? {
        Some(user) if reset_token_is_valid(&user, token).await? => user,
        _ => {
            wait_out_timebox(started).await;
            return Ok(false);
        }
    };

    if user.is_prospect() {
        update!(user {
            password: password,
            invitation_token: None::<String>,
            invitation_accepted_at: Some(crate::models::now()),
        })
        .await?;
    } else {
        update!(user { password: password }).await?;
    }
    token_manager::destroy_tokens(&user).await?;
    security_notice_service::notify_password_changed(&user).await;
    reset_tokens_of(&user).delete().await?;

    Ok(true)
}

/// The rows of `password_resets`, where Laravel's `DatabaseTokenRepository` keeps one bcrypt hash
/// of a token per email, so links either backend mailed work on both.
fn reset_tokens_of(user: &User) -> db::Builder {
    db::table("password_resets").filter(col("email").eq(user.email.as_str()))
}

/// `DatabaseTokenRepository::create`: a new token in place of the user's earlier ones, the HMAC of
/// 40 random characters keyed with the app key, as 64 hex digits.
async fn create_reset_token(user: &User) -> laravel::Result<String> {
    reset_tokens_of(user).delete().await?;

    let app_key = laravel::config().app.key.clone().unwrap_or_default();
    let key = match app_key.strip_prefix("base64:") {
        Some(encoded) => STANDARD.decode(encoded).unwrap_or_default(),
        None => app_key.into_bytes(),
    };
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).expect("HMAC takes a key of any length");
    mac.update(laravel::str::random(40).as_bytes());
    let token: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();

    db::table("password_resets")
        .insert(db::values! {
            email: user.email.as_str(),
            token: hash::make(&token).await?.into_string(),
            created_at: crate::models::now(),
        })
        .await?;

    Ok(token)
}

/// `DatabaseTokenRepository::exists`: the user's reset row is younger than the expiry and holds
/// the token's hash.
async fn reset_token_is_valid(user: &User, token: &str) -> laravel::Result<bool> {
    let Some((hash, created_at)) = reset_tokens_of(user)
        .select(["token", "created_at"])
        .first::<(String, DateTime)>()
        .await?
    else {
        return Ok(false);
    };

    let expires_at = created_at + SignedDuration::from_mins(PASSWORD_RESET_EXPIRES_IN_MINUTES);
    Ok(expires_at >= crate::models::now() && hash::check(token, &hash).await)
}

/// Laravel's `Timebox`: the password broker takes at least `auth.timebox_duration` (200 ms), so
/// how long it takes doesn't tell whether an email has an account.
async fn wait_out_timebox(started: Instant) {
    if let Some(left) = BROKER_TIMEBOX.checked_sub(started.elapsed()) {
        tokio::time::sleep(left).await;
    }
}

fn one_time_token_key(token: &str) -> String {
    format!("koel.one-time-token.{token}")
}

fn two_factor_login_token_key(token: &str) -> String {
    format!("koel.two-factor-login-token.{token}")
}
