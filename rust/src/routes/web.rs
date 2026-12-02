use laravel::auth::Authenticate;
use laravel::config::Config;
use laravel::prelude::*;

use crate::config::integrations::ITunes;
use crate::http::auth::{ApiTokenOrQuery, AudioRequest};
use crate::http::handlers::{itunes, lastfm, play};
use crate::http::middleware::add_request_context;

/// The web routes Rust serves. Every other request goes to PHP through the front door
/// (`app::http::proxy`), so register a route here only once it answers like PHP's.
///
/// These routes don't run Laravel Rust's `web` group: its session and CSRF cookies aren't PHP's,
/// and would replace the session cookie PHP's pages use. A route here starts no session, so the
/// browser keeps PHP's.
pub fn routes(route: &mut Router, config: &Config) {
    route.middleware(add_request_context).group(|route| {
        route.get("/lastfm/callback", lastfm::callback);
        // `ITunes::used()` decides at boot whether PHP registers the route; without it, the request
        // goes on to PHP, which doesn't have it either.
        if config.section::<ITunes>().enabled {
            route
                .get("/itunes/song/{album}", itunes::view_song)
                .middleware(Authenticate::via::<ApiTokenOrQuery>());
        }
        // `audio.auth`, without the session.
        route
            .get("/play/{song_id}/{transcode?}/{bit_rate?}", play::show)
            .middleware(Authenticate::via::<AudioRequest>());
    });
}
