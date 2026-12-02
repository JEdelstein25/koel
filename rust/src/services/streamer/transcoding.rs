//! `TranscodingStreamerAdapter`: streams the song's transcode, made on first request.

use laravel::http::{Request, Response};

use super::{RequestedStreamingConfig, is_executable, local};
use crate::config::koel::Streaming;
use crate::models::Song;
use crate::services::transcoding::TranscodingStrategy;

/// The song's transcode at the requested bit rate (else `TRANSCODE_BIT_RATE`), streamed as a local
/// file, or a redirect when the transcode is in the cloud. `abort(500)` when ffmpeg is missing or not
/// executable.
pub async fn stream(
    song: &Song,
    config: Option<&RequestedStreamingConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let streaming = laravel::config().section::<Streaming>().clone();
    if !streaming.ffmpeg_path.as_deref().is_some_and(is_executable) {
        return Err(laravel::abort_with(500, "ffmpeg not found or not executable."));
    }

    let strategy = TranscodingStrategy::make(song.storage);

    // `$config?->bitRate ?: config('koel.streaming.bitrate')`.
    let bit_rate = config
        .and_then(|config| config.bit_rate)
        .filter(|bit_rate| *bit_rate != 0)
        .unwrap_or_else(|| i64::from(streaming.bitrate));

    let location = strategy.get_transcode_location(song, bit_rate, None).await?;

    if location.starts_with("http://") || location.starts_with("https://") {
        return Ok(super::redirect(location));
    }

    local::stream_local_path(&location, &request).await
}
