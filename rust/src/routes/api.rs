use laravel::prelude::*;

/// The API routes Rust serves. Every other `/api` request goes to PHP through the front door
/// (`app::http::proxy`), so register a route here only once it answers like PHP's.
pub fn routes(_route: &mut Router) {}
