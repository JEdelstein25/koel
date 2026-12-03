//! Value objects: app/Values and the poddle values koel stores.

mod album_information;
mod artist_information;
mod branding;
pub mod embed;
mod episode_metadata;
mod genre_summary;
mod library_statistic;
mod parsed_lyrics;
mod song_storage_metadata;

pub use album_information::{AlbumInformation, Track};
pub use artist_information::{ArtistInformation, Text};
pub use branding::Branding;
pub use episode_metadata::{EpisodeMetadata, EpisodeType, Transcript};
pub(crate) use episode_metadata::{parse_date, parse_duration_text};
pub use genre_summary::GenreSummary;
pub use library_statistic::{LibraryStatistic, LibraryStatisticUnit};
pub use parsed_lyrics::{LyricsLine, ParsedLyrics};
pub use song_storage_metadata::SongStorageMetadata;
