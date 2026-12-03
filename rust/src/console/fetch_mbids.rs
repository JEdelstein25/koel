//! `koel:fetch-mbids`: app/Console/Commands/FetchMbidsCommand.php.

use std::time::Duration;

use async_trait::async_trait;
use futures_util::stream::BoxStream;
use laravel::console::{Console, command};
use laravel::stream::TryStreamExt;

use super::output::{ArtisanOutput, ProgressBar};
use crate::models::{Album, Artist};
use crate::repositories::{albums, artists};
use crate::services::integrations::{mbid, musicbrainz_enabled, musicbrainz_rate_limiter::MusicBrainzRateLimiter};

/// PHP's `INF`, the wait for request slots: effectively forever, small enough that the limiter's
/// deadline arithmetic can't overflow its microseconds.
const WAIT_FOREVER: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);

/// Attempt to fetch missing MusicBrainz identifiers for albums, artists and songs.
#[command("koel:fetch-mbids")]
pub async fn fetch_mbids(console: &mut Console) -> laravel::Result<u8> {
    if !musicbrainz_enabled() {
        console.error_line("MusicBrainz is disabled. Enable it before running this command.");

        return Ok(1);
    }

    let album_count = albums::count_with_incomplete_mbids().await?;
    let artist_count = artists::count_without_mbid().await?;

    if album_count == 0 && artist_count == 0 {
        console.info_line("Every album, artist and song already has an identifier.");

        return Ok(0);
    }

    let limiter = laravel::resolve::<MusicBrainzRateLimiter>().await?;
    limiter
        .wait_for_request_slots_up_to(WAIT_FOREVER, async {
            look_up(albums::lazy_get_with_incomplete_mbids(), album_count, "album", console).await?;
            look_up(artists::lazy_get_without_mbid(), artist_count, "artist", console).await?;

            Ok::<(), laravel::Error>(())
        })
        .await?;

    console.blank_line();
    console.info_line("Done. Run the command again to continue where an interrupted run left off.");

    Ok(0)
}

/// PHP's `Album|Artist` of `lookUp` and `fetchIdentifiersFor`: what to fetch for it and what to
/// call it on the progress bar.
#[async_trait]
trait LookUp: Send {
    /// `fetchIdentifiersFor`. The MBID service rescues every lookup itself, reporting the error
    /// and storing nothing, so nothing reaches the command's `warn` — which is PHP's only way to
    /// reach it too.
    async fn fetch_identifiers(&mut self);

    /// `getLabelForEntity`.
    fn label(&self) -> String;
}

#[async_trait]
impl LookUp for Album {
    async fn fetch_identifiers(&mut self) {
        mbid::fetch_and_store_album_mbids(self).await;
    }

    fn label(&self) -> String {
        format!("{} - {}", self.name(), self.artist_name.as_deref().unwrap_or_default())
    }
}

#[async_trait]
impl LookUp for Artist {
    async fn fetch_identifiers(&mut self) {
        mbid::fetch_and_store_artist_mbid(self).await;
    }

    fn label(&self) -> String {
        self.name().to_owned()
    }
}

/// `lookUp`: counts what it is about to look up, then a progress bar naming each entity as its
/// identifiers are fetched.
async fn look_up<M: LookUp>(
    entities: BoxStream<'static, laravel::Result<M>>,
    total: u64,
    noun: &str,
    console: &mut Console,
) -> laravel::Result<()> {
    console.info_line(format!("Looking up {}.", plural(noun, total)));

    let mut progress = ProgressBar::new(total);
    progress.set_message_format();
    let mut pending = entities;

    while let Some(mut entity) = pending.try_next().await? {
        progress.set_message(entity.label());
        progress.display(console);

        entity.fetch_identifiers().await;
        progress.advance(console, 1);
    }

    progress.set_message(String::new());
    progress.display(console);
    progress.finish(console);
    console.blank_line();

    Ok(())
}

/// `Str::plural($noun, $total, prependCount: true)`: `1 album`, `3 artists`.
fn plural(noun: &str, count: u64) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}
