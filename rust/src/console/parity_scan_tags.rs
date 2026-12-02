//! `parity:scan-tags FILE...`, the Rust side of the scan parity check's tags-only mode
//! (`scripts/parity/scan/run.py --tags-only`), which compares it with
//! `scripts/parity/scan/php-tags.php`.

use laravel::console::command;
use serde_json::{Value, json};

use crate::media::scanning::tags::{Cover, FileScanner};

/// Print what the tag reader reads from each file, as JSON (scan parity check).
#[command("parity:scan-tags", hide = true)]
pub async fn parity_scan_tags(
    /// The media files to read.
    files: Vec<String>,
) -> laravel::Result<()> {
    let scanner = FileScanner::from_config();
    let results: Vec<Value> = files
        .into_iter()
        .map(|path| match scanner.scan(&path, None) {
            Ok(info) => json!({
                "path": path,
                "info": {
                    "title": info.title,
                    "title_sort": info.title_sort,
                    "album": info.album_name,
                    "artist": info.artist_name,
                    "albumartist": info.album_artist_name,
                    "mbid": info.mbid,
                    "album_mbid": info.album_mbid,
                    "artist_mbid": info.artist_mbid,
                    "albumartist_mbid": info.album_artist_mbid,
                    "track": info.track,
                    "track_label": info.track_label,
                    "disc": info.disc,
                    "year": info.year,
                    "genre": info.genre,
                    "lyrics": info.lyrics,
                    "length": info.length,
                    "cover": info.cover.as_ref().map(cover),
                    "path": info.path,
                    "hash": info.hash,
                    "mtime": info.mtime,
                    "mime_type": info.mime_type,
                    "file_size": info.file_size,
                },
            }),
            Err(error) => json!({ "path": path, "error": error.to_string() }),
        })
        .collect();

    println!("{}", serde_json::to_string_pretty(&results)?);

    Ok(())
}

/// The cover as php-tags.php reduces it: its MIME type and the size its bytes decode to.
fn cover(cover: &Cover) -> Value {
    let size = imagesize::blob_size(&cover.data).ok();

    json!({
        "mime": cover.image_mime,
        "width": size.map(|size| size.width),
        "height": size.map(|size| size.height),
    })
}
