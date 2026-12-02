//! Error responses shaped like the PHP app's (bootstrap/app.php's `withExceptions`).
//!
//! - An unauthenticated request gets `401 {"error":"Unauthenticated."}` when it expects JSON, and
//!   a redirect to `/` otherwise.
//! - Other errors keep Laravel Rust's `{"message": ..}` body. As in PHP, it's pretty-printed with
//!   non-ASCII characters escaped, and an `abort` without a message, such as `abort(404)`, has an
//!   empty one.
//! - Validation errors keep Laravel's compact `422 {"message": .., "errors": {..}}`, with koel's
//!   wording of the messages (see [`super::validation`]) and PHP's escaping.
//! - Errors under `rest/*` with a Subsonic code render as Subsonic errors, HTTP 200
//!   (`app::http::subsonic`).

use laravel::config::Config;
use laravel::errors::Errors;
use laravel::http::{Json, Redirect, Request, Response, StatusCode, header};
use laravel::rate_limit::TooManyAttempts;
use laravel::validation::InvalidInput;
use serde_json::{Value, json};

/// Marks a rendered error whose JSON body [`php_error_body`] pretty-prints, because its message
/// is only in the body Laravel Rust rendered.
#[derive(Clone, Copy)]
pub(super) struct PhpErrorBody;

/// Marks an error that PHP raises before `AddBuildHeader` runs, so its response has no build
/// header.
#[derive(Clone, Copy)]
pub(super) struct SkipBuildHeader;

pub fn configure(errors: &mut Errors, config: &Config) {
    let debug = config.app.debug;
    errors.respond(move |response, error, request| respond(response, error, request, debug));
}

fn respond(mut response: Response, error: &laravel::Error, request: &Request, debug: bool) -> Response {
    let status = response.status();

    if request.path().starts_with("/rest/")
        && let Some(subsonic) = super::subsonic::subsonic_error_for(error)
    {
        return super::subsonic::response::error(&super::subsonic::format_of(request), &subsonic);
    }

    // An `abort(204)`, such as `#[DisabledInDemo(204)]`'s, has no body in PHP.
    if status == StatusCode::NO_CONTENT {
        response.headers_mut().remove(header::CONTENT_TYPE);
        response.headers_mut().remove(header::CONTENT_LENGTH);
        *response.body_mut() = axum::body::Body::empty();
        return response;
    }

    if is_unauthenticated(error) {
        let mut response = if expects_json(request) {
            Response::new((StatusCode::UNAUTHORIZED, Json(json!({ "error": "Unauthenticated." }))))
        } else {
            Response::new(Redirect::to(super::url("/")))
        };
        response.extensions_mut().insert(SkipBuildHeader);
        return response;
    }

    if !expects_json(request)
        && error
            .chain()
            .next()
            .is_some_and(|outer| outer.to_string() == MODEL_NOT_FOUND)
    {
        let message = error.chain().last().map(ToString::to_string).unwrap_or_default();
        return not_found_page(&message);
    }

    // Any other `404` or `503` a browser gets is koel's error page, as PHP renders every HTTP
    // exception with its status's view. An `abort`'s message is the 404's details.
    if !expects_json(request) && matches!(status, StatusCode::NOT_FOUND | StatusCode::SERVICE_UNAVAILABLE) {
        let message = if error.type_name().ends_with("::HttpError") {
            abort_message(error, status)
        } else {
            String::new()
        };
        if let Ok(page) = koel_error_page(status, &message) {
            return page;
        }
    }

    if error.is::<TooManyAttempts>()
        || error
            .chain()
            .next()
            .is_some_and(|outer| outer.to_string() == ROUTE_BINDING)
    {
        response.extensions_mut().insert(SkipBuildHeader);
    }

    // PHP renders an `abort` as its status's error view even in debug mode, where Laravel Rust shows
    // its debug page for a 5xx. Outside debug mode, Laravel Rust renders the same views itself...
    if debug
        && status.is_server_error()
        && error.type_name().ends_with("::HttpError")
        && !expects_json(request)
        && let Some(page) = error_view(status)
    {
        return page;
    }

    let is_json = response
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|value| value.as_bytes().starts_with(b"application/json"));
    if !is_json {
        return response;
    }

    if let Some(errors) = error.downcast_ref::<InvalidInput>() {
        response.headers_mut().remove(header::CONTENT_LENGTH);
        *response.body_mut() = super::validation::koel_body(errors).into();
        return response;
    }

    // An `abort`'s message is its own, so it renders here. That covers errors from global middleware,
    // which Laravel Rust renders after every middleware has run...
    let message = if error.type_name().ends_with("::HttpError") {
        Some(abort_message(error, status))
    } else if status.is_server_error() && !debug {
        Some("Server Error".to_owned())
    } else {
        None
    };

    match message {
        Some(message) => {
            response.headers_mut().remove(header::CONTENT_LENGTH);
            *response.body_mut() = pretty_json(&json!({ "message": message })).into();
        }
        None => {
            response.extensions_mut().insert(PhpErrorBody);
        }
    }

    response
}

