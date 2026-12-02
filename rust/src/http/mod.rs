//! Resource handlers and middleware for the routes Rust serves, and the connectors for outgoing
//! integration requests.
//!
//! Handlers return resources unwrapped, as `Json(resource)`, the way koel's PHP resources render
//! without a `data` key.

pub mod auth;
pub mod errors;
pub mod handlers;
pub mod integrations;
pub mod middleware;
pub mod proxy;
pub mod resources;
pub mod validation;

use crate::config::koel::Koel;

/// The absolute URL of `path`, as PHP's `url()` builds it. Build every absolute URL with this or
/// [`force_https`], so `FORCE_HTTPS` applies.
pub fn url(path: &str) -> String {
    force_https(laravel::url::to(path))
}

/// The URL with `https` when `FORCE_HTTPS` is on, as PHP's `ForceHttps` middleware makes the URL
/// generator do. Laravel Rust takes the scheme from the request before middleware runs, so URLs
/// from `laravel::url::route` and friends pass through here instead.
pub fn force_https(url: String) -> String {
    match url.strip_prefix("http://") {
        Some(rest) if laravel::config().section::<Koel>().force_https => format!("https://{rest}"),
        _ => url,
    }
}

/// The query parameter as PHP's `$request->input()` reads it after koel's `TrimStrings` and
/// `ConvertEmptyStringsToNull`: the last of repeated keys, trimmed, `None` when blank.
pub fn query_input(request: &laravel::http::Request, name: &str) -> Option<String> {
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

/// A JSON response as PHP's `response()->json()` sends it: `/` escaped as `\/` and non-ASCII
/// characters as `\u` escapes.
pub fn php_json(value: &serde_json::Value) -> laravel::http::Response {
    laravel::http::Response::new((
        [(laravel::http::header::CONTENT_TYPE, "application/json")],
        crate::helpers::json_encode(value),
    ))
}
