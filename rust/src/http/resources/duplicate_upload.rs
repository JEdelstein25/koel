//! app/Http/Resources/DuplicateUploadResource.php.
//!
//! The JSON shape of a duplicate upload: what `GET api/duplicate-uploads` lists and what a
//! duplicate upload's `409` renders. Koel disables resource wrapping, so the collection is the
//! bare array.

use serde_json::{Value, json};

use crate::models::{DuplicateUpload, Song};

/// `DuplicateUploadResource::JSON_STRUCTURE`.
pub const JSON_STRUCTURE: [&str; 6] = ["type", "id", "song_title", "artist_name", "filename", "created_at"];

/// PHP's `basename()`: the last path component, trailing slashes aside.
fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');

    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

/// `DuplicateUploadResource::toArray`: the six keys PHP's resource gives. The song's title and
/// artist come from the eager-loaded existing song (`existingSong:id,title,artist_name`), and the
/// file name falls back to the location's basename.
pub fn duplicate_upload(upload: &DuplicateUpload, existing_song: Option<&Song>) -> Value {
    json!({
        "type": "duplicate-uploads",
        "id": upload.id.to_string(),
        "song_title": existing_song.map(|song| song.title()),
        "artist_name": existing_song.and_then(|song| song.artist_name.clone()),
        "filename": upload
            .file_name
            .clone()
            .unwrap_or_else(|| basename(&upload.location).to_owned()),
        "created_at": super::serialize_date(upload.created),
    })
}
