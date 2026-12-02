//! Port of `app/Services/Integrations/CoverArtArchiveService.php`.

use laravel::http::client::PendingRequest;
use serde_json::Value;

use super::musicbrainz_enabled;
use crate::helpers::php;
use crate::http::integrations::Connector;
use crate::http::integrations::musicbrainz::MusicBrainzConnector;
use crate::models::Album;
use crate::pipelines::encyclopedia::get_release_group_mbid_using_release_mbid;

/// The thumbnail size preferred over the full image, which can be huge.
const PREFERRED_THUMBNAIL: &str = "1200";

/// The URL of the album's front cover in the Cover Art Archive: its release's, or else its
/// release group's. `None` when MusicBrainz is disabled, the album has no MBID, or neither has a
/// front cover.
///
/// # Errors
///
/// Fails when the archive doesn't answer, MusicBrainz is busy, or the encyclopedia store can't be
/// read.
pub async fn try_get_album_cover(album: &Album) -> laravel::Result<Option<String>> {
    let Some(mbid) = album.mbid.as_deref().filter(|mbid| !mbid.is_empty()) else {
        return Ok(None);
    };
    if !musicbrainz_enabled() {
        return Ok(None);
    }

    let archive = Connector::cover_art_archive();
    if let Some(cover) = find_front_cover(&archive, archive.get(&format!("/release/{mbid}"))).await? {
        return Ok(Some(cover));
    }

    let musicbrainz = MusicBrainzConnector::resolve().await?;
    match get_release_group_mbid_using_release_mbid(&musicbrainz, Some(mbid)).await? {
        Some(group) => find_front_cover(&archive, archive.get(&format!("/release-group/{group}"))).await,
        None => Ok(None),
    }
}

async fn find_front_cover(archive: &Connector, request: PendingRequest) -> laravel::Result<Option<String>> {
    let response = archive.send(request).await?;
    if response.failed() {
        return Ok(None);
    }

    let body: Value = response.json()?;
    let front = php::get(&body, "images")
        .map(php::values)
        .into_iter()
        .flatten()
        .find(|image| image.get("front").is_some_and(php::truthy_value));
    let url = front.and_then(|front| {
        php::get(front, &format!("thumbnails.{PREFERRED_THUMBNAIL}"))
            .filter(|url| php::truthy_value(url))
            .or_else(|| front.get("image"))
            .and_then(php::string)
            .filter(|url| php::truthy(url))
    });

    Ok(url.map(|url| match url.strip_prefix("http://") {
        Some(rest) => format!("https://{rest}"),
        None => url,
    }))
}
