use laravel::auth::Authenticate;
use laravel::config::Config;
use laravel::prelude::*;

use crate::config::integrations::ITunes;
use crate::http::auth::{ApiTokenOrQuery, AudioRequest};
use crate::http::handlers::{dropbox, embed, itunes, lastfm, play};
use crate::http::middleware::{add_request_context, embeds_throttle, requires_plus};
use crate::http::proxy::php_if_encoded_slash;

/// The web routes Rust serves. Every other request goes to PHP through the front door
/// (`app::http::proxy`), so register a route here only once it answers like PHP's.
///
/// These routes don't run Laravel Rust's `web` group: its session and CSRF cookies aren't PHP's,
/// and would replace the session cookie PHP's pages use. A route here starts no session, so the
/// browser keeps PHP's.
pub fn routes(route: &mut Router, config: &Config) {
    route.middleware(add_request_context).group(|route| {
        route.get("/lastfm/callback", lastfm::callback);
        // `#[RequiresPlus]`.
        route
            .get("/dropbox/authorize/{key}", dropbox::authorize)
            .middleware(php_if_encoded_slash)
            .middleware(requires_plus(404));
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
        // `signed` and `embeds.enabled` are checked in the handler, after the bindings, as PHP's
        // middleware priority orders them.
        route
            .get("/embeds/{embed}/stream/{song}/{options}", embed::stream)
            .middleware(embeds_throttle());
    });
}