/// The page PHP renders for a `404` that a browser opened: koel's errors/404 view, which shows the
/// error's message.
pub fn not_found_page(message: &str) -> Response {
    koel_error_page(StatusCode::NOT_FOUND, message).expect("errors.404 renders")
}

/// koel's error page (errors/template), which PHP renders for a `404` or `503` that a browser
/// opened: the 404 shows the error's message, the 503 a fixed text. Laravel Rust would render the
/// views with the status's reason as the message, so [`respond`] renders them instead.
fn koel_error_page(status: StatusCode, message: &str) -> laravel::Result<Response> {
    let name = format!("errors.{}", status.as_u16());
    let page = laravel::view::view(name.as_str(), ())
        .with_html("details", laravel::view::Html::raw(html_escape(message)))
        .render()?;

    Ok(Response::new((
        status,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        page.into_string(),
    )))
}

/// The context that marks [`route_model_not_found`]'s error.
const ROUTE_BINDING: &str = "route model binding found no model";

/// PHP's answer when route model binding finds no model for a route parameter: koel's 404 page with
/// the `ModelNotFoundException`'s message, or the message as JSON. `SubstituteBindings` runs before
/// `AddBuildHeader`, so neither has the build header.
/// An empty `id` is a `firstOrFail()` lookup, whose message names no id (`.. [App\Models\Genre].`).
pub fn route_model_not_found(request: &Request, model: &str, id: &str) -> laravel::Result<Response> {
    let message = model_not_found_message(model, id);

    if expects_json(request) {
        return Err(laravel::abort_with(404, message).context(ROUTE_BINDING));
    }

    let mut page = not_found_page(&message);
    page.extensions_mut().insert(SkipBuildHeader);
    Ok(page)
}

/// The context that marks [`model_not_found_error`]'s error.
const MODEL_NOT_FOUND: &str = "a lookup found no model";

/// PHP's `ModelNotFoundException` where only an error can be returned, such as in a request guard:
/// rendered as [`model_not_found`] renders it, koel's 404 page with the message for a browser.
pub fn model_not_found_error(model: &str, id: &str) -> laravel::Error {
    laravel::abort_with(404, model_not_found_message(model, id)).context(MODEL_NOT_FOUND)
}

/// PHP's answer to a `findOrFail` in a controller, such as a repository's `getOne` of a model the
/// user may not see: [`route_model_not_found`]'s, with the build header.
pub fn model_not_found(request: &Request, model: &str, id: &str) -> laravel::Result<Response> {
    let message = model_not_found_message(model, id);

    if expects_json(request) {
        return Err(laravel::abort_with(404, message));
    }

    Ok(not_found_page(&message))
}

/// PHP's `abort($code)` in koel: a browser's `404` gets koel's errors/404 page, every other answer
/// the plain error.
pub fn abort(request: &Request, code: u16) -> laravel::Result<Response> {
    if code == 404 && !expects_json(request) {
        return Ok(not_found_page(""));
    }

    Err(laravel::abort(code))
}

/// An `abort`'s message. PHP's `abort(404)` has an empty message where Laravel Rust's has the
/// status's reason.
fn abort_message(error: &laravel::Error, status: StatusCode) -> String {
    let message = error.chain().last().map(ToString::to_string).unwrap_or_default();

    if Some(message.as_str()) == status.canonical_reason() {
        String::new()
    } else {
        message
    }
}

/// `ModelNotFoundException::setModel`'s message.
fn model_not_found_message(model: &str, id: &str) -> String {
    if id.is_empty() {
        format!("No query results for model [App\\Models\\{model}].")
    } else {
        format!("No query results for model [App\\Models\\{model}] {id}")
    }
}

/// The page PHP renders for an `abort(401)` that a browser opened: Laravel's errors::401.
pub fn unauthorized_page() -> Response {
    error_view(StatusCode::UNAUTHORIZED).expect("errors.401 renders")
}

