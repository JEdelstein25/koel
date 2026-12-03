//! `koel:fetch-artwork`: app/Console/Commands/FetchArtworkCommand.php.

use laravel::console::{Console, command};
use laravel::db::col;
use laravel::task;
use laravel::time::ToSpan;

use super::output::ArtisanOutput;
use crate::helpers::php;
use crate::models::{Album, Artist};
use crate::queries::{albums as album_queries, artists as artist_queries};
use crate::services::integrations::{encyclopedia_service, musicbrainz_enabled};
use crate::services::spotify;

/// `lazy()`'s page size.
const CHUNK: u64 = 1000;

/// Attempt to fetch artist and album artworks from available sources.
#[command("koel:fetch-artwork")]
pub async fn fetch_artwork(
    /// Time in seconds between requests to avoid rate limits.
    #[arg(long, default_value_t = 1)]
    delay: u64,
    console: &mut Console,
) -> laravel::Result<u8> {
    if !spotify::enabled() && !musicbrainz_enabled() {
        console.components_error("Please configure Spotify and/or MusicBrainz integration first.");

        return Ok(1);
    }

    let delay = i64::try_from(delay).unwrap_or(i64::MAX);

    console.components_info("Fetching artist images...");
    fetch_images_for_artists(delay, console).await?;

    console.components_info("Fetching album covers...");
    fetch_covers_for_albums(delay, console).await?;

    console.components_success("All done!");

    Ok(0)
}

/// Every standard artist without an image, by name, each looked up for an image.
async fn fetch_images_for_artists(delay: i64, console: &mut Console) -> laravel::Result<()> {
    // PHP's `lazy()`: pages of 1000 re-read with the filter, so an artist that gained an image
    // while an earlier page was processed shifts the later pages' offsets, as PHP's do.
    let mut offset = 0;
    loop {
        let artists = artist_queries::only_standard(Artist::query())
            .filter(col("artists.image").is_null() | col("artists.image").eq(""))
            .order_by("artists.name")
            .offset(offset)
            .limit(CHUNK)
            .get()
            .await?;

        let last_page = (artists.len() as u64) < CHUNK;
        for mut artist in artists {
            encyclopedia_service::forget_artist_information(&artist).await?;
            encyclopedia_service::get_artist_information(&mut artist).await?;

            let status = if artist.image.as_deref().is_some_and(php::truthy) {
                "<info>OK</info>"
            } else {
                "<error>Failed</error>"
            };
            console.components_two_column_detail_styled(artist.name(), status);

            task::sleep(delay.seconds()).await;
        }

        if last_page {
            return Ok(());
        }
        offset += CHUNK;
    }
}

/// Every identifiable album without a cover, by name, each looked up for a cover.
async fn fetch_covers_for_albums(delay: i64, console: &mut Console) -> laravel::Result<()> {
    let mut offset = 0;
    loop {
        let albums = album_queries::only_identifiable(Album::query())
            .filter(col("albums.cover").is_null() | col("albums.cover").eq(""))
            .order_by("albums.name")
            .offset(offset)
            .limit(CHUNK)
            .get()
            .await?;

        let last_page = (albums.len() as u64) < CHUNK;
        for mut album in albums {
            encyclopedia_service::forget_album_information(&album).await?;
            encyclopedia_service::get_album_information(&mut album).await?;

            let status = if album.cover.as_deref().is_some_and(php::truthy) {
                "<info>OK</info>"
            } else {
                "<error>Failed</error>"
            };
            console.components_two_column_detail_styled(album_label(&album), status);

            task::sleep(delay.seconds()).await;
        }

        if last_page {
            return Ok(());
        }
        offset += CHUNK;
    }
}

/// `sprintf('%s - %s', $album->name, $album->artist_name)`.
fn album_label(album: &Album) -> String {
    format!(
        "{} - {}",
        album.name(),
        album.artist_name.as_deref().unwrap_or_default()
    )
}
