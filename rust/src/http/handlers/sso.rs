//! Google and OpenID Connect sign-in: the `auth/{google,oidc}/redirect` routes (Socialite's
//! `redirect()`) and `GoogleCallbackController` and `OpenIDConnectCallbackController`.
//!
//! The redirect keeps the OAuth state in the session, as Socialite does, and the callback pulls it
//! from there, so both routes run `StartSession` (on Rust's own cookie, `config::session`). The
//! callback signs the user in through the Rust login, so a two-factor login token it issues lives in
//! Rust's cache, where the challenge looks for it.

use laravel::http::{Redirect, Request, Response};
use laravel::prelude::*;
use serde_json::json;

use crate::services::socialite::{self, Provider};
use crate::services::{authentication_service as auth, user_service};

/// Socialite's session key for the state, the same for every provider.
const STATE: &str = "state";

/// `GET auth/google/redirect`.
pub async fn google_redirect(request: Request) -> laravel::Result<Response> {
    redirect(Provider::Google, &request).await
}

/// `GET auth/google/callback`.
pub async fn google_callback(request: Request) -> laravel::Result<Response> {
    callback(Provider::Google, &request).await
}

/// `GET auth/oidc/redirect`.
pub async fn oidc_redirect(request: Request) -> laravel::Result<Response> {
    redirect(Provider::OpenIdConnect, &request).await
}

/// `GET auth/oidc/callback`.
pub async fn oidc_callback(request: Request) -> laravel::Result<Response> {
    callback(Provider::OpenIdConnect, &request).await
}

/// Sends the user to the provider with a new state, which the session keeps for the callback.
async fn redirect(provider: Provider, request: &Request) -> laravel::Result<Response> {
    let state = laravel::str::random(40);
    request.session()?.put(STATE, &state);

    Ok(Redirect::to(socialite::authorization_url(provider, &state).await?).into_response())
}

/// Signs in the user the provider sends back, creating or linking their account, and renders the
/// `sso-callback` page, which hands the login response (a composite token, or the two-factor
/// challenge's login token) to the window that opened it. A state that isn't the session's is
/// Socialite's `InvalidStateException` (500); each state works once.
async fn callback(provider: Provider, request: &Request) -> laravel::Result<Response> {
    let expected = request.session()?.pull::<String>(STATE).unwrap_or_default();
    let given = crate::http::query_input(request, "state").unwrap_or_default();
    if expected.is_empty() || expected != given {
        return Err(laravel::Error::msg("Invalid state."));
    }

    let sso_user = socialite::user(provider, crate::http::query_input(request, "code").as_deref()).await?;
    let user = user_service::create_or_update_user_from_sso(sso_user).await?;
    let login_response = auth::log_user_in_or_start_two_factor_challenge(&user).await?;

    Ok(view("sso-callback", json!({ "login_response": blade_json(&login_response) })).into_response())
}

/// Blade's `@json`: PHP's `json_encode` with `JSON_HEX_TAG | JSON_HEX_APOS | JSON_HEX_AMP |
/// JSON_HEX_QUOT`, so the JSON can't end the `<script>` it is written into.
fn blade_json(value: &serde_json::Value) -> String {
    let json = crate::helpers::json_encode(value);
    let mut out = String::with_capacity(json.len());
    let mut in_string = false;
    let mut characters = json.chars();
    while let Some(character) = characters.next() {
        match character {
            '"' => {
                in_string = !in_string;
                out.push('"');
            }
            '\\' if in_string => match characters.next() {
                Some('"') => out.push_str("\\u0022"),
                Some(escaped) => {
                    out.push('\\');
                    out.push(escaped);
                }
                None => out.push('\\'),
            },
            '<' if in_string => out.push_str("\\u003C"),
            '>' if in_string => out.push_str("\\u003E"),
            '&' if in_string => out.push_str("\\u0026"),
            '\'' if in_string => out.push_str("\\u0027"),
            character => out.push(character),
        }
    }
    out
}
