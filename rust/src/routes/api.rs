use laravel::auth::Authenticate;
use laravel::config::Config;
use laravel::prelude::*;

use crate::config::koel::Koel;
use crate::http::auth::ApiToken;
use crate::http::handlers::{
    ai, ai_settings, albums, artist_events, artists, auth, broadcasting, demo, duplicate_uploads, email_change, embed,
    encyclopedia_information, equalizer_presets, favorites, genres, hidden_songs, initial_data, interactions,
    invitations, lastfm, library_statistics, licenses, listenbrainz, listening_statistics, media_browser,
    object_storage, overview, passkeys, playlist_collaboration, playlist_folders, playlist_songs, playlists, podcasts,
    profile, queue, radio_stations, ratings, scrobble, search, settings, song_urls, song_waveform, songs,
    subsonic_api_key, themes, two_factor, upload, users, youtube,
};
use crate::http::middleware::{disabled_in_demo, embeds_enabled, embeds_throttle, requires_plus, strict_throttle};
use crate::http::proxy::{php_unless_podcast_uuid, php_unless_song_uuid};

/// The API routes Rust serves. Every other `/api` request goes to PHP through the front door
/// (`app::http::proxy`), so register a route here only once it answers like PHP's.
pub fn routes(route: &mut Router, config: &Config) {
    route.middleware(strict_throttle()).group(|route| {
        route.post("/me", auth::login);
        route.post("/me/otp", auth::login_with_one_time_token);
        route.post("/me/two-factor-challenge", two_factor::challenge);
        route.get("/me/passkey-login-options", passkeys::login_options);
        route.post("/me/passkey-login", passkeys::login);
        route.delete("/me", auth::logout);
        route
            .post("/forgot-password", auth::forgot_password)
            .middleware(disabled_in_demo(403, true));
        route
            .post("/reset-password", auth::reset_password)
            .middleware(disabled_in_demo(403, true));
        route.post("/email-change/confirm/{user}", email_change::confirm);
        route.get("/invitations", invitations::show);
        route.post("/invitations/accept", invitations::accept);
    });
    // PHP's priority sorts `auth` before the route's `throttle` (routes/api.base.php has the
    // throttle on the route inside the big `auth` group), so a guest's 401 is rendered before the
    // throttle ever runs and carries no rate-limit headers, and an authenticated request's
    // throttle wraps the rest: the `#[RequiresPlus]` 404 and the controller's answers carry them.
    route.post("/ai/prompt", ai::prompt).middleware((
        Authenticate::via::<ApiToken>(),
        strict_throttle(),
        requires_plus(404),
    ));
    route.middleware(Authenticate::via::<ApiToken>()).group(|route| {
        route.post("/broadcasting/auth", broadcasting::auth);
        route.get("/lastfm/authorization-url", lastfm::authorization_url);
        route.post("/lastfm/session-key", lastfm::set_session_key);
        route.delete("/lastfm/disconnect", lastfm::disconnect);
        route.post("/listenbrainz/token", listenbrainz::store);
        route.delete("/listenbrainz/token", listenbrainz::destroy);
        route.get("/me/library-statistics", library_statistics::index);
        route.get("/me/listening-statistics", listening_statistics::index);
        route.get("/overview", overview::show);
        route.get("/data", initial_data::show);
        route.put("/settings/youtube", youtube::update_settings);
        route.post("/licenses/activate", licenses::activate);
        route.put("/settings/media-path", settings::update_media_path);
        // PHP leaves the upload's size and time to php.ini and the web server, as the front door did.
        route
            .post("/upload", upload::store)
            .middleware((disabled_in_demo(403, true), crate::http::proxy::limits()));
        route
            .post("/upload/presign", upload::presign)
            .middleware(disabled_in_demo(403, true));
        route
            .post("/upload/complete", upload::complete)
            .middleware(disabled_in_demo(403, true));
        route.get("/duplicate-uploads", duplicate_uploads::index);
        route
            .post("/duplicate-uploads/{duplicateUpload}", duplicate_uploads::keep)
            .middleware(disabled_in_demo(403, true));
        route
            .post("/duplicate-uploads", duplicate_uploads::keep_all)
            .middleware(disabled_in_demo(403, true));
        route
            .delete("/duplicate-uploads/{duplicateUpload}", duplicate_uploads::discard)
            .middleware(disabled_in_demo(403, true));
        route
            .delete("/duplicate-uploads", duplicate_uploads::discard_all)
            .middleware(disabled_in_demo(403, true));
        route.get("/youtube/search/song/{song}", youtube::search);
        // Their other methods stay in PHP (`app::http::proxy`).
        route.get("/me", profile::show);
        // `#[DisabledInDemo(Response::HTTP_NO_CONTENT)]` pretends to succeed...
        route
            .put("/me/password", auth::change_password)
            .middleware(disabled_in_demo(204, true));
        route
            .delete("/me/sessions/others", auth::log_out_other_sessions)
            .middleware(disabled_in_demo(403, true));
        route.get("/one-time-token", auth::one_time_token);
        route.post("/me/subsonic-api-key/regenerate", subsonic_api_key::regenerate);
        route
            .put("/me", profile::update)
            .middleware(disabled_in_demo(204, true));
        route.patch("/me/preferences", profile::update_preference);
        route
            .post("/me/two-factor", two_factor::enroll)
            .middleware(disabled_in_demo(403, true));
        route
            .post("/me/two-factor/confirm", two_factor::confirm)
            .middleware(disabled_in_demo(403, true));
        route
            .post("/me/two-factor/recovery-codes", two_factor::regenerate_recovery_codes)
            .middleware(disabled_in_demo(403, true));
        route.delete("/me/two-factor", two_factor::disable);
        route.post("/me/equalizer-presets", equalizer_presets::store);
        route.delete("/me/equalizer-presets/{id}", equalizer_presets::destroy);
        route.get("/me/passkeys", passkeys::index);
        route
            .post("/me/passkeys", passkeys::store)
            .middleware(disabled_in_demo(403, true));
        route.get("/me/passkeys/confirmation-options", passkeys::confirmation_options);
        route
            .post("/me/passkeys/registration-options", passkeys::registration_options)
            .middleware(disabled_in_demo(403, true));
        route.delete("/me/passkeys/{passkey}", passkeys::destroy);

        // `api/users` and its `api/user` alias.
        for path in ["/users", "/user"] {
            route.get(path, users::index);
            route.post(path, users::store);
            route.put(&format!("{path}/{{user}}"), users::update);
            route.patch(&format!("{path}/{{user}}"), users::update);
            route.delete(&format!("{path}/{{user}}"), users::destroy);
        }
        route.post("/invitations", invitations::invite);
        route.delete("/invitations", invitations::revoke);

        // Section #3's browsing and editing routes.
        route.get("/albums", albums::index);
        route.get("/albums/random", albums::random);
        route.get("/albums/{album}", albums::show);
        route.put("/albums/{album}", albums::update);
        route.patch("/albums/{album}", albums::update);
        route.get("/artists", artists::index);
        route.get("/artists/random", artists::random);
        route.get("/artists/{artist}", artists::show);
        route.put("/artists/{artist}", artists::update);
        route.patch("/artists/{artist}", artists::update);
        route.get("/artists/{artist}/albums", albums::of_artist);
        // `#[RequiresPlus]`, checked after binding the artist as PHP does.
        route.get("/artists/{artist}/events", artist_events::index);
        route.get("/albums/{album}/information", encyclopedia_information::album);
        route.get("/artists/{artist}/information", encyclopedia_information::artist);
        route.get("/genres", genres::index);
        route.get("/genres/{genre}", genres::show);
        route.get("/genres/{genre}/songs", genres::songs);
        route.get("/genres/{genre}/songs/queue", genres::queue);
        route.get("/search", search::excerpt);
        route.get("/search/songs", search::songs);
        route.get("/search/albums", search::albums);
        route.get("/search/artists", search::artists);
        route.get("/songs", songs::index);
        route.put("/songs", songs::update);
        route.delete("/songs", songs::destroy);
        route.post("/songs/by-ids", songs::by_ids);
        route.get("/queue/fetch", songs::queue);
        route.get("/albums/{album}/songs", songs::album);
        route.get("/artists/{artist}/songs", songs::artist);

        // `#[RequiresPlus]`; their other methods go to PHP (`app::http::proxy`).
        route.middleware(requires_plus(404)).group(|route| {
            route.get("/browse/folders", media_browser::subfolders);
            route.get("/browse/songs", media_browser::paginate_songs);
            route.get("/songs/in-folder", media_browser::songs_in_folder);
            route.post("/songs/by-folders", media_browser::songs_by_folders);
            route.get("/themes", themes::index);
            route.post("/themes", themes::store);
            route.get("/songs/hidden", hidden_songs::index);
            route.post("/songs/hide", hidden_songs::hide);
            route.post("/songs/unhide", hidden_songs::unhide);
            route.put("/settings/ai", ai_settings::update);
            route.put("/settings/branding", settings::update_branding);
            route.put("/songs/publicize", songs::publicize);
            route.put("/songs/privatize", songs::privatize);
            route.post("/playlists/collaborators/accept", playlist_collaboration::accept);
        });
        // Also `#[RequiresPlus]`, checked after the theme's binding, as PHP's middleware order does.
        route.delete("/themes/{theme}", themes::destroy);

        // Their other methods go to PHP (`app::http::proxy`).
        route.put("/albums/{album}/rating", ratings::album);
        route.put("/artists/{artist}/rating", ratings::artist);
        route.post("/interaction/play", interactions::play);
        route.get("/songs/recently-played", interactions::recently_played);
        route.get("/playlist-folders", playlist_folders::index);
        route.post("/playlist-folders", playlist_folders::store);
        route.put("/playlist-folders/{playlistFolder}", playlist_folders::update);
        route.patch("/playlist-folders/{playlistFolder}", playlist_folders::update);
        route.delete("/playlist-folders/{playlistFolder}", playlist_folders::destroy);
        route.post(
            "/playlist-folders/{playlistFolder}/playlists",
            playlist_folders::add_playlists,
        );
        route.delete(
            "/playlist-folders/{playlistFolder}/playlists",
            playlist_folders::remove_playlists,
        );
        route.get("/playlists", playlists::index);
        route.post("/playlists", playlists::store);
        route.put("/playlists/{playlist}", playlists::update);
        route.patch("/playlists/{playlist}", playlists::update);
        route.delete("/playlists/{playlist}", playlists::destroy);
        route.get("/playlists/{playlist}/songs", playlist_songs::index);
        route.post("/playlists/{playlist}/songs", playlist_songs::store);
        route.delete("/playlists/{playlist}/songs", playlist_songs::destroy);
        route.post("/playlists/{playlist}/songs/move", playlist_songs::move_songs);
        // `#[RequiresPlus]`, checked after the playlist's binding, as PHP's middleware order does.
        route.post(
            "/playlists/{playlist}/collaborators/invite",
            playlist_collaboration::invite,
        );
        route.get("/playlists/{playlist}/collaborators", playlist_collaboration::index);
        route.delete("/playlists/{playlist}/collaborators", playlist_collaboration::destroy);
        route.post("/favorites/toggle", favorites::toggle);
        route.post("/favorites/move", favorites::move_songs);
        route.post("/favorites", favorites::store);
        route.delete("/favorites", favorites::destroy);
        // The deprecated likes.
        route.post("/interaction/like", favorites::toggle_like);
        route.post("/interaction/batch/like", favorites::like_many);
        route.post("/interaction/batch/unlike", favorites::unlike_many);
        route.get("/songs/favorite", favorites::songs);
        route.get("/songs/favorites", favorites::songs);
        route.get("/queue/state", queue::show);
        route.put("/queue/state", queue::update);
        route.put("/queue/playback-status", queue::update_playback_status);
        route.post("/embeds/resolve", embed::resolve).middleware(embeds_enabled);
        // `radio.enabled` and `#[DisabledInDemo]` run in the handlers, after the station's binding,
        // as PHP's middleware order does. `GET stations/{station}` (no controller method, PHP's
        // 500) and the other methods go to PHP (`app::http::proxy`).
        route.get("/radio/stations", radio_stations::index);
        route.post("/radio/stations", radio_stations::store);
        route.put("/radio/stations/{station}", radio_stations::update);
        route.patch("/radio/stations/{station}", radio_stations::update);
        route.delete("/radio/stations/{station}", radio_stations::destroy);
        route.get("/radio/stations/{station}/now-playing", radio_stations::now_playing);
        route.get("/radio/stations/{station}/stream-url", radio_stations::stream_url);

        // `podcasts.enabled` runs in the handlers, after the podcast's binding, as PHP's middleware
        // order does; their other methods go to PHP (`app::http::proxy`).
        route.get("/podcasts", podcasts::index);
        route
            .post("/podcasts", podcasts::store)
            .middleware(disabled_in_demo(403, true));
        route.get("/podcasts/{podcast}", podcasts::show);
        route.get("/podcasts/{podcast}/episodes", podcasts::episodes);
        route.delete("/podcasts/{podcast}/subscriptions", podcasts::unsubscribe);
    });

    // Public, as in PHP; its other methods go to PHP (`app::http::proxy`). PHP's middleware priority
    // runs the throttle first, so even the 404 of disabled embeds counts and has its headers.
    route.middleware(embeds_throttle()).group(|route| {
        route.middleware(embeds_enabled).group(|route| {
            route.post("/embed-options", embed::encrypt_options);
        });
        // It binds the embed before checking `embeds.enabled`, as PHP's priority does.
        route.get("/embeds/{embed}/{options}", embed::payload);
    });

    // `os.auth` (ObjectStorageAuthenticate) runs in the handlers, before validation. Their other
    // methods go to PHP (`app::http::proxy`).
    route.post("/os/s3/song", object_storage::put);
    route.delete("/os/s3/song", object_storage::remove);

    route.get("/demo/credits", demo::credits);

    // PHP's `{song}` routes match only UUIDs; PHP answers the rest, before authentication.
    route.middleware(php_unless_song_uuid).group(|route| {
        route.middleware(Authenticate::via::<ApiToken>()).group(|route| {
            route.get("/songs/{song}", songs::show);
            route.post("/songs/{song}/scrobble", scrobble::store);
            route.put("/songs/{song}/rating", ratings::song);
            // `#[RequiresPlus]`, checked in the handler after the song is bound, as PHP does.
            route.get("/songs/{song}/waveform", song_waveform::show);
            route.get("/songs/{song}/play-url", song_urls::play);
            // PHP registers it only when downloads are allowed; otherwise the request goes on to
            // PHP, which doesn't have it either.
            if config.section::<Koel>().allow_download {
                route.get("/songs/{song}/download-url", song_urls::download);
            }
        });
    });

    // PHP's `podcasts/{podcast}/rating` route matches only UUIDs; PHP answers the rest, before
    // authentication. `podcasts.enabled` runs in the handler, after the podcast's binding, as
    // PHP's middleware order does.
    route.middleware(php_unless_podcast_uuid).group(|route| {
        route.middleware(Authenticate::via::<ApiToken>()).group(|route| {
            route.put("/podcasts/{podcast}/rating", ratings::podcast);
        });
    });
}
