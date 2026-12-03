use laravel::auth::Authenticate;
use laravel::config::Config;
use laravel::cookie::EncryptCookies;
use laravel::prelude::*;
use laravel::session::StartSession;

use crate::config::integrations::ITunes;
use crate::config::koel::Koel;
use crate::http::auth::{ApiTokenOrQuery, AudioRequest};
use crate::http::handlers::{app_shell, demo, download, dropbox, embed, itunes, lastfm, play, radio_stream, sso};
use crate::http::middleware::{add_request_context, embeds_throttle, requires_demo, requires_plus, strict_throttle};
use crate::http::proxy::php_if_encoded_slash;

/// The web routes Rust serves. The front door (`app::http::proxy`) sends remaining PHP routes
/// to PHP before the clean-URL fallback; register a route here only once it answers like PHP's.
///
/// These routes don't run Laravel Rust's `web` group: its session and CSRF cookies aren't PHP's,
/// and would replace the session cookie PHP's pages use. Only the SSO routes start a session, for
/// their OAuth state, and the demo's routes, for its account, in a cookie of Rust's own
/// (`config::session`), so the browser keeps PHP's.
pub fn routes(route: &mut Router, config: &Config) {
    route.middleware(add_request_context).group(|route| {
        if config.section::<Koel>().demo {
            // The demo index reads the account the new session flashed, from Rust's own session.
            route
                .get("/", demo::index)
                .middleware(EncryptCookies::default())
                .middleware(StartSession);
        } else {
            route.get("/", app_shell::index);
        }
        // `#[RequiresDemo]` (an admin passes) after `throttle:10,1`, as PHP's priority orders them.
        route
            .get("/demo/new-session", demo::new_session)
            .middleware(strict_throttle())
            .middleware(requires_demo(403, true))
            .middleware(EncryptCookies::default())
            .middleware(StartSession);
        route.get("/remote", app_shell::remote);
        route.get("/manifest.json", app_shell::app_manifest);
        route.get("/manifest-remote.json", app_shell::remote_manifest);
        route.get("/lastfm/callback", lastfm::callback);
        // Socialite keeps the OAuth state in the session; the callbacks are `#[RequiresPlus]`.
        route
            .middleware(EncryptCookies::default())
            .middleware(StartSession)
            .group(|route| {
                route.get("/auth/google/redirect", sso::google_redirect);
                route
                    .get("/auth/google/callback", sso::google_callback)
                    .middleware(requires_plus(404));
                route.get("/auth/oidc/redirect", sso::oidc_redirect);
                route
                    .get("/auth/oidc/callback", sso::oidc_callback)
                    .middleware(requires_plus(404));
            });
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
        route
            .get("/radio/stream/{radio_station}", radio_stream::stream)
            .middleware(Authenticate::via::<AudioRequest>());
        // `signed` and `embeds.enabled` are checked in the handler, after the bindings, as PHP's
        // middleware priority orders them.
        route
            .get("/embeds/{embed}/stream/{song}/{options}", embed::stream)
            .middleware(embeds_throttle());
        // PHP registers the route only when downloads are allowed; otherwise the request goes on
        // to PHP, which doesn't have it either.
        if config.section::<Koel>().allow_download {
            route
                .get("/download/songs", download::show)
                .middleware(Authenticate::via::<AudioRequest>());
        }
    });
}
