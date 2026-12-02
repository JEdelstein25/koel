//! Port of `app/Services/Streamer`: which adapter streams a song, and the local adapters.
//!
//! Rust streams every song itself: locally stored songs with the three `STREAMING_METHOD`s
//! ([`local`]), songs on S3, S3 Lambda and Dropbox by redirecting to a presigned URL, songs on SFTP
//! and WebDAV from their reusable local copy, the transcodes of all of them ([`transcoding`]), and
//! podcast episodes ([`podcast`]). Subsonic's `stream` endpoint builds a [`Streamer`] the same way.

pub mod audio_url_signer;
pub mod local;
pub mod podcast;
pub mod transcoding;

use std::path::Path;

use laravel::http::{Redirect, Request, Response};

use crate::config::koel::Streaming;
use crate::enums::SongStorageType;
use crate::media::storage::{self, RemoteDisk, RemoteDiskStorage, SftpStorage, WebDavStorage};
use crate::models::Song;

/// The MIME types that always need transcoding: config/koel.php's
/// `streaming.transcode_required_mime_types`. A MIME type doesn't name the codec, so this is a
/// heuristic: `audio/x-m4a` may hold AAC, not ALAC.
pub const TRANSCODE_REQUIRED_MIME_TYPES: &[&str] = &[
    "audio/vorbis",
    "audio/x-flac",
    "audio/amr",
    "audio/ac3",
    "audio/dts",
    "audio/vnd.rn-realaudio",
    "audio/x-ms-wma",
    "video/x-ms-asf",
    "audio/basic",
    "audio/vnd.wave",
    "audio/aiff",
    "audio/x-aiff",
    "audio/x-m4a",
    "audio/x-matroska",
    "audio/x-ape",
    "audio/tta",
    "audio/x-wavpack",
    "audio/x-optimfrog",
    "audio/x-shorten",
    "audio/x-lpac",
    "audio/x-dsd",
    "audio/x-speex",
    "audio/x-dss",
    "audio/x-audible",
    "audio/x-twinvq",
    "audio/vqf",
    "audio/x-musepack",
    "audio/x-monkeys-audio",
    "audio/x-voc",
];

/// `App\Enums\NativelyPlayableLosslessFormat`: the lossless formats a client says it plays
/// (`lossless[]`), so koel streams them as they are instead of transcoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LosslessFormat {
    Flac,
    Alac,
    Wav,
    Aiff,
}

impl LosslessFormat {
    /// `NativelyPlayableLosslessFormat::tryFrom`.
    pub fn try_from_value(value: &str) -> Option<Self> {
        match value {
            "flac" => Some(Self::Flac),
            "alac" => Some(Self::Alac),
            "wav" => Some(Self::Wav),
            "aiff" => Some(Self::Aiff),
            _ => None,
        }
    }

    /// `mimeTypes()`: config/koel.php's `streaming.natively_playable_lossless_mime_types`.
    pub fn mime_types(self) -> &'static [&'static str] {
        match self {
            Self::Flac => &["audio/flac", "audio/x-flac"],
            Self::Alac => &["audio/x-m4a"],
            Self::Wav => &["audio/wav", "audio/vnd.wave", "audio/x-wav"],
            Self::Aiff => &["audio/aiff", "audio/x-aiff"],
        }
    }
}

/// `App\Values\RequestedStreamingConfig`.
#[derive(Clone, Debug, PartialEq)]
pub struct RequestedStreamingConfig {
    /// Transcode whatever the format (`/play/{id}/1`, or Subsonic's `maxBitRate`).
    pub transcode: bool,
    /// The transcode's bit rate; `None` uses `TRANSCODE_BIT_RATE`.
    pub bit_rate: Option<i64>,
    /// Where playback starts. PHP accepts it and no adapter reads it.
    pub start_time: f64,
    pub client_lossless_formats: Vec<LosslessFormat>,
    /// Subsonic's `format=raw`: never transcode.
    pub stream_original: bool,
}

impl Default for RequestedStreamingConfig {
    /// `RequestedStreamingConfig::make()`'s defaults.
    fn default() -> Self {
        Self {
            transcode: false,
            bit_rate: Some(128),
            start_time: 0.0,
            client_lossless_formats: Vec::new(),
            stream_original: false,
        }
    }
}

impl RequestedStreamingConfig {
    pub fn client_plays_lossless_mime_type(&self, mime_type: &str) -> bool {
        self.client_lossless_formats
            .iter()
            .any(|format| format.mime_types().contains(&mime_type))
    }
}

/// The adapter that streams a song: PHP's `StreamerAdapter` implementations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Adapter {
    /// `PhpStreamerAdapter`, the default `STREAMING_METHOD`.
    Php,
    /// `XSendFileStreamerAdapter`, `STREAMING_METHOD=x-sendfile`.
    XSendFile,
    /// `XAccelRedirectStreamerAdapter`, `STREAMING_METHOD=x-accel-redirect`.
    XAccelRedirect,
    Transcoding,
    Podcast,
    S3Compatible,
    Dropbox,
    /// `RemoteDiskStreamerAdapter` with the SFTP storage.
    Sftp,
    /// `RemoteDiskStreamerAdapter` with the WebDAV storage.
    WebDav,
}

impl Adapter {
    /// `LocalStreamerAdapter`, as `StreamerServiceProvider` binds it from `STREAMING_METHOD`.
    pub fn local() -> Self {
        match laravel::config().section::<Streaming>().method.as_deref() {
            Some("x-sendfile") => Self::XSendFile,
            Some("x-accel-redirect") => Self::XAccelRedirect,
            _ => Self::Php,
        }
    }
}

