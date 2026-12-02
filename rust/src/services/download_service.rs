//! `App\Services\DownloadService` and `App\Values\Downloadable`: what `GET download/songs` sends
//! for a song.

use laravel::http::{Redirect, Request, Response};

use crate::enums::SongStorageType;
use crate::media::storage;
use crate::models::Song;
use crate::services::safe_http::SafeHttp;
use crate::services::streamer::local;
use crate::services::streamer::podcast::EpisodePlayable;

/// `App\Values\Downloadable`: a file to send as an attachment, or a URL to redirect to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Downloadable {
    pub path: String,
    /// The name the client saves the file under; the file's own name when `None`.
    pub name: Option<String>,
    /// A copy made for this download, deleted once it's sent.
    pub is_temporary_copy: bool,
}

impl Downloadable {
    pub fn make(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            name: None,
            is_temporary_copy: false,
        }
    }

    /// `toResponse`: a redirect for an `http(s)://` path, else `response()->download()`.
    pub async fn to_response(&self, request: &Request) -> laravel::Result<Response> {
        if self.path.starts_with("http://") || self.path.starts_with("https://") {
            return Ok(Response::new(Redirect::to(self.path.clone())));
        }

        local::download_local_path(&self.path, self.name.as_deref(), self.is_temporary_copy, request).await
    }
}

/// `getDownloadable`: `None` when the song's storage isn't supported in this edition. An episode
/// downloads koel's copy of it, a cloud song redirects to its presigned URL, an SFTP or WebDAV song
/// sends a new local copy under its original name, and a local song sends its file.
pub async fn get_downloadable(song: &Song) -> laravel::Result<Option<Downloadable>> {
    if !song.storage.supported().await? {
        return Ok(None);
    }

    if song.is_episode() {
        let http = laravel::resolve::<SafeHttp>().await?;
        let playable = EpisodePlayable::get_for_episode(song, &http).await?;

        return Ok(Some(Downloadable::make(playable.path)));
    }

    let storage = storage::make(song.storage)?;
    if let Some(cloud) = storage.as_cloud() {
        let metadata = song.storage_metadata();

        return Ok(Some(Downloadable::make(cloud.presigned_url(metadata.path()).await?)));
    }

    let path = storage.local_path(&song.path).await?.to_string_lossy().into_owned();
    Ok(Some(match song.storage {
        SongStorageType::Sftp | SongStorageType::WebDav => Downloadable {
            path,
            name: Some(storage.original_file_name(&song.path)),
            is_temporary_copy: true,
        },
        _ => Downloadable::make(path),
    }))
}
