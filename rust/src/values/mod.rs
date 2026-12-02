//! Value objects: app/Values and the poddle values koel stores.

mod album_information;
mod artist_information;
mod episode_metadata;
mod song_storage_metadata;

pub use album_information::{AlbumInformation, Track};
pub use artist_information::{ArtistInformation, Text};
pub use episode_metadata::{EpisodeMetadata, EpisodeType, Transcript};
pub use song_storage_metadata::SongStorageMetadata;
