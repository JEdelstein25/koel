//! Port of `app/Services/Integrations/MusicBrainzService.php`: artist and album information from
//! MusicBrainz and Wikipedia. Every lookup goes through the encyclopedia steps, which remember
//! their answers in the encyclopedia store.

use super::musicbrainz_enabled;
use super::musicbrainz_rate_limiter::MusicBrainzBusy;
use crate::helpers::php;
use crate::http::integrations::Connector;
use crate::http::integrations::musicbrainz::MusicBrainzConnector;
use crate::models::{Album, Artist};
use crate::pipelines::encyclopedia::{
    AlbumSearch, get_album_tracks_using_mbid, get_album_wikidata_id_using_release_group_mbid,
    get_artist_wikidata_id_using_mbid, get_mbid_for_artist, get_release_and_release_group_mbids_for_album,
    get_release_group_mbid_using_release_mbid, get_wikipedia_page_summary_using_page_title,
    get_wikipedia_page_title_using_wikidata_id,
};
use crate::values::{AlbumInformation, ArtistInformation};

/// The artist's Wikipedia summary, found through its MBID (the stored one, or else the best
/// match for its name). `None` for Unknown Artist and Various Artists, when MusicBrainz is
/// disabled, when nothing is found, or when a lookup fails (reported).
///
/// # Errors
///
/// Fails with [`MusicBrainzBusy`] when no MusicBrainz request slot is free, so the caller can
/// retry later.
pub async fn get_artist_information(artist: &Artist) -> laravel::Result<Option<ArtistInformation>> {
    if !artist.is_standard() || !musicbrainz_enabled() {
        return Ok(None);
    }

    rescue_unless_musicbrainz_is_busy(
        async {
            let musicbrainz = MusicBrainzConnector::resolve().await?;
            let mbid = match artist.mbid.as_deref().filter(|mbid| php::truthy(mbid)) {
                Some(mbid) => Some(mbid.to_owned()),
                None => get_mbid_for_artist(&musicbrainz, Some(&artist.name())).await?,
            };
            let wikidata_id = get_artist_wikidata_id_using_mbid(&musicbrainz, mbid.as_deref()).await?;
            let summary = wikipedia_summary(wikidata_id.as_deref()).await?;

            Ok(summary.map(|summary| ArtistInformation::from_wikipedia_summary(&summary)))
        },
        async || Ok(None),
    )
    .await
}

/// The album's tracks from its MusicBrainz release, with the Wikipedia summary of its release
/// group, or a link to the release on musicbrainz.org when Wikipedia has none. `None` when the
/// album or its artist is unknown, when MusicBrainz is disabled, when no release is found, or
/// when a lookup fails (reported).
///
/// MusicBrainz has releases and release groups: a release is one version of an album (an edition,
/// format or market) with the actual tracks, and a release group gathers the releases and holds
/// metadata such as the Wikidata relationship.
///
/// # Errors
///
/// Fails with [`MusicBrainzBusy`] when no MusicBrainz request slot is free, so the caller can
/// retry later.
pub async fn get_album_information(album: &Album) -> laravel::Result<Option<AlbumInformation>> {
    let Some(artist) = album.identifiable_artist().await? else {
        return Ok(None);
    };
    if !musicbrainz_enabled() {
        return Ok(None);
    }

    rescue_unless_musicbrainz_is_busy(
        async {
            let musicbrainz = MusicBrainzConnector::resolve().await?;
            let (Some(release_mbid), Some(release_group_mbid)) =
                resolve_release_mbids(&musicbrainz, album, &artist).await?
            else {
                return Ok(None);
            };

            let tracks = get_album_tracks_using_mbid(&musicbrainz, Some(&release_mbid))
                .await?
                .unwrap_or_default();
            let wikidata_id =
                get_album_wikidata_id_using_release_group_mbid(&musicbrainz, Some(&release_group_mbid)).await?;
            let information = match wikipedia_summary(wikidata_id.as_deref()).await? {
                Some(summary) => AlbumInformation::from_wikipedia_summary(&summary),
                None => AlbumInformation::make(
                    Some(format!("https://musicbrainz.org/release/{release_mbid}")),
                    None,
                    Default::default(),
                    Vec::new(),
                ),
            };

            Ok(Some(information.with_musicbrainz_tracks(&tracks)))
        },
        async || Ok(None),
    )
    .await
}

/// The release and release group MBIDs: the release the album's tags named and its group, or
/// else the best match for the album's and artist's names.
async fn resolve_release_mbids(
    musicbrainz: &MusicBrainzConnector,
    album: &Album,
    artist: &Artist,
) -> laravel::Result<(Option<String>, Option<String>)> {
    if let Some(mbid) = album.mbid.as_deref().filter(|mbid| php::truthy(mbid)) {
        let release_group_mbid = get_release_group_mbid_using_release_mbid(musicbrainz, Some(mbid)).await?;

        return Ok((Some(mbid.to_owned()), release_group_mbid));
    }

    let (album, artist) = (album.name(), artist.name());
    get_release_and_release_group_mbids_for_album(
        musicbrainz,
        Some(AlbumSearch {
            album: &album,
            artist: &artist,
        }),
    )
    .await
}

/// The summary of the Wikipedia page of a Wikidata entity.
async fn wikipedia_summary(wikidata_id: Option<&str>) -> laravel::Result<Option<serde_json::Value>> {
    let title = get_wikipedia_page_title_using_wikidata_id(&Connector::wikidata(), wikidata_id).await?;

    get_wikipedia_page_summary_using_page_title(&Connector::wikipedia(), title.as_deref()).await
}

/// `rescueUnlessMusicBrainzIsBusy`: `work`'s result, or `fallback`'s when it fails, after
/// reporting the error. A lookup refused for lack of a free request slot is not a failure, as the
/// caller retries it later: [`MusicBrainzBusy`] passes through unreported.
///
/// # Errors
///
/// Fails with [`MusicBrainzBusy`], or with the fallback's error.
pub async fn rescue_unless_musicbrainz_is_busy<T>(
    work: impl Future<Output = laravel::Result<T>>,
    fallback: impl AsyncFnOnce() -> laravel::Result<T>,
) -> laravel::Result<T> {
    match work.await {
        Err(error) if error.is::<MusicBrainzBusy>() => Err(error),
        Err(error) => {
            laravel::report(error);
            fallback().await
        }
        result => result,
    }
}
