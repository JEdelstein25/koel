//! `SearchService`: the excerpt, song, album and artist searches of the API, over the models'
//! search (the database engine; Meilisearch and Algolia are deferred).
//!
//! As in PHP, one repository's search failing logs `Scout search failed` and answers an empty
//! list for that part of the excerpt.

use crate::models::{Album, Artist, RadioStation};
use crate::queries::{InUserContext, Viewer};
use crate::repositories::podcasts::PodcastForUser;
use crate::repositories::songs::SongRow;
use crate::repositories::{albums, artists, podcasts, radio_stations, songs};

/// `SearchService::DEFAULT_EXCERPT_RESULT_LIMIT`.
pub const DEFAULT_EXCERPT_RESULT_LIMIT: usize = 6;
/// `SearchService::DEFAULT_SONG_RESULT_LIMIT`.
pub const DEFAULT_SONG_RESULT_LIMIT: u64 = 500;
/// `SearchService::DEFAULT_LIST_FILTER_RESULT_LIMIT`.
pub const DEFAULT_LIST_FILTER_RESULT_LIMIT: usize = 100;

/// `ExcerptSearchResult`.
pub struct ExcerptSearchResult {
    pub songs: Vec<SongRow>,
    pub artists: Vec<InUserContext<Artist>>,
    pub albums: Vec<InUserContext<Album>>,
    pub podcasts: Vec<PodcastForUser>,
    pub radio_stations: Vec<InUserContext<RadioStation>>,
}

/// `SearchService::excerptSearch`: up to `limit` songs, artists, albums, subscribed podcasts and
/// radio stations matching `keywords`, each part empty when its search fails.
pub async fn excerpt_search(keywords: &str, limit: usize, viewer: &Viewer) -> laravel::Result<ExcerptSearchResult> {
    macro_rules! part {
        ($search:expr) => {
            match $search {
                Ok(rows) => rows,
                Err(error) => {
                    tracing::error!(error = %error, "Scout search failed");
                    Vec::new()
                }
            }
        };
    }

    Ok(ExcerptSearchResult {
        songs: part!(songs::search(keywords, limit as u64, viewer).await),
        artists: part!(artists::search(keywords, limit, viewer).await),
        albums: part!(albums::search(keywords, limit, viewer).await),
        podcasts: part!(podcasts::search(keywords, limit, viewer).await),
        radio_stations: part!(radio_stations::search(keywords, limit, viewer).await),
    })
}

/// `SearchService::searchSongs`: the songs matching `keywords` that the viewer may see, best match
/// first, up to `limit`.
pub async fn search_songs(keywords: &str, viewer: &Viewer, limit: u64) -> laravel::Result<Vec<SongRow>> {
    songs::search(keywords, limit, viewer).await
}

/// `SearchService::searchAlbums`: up to `limit` albums matching `keywords`, or, with
/// `favorites_only`, of those the viewer's favorites.
pub async fn search_albums(
    keywords: &str,
    viewer: &Viewer,
    favorites_only: bool,
) -> laravel::Result<Vec<InUserContext<Album>>> {
    if !favorites_only {
        return albums::search(keywords, DEFAULT_LIST_FILTER_RESULT_LIMIT, viewer).await;
    }

    // PHP searches with `PHP_INT_MAX` and filters and trims after.
    let albums = albums::search(keywords, usize::MAX, viewer).await?;
    Ok(albums
        .into_iter()
        .filter(|album| album.favorite)
        .take(DEFAULT_LIST_FILTER_RESULT_LIMIT)
        .collect())
}

/// `SearchService::searchArtists`: up to `limit` artists matching `keywords`, or, with
/// `favorites_only`, of those the viewer's favorites.
pub async fn search_artists(
    keywords: &str,
    viewer: &Viewer,
    favorites_only: bool,
) -> laravel::Result<Vec<InUserContext<Artist>>> {
    if !favorites_only {
        return artists::search(keywords, DEFAULT_LIST_FILTER_RESULT_LIMIT, viewer).await;
    }

    let artists = artists::search(keywords, usize::MAX, viewer).await?;
    Ok(artists
        .into_iter()
        .filter(|artist| artist.favorite)
        .take(DEFAULT_LIST_FILTER_RESULT_LIMIT)
        .collect())
}
