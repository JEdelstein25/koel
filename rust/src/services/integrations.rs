//! Port of `app/Services/Integrations`.

pub mod cover_art_archive;
pub mod encyclopedia_service;
pub mod itunes;
pub mod lastfm_service;
pub mod listenbrainz_service;
pub mod mbid;
pub mod musicbrainz;
pub mod musicbrainz_rate_limiter;
pub mod ticketmaster;
pub mod wikidata;
pub mod youtube;

use crate::config::integrations::MusicBrainz;

/// PHP's `MusicBrainzService::enabled()`, which the Wikidata and Cover Art Archive lookups
/// follow too: `USE_MUSICBRAINZ`.
pub fn musicbrainz_enabled() -> bool {
    laravel::config().section::<MusicBrainz>().enabled
}
