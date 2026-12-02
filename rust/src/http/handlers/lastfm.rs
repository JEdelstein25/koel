//! Connecting a user's Last.fm account: `GetLastfmAuthorizationUrlController`,
//! `SetLastfmSessionKeyController`, `DisconnectFromLastfmController` and `LastfmController`.
//!
//! The authorization URL names the user in a state kept in Rust's cache, and the callback reads it
//! from there, so both routes must be served by the same backend.

use laravel::http::{NoContent, Redirect, Request, Response, StatusCode, header};
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use serde_json::json;

use crate::models::User;
use crate::services::integrations::lastfm_service as lastfm;

/// `GET api/lastfm/authorization-url`: the Last.fm page that asks the user to let koel scrobble.
pub async fn authorization_url(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    if !lastfm::enabled() {
        laravel::abort!(501, "Koel is not configured to use with Last.fm yet.");
    }

    Ok(crate::http::php_json(
        &json!({ "url": lastfm::get_authorization_url(&user).await? }),
    ))
}

#[laravel::input]
#[validate(authenticated)]
pub struct SetSessionKey {
    #[validate(required)]
    key: String,
}

/// `POST api/lastfm/session-key`: saves a session key the client got from Last.fm itself.
pub async fn set_session_key(
    Authenticated(mut user): Authenticated<User>,
    Valid(input): Valid<SetSessionKey>,
) -> laravel::Result<NoContent> {
    lastfm::set_user_session_key(&mut user, Some(&input.key)).await?;

    Ok(NoContent)
}

/// `DELETE api/lastfm/disconnect`: forgets the user's session key.
pub async fn disconnect(Authenticated(mut user): Authenticated<User>) -> laravel::Result<NoContent> {
    lastfm::set_user_session_key(&mut user, None).await?;

    Ok(NoContent)
}

/// `GET lastfm/callback` (`lastfm.callback`): Last.fm sends the user back here with a token for
/// the state the authorization URL named. The state works once, even when the token doesn't.
pub async fn callback(request: Request) -> laravel::Result<Response> {
    let token = input(&request, "token");
    let state = input(&request, "state");

    let (Some(token), Some(state)) = (token.as_deref(), state.as_deref()) else {
        return invalid(&request, token.is_none(), state.is_none());
    };

    let Some(mut user) = lastfm::pull_user_from_connect_state(state).await? else {
        laravel::abort!(403, "Invalid or expired state.");
    };
    let Some(session_key) = lastfm::get_session_key(token).await?.filter(|key| !key.is_empty()) else {
        laravel::abort!(500, "Invalid token key.");
    };
    lastfm::set_user_session_key(&mut user, Some(&session_key)).await?;

    Ok(view("lastfm.callback", ()).into_response())
}

/// The query parameter as PHP's `$request->input()` reads it after koel's `TrimStrings` and
/// `ConvertEmptyStringsToNull`: the last of repeated keys, trimmed, `None` when blank.
fn input(request: &Request, name: &str) -> Option<String> {
    let query = request.uri().query()?;

    url::form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key.replace(['.', ' '], "_") == name)
        .last()
        .map(|(_, value)| {
            value
                .trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{FEFF}' | '\u{200B}' | '\u{200E}'))
                .to_owned()
        })
        .filter(|value| !value.is_empty())
}

/// A failed `LastfmCallbackRequest`: `422` for a client that wants JSON, otherwise a redirect back
/// to the page in `Referer` (or the home page), as Laravel's `FormRequest` does. PHP also flashes
/// the errors into its session, which Rust doesn't share; the Vue app never reads them.
fn invalid(request: &Request, token: bool, state: bool) -> laravel::Result<Response> {
    if crate::http::errors::expects_json(request) {
        let mut errors = InvalidInput::new();
        for (field, missing) in [("token", token), ("state", state)] {
            if missing {
                errors.add(field, format!("The {field} field is required."));
            }
        }
        return Err(errors.into());
    }

    let back = request
        .header(header::REFERER)
        .filter(|referer| !referer.is_empty())
        .map_or_else(|| crate::http::url("/"), ToOwned::to_owned);
    let mut response = Redirect::to(back).into_response();
    *response.status_mut() = StatusCode::FOUND;
    Ok(response)
}
