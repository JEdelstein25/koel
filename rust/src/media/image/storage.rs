//! Port of `App\Services\Image\ImageStorage`.

use std::sync::LazyLock;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::container::singleton;
use laravel::storage::{self, Bytes, Disk};
use regex::bytes::Regex;

use super::{ImageChange, ImageWriter, ImageWritingConfig, svg};
use crate::config::koel::ImageStorage as ImageDisk;
use crate::helpers::{TestableIdentifier, Ulid, php};

/// The name of the disk images live on: config/filesystems.php's `images`.
pub const DISK: &str = "images";

/// The largest stored image [`ImageStorage::get`] reads. Laravel Rust's default of 8 MiB would
/// refuse a large theme background PHP stored.
const MAX_IMAGE_SIZE: u64 = 64 * 1024 * 1024;

static DATA_URI_MIME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^data:(image/[A-Za-z0-9+\-.]+);base64,").expect("a valid pattern"));

/// Stores images on the `images` disk under random `<ULID>.<ext>` names: rasters through
/// [`ImageWriter`], SVG data URIs sanitized by [`svg::sanitize`].
#[derive(Clone)]
pub struct ImageStorage {
    writer: ImageWriter,
}

#[singleton]
async fn image_storage() -> laravel::Result<ImageStorage> {
    Ok(ImageStorage::new(ImageWriter::clone(
        &*laravel::resolve::<ImageWriter>().await?,
    )))
}

impl ImageStorage {
    pub fn new(writer: ImageWriter) -> Self {
        Self { writer }
    }

    /// The `images` disk.
    ///
    /// # Errors
    ///
    /// Fails when the disk is misconfigured, such as a bucket without a name.
    pub fn disk() -> laravel::Result<Disk> {
        storage::disk(DISK)
    }

    /// Stores an image and returns its file name: `file_name`, or a new `<ULID>.<ext>`. `source`
    /// is anything [`ImageWriter::encode`] reads; an SVG data URI is sanitized and stored as is.
    ///
    /// # Errors
    ///
    /// Fails when the image can't be read, encoded or sanitized, or the disk refuses it.
    pub async fn store_image(
        &self,
        source: impl AsRef<[u8]>,
        config: Option<ImageWritingConfig>,
        file_name: Option<&str>,
    ) -> laravel::Result<String> {
        let source = source.as_ref();
        let mime = DATA_URI_MIME.captures(source).and_then(|captures| captures.get(1));

        if mime.is_some_and(|mime| mime.as_bytes() == b"image/svg+xml") {
            return self.store_svg(source, file_name).await;
        }

        let file_name = file_name.map_or_else(|| random_file_name(self.writer.format()), str::to_owned);
        let encoded = self.writer.encode(source, config).await?;
        put(&file_name, encoded).await?;

        Ok(file_name)
    }

    /// An optional image from a request: `None` keeps the current image, an empty string removes
    /// it, and anything else is stored as the replacement. When it can't be stored, the current
    /// image is kept and the error logged, as PHP's `rescue()` reports it.
    pub async fn store_optional_image(&self, source: Option<&str>) -> ImageChange {
        match source {
            None => ImageChange::Keep,
            Some("") => ImageChange::Remove,
            Some(source) => match self.store_image(source, None, None).await {
                Ok(file_name) => ImageChange::Replace(file_name),
                Err(error) => {
                    tracing::error!("Failed to store an image: {error}");
                    ImageChange::Keep
                }
            },
        }
    }

    /// Whether the disk has the image. No name (or PHP's falsy `"0"`) never exists, nor does a
    /// name the disk refuses, such as one with `..` in it.
    pub async fn exists(&self, file_name: Option<&str>) -> bool {
        let Some(file_name) = file_name.filter(|name| php::truthy(name)) else {
            return false;
        };

        match Self::disk() {
            Ok(disk) => disk.exists(&key(file_name)).await.unwrap_or(false),
            Err(_) => false,
        }
    }

    /// The image's bytes, or `None` when the disk doesn't have it.
    ///
    /// # Errors
    ///
    /// Fails when the image exists but can't be read.
    pub async fn get(&self, file_name: Option<&str>) -> laravel::Result<Option<Bytes>> {
        if !self.exists(file_name).await {
            return Ok(None);
        }

        let key = key(file_name.unwrap_or_default());

        Ok(Some(Self::disk()?.get_with_limit(&key, MAX_IMAGE_SIZE).await?))
    }

    /// The type the disk reports for a stored image (on a local disk, from its extension), or
    /// `application/octet-stream`.
    ///
    /// # Errors
    ///
    /// Fails when the disk doesn't have the image or can't be read.
    pub async fn mime_type(file_name: &str) -> laravel::Result<String> {
        Ok(Self::disk()?
            .mime_type(&key(file_name))
            .await?
            .unwrap_or_else(|| "application/octet-stream".to_owned()))
    }

    /// Deletes the images the disk has; names it doesn't have, empty names and `None` are
    /// skipped.
    ///
    /// # Errors
    ///
    /// Fails, naming every image it was asked to delete, when the disk refuses one.
    pub async fn delete(&self, file_names: &[Option<&str>]) -> laravel::Result<()> {
        let file_names: Vec<String> = file_names.iter().flatten().map(|name| (*name).to_owned()).collect();
        let mut existing = Vec::new();

        for file_name in file_names {
            if self.exists(Some(&file_name)).await {
                existing.push(file_name);
            }
        }

        if existing.is_empty() {
            return Ok(());
        }

        let disk = Self::disk()?;
        let mut failed = false;

        for file_name in &existing {
            failed |= disk.delete(&key(file_name)).await.is_err();
        }

        if failed {
            return Err(laravel::Error::msg(format!("Failed to delete {}", existing.join(", "))));
        }

        Ok(())
    }

    async fn store_svg(&self, source: &[u8], file_name: Option<&str>) -> laravel::Result<String> {
        let payload = &source[b"data:image/svg+xml;base64,".len()..];
        let raw = STANDARD
            .decode(payload)
            .map_err(|_| laravel::Error::msg("Failed to decode base64 SVG data."))?;
        let sanitized = svg::sanitize(&raw)
            .filter(|svg| php::truthy(svg))
            .ok_or_else(|| laravel::Error::msg("Invalid SVG file."))?;

        let file_name = file_name.map_or_else(|| random_file_name("svg"), str::to_owned);
        put(&file_name, sanitized).await?;

        Ok(file_name)
    }
}

/// The file's key on the disk: a bucket has no root, so `IMAGE_STORAGE_DIR` goes in front, as
/// PHP's disk `root` puts it.
pub(super) fn key(file_name: &str) -> String {
    let config = laravel::config();
    let disk = config.section::<ImageDisk>();

    if disk.driver == "local" || disk.prefix.is_empty() {
        return file_name.to_owned();
    }

    format!("{}/{}", disk.prefix, file_name.trim_start_matches('/'))
}

async fn put(file_name: &str, contents: impl storage::Contents) -> laravel::Result<()> {
    ImageStorage::disk()?
        .put(&key(file_name), contents)
        .await
        .map_err(|error| laravel::Error::msg(format!("Failed to store image {file_name}: {error}")))
}

fn random_file_name(extension: &str) -> String {
    format!("{}.{extension}", Ulid::generate())
}
