//! `TranscodingStreamerAdapter`: streams the song's transcode, made on first request.

use laravel::http::{Request, Response};

use super::{RequestedStreamingConfig, is_executable, local};
use crate::config::koel::Streaming;
use crate::models::Song;
use crate::services::transcoding::TranscodingStrategy;

/// The song's transcode at the requested bit rate (else `TRANSCODE_BIT_RATE`), streamed as a local
/// file. `abort(500)` when ffmpeg is missing or not executable. Songs on storage whose strategy
/// Rust doesn't have yet (#39) go to PHP as they came.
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
    if !strategy.is_ported() {
        return Ok(crate::http::proxy::forward(request).await);
    }

    // `$config?->bitRate ?: config('koel.streaming.bitrate')`.
    let bit_rate = config
        .and_then(|config| config.bit_rate)
        .filter(|bit_rate| *bit_rate != 0)
        .unwrap_or_else(|| i64::from(streaming.bitrate));

    let location = strategy.get_transcode_location(song, bit_rate, None).await?;

    local::stream_local_path(&location, &request).await
}
