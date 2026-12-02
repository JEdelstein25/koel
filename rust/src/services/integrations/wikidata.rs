//! Port of `app/Services/Integrations/WikidataService.php`.

use super::musicbrainz_enabled;
use crate::http::integrations::Connector;
use crate::http::integrations::musicbrainz::MusicBrainzConnector;
use crate::models::Artist;
use crate::pipelines::encyclopedia::{get_artist_image_using_wikidata_id, get_artist_wikidata_id_using_mbid};

/// The artist's image on Wikimedia Commons, found through its MusicBrainz ID's Wikidata entity.
/// `None` when MusicBrainz is disabled or the artist has no MBID.
///
/// # Errors
///
/// Fails when MusicBrainz is busy or the encyclopedia store can't be read.
pub async fn try_get_artist_image(artist: &Artist) -> laravel::Result<Option<String>> {
    let Some(mbid) = artist.mbid.as_deref().filter(|mbid| !mbid.is_empty()) else {
        return Ok(None);
    };
    if !musicbrainz_enabled() {
        return Ok(None);
    }

    let wikidata_id = get_artist_wikidata_id_using_mbid(&MusicBrainzConnector::resolve().await?, Some(mbid)).await?;

    get_artist_image_using_wikidata_id(&Connector::wikidata(), wikidata_id.as_deref()).await
}
