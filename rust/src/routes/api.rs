use laravel::auth::Authenticate;
use laravel::prelude::*;

use crate::http::auth::ApiToken;
use crate::http::handlers::{broadcasting, lastfm, library_statistics, media_browser, profile, youtube};
use crate::http::middleware::requires_plus;

/// The API routes Rust serves. Every other `/api` request goes to PHP through the front door
/// (`app::http::proxy`), so register a route here only once it answers like PHP's.
pub fn routes(route: &mut Router) {
    route.middleware(Authenticate::via::<ApiToken>()).group(|route| {
        route.post("/broadcasting/auth", broadcasting::auth);
        route.get("/lastfm/authorization-url", lastfm::authorization_url);
        route.post("/lastfm/session-key", lastfm::set_session_key);
        route.delete("/lastfm/disconnect", lastfm::disconnect);
        route.get("/me/library-statistics", library_statistics::index);
        route.put("/settings/youtube", youtube::update_settings);
        route.get("/youtube/search/song/{song}", youtube::search);
        // Its other methods stay in PHP (`app::http::proxy`).
        route.get("/me", profile::show);

        // `#[RequiresPlus]`; their other methods go to PHP (`app::http::proxy`).
        route.middleware(requires_plus).group(|route| {
            route.get("/browse/folders", media_browser::subfolders);
            route.get("/browse/songs", media_browser::paginate_songs);
            route.get("/songs/in-folder", media_browser::songs_in_folder);
            route.post("/songs/by-folders", media_browser::songs_by_folders);
        });
    });
}
