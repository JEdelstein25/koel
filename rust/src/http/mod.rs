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
pub mod subsonic;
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

/// A query parameter as PHP's validator sees it after `TrimStrings` and
/// `ConvertEmptyStringsToNull`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueryParam {
    Missing,
    /// Present but blank.
    Null,
    Text(String),
    /// `name[]=..`, which PHP reads as an array.
    Array,
}

/// The query parameter `name`. As PHP's `parse_str` does, the last of repeated keys decides,
/// and `name[..]` makes it an array.
pub fn query_param(request: &laravel::http::Request, name: &str) -> QueryParam {
    let Some(query) = request.uri().query() else {
        return QueryParam::Missing;
    };

    let mut param = QueryParam::Missing;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        let (base, is_array) = match key.split_once('[') {
            Some((base, _)) => (base.to_owned(), true),
            None => (key.replace(['.', ' '], "_"), false),
        };
        if base != name {
            continue;
        }
        param = if is_array {
            QueryParam::Array
        } else {
            match trim_input(&value) {
                "" => QueryParam::Null,
                value => QueryParam::Text(value.to_owned()),
            }
        };
    }

    param
}

/// The query parameter as PHP's `$request->input()` reads it after koel's `TrimStrings` and
/// `ConvertEmptyStringsToNull`: the last of repeated keys, trimmed, `None` when blank.
pub fn query_input(request: &laravel::http::Request, name: &str) -> Option<String> {
    match query_param(request, name) {
        QueryParam::Text(value) => Some(value),
        _ => None,
    }
}

/// `$request->boolean($name)`: `filter_var` with `FILTER_VALIDATE_BOOLEAN`.
pub fn query_boolean(request: &laravel::http::Request, name: &str) -> bool {
    query_input(request, name).is_some_and(|value| matches!(value.to_lowercase().as_str(), "1" | "true" | "on" | "yes"))
}

/// koel's `TrimStrings`: whitespace and the zero-width characters it lists, trimmed from both ends.
pub fn trim_input(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{FEFF}' | '\u{200B}' | '\u{200E}'))
}

/// koel's `TrimStrings` and `ConvertEmptyStringsToNull`, through nested values.
pub fn normalize_input(value: Option<serde_json::Value>) -> Option<serde_json::Value> {
    use serde_json::Value;

    fn walk(value: Value) -> Value {
        match value {
            Value::String(text) => match trim_input(&text) {
                "" => Value::Null,
                trimmed => Value::String(trimmed.to_owned()),
            },
            Value::Array(items) => Value::Array(items.into_iter().map(walk).collect()),
            Value::Object(fields) => Value::Object(fields.into_iter().map(|(key, value)| (key, walk(value))).collect()),
            other => other,
        }
    }

    value.map(walk)
}

/// A JSON response as PHP's `response()->json()` sends it: `/` escaped as `\/` and non-ASCII
/// characters as `\u` escapes.
pub fn php_json(value: &serde_json::Value) -> laravel::http::Response {
    laravel::http::Response::new((
        [(laravel::http::header::CONTENT_TYPE, "application/json")],
        crate::helpers::json_encode(value),
    ))
}
