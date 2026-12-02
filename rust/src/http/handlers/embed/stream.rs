//! `StreamEmbedController`: `GET embeds/{embed}/stream/{song}/{options}`, the absolute signed URL
//! an embed plays a song from (`signed`, the `embeds` throttle, no session).

use laravel::db::col;
use laravel::http::{Redirect, Request, Response};
use laravel::prelude::*;

use crate::config::koel::Koel;
use crate::http::errors::{self, route_model_not_found};
use crate::models::{Embed, Song, Transcode, UlidKey, UuidKey};
use crate::services::license;
use crate::services::streamer::audio_url_signer::has_valid_signature;
use crate::services::streamer::{Streamer, local};
use crate::services::transcoding::TranscodingStrategy;
use crate::values::embed::EmbedOptions;

/// Streams the song's 30-second preview (`PreviewStreamerAdapter`) when it has one and the options
/// ask for preview mode, which only Plus keeps; otherwise the song as the [`Streamer`] streams it.
///
/// PHP binds the embed and the song before `embeds.enabled` and `signed` run (`SubstituteBindings`
/// has priority), so those checks are here, after the lookups.
pub async fn show(
    Params((embed_id, song_id, options)): Params<(String, String, String)>,
    request: Request,
) -> laravel::Result<Response> {
    if Embed::find(UlidKey::new(embed_id.clone())).await?.is_none() {
        return route_model_not_found(&request, "Embed", &embed_id);
    }
    let Some(song) = Song::find(UuidKey::new(song_id.clone())).await? else {
        return route_model_not_found(&request, "Song", &song_id);
    };
    if !laravel::config().section::<Koel>().embed_enabled {
        return errors::abort(&request, 404);
    }
    if !has_valid_signature(&request) {
        return Err(laravel::abort_with(403, "Invalid signature."));
    }

    let preview =
        EmbedOptions::from_encrypted(&options, license::edition().await?).preview && has_preview(&song).await?;
    if !preview {
        return Streamer::new(song, None).await?.stream(request).await;
    }

    // `PreviewStreamerAdapter`: a cloud song's preview is in the cloud too, so it redirects there.
    let location = TranscodingStrategy::make(song.storage)
        .get_preview_location(&song, None)
        .await?;
    if location.starts_with("http://") || location.starts_with("https://") {
        // Laravel's `redirectTo`: a 302.
        return Ok(Response::new(Redirect::to(location)));
    }

    local::stream_local_path(&location, &request).await
}

/// `$song->preview`: whether the song has a preview transcode.
async fn has_preview(song: &Song) -> laravel::Result<bool> {
    Transcode::query()
        .filter(col("song_id").eq(song.id.to_string()))
        .filter(col("is_preview").eq(true))
        .exists()
        .await
}
