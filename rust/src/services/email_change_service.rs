//! Port of app/Services/EmailChangeService.php: a user's own email change waits for a link mailed
//! to the new address, and an admin's change of someone's email is told to both addresses.
//!
//! The link is `email-change.confirm` as a relative temporary signed URL (#34's signer, so either
//! backend could check it), carrying the new address, a fingerprint of the current one and the
//! token of the latest request, which the cache keeps. The cache is each backend's own, so a link
//! is confirmed by the backend that sent it.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::cache;
use laravel::mail;
use laravel::model::update;
use laravel::prelude::*;
use sha2::{Digest, Sha256};

use crate::helpers::{cache_key, client_url, lower_hex};
use crate::hooks::{Filter, apply_filters};
use crate::mail::mailer_configured;
use crate::mail::users::{ConfirmEmailChange, EmailChangeRequested, EmailChanged};
use crate::models::User;
use crate::repositories::users;
use crate::services::streamer::audio_url_signer::{Param, UrlSigner};

const LINK_LIFETIME_HOURS: i64 = 24;

/// The route URI of `email-change.confirm` in routes/api.base.php.
pub const CONFIRM_ROUTE: &str = "api/email-change/confirm/{user}";

/// `App\Enums\EmailChangeResult`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmailChangeResult {
    Changed,
    Taken,
    Outdated,
    SingleSignOn,
}

/// Whether changing to `new_email` waits for a confirmation link: a different address, a user
/// who doesn't sign in through SSO, and a mailer that delivers.
pub fn requires_confirmation(user: &User, new_email: &str) -> bool {
    new_email != user.email && user.sso_provider.is_none() && mailer_configured()
}

/// Remembers a new latest request and mails its confirmation link to `new_email`, and a notice to
/// the current address.
///
/// # Errors
///
/// Fails when the cache or the mail queue fails.
pub async fn request_change(user: &User, new_email: &str) -> laravel::Result<()> {
    let token = laravel::str::random(32);
    cache::put(&latest_request_cache_key(user), &token, LINK_LIFETIME_HOURS.hours()).await?;

    let expires = laravel::now().timestamp().as_second() + LINK_LIFETIME_HOURS * 3600;
    let path = UrlSigner::current().temporary_signed_route(
        CONFIRM_ROUTE,
        &[
            ("user", Param::from(user.public_id.clone().unwrap_or_default())),
            ("email", Param::from(new_email)),
            ("current", Param::from(fingerprint(&user.email))),
            ("token", Param::from(token)),
        ],
        expires,
        false,
    );
    // Str::after($path, '/api/')...
    let signed_api_path = path.split_once("/api/").map_or(path.as_str(), |(_, after)| after);
    let confirmation_url = apply_filters(
        Filter::EMAIL_CHANGE_URL,
        client_url(&format!("email-change/{}", STANDARD.encode(signed_api_path))),
        user,
    )
    .await;

    mail::to(new_email)
        .queue(ConfirmEmailChange::new(user.clone(), new_email.to_owned(), confirmation_url).await?)
        .await?;
    mail::to(user.email.as_str())
        .queue(EmailChangeRequested::new(user.clone(), new_email.to_owned()).await?)
        .await?;

    Ok(())
}

/// Tells both addresses that the user's email changed from `previous_email`, when a mailer
/// delivers.
///
/// # Errors
///
/// Fails when the mail queue fails.
pub async fn notify_change(user: &User, previous_email: &str) -> laravel::Result<()> {
    if !mailer_configured() {
        return Ok(());
    }

    for to in [previous_email, user.email.as_str()] {
        let notice = EmailChanged::new(user.clone(), previous_email.to_owned(), user.email.clone()).await?;
        mail::to(to).queue(notice).await?;
    }

    Ok(())
}

/// Applies the change a confirmation link asks for, unless the user signs in through SSO, the
/// link isn't the latest request or was sent to change a previous address, or another account
/// took the new address meanwhile.
///
/// # Errors
///
/// Fails when the cache or the database fails.
pub async fn confirm_change(
    user: &mut User,
    new_email: &str,
    current_email_fingerprint: &str,
    request_token: &str,
) -> laravel::Result<EmailChangeResult> {
    if user.sso_provider.is_some() {
        return Ok(EmailChangeResult::SingleSignOn);
    }

    let key = latest_request_cache_key(user);
    let latest = cache::get::<String>(&key).await?.unwrap_or_default();

    if !hash_equals(&latest, request_token) || !hash_equals(&fingerprint(&user.email), current_email_fingerprint) {
        return Ok(EmailChangeResult::Outdated);
    }

    if users::find_one_by_email(new_email).await?.is_some() {
        return Ok(EmailChangeResult::Taken);
    }

    let email = new_email.to_owned();
    update!(user { email: email }).await?;
    cache::forget(&key).await?;

    Ok(EmailChangeResult::Changed)
}

fn latest_request_cache_key(user: &User) -> String {
    cache_key(&[&"latest email change request", &user.id])
}

/// `hash('sha256', strtolower($email))`; PHP's `strtolower` changes only ASCII letters.
fn fingerprint(email: &str) -> String {
    lower_hex(&Sha256::digest(email.to_ascii_lowercase().as_bytes()))
}

/// PHP's `hash_equals`: compares in time that doesn't depend on where the strings differ.
fn hash_equals(known: &str, user: &str) -> bool {
    known.len() == user.len()
        && known
            .bytes()
            .zip(user.bytes())
            .fold(0, |difference, (a, b)| difference | (a ^ b))
            == 0
}
