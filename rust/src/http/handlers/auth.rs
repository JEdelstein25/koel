//! Signing in and out with a password or a one-time token, and changing the password:
//! `LoginWithCredentialsController`, `LoginWithOneTimeTokenController`, `LogoutController`,
//! `LogOutOtherSessionsController`, `GetOneTimeTokenController`, `ChangePasswordController`,
//! `ForgotPasswordController` and `ResetPasswordController`.
//!
//! The one-time token and the audio-token link these routes share live in the Rust cache, so the
//! routes move to Rust together.

use laravel::hash;
use laravel::http::{NoContent, Request, Response, StatusCode};
use laravel::prelude::*;
use laravel::validation::{InvalidInput, Rules, ValidatesRequest};
use serde_json::{Value, json};

use crate::http::auth::bearer_token;
use crate::models::User;
use crate::rules::Uncompromised;
use crate::services::{authentication_service as auth, token_manager};

#[laravel::input]
#[validate(anyone)]
pub struct Login {
    #[validate(required, email)]
    email: String,
    #[validate(required)]
    password: String,
}

/// `POST api/me` (`auth.login`): a composite token for the right email and password.
///
/// Until the two-factor challenge moves to Rust (#177), a user with two-factor on is signed in by
/// PHP, which keeps the login token in its own cache where its challenge route finds it.
pub async fn login(request: Request) -> laravel::Result<Response> {
    let input: Login = request.validate().await?;

    let Some(user) = auth::authenticate(&input.email, &input.password).await? else {
        laravel::abort!(401, "Invalid credentials");
    };
    if user.has_two_factor_enabled() {
        return Ok(crate::http::proxy::forward(request).await);
    }

    Ok(composite_token_response(&auth::log_user_in(&user).await?))
}

#[laravel::input]
pub struct OneTimeLogin {
    token: Option<Value>,
}

/// `POST api/me/otp`: a composite token for a one-time token, which works once.
pub async fn login_with_one_time_token(request: Request) -> laravel::Result<Response> {
    // `(string) $request->input('token')`: the body's value, or else the query's...
    let token = match request.parse::<OneTimeLogin>()?.token {
        Some(Value::String(token)) => token,
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(true)) => "1".to_owned(),
        Some(_) => String::new(),
        None => crate::http::query_input(&request, "token").unwrap_or_default(),
    };

    match auth::login_via_one_time_token(&token).await? {
        Some(token) => Ok(composite_token_response(&token)),
        None => laravel::abort!(401, "Invalid credentials"),
    }
}

/// `DELETE api/me`: revokes the bearer token and the audio token issued with it. It never fails.
pub async fn logout(request: Request) -> NoContent {
    if let Some(token) = bearer_token(&request)
        && let Err(error) = token_manager::delete_composite_token(token).await
    {
        laravel::report(error);
    }

    NoContent
}

/// `DELETE api/me/sessions/others`: revokes every token of the user but the current session's.
pub async fn log_out_other_sessions(
    Authenticated(user): Authenticated<User>,
    request: Request,
) -> laravel::Result<NoContent> {
    token_manager::destroy_other_sessions(&user, bearer_token(&request).unwrap_or_default()).await?;

    Ok(NoContent)
}

/// `GET api/one-time-token`: a token that signs the user in once within ten minutes.
pub async fn one_time_token(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    Ok(crate::http::php_json(
        &json!({ "token": auth::generate_one_time_token(&user).await? }),
    ))
}

#[laravel::input]
pub struct ChangePassword {
    #[validate(string)]
    current_password: Option<String>,
    // Optional, so that a missing one doesn't stop `rules` from requiring the current one too...
    #[validate(bail, required, password, Uncompromised)]
    new_password: Option<String>,
}

impl ValidatesRequest for ChangePassword {
    async fn authorize(request: &Request) -> laravel::Result<bool> {
        request.authenticated().await
    }

    async fn rules(&self, request: &Request, rules: Rules) -> laravel::Result<Rules> {
        let user: User = request.user().await?.ok_or_else(crate::http::errors::unauthenticated)?;

        Ok(if user.can_set_password_without_current_one() {
            rules
        } else {
            rules.field("current_password", [laravel::validation::Rule::required()])
        })
    }
}

/// `PUT api/me/password`: sets a new password, replaces the session's API token (sent back in
/// `Authorization`) and revokes the user's other sessions. The audio token stays.
pub async fn change_password(
    Authenticated(mut user): Authenticated<User>,
    request: Request,
) -> laravel::Result<Response> {
    let input: ChangePassword = request.validate().await?;

    if user.sso_provider.as_deref() == Some("Reverse Proxy") {
        laravel::abort!(403, "Password is managed by your SSO provider.");
    }

    let current_matches = match (&user.password, &input.current_password) {
        (Some(hash), Some(current)) => hash::check(current, hash).await,
        _ => false,
    };
    if !user.can_set_password_without_current_one() && !current_matches {
        let mut errors = InvalidInput::new();
        errors.add("current_password", "Invalid current password");
        return Err(errors.into());
    }

    let new_password = input.new_password.unwrap_or_default();
    auth::change_password(&mut user, &new_password).await?;

    let new_api_token = token_manager::refresh_api_token(bearer_token(&request).unwrap_or_default())
        .await?
        .plain_text_token;
    token_manager::destroy_other_sessions(&user, &new_api_token).await?;

    Ok(StatusCode::NO_CONTENT
        .into_response()
        .with_header("authorization", new_api_token))
}

#[laravel::input]
#[validate(anyone)]
pub struct ForgotPassword {
    #[validate(required, email)]
    email: String,
}

/// `POST api/forgot-password`: mails a reset link when the email has an account, and answers the
/// same when it doesn't.
pub async fn forgot_password(request: Request) -> laravel::Result<NoContent> {
    let input: ForgotPassword = request.validate().await?;
    auth::try_send_reset_password_link(&input.email).await?;

    Ok(NoContent)
}

#[laravel::input]
#[validate(anyone)]
pub struct ResetPassword {
    #[validate(required)]
    token: String,
    #[validate(required, email)]
    email: String,
    // PHP's `sometimes`: a missing password isn't a validation error...
    #[validate(password, Uncompromised)]
    password: Option<String>,
}

/// `POST api/reset-password`: sets the password with a reset token from the mailed link.
pub async fn reset_password(request: Request) -> laravel::Result<NoContent> {
    let input: ResetPassword = request.validate().await?;
    // ...but PHP then passes null to the broker's `string $password`, a `TypeError`.
    let Some(password) = input.password else {
        return Err(laravel::abort(500));
    };

    if auth::try_reset_password(&input.email, &password, &input.token).await? {
        return Ok(NoContent);
    }

    let mut errors = InvalidInput::new();
    errors.add("token", "Invalid or expired token.");
    Err(errors.into())
}

fn composite_token_response(token: &token_manager::CompositeToken) -> Response {
    crate::http::php_json(&json!(token))
}