/// `App\Services\Streamer\Streamer`.
pub struct Streamer {
    song: Song,
    adapter: Adapter,
    config: Option<RequestedStreamingConfig>,
}

impl Streamer {
    /// `new Streamer($song, config: $config)`: resolves the adapter, failing with
    /// `KoelPlusRequiredException` for a storage only Plus offers.
    pub async fn new(song: Song, config: Option<RequestedStreamingConfig>) -> laravel::Result<Self> {
        let adapter = resolve_adapter(&song, config.as_ref()).await?;

        Ok(Self { song, adapter, config })
    }

    pub fn adapter(&self) -> Adapter {
        self.adapter
    }

    /// The song's response to `request`, the request that asked to play it. Adapters Rust doesn't
    /// have yet send `request` to PHP, which streams it the same way.
    pub async fn stream(&self, request: Request) -> laravel::Result<Response> {
        let path = self.song.storage_metadata();
        let path = path.path();

        match self.adapter {
            Adapter::Php => local::stream_local_path(path, &request).await,
            Adapter::XSendFile => local::x_sendfile(path),
            Adapter::XAccelRedirect => local::x_accel_redirect(path).await,
            Adapter::Transcoding => transcoding::stream(&self.song, self.config.as_ref(), request).await,
            Adapter::S3Compatible | Adapter::Dropbox => stream_from_cloud(self.song.storage, path).await,
            Adapter::Sftp => stream_from_remote_disk(&SftpStorage::new(), path, &request).await,
            Adapter::WebDav => stream_from_remote_disk(&WebDavStorage::new(), path, &request).await,
            Adapter::Podcast => podcast::stream(&self.song, &request).await,
        }
    }
}

/// `S3CompatibleStreamerAdapter` and `DropboxStreamerAdapter`: a redirect to the file's presigned
/// URL.
async fn stream_from_cloud(storage_type: SongStorageType, key: &str) -> laravel::Result<Response> {
    let storage = storage::make_cloud(storage_type)?;
    storage.assert_supported().await?;

    Ok(redirect(storage.presigned_url(key).await?))
}

/// `RemoteDiskStreamerAdapter`: streams the local copy of the file that later requests reuse.
async fn stream_from_remote_disk<D: RemoteDisk>(
    storage: &RemoteDiskStorage<D>,
    path: &str,
    request: &Request,
) -> laravel::Result<Response> {
    use storage::SongStorage as _;

    storage.assert_supported().await?;
    let local_copy = storage.reusable_local_copy(path).await?;

    local::stream_local_path(&local_copy.to_string_lossy(), request).await
}

/// Laravel's `redirect($url)`: a 302, whose HTML page koel's middleware writes.
fn redirect(url: String) -> Response {
    Response::new(Redirect::to(url))
}

/// `SongStorageType::supported()`: local and S3 Lambda storage in every edition, the others with
/// Plus.
pub async fn storage_supported(storage: SongStorageType) -> laravel::Result<bool> {
    Ok(matches!(storage, SongStorageType::Local | SongStorageType::S3Lambda)
        || crate::services::license::is_plus().await?)
}

async fn resolve_adapter(song: &Song, config: Option<&RequestedStreamingConfig>) -> laravel::Result<Adapter> {
    if !storage_supported(song.storage).await? {
        return Err(laravel::Error::msg("This feature is only available in Koel Plus."));
    }

    if song.is_episode() {
        return Ok(Adapter::Podcast);
    }

    if config.is_some_and(|config| config.transcode) || should_transcode_for_client(song, config) {
        return Ok(Adapter::Transcoding);
    }

    Ok(match song.storage {
        SongStorageType::Local => Adapter::local(),
        SongStorageType::Sftp => Adapter::Sftp,
        SongStorageType::S3 | SongStorageType::S3Lambda => Adapter::S3Compatible,
        SongStorageType::Dropbox => Adapter::Dropbox,
        SongStorageType::WebDav => Adapter::WebDav,
    })
}

fn should_transcode_for_client(song: &Song, config: Option<&RequestedStreamingConfig>) -> bool {
    if config.is_some_and(|config| config.stream_original) {
        return false;
    }
    let mime_type = song.mime_type.as_deref().unwrap_or_default();
    if config.is_some_and(|config| config.client_plays_lossless_mime_type(mime_type)) {
        return false;
    }

    should_transcode(song)
}

/// `Streamer::shouldTranscode`: whether the song's format needs transcoding (FLAC when
/// `TRANSCODE_FLAC` is on, and the formats browsers can't play), given an executable ffmpeg.
pub fn should_transcode(song: &Song) -> bool {
    if song.is_episode() {
        return false;
    }

    let config = laravel::config();
    let streaming = config.section::<Streaming>();
    // PHP skips the ffmpeg check under unit tests; tests here set `FFMPEG_PATH` instead.
    if !streaming.ffmpeg_path.as_deref().is_some_and(is_executable) {
        return false;
    }

    let mime_type = song.mime_type.as_deref().unwrap_or_default();
    if matches!(mime_type, "audio/flac" | "audio/x-flac") && streaming.transcode_flac {
        return true;
    }

    TRANSCODE_REQUIRED_MIME_TYPES.contains(&mime_type)
}

/// PHP's `is_executable`.
pub(crate) fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}
