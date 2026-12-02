//! koel's API auth: Sanctum's token guard over `personal_access_tokens`, as koel configures it in
//! config/auth.php and app/Providers/AuthServiceProvider.php.
//!
//! A request authenticates with the plain-text token `{id}|{secret}` in its `Authorization: Bearer`
//! header. Only the routes that browsers open as plain URLs (`song.play`, `radio.stream`,
//! `songs.download` and `iTunes.viewSong`) also take it from `?api_token=` or `?t=`; those routes
//! opt in by using a guard that reads the query. Rust tokens and PHP tokens are the same rows, so
//! either backend accepts a token the other issued.
//!
//! Protect a route the way PHP's `auth` middleware does with
//! `Authenticate::via::<ApiToken>()` (or [`ApiTokenOrQuery`] on `iTunes.viewSong`): only tokens
//! with the `*` ability pass, so the audio token gets the guest's `401`. `audio.auth` (#35) checks
//! the `audio` ability with [`audio_token_user`].

use laravel::auth::RequestGuard;
use laravel::container::singleton;
use laravel::http::{Request, header};

use crate::models::{PersonalAccessToken, User};

/// A token and its user, as the request found them.
#[derive(Clone)]
pub struct TokenUser {
    pub user: User,
    pub token: PersonalAccessToken,
}

/// What [`add_request_context`](super::middleware::add_request_context) found for the request's
/// bearer token, kept so the guards don't look the token up (and record its use) a second time.
/// `None` inside means the bearer token authenticates no one.
#[derive(Clone)]
pub struct BearerUser(pub Option<TokenUser>);

/// PHP's `auth` middleware with the default `api` guard: a bearer token with the `*` ability.
#[singleton]
pub struct ApiToken;

impl RequestGuard for ApiToken {
    type User = User;

    async fn user(&self, request: &Request) -> laravel::Result<Option<User>> {
        Ok(token_user(request, false)
            .await?
            .filter(|found| found.token.can("*"))
            .map(|found| found.user))
    }
}

/// PHP's `auth` middleware on `iTunes.viewSong`: a token with the `*` ability, from the bearer
/// header or else the query.
#[singleton]
pub struct ApiTokenOrQuery;

impl RequestGuard for ApiTokenOrQuery {
    type User = User;

    async fn user(&self, request: &Request) -> laravel::Result<Option<User>> {
        Ok(token_user(request, true)
            .await?
            .filter(|found| found.token.can("*"))
            .map(|found| found.user))
    }
}

/// The token check of PHP's `audio.auth` (app/Http/Middleware/AuthenticateAudioRequests.php): the
/// user of a token with the `audio` ability (or `*`), from the bearer header or else the query.
/// PHP answers `abort(401)` when there is none, which isn't the guest's `401` of `auth`.
pub async fn audio_token_user(request: &Request) -> laravel::Result<Option<User>> {
    Ok(token_user(request, true)
        .await?
        .filter(|found| found.token.can("audio"))
        .map(|found| found.user))
}

/// The token the request carries and its user, whatever the token's abilities, as Sanctum's guard
/// finds them: the bearer token, or else (when `query` is set) `?api_token=` or `?t=`. A found
/// token's use is recorded, and its user's ID goes into the log context as `user_id`.
pub async fn token_user(request: &Request, query: bool) -> laravel::Result<Option<TokenUser>> {
    let bearer = bearer_token(request).filter(|token| php_truthy(token));

    if bearer.is_some()
        && let Some(BearerUser(found)) = request.extension::<BearerUser>()
    {
        return Ok(found.clone());
    }

    let token = match bearer {
        Some(token) => Some(token.to_owned()),
        None if query => query_token(request),
        None => None,
    };
    match token {
        Some(token) => find(&token).await,
        None => Ok(None),
    }
}

/// Sanctum's guard for a plain-text token: the token's row and its user, when the token exists,
/// hasn't expired, and belongs to a user.
pub async fn find(plain_text_token: &str) -> laravel::Result<Option<TokenUser>> {
    let Some(mut token) = PersonalAccessToken::find_token(plain_text_token).await? else {
        return Ok(None);
    };
    // `sanctum.expiration` is null, so only the row's own `expires_at` counts...
    if token.expires_at.is_some_and(|expires| expires < crate::models::now())
        || token.tokenable_type != PersonalAccessToken::USER_TYPE
    {
        return Ok(None);
    }
    let Some(user) = User::find(token.tokenable_id).await? else {
        return Ok(None);
    };

    token.touch_last_used().await?;
    laravel::context::add("user_id", user.id);

    Ok(Some(TokenUser { user, token }))
}

/// Laravel's `Request::bearerToken()`: what follows the last `Bearer ` (in any case) in the
/// `Authorization` header, up to the first comma. It may be empty.
pub fn bearer_token(request: &Request) -> Option<&str> {
    const BEARER: &[u8] = b"bearer ";

    let header = request.header(header::AUTHORIZATION)?;
    let position = header
        .as_bytes()
        .windows(BEARER.len())
        .rposition(|window| window.eq_ignore_ascii_case(BEARER))?;
    let token = &header[position + BEARER.len()..];

    Some(token.split_once(',').map_or(token, |(token, _)| token))
}

/// `$request->query('api_token') ?: $request->query('t')`, the token of the routes that take it
/// from the query.
fn query_token(request: &Request) -> Option<String> {
    let query = request.uri().query()?;
    // PHP keeps the last of repeated keys, and reads `.` and spaces in a key as `_`...
    let value = |name: &str| {
        url::form_urlencoded::parse(query.as_bytes())
            .filter(|(key, _)| key.replace(['.', ' '], "_") == name)
            .last()
            .map(|(_, value)| value.into_owned())
            .filter(|value| php_truthy(value))
    };

    value("api_token").or_else(|| value("t"))
}

/// Whether PHP's `?:` keeps the string: anything but `""` and `"0"`.
fn php_truthy(value: &str) -> bool {
    !value.is_empty() && value != "0"
}
