//! Port of `app/Services/Integrations/MbidService.php`: fetches MusicBrainz identifiers for
//! albums, artists and songs, and the album year, and stores the ones they are missing.
//!
//! This runs whenever MusicBrainz is enabled, whichever service supplies encyclopedia entries:
//! identifiers are useful regardless of who writes the prose. The lookups behind them are
//! remembered for good, so asking again for an album or artist already seen costs nothing.
//!
//! Nothing here fails: as PHP's `rescue_if`, any error, a busy MusicBrainz included, is reported
//! and stores nothing.

use std::collections::HashMap;

use super::musicbrainz_enabled;
use crate::helpers::php;
use crate::http::integrations::musicbrainz::MusicBrainzConnector;
use crate::models::{Album, Artist, Song};
use crate::pipelines::encyclopedia::{
    AlbumSearch, AlbumTrack, get_album_tracks_using_mbid, get_album_year_using_release_mbid, get_mbid_for_artist,
    get_release_and_release_group_mbids_for_album,
};

/// Stores the MBID of the best match for the artist's name, unless the artist has one or is
/// Unknown Artist or Various Artists.
pub async fn fetch_and_store_artist_mbid(artist: &mut Artist) {
    if !artist.is_standard() || artist.mbid.as_deref().is_some_and(php::truthy) {
        return;
    }

    rescue_if_enabled(async {
        let musicbrainz = MusicBrainzConnector::resolve().await?;
        let mbid = get_mbid_for_artist(&musicbrainz, Some(&artist.name())).await?;

        artist.set_mbid_if_missing(mbid.as_deref()).await
    })
    .await;
}

/// Stores the album's release MBID, the one its tags gave or else the best match for its and its
/// artist's names, and the recording MBIDs of its songs that match the release's tracks by title.
pub async fn fetch_and_store_album_mbids(album: &mut Album) {
    let artist = match album.identifiable_artist().await {
        Ok(Some(artist)) => artist,
        Ok(None) => return,
        Err(error) => return laravel::report(error),
    };

    rescue_if_enabled(async {
        let musicbrainz = MusicBrainzConnector::resolve().await?;
        let release_mbid = match album.mbid.as_deref().filter(|mbid| php::truthy(mbid)) {
            Some(mbid) => Some(mbid.to_owned()),
            None => search_for_release_mbid(&musicbrainz, album, &artist).await?,
        };
        let Some(release_mbid) = release_mbid.filter(|mbid| php::truthy(mbid)) else {
            return Ok(());
        };

        album.set_mbid_if_missing(Some(&release_mbid)).await?;

        let tracks = get_album_tracks_using_mbid(&musicbrainz, Some(&release_mbid))
            .await?
            .unwrap_or_default();

        store_recording_mbids(album, &tracks).await
    })
    .await;
}

/// Stores the year of the album's release, unless the album has a year or no MBID.
pub async fn fetch_and_store_album_year(album: &mut Album) {
    if album.year.is_some_and(|year| year != 0) {
        return;
    }
    let Some(mbid) = album.mbid.clone().filter(|mbid| php::truthy(mbid)) else {
        return;
    };

    rescue_if_enabled(async {
        let musicbrainz = MusicBrainzConnector::resolve().await?;
        let year = get_album_year_using_release_mbid(&musicbrainz, Some(&mbid)).await?;

        album
            .set_year_if_missing(year.and_then(|year| i32::try_from(year).ok()))
            .await
    })
    .await;
}

/// PHP's `rescue_if(MusicBrainzService::enabled(), ..)`.
async fn rescue_if_enabled(work: impl Future<Output = laravel::Result<()>>) {
    if !musicbrainz_enabled() {
        return;
    }
    if let Err(error) = work.await {
        laravel::report(error);
    }
}

/// A release MBID the tags already carry is authoritative, where this search takes whichever
/// release ranks first for the album and artist names, so it's asked only when there's nothing
/// to go on.
async fn search_for_release_mbid(
    musicbrainz: &MusicBrainzConnector,
    album: &Album,
    artist: &Artist,
) -> laravel::Result<Option<String>> {
    let (album, artist) = (album.name(), artist.name());
    let (release_mbid, _) = get_release_and_release_group_mbids_for_album(
        musicbrainz,
        Some(AlbumSearch {
            album: &album,
            artist: &artist,
        }),
    )
    .await?;

    Ok(release_mbid)
}

/// Songs are matched to recordings by title, which doubles as the safety check: a release the
/// name search got wrong shares no titles with the album, so nothing is stored. A title shared by
/// two songs of the album is as unmatchable as one shared by two tracks of the release, so
/// neither gets a recording.
async fn store_recording_mbids(album: &Album, tracks: &[AlbumTrack]) -> laravel::Result<()> {
    let recording_mbids = recording_mbids_by_title(tracks);
    if recording_mbids.is_empty() {
        return Ok(());
    }

    let songs: Vec<Song> = album.songs().get().await?;
    for (title, mut group) in unique_by_title(songs, |song| normalize_title(Some(&song.title()))) {
        let mut song = group.remove(0);
        song.set_mbid_if_missing(recording_mbids.get(&title).map(String::as_str))
            .await?;
    }

    Ok(())
}

/// The recording MBID of each normalized track title that appears once among the tracks with
/// a recording. An empty title matches nothing.
fn recording_mbids_by_title(tracks: &[AlbumTrack]) -> HashMap<String, String> {
    let with_recording = tracks
        .iter()
        .filter(|track| track.recording.id.as_deref().is_some_and(php::truthy));

    unique_by_title(with_recording, |track| normalize_title(track.title.as_deref()))
        .into_iter()
        .filter(|(title, _)| !title.is_empty())
        .filter_map(|(title, group)| Some((title, group[0].recording.id.clone()?)))
        .collect()
}

/// The items grouped by `title`, without the groups of more than one item.
fn unique_by_title<T>(items: impl IntoIterator<Item = T>, title: impl Fn(&T) -> String) -> HashMap<String, Vec<T>> {
    let mut groups: HashMap<String, Vec<T>> = HashMap::new();
    for item in items {
        groups.entry(title(&item)).or_default().push(item);
    }
    groups.retain(|_, group| group.len() == 1);

    groups
}

/// `Str::lower(trim($title ?? ''))`.
fn normalize_title(title: Option<&str>) -> String {
    php::trim(title.unwrap_or_default()).to_lowercase()
}
