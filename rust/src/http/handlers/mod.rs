//! The handlers of the routes Rust serves, one module per PHP controller group.

pub mod ai;
pub mod ai_settings;
pub mod albums;
pub mod app_shell;
pub mod artist_events;
pub mod artists;
pub mod auth;
pub mod broadcasting;
pub mod demo;
pub mod download;
pub mod dropbox;
pub mod duplicate_uploads;
pub mod email_change;
pub mod embed;
pub mod encyclopedia_information;
pub mod equalizer_presets;
pub mod favorites;
pub mod genres;
pub mod hidden_songs;
pub mod initial_data;
pub mod interactions;
pub mod invitations;
pub mod itunes;
pub mod lastfm;
pub mod library_statistics;
pub mod licenses;
pub mod listenbrainz;
pub mod listening_statistics;
pub mod media_browser;
pub mod object_storage;
pub mod overview;
pub mod passkeys;
pub mod play;
pub mod playlist_collaboration;
pub mod playlist_folders;
pub mod playlist_songs;
pub mod playlists;
pub mod podcasts;
pub mod profile;
pub mod queue;
pub mod radio_stations;
pub mod radio_stream;
pub mod ratings;
pub mod scrobble;
pub mod search;
pub mod settings;
pub mod song_urls;
pub mod song_waveform;
pub mod songs;
pub mod sso;
pub mod subsonic;
pub mod subsonic_api_key;
pub mod themes;
pub mod two_factor;
pub mod upload;
pub mod users;
pub mod youtube;

use laravel::http::Request;
use laravel::validation::InvalidInput;

use crate::http::resources::ResourceContext;
use crate::http::{QueryParam, query_input, query_param};
use crate::models::User;
use crate::queries::Viewer;
use crate::repositories::pagination::Strategy;
use crate::services::license;

/// Who a library response is for: the user as the queries see them and as the resources render
/// for them, both with the edition from the license.
pub(crate) async fn viewing(user: &User) -> laravel::Result<(Viewer, ResourceContext)> {
    let edition = license::edition().await?;
    Ok((
        Viewer::new(user, edition).await?,
        ResourceContext::for_user(user, edition).await?,
    ))
}

/// The request's URL without its query string, which paginators link from.
pub(crate) fn list_path(request: &Request) -> String {
    crate::http::url(request.uri().path())
}

/// `PaginationStrategyResolver::resolve`: a `cursor` parameter, even a blank one, asks for cursor
/// pages; otherwise `page` picks the page.
pub(crate) fn pagination_strategy(request: &Request) -> Strategy {
    let cursor = match query_param(request, "cursor") {
        QueryParam::Missing => None,
        QueryParam::Text(cursor) => Some(cursor),
        QueryParam::Null | QueryParam::Array => Some(String::new()),
    };

    Strategy::resolve(cursor.as_deref(), query_input(request, "page").as_deref())
}

/// A list request of `CursorPaginatedListRequest`.
pub(crate) struct ListRequest {
    pub sort: Option<String>,
    pub order: Option<String>,
    pub strategy: Strategy,
    pub favorites_only: bool,
}

/// `CursorPaginatedListRequest`: `sort` a string, `order` `asc` or `desc`, `cursor` a string or
/// blank, each when given.
pub(crate) fn list_request(request: &Request) -> laravel::Result<ListRequest> {
    let (sort, order) = (query_param(request, "sort"), query_param(request, "order"));

    let mut errors = InvalidInput::new();
    if matches!(sort, QueryParam::Null | QueryParam::Array) {
        errors.add("sort", "The sort field must be a string.");
    }
    if !matches!(&order, QueryParam::Missing)
        && !matches!(&order, QueryParam::Text(order) if order == "asc" || order == "desc")
    {
        errors.add("order", "The selected order is invalid.");
    }
    if query_param(request, "cursor") == QueryParam::Array {
        errors.add("cursor", "The cursor field must be a string.");
    }
    if !errors.is_empty() {
        return Err(errors.into());
    }

    let text = |param| match param {
        QueryParam::Text(value) => Some(value),
        _ => None,
    };
    Ok(ListRequest {
        sort: text(sort),
        order: text(order),
        strategy: pagination_strategy(request),
        favorites_only: crate::http::query_boolean(request, "favorites_only"),
    })
}