/// Blade's `e()`: `htmlspecialchars` with `ENT_QUOTES`.
pub(crate) fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#039;")
}

/// The status's error view (`resources/views/errors`), as Laravel Rust renders it outside debug mode.
fn error_view(status: StatusCode) -> Option<Response> {
    let name = format!("errors.{}", status.as_u16());
    if !laravel::view::exists(&name) {
        return None;
    }
    let reason = status.canonical_reason().unwrap_or_default();
    let page = laravel::view::view(
        name.as_str(),
        laravel::view::data! { status => status.as_u16(), message => reason },
    )
    .render()
    .ok()?;

    Some(Response::new((status, page)))
}

/// PHP's `AuthenticationException` thrown outside the `auth` middleware, such as for a user whose
/// account is being deleted: rendered as the guest's `401` (see [`is_unauthenticated`]).
#[derive(Debug)]
pub struct Unauthenticated;

impl std::fmt::Display for Unauthenticated {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Unauthenticated.")
    }
}

impl std::error::Error for Unauthenticated {}

/// The error PHP's `AuthenticationException` renders as.
pub fn unauthenticated() -> laravel::Error {
    laravel::Error::new(401, Unauthenticated)
}

/// Whether the error is Laravel Rust's "Unauthenticated." from `Authenticate` or
/// `Authenticated<User>`, or koel's own [`Unauthenticated`]: PHP's `AuthenticationException`. A
/// `401` from `abort`, such as PHP's "Invalid credentials", isn't.
fn is_unauthenticated(error: &laravel::Error) -> bool {
    error.status() == StatusCode::UNAUTHORIZED && error.type_name().ends_with("::Unauthenticated")
}

/// PHP's `$request->expectsJson()`: the client prefers JSON, or it's an `XMLHttpRequest` that
/// accepts anything. Unlike Laravel Rust's `expects_json`, a route's group doesn't matter.
pub fn expects_json(request: &Request) -> bool {
    let accepts_anything = request
        .acceptable_types()
        .first()
        .is_none_or(|preferred| preferred == "*/*" || preferred == "*");
    let is_pjax = request.header("x-pjax").is_some_and(|value| value == "true");

    request.wants_json() || (request.ajax() && !is_pjax && accepts_anything)
}

/// Rewrites a marked error's JSON body the way PHP's exception handler prints it.
pub(super) async fn php_error_body(mut response: Response) -> Response {
    if response.extensions_mut().remove::<PhpErrorBody>().is_none() {
        return response;
    }

    let body = std::mem::take(response.body_mut());
    let Ok(bytes) = axum::body::to_bytes(body, 64 * 1024).await else {
        return response;
    };
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(body @ Value::Object(_)) if body.get("errors").is_none() => {
            response.headers_mut().remove(header::CONTENT_LENGTH);
            *response.body_mut() = pretty_json(&body).into();
        }
        _ => *response.body_mut() = bytes.into(),
    }
    response
}

/// `json_encode($value, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES)`: four-space indents, and every
/// non-ASCII character as a `\u` escape.
fn pretty_json(value: &Value) -> String {
    let mut buffer = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut serializer = serde_json::Serializer::with_formatter(&mut buffer, formatter);
    serde::Serialize::serialize(value, &mut serializer).expect("a JSON value serializes");

    php_escape(&String::from_utf8(buffer).expect("serde_json writes UTF-8"), false)
}

/// Escapes JSON that serde_json wrote the way PHP's `json_encode` does by default: every
/// non-ASCII character as a `\u` escape and, unless `JSON_UNESCAPED_SLASHES`, `/` as `\/`.
pub(super) fn php_escape(json: &str, slashes: bool) -> String {
    // Outside strings, JSON is ASCII without slashes, so this only escapes characters inside strings...
    let mut escaped = String::with_capacity(json.len());
    for character in json.chars() {
        if character == '/' && slashes {
            escaped.push_str("\\/");
        } else if character.is_ascii() {
            escaped.push(character);
        } else {
            for unit in character.encode_utf16(&mut [0; 2]) {
                escaped.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_prints_like_phps_pretty_print() {
        let value = json!({ "message": "Café 🎵 a/b", "list": [], "nested": { "a": 1 } });

        assert_eq!(
            pretty_json(&value),
            "{\n    \"message\": \"Caf\\u00e9 \\ud83c\\udfb5 a/b\",\n    \"list\": [],\n    \"nested\": {\n        \"a\": 1\n    }\n}"
        );
    }
}
