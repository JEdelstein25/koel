//! Port of `app/Http/Integrations/MusicBrainz`: the connector and its six requests.

use laravel::http::client::{self, PendingRequest, Response};

use super::Connector;
use crate::helpers::lucene_query::phrase;
use crate::services::integrations::musicbrainz_rate_limiter::MusicBrainzRateLimiter;

/// [`Connector::musicbrainz`] (Accept JSON, the MusicBrainz User-Agent, errors on `5xx` and `429`)
/// behind the rate limiter: every request takes a slot first, and a `503` or `429` holds every
/// process back.
#[derive(Clone)]
pub struct MusicBrainzConnector {
    connector: Connector,
    rate_limiter: MusicBrainzRateLimiter,
}

impl MusicBrainzConnector {
    pub fn new(rate_limiter: MusicBrainzRateLimiter) -> Self {
        Self {
            connector: Connector::musicbrainz(),
            rate_limiter,
        }
    }

    /// The connector with the application's rate limiter.
    ///
    /// # Errors
    ///
    /// Fails when the container can't build the limiter.
    pub async fn resolve() -> laravel::Result<Self> {
        let rate_limiter = laravel::resolve::<MusicBrainzRateLimiter>().await?;

        Ok(Self::new((*rate_limiter).clone()))
    }

    /// Sends a request built by one of this connector's methods once a slot is free.
    ///
    /// # Errors
    ///
    /// Fails with [`MusicBrainzBusy`](crate::services::integrations::musicbrainz_rate_limiter::MusicBrainzBusy)
    /// without sending anything when no slot is free in time, with [`client::Error::Status`] on a
    /// `5xx` or `429`, or when no response arrives.
    pub async fn send(&self, request: PendingRequest) -> laravel::Result<Response> {
        self.rate_limiter.take_request_slot().await?;

        match self.connector.send(request).await {
            Err(client::Error::Status(response)) if matches!(response.status().as_u16(), 503 | 429) => {
                self.rate_limiter.back_off().await?;

                Err(client::Error::Status(response).into())
            }
            result => Ok(result?),
        }
    }

    /// `GetArtistUrlRelationshipsRequest`.
    pub fn get_artist_url_relationships(&self, mbid: &str) -> PendingRequest {
        self.lookup(&format!("/artist/{mbid}"), "url-rels")
    }

    /// `GetRecordingsRequest`.
    pub fn get_recordings(&self, release_mbid: &str) -> PendingRequest {
        self.lookup(&format!("/release/{release_mbid}"), "recordings")
    }

    /// `GetReleaseGroupForReleaseRequest`.
    pub fn get_release_group_for_release(&self, release_mbid: &str) -> PendingRequest {
        self.lookup(&format!("/release/{release_mbid}"), "release-groups")
    }

    /// `GetReleaseGroupUrlRelationshipsRequest`.
    pub fn get_release_group_url_relationships(&self, release_group_mbid: &str) -> PendingRequest {
        self.lookup(&format!("/release-group/{release_group_mbid}"), "url-rels")
    }

    /// `SearchForArtistRequest`: the best match for the name as one phrase.
    pub fn search_for_artist(&self, name: &str) -> PendingRequest {
        self.search("/artist", format!("artist:{}", phrase(name)))
    }

    /// `SearchForReleaseRequest`: the best match for the album and artist names as phrases.
    pub fn search_for_release(&self, album_name: &str, artist_name: &str) -> PendingRequest {
        self.search(
            "/release",
            format!("release:{} AND artist:{}", phrase(album_name), phrase(artist_name)),
        )
    }

    fn lookup(&self, path: &str, inc: &str) -> PendingRequest {
        self.connector.get(path).query([("inc", inc)])
    }

    fn search(&self, path: &str, query: String) -> PendingRequest {
        self.connector
            .get(path)
            .query([("query", query), ("limit", "1".to_owned())])
    }
}
