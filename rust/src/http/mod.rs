//! Resource handlers and middleware for the routes Rust serves, and the connectors for outgoing
//! integration requests.
//!
//! Handlers return resources unwrapped, as `Json(resource)`, the way koel's PHP resources render
//! without a `data` key.

pub mod auth;
pub mod client_ip;
pub mod errors;
pub mod handlers;
pub mod integrations;
pub mod middleware;
pub mod proxy;
pub mod resources;
pub mod subsonic;
pub mod validation;
pub mod vite;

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

/// The whole query string as PHP's `parse_str` reads it into `$request->query`, before koel's
/// input middleware: `a[b]=..` nests, `a[]=..` appends, the last of repeated keys wins, and `.` or
/// a space in a base name becomes `_`. Arrays whose keys are `0` to `n - 1` in order are lists, as
/// `json_encode` writes them.
pub fn php_parse_str(input: &[u8]) -> serde_json::Map<String, serde_json::Value> {
    use serde_json::{Map, Value};

    fn insert(target: &mut Map<String, Value>, segments: &[Option<&str>], value: String) {
        let key = match segments[0] {
            Some(key) => key.to_owned(),
            None => {
                let next = target
                    .keys()
                    .filter_map(|key| key.parse::<i64>().ok())
                    .max()
                    .map_or(0, |max| max + 1);
                next.to_string()
            }
        };
        if segments.len() == 1 {
            target.insert(key, Value::String(value));
            return;
        }
        let child = target.entry(key).or_insert_with(|| Value::Object(Map::new()));
        if !child.is_object() {
            *child = Value::Object(Map::new());
        }
        if let Value::Object(child) = child {
            insert(child, &segments[1..], value);
        }
    }

    fn lists(value: Value) -> Value {
        let Value::Object(fields) = value else { return value };
        let is_list = fields.keys().enumerate().all(|(index, key)| *key == index.to_string());
        let items = fields.into_iter().map(|(key, value)| (key, lists(value)));
        if is_list {
            Value::Array(items.map(|(_, value)| value).collect())
        } else {
            Value::Object(items.collect())
        }
    }

    let mut query = Map::new();
    for (key, value) in url::form_urlencoded::parse(input) {
        let key = key.trim_start_matches(' ');
        let (base, rest) = match key.find('[') {
            Some(start) if key[start..].contains(']') => key.split_at(start),
            _ => (key, ""),
        };
        if base.is_empty() {
            continue;
        }
        // An unclosed `[` becomes `_` too.
        let base = base.replace(['.', ' ', '['], "_");
        let mut segments = vec![Some(base.as_str())];
        let mut rest = rest;
        while let Some(inner) = rest.strip_prefix('[') {
            let Some(end) = inner.find(']') else { break };
            segments.push(Some(&inner[..end]).filter(|segment| !segment.is_empty()));
            rest = &inner[end + 1..];
        }
        insert(&mut query, &segments, value.into_owned());
    }

    query.into_iter().map(|(key, value)| (key, lists(value))).collect()
}

/// The whole query string as PHP's `parse_str` reads it into `$request->query`.
pub fn php_query(request: &laravel::http::Request) -> serde_json::Map<String, serde_json::Value> {
    php_parse_str(request.uri().query().unwrap_or_default().as_bytes())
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
