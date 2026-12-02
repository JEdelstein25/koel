//! `GenreResource`, `FolderResource`, `LibraryStatisticResource` and `ExcerptSearchResource`.

use serde_json::{Value, json};

use crate::models::{Folder, User};
use crate::values::{GenreSummary, LibraryStatistic};

/// `GenreResource`.
pub fn genre(summary: &GenreSummary) -> Value {
    json!({
        "type": "genres",
        "id": summary.public_id,
        "name": summary.name,
        "song_count": summary.song_count,
        "length": summary.length,
    })
}

/// `FolderResource`, for `viewer_id` (the request's user, if any). An uploads folder is named after
/// its uploader, whom the caller loads.
pub fn folder(folder: &Folder, uploader: Option<&User>, viewer_id: Option<i64>) -> Value {
    let name = if !folder.is_uploads_folder() {
        folder.name().to_owned()
    } else if viewer_id.is_some() && folder.uploader_id() == viewer_id {
        "Your uploads".to_owned()
    } else {
        uploader.map_or_else(
            || "Uploads by deleted user".to_owned(),
            |uploader| format!("Uploads by {}", uploader.name),
        )
    };

    json!({
        "type": "folders",
        "id": folder.id,
        "parent_id": folder.parent_id,
        "name": name,
        "is_uploads": folder.is_uploads_folder(),
    })
}

/// `LibraryStatisticResource`.
pub fn library_statistic(statistic: &LibraryStatistic) -> Value {
    json!({
        "key": statistic.key,
        "label": statistic.label,
        "value": statistic.value,
        "unit": statistic.unit.value(),
        "used": statistic.used,
        "limit": statistic.limit,
    })
}

/// `ExcerptSearchResource`, from the rendered resources of each kind. Podcasts and radio stations
/// render with their own resources.
pub fn excerpt_search(
    songs: Vec<Value>,
    artists: Vec<Value>,
    albums: Vec<Value>,
    podcasts: Vec<Value>,
    radio_stations: Vec<Value>,
) -> Value {
    json!({
        "songs": songs,
        "artists": artists,
        "albums": albums,
        "podcasts": podcasts,
        "radio_stations": radio_stations,
    })
}
