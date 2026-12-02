use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::services::rich_text_sanitizer::sanitize;

/// Port of `App\Values\Artist\ArtistInformation`: what the artist information endpoint returns
/// and the encyclopedia store keeps. Serializes as `{url, image, bio: {summary, full}}`, the shape
/// the Vue app reads.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ArtistInformation {
    pub url: Option<String>,
    pub image: Option<String>,
    /// Sanitized rich text.
    pub bio: Text,
}

/// A `{summary, full}` pair of rich text: an artist's bio or an album's wiki.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Text {
    pub summary: String,
    pub full: String,
}

impl Text {
    pub fn new(summary: impl Into<String>, full: impl Into<String>) -> Self {
        Self {
            summary: summary.into(),
            full: full.into(),
        }
    }

    /// The same text as summary and full.
    pub fn both(text: &str) -> Self {
        Self::new(text, text)
    }

    /// Both parts through the rich text sanitizer, empty when nothing readable is left, as the
    /// values' constructors do.
    #[must_use]
    pub fn sanitized(self) -> Self {
        Self {
            summary: sanitize(&self.summary).unwrap_or_default(),
            full: sanitize(&self.full).unwrap_or_default(),
        }
    }

    /// `extract` and `extract_html` of a Wikipedia page summary.
    pub(crate) fn from_wikipedia_summary(summary: &Value) -> Self {
        Self::new(
            summary["extract"].as_str().unwrap_or_default(),
            summary["extract_html"].as_str().unwrap_or_default(),
        )
    }
}

impl ArtistInformation {
    /// `ArtistInformation::make()`, which sanitizes the bio.
    pub fn make(url: Option<String>, image: Option<String>, bio: Text) -> Self {
        Self {
            url,
            image,
            bio: bio.sanitized(),
        }
    }

    #[must_use]
    pub fn with_description(self, description: &str) -> Self {
        Self::make(self.url, self.image, Text::both(description))
    }

    #[must_use]
    pub fn with_image(self, image: impl Into<String>) -> Self {
        Self::make(self.url, Some(image.into()), self.bio)
    }

    /// From a Wikipedia page summary (`content_urls.desktop.page`, `thumbnail.source`, `extract`
    /// and `extract_html`).
    pub fn from_wikipedia_summary(summary: &Value) -> Self {
        Self::make(
            summary["content_urls"]["desktop"]["page"].as_str().map(str::to_owned),
            summary["thumbnail"]["source"].as_str().map(str::to_owned),
            Text::from_wikipedia_summary(summary),
        )
    }
}
