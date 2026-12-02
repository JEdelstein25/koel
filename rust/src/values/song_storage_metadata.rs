//! Where a song's file is within its storage: app/Values/SongStorageMetadata.

use crate::enums::SongStorageType;

/// A song's location split into what its storage needs, as PHP's
/// `SongStorageMetadata::fromLocation` reads `songs.path`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SongStorageMetadata {
    Local { path: String },
    S3 { bucket: String, key: String },
    S3Lambda { bucket: String, key: String },
    Dropbox { path: String },
    Sftp { path: String },
    WebDav { path: String },
}

impl SongStorageMetadata {
    /// A location that doesn't have its storage's shape, such as `s3://bucket` without a key, is
    /// read as a local path, as in PHP.
    pub fn from_location(storage: SongStorageType, location: &str) -> Self {
        let parsed = match storage {
            SongStorageType::Sftp => after_scheme(location, "sftp://").map(|path| Self::Sftp { path }),
            SongStorageType::Dropbox => after_scheme(location, "dropbox://").map(|path| Self::Dropbox { path }),
            SongStorageType::WebDav => after_scheme(location, "webdav://").map(|path| Self::WebDav { path }),
            SongStorageType::S3 => bucket_and_key(location).map(|(bucket, key)| Self::S3 { bucket, key }),
            SongStorageType::S3Lambda => bucket_and_key(location).map(|(bucket, key)| Self::S3Lambda { bucket, key }),
            SongStorageType::Local => None,
        };

        parsed.unwrap_or_else(|| Self::Local {
            path: location.to_owned(),
        })
    }

    /// The path within the storage: the key for S3.
    pub fn path(&self) -> &str {
        match self {
            Self::Local { path } | Self::Dropbox { path } | Self::Sftp { path } | Self::WebDav { path } => path,
            Self::S3 { key, .. } | Self::S3Lambda { key, .. } => key,
        }
    }
}

/// What `/^scheme(.*)/` captures: the rest of the first line.
fn after_scheme(location: &str, scheme: &str) -> Option<String> {
    let rest = location.strip_prefix(scheme)?;

    Some(first_line(rest).to_owned())
}

/// What `/^s3:\/\/([^\/]+)\/(.+)/` captures.
fn bucket_and_key(location: &str) -> Option<(String, String)> {
    let rest = location.strip_prefix("s3://")?;
    let (bucket, key) = rest.split_once('/')?;
    let key = first_line(key);

    (!bucket.is_empty() && !key.is_empty()).then(|| (bucket.to_owned(), key.to_owned()))
}

/// PCRE's `.` stops at a line feed.
fn first_line(value: &str) -> &str {
    value.split('\n').next().unwrap_or_default()
}
