//! Two-factor authentication: the login challenge (`TwoFactorChallengeController`) and the
//! `TwoFactor\*` controllers that enroll, confirm, regenerate recovery codes and disable it.
//!
//! The two-factor login token lives in the Rust cache, so password login (`auth::login`) issues
//! it here too. Google and OpenID Connect sign-ins are still PHP's and issue theirs in PHP's cache,
//! so a challenge whose token Rust doesn't know goes to PHP, which answers PHP's 401 for a token
//! neither backend issued.

use laravel::http::{NoContent, Request, Response};
use laravel::prelude::*;
use serde_json::json;

use crate::models::User;
use crate::services::{authentication_service as auth, two_factor_authenticator as two_factor};

#[laravel::input]
#[validate(anyone)]
pub struct Challenge {
    #[validate(required)]
    login_token: String,
    #[validate(required)]
    code: String,
}

/// `POST api/me/two-factor-challenge`: a composite token for a login token and a TOTP or recovery
/// code.
pub async fn challenge(request: Request) -> laravel::Result<Response> {
    let input: Challenge = request.validate().await?;

    let Some(mut user) = auth::two_factor_login_user(&input.login_token).await? else {
        return Ok(crate::http::proxy::forward(request).await);
    };

    match auth::login_via_two_factor_challenge(&input.login_token, &mut user, &input.code).await? {
        Some(token) => Ok(crate::http::php_json(&json!(token))),
        None => laravel::abort!(401, "Invalid credentials"),
    }
}

/// `CodeBearingRequest`.
#[laravel::input]
#[validate(authenticated)]
pub struct CodeBearing {
    #[validate(required)]
    code: String,
}

/// `POST api/me/two-factor`: a new unconfirmed secret, as an `otpauth://` URI.
pub async fn enroll(Authenticated(mut user): Authenticated<User>) -> laravel::Result<Response> {
    if user.has_two_factor_enabled() {
        // `abort_if(.., 422)`: PHP's message is empty, not the status's reason.
        laravel::abort!(422, "");
    }

    Ok(crate::http::php_json(
        &json!({ "provisioning_uri": two_factor::enroll(&mut user).await? }),
    ))
}

/// `POST api/me/two-factor/confirm`: turns two-factor on and returns the recovery codes.
pub async fn confirm(
    Authenticated(mut user): Authenticated<User>,
    Valid(input): Valid<CodeBearing>,
) -> laravel::Result<Response> {
    if !two_factor::verify(&mut user, &input.code).await? {
        return Ok(invalid_code());
    }

    let recovery_codes = two_factor::generate_recovery_codes();
    two_factor::confirm(&mut user, recovery_codes.clone()).await?;

    Ok(crate::http::php_json(&json!({ "recovery_codes": recovery_codes })))
}

/// `POST api/me/two-factor/recovery-codes`: replaces the recovery codes.
pub async fn regenerate_recovery_codes(
    Authenticated(mut user): Authenticated<User>,
    Valid(input): Valid<CodeBearing>,
) -> laravel::Result<Response> {
    if !two_factor::verify(&mut user, &input.code).await? {
        return Ok(invalid_code());
    }

    Ok(crate::http::php_json(
        &json!({ "recovery_codes": two_factor::regenerate_recovery_codes(&mut user).await? }),
    ))
}

/// `DELETE api/me/two-factor`: turns two-factor off.
pub async fn disable(
    Authenticated(mut user): Authenticated<User>,
    Valid(input): Valid<CodeBearing>,
) -> laravel::Result<Response> {
    if !two_factor::verify(&mut user, &input.code).await? {
        return Ok(invalid_code());
    }
    two_factor::disable(&mut user).await?;

    Ok(NoContent.into_response())
}

/// `response()->json(['message' => 'Invalid code.'], 422)`.
fn invalid_code() -> Response {
    let mut response = crate::http::php_json(&json!({ "message": "Invalid code." }));
    *response.status_mut() = laravel::http::StatusCode::UNPROCESSABLE_ENTITY;
    response
}
