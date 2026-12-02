use laravel::prelude::*;

use crate::http::handlers::lastfm;
use crate::http::middleware::add_request_context;

/// The web routes Rust serves. Every other request goes to PHP through the front door
/// (`app::http::proxy`), so register a route here only once it answers like PHP's.
///
/// These routes don't run Laravel Rust's `web` group: its session and CSRF cookies aren't PHP's,
/// and would replace the session cookie PHP's pages use. A route here starts no session, so the
/// browser keeps PHP's.
pub fn routes(route: &mut Router) {
    route.middleware(add_request_context).group(|route| {
        route.get("/lastfm/callback", lastfm::callback);
    });
}
