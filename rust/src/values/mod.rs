//! Value objects: app/Values and the poddle values koel stores.

mod episode_metadata;
mod song_storage_metadata;

pub use episode_metadata::{EpisodeMetadata, EpisodeType, Transcript};
pub use song_storage_metadata::SongStorageMetadata;
