//! koel's enums: app/Enums.

use std::borrow::Cow;

use laravel::db::{AnyRow, Decode, Nullable, Value};
use laravel::prelude::*;
use serde::{Deserialize, Serialize};

/// Whether a row of `songs` is a song or a podcast episode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlayableType {
    #[serde(rename = "song")]
    Song,
    #[serde(rename = "episode")]
    PodcastEpisode,
}

/// The edition koel runs as: PHP's `License::isCommunity()` and `License::isPlus()`.
///
/// Queries take it as an argument instead of asking the license service, so whoever answers a
/// request decides it once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edition {
    Community,
    Plus,
}

impl Edition {
    pub fn is_plus(self) -> bool {
        self == Self::Plus
    }

    pub fn is_community(self) -> bool {
        self == Self::Community
    }
}

/// app/Enums/Placement.php: where moved items go relative to the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    Before,
    After,
}

impl Placement {
    /// `Placement::tryFrom`.
    pub fn from_value(value: &str) -> Option<Self> {
        match value {
            "before" => Some(Self::Before),
            "after" => Some(Self::After),
            _ => None,
        }
    }
}

/// The outcome of scanning one file, stored in `scanned_files.type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
pub enum ScanResultType {
    Success,
    Error,
    Skipped,
}

/// Where a song's file is stored. Local storage is the empty string.
///
/// It reads the way PHP's `SongStorageCast` does: SQL NULL, the empty string, and any value it
/// doesn't know are all local storage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SongStorageType {
    #[serde(rename = "s3")]
    S3,
    #[serde(rename = "s3-lambda")]
    S3Lambda,
    #[serde(rename = "dropbox")]
    Dropbox,
    #[serde(rename = "sftp")]
    Sftp,
    #[serde(rename = "webdav")]
    WebDav,
    #[default]
    #[serde(rename = "")]
    Local,
}

impl SongStorageType {
    pub fn value(self) -> &'static str {
        match self {
            Self::S3 => "s3",
            Self::S3Lambda => "s3-lambda",
            Self::Dropbox => "dropbox",
            Self::Sftp => "sftp",
            Self::WebDav => "webdav",
            Self::Local => "",
        }
    }

    /// PHP's `SongStorageType::tryFrom`.
    pub fn try_from_value(value: &str) -> Option<Self> {
        [
            Self::S3,
            Self::S3Lambda,
            Self::Dropbox,
            Self::Sftp,
            Self::WebDav,
            Self::Local,
        ]
        .into_iter()
        .find(|storage| storage.value() == value)
    }

    /// Whether koel can use this storage: local and S3 Lambda always, the others only on Plus.
    ///
    /// # Errors
    ///
    /// Fails when the license can't be read.
    pub async fn supported(self) -> laravel::Result<bool> {
        Ok(matches!(self, Self::Local | Self::S3Lambda) || crate::services::license::is_plus().await?)
    }

    pub fn supports_folder_structure_extraction(self) -> bool {
        self == Self::Local
    }

    /// Whether the file lives in a cloud bucket, as `Song::isStoredOnCloud` decides.
    pub fn is_cloud(self) -> bool {
        matches!(self, Self::S3 | Self::S3Lambda | Self::Dropbox)
    }
}

impl Decode for SongStorageType {
    const NULLABLE: bool = true;

    fn decode(row: &AnyRow, index: usize) -> laravel::Result<Self> {
        Ok(Option::<String>::decode(row, index)?
            .and_then(|value| Self::try_from_value(&value))
            .unwrap_or_default())
    }
}

impl Nullable for SongStorageType {
    fn null() -> Value<'static> {
        Value::Text(None)
    }
}

impl From<SongStorageType> for Value<'_> {
    fn from(storage: SongStorageType) -> Self {
        Value::Text(Some(Cow::Borrowed(storage.value())))
    }
}

impl From<&SongStorageType> for Value<'_> {
    fn from(storage: &SongStorageType) -> Self {
        (*storage).into()
    }
}

impl From<&&SongStorageType> for Value<'_> {
    fn from(storage: &&SongStorageType) -> Self {
        (**storage).into()
    }
}
