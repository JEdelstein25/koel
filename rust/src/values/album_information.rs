use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use super::artist_information::Text;
use crate::helpers::php;
use crate::pipelines::encyclopedia::AlbumTrack;

/// Port of `App\Values\Album\AlbumInformation`: what the album information endpoint returns and
/// the encyclopedia store keeps. Serializes as `{url, cover, wiki: {summary, full}, tracks:
/// [{title, length, url}]}`, the shape the Vue app reads.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AlbumInformation {
    pub url: Option<String>,
    pub cover: Option<String>,
    /// Sanitized rich text.
    pub wiki: Text,
    pub tracks: Vec<Track>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub title: Option<String>,
    /// Seconds: an integer from Last.fm, and a fraction from MusicBrainz when its milliseconds
    /// don't divide evenly, as PHP's `/` gives.
    pub length: Number,
    pub url: Option<String>,
}

impl AlbumInformation {
    /// `AlbumInformation::make()`, which sanitizes the wiki.
    pub fn make(url: Option<String>, cover: Option<String>, wiki: Text, tracks: Vec<Track>) -> Self {
        Self {
            url,
            cover,
            wiki: wiki.sanitized(),
            tracks,
        }
    }

    #[must_use]
    pub fn with_description(self, description: &str) -> Self {
        Self::make(self.url, self.cover, Text::both(description), self.tracks)
    }

    #[must_use]
    pub fn with_cover(self, cover: impl Into<String>) -> Self {
        Self::make(self.url, Some(cover.into()), self.wiki, self.tracks)
    }

    /// From a Wikipedia page summary (`content_urls.desktop.page`, `thumbnail.source`, `extract`
    /// and `extract_html`), without tracks.
    pub fn from_wikipedia_summary(summary: &Value) -> Self {
        Self::make(
            summary["content_urls"]["desktop"]["page"].as_str().map(str::to_owned),
            summary["thumbnail"]["source"].as_str().map(str::to_owned),
            Text::from_wikipedia_summary(summary),
            Vec::new(),
        )
    }

    /// The tracks of a MusicBrainz release's media: `title`, `length` in seconds, and the
    /// recording's MusicBrainz page.
    #[must_use]
    pub fn with_musicbrainz_tracks(mut self, tracks: &[AlbumTrack]) -> Self {
        self.tracks = tracks
            .iter()
            .map(|track| Track {
                title: track.title.clone(),
                length: milliseconds_to_seconds(track.length.unwrap_or_default()),
                url: track
                    .recording
                    .id
                    .as_deref()
                    .filter(|mbid| php::truthy(mbid))
                    .map(|mbid| format!("https://musicbrainz.org/recording/{mbid}")),
            })
            .collect();
        self
    }
}

/// PHP's `(int) $milliseconds / 1000`: an integer when it divides evenly, otherwise a float.
fn milliseconds_to_seconds(milliseconds: i64) -> Number {
    if milliseconds % 1000 == 0 {
        Number::from(milliseconds / 1000)
    } else {
        #[expect(clippy::cast_precision_loss, reason = "PHP divides as floats too")]
        let seconds = milliseconds as f64 / 1000.0;
        Number::from_f64(seconds).unwrap_or_else(|| Number::from(0))
    }
}
