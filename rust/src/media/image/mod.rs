//! Port of `App\Services\Image`: storing images on the `images` disk ([`ImageStorage`]),
//! decoding, scaling and encoding them ([`ImageWriter`]), sanitizing SVGs ([`svg`]), deleting a
//! model's images when they change ([`delete_model_image`]), and moving pre-v7 artwork
//! ([`legacy_artwork`]).
//!
//! Encoded bytes differ from PHP's (GD and libavif there, the `image` crate and rav1e here); the
//! format, the decoded dimensions and the files on the disk match.

pub mod legacy_artwork;
pub mod storage;
pub mod svg;
pub mod writer;

pub use storage::ImageStorage;
pub use writer::ImageWriter;

/// `App\Values\ImageWritingConfig`: how [`ImageWriter`] encodes an image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageWritingConfig {
    /// The encoder's quality, 0 to 100.
    pub quality: u8,
    /// Wider images are scaled down to this width, keeping their aspect ratio; narrower ones are
    /// left as they are.
    pub max_width: u32,
    /// How many passes of GD's 3×3 Gaussian blur to apply, if any.
    pub blur: Option<u32>,
}

impl Default for ImageWritingConfig {
    fn default() -> Self {
        Self {
            quality: 80,
            max_width: 640,
            blur: None,
        }
    }
}

/// `App\Values\ImageChange`: what to do with a model's image after
/// [`ImageStorage::store_optional_image`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageChange {
    /// Leave the current image alone.
    Keep,
    /// Clear the image.
    Remove,
    /// Use the newly stored file.
    Replace(String),
}

impl ImageChange {
    /// The stored file's name, for `Replace`.
    pub fn file_name(&self) -> Option<&str> {
        match self {
            Self::Replace(file_name) => Some(file_name),
            Self::Keep | Self::Remove => None,
        }
    }

    /// PHP's `applyToAttributes`: the value to write to the image column, or `None` to leave the
    /// column out of the update. A removed image is stored as an empty string, as PHP does.
    pub fn attribute(&self) -> Option<&str> {
        match self {
            Self::Keep => None,
            Self::Remove => Some(""),
            Self::Replace(file_name) => Some(file_name),
        }
    }
}

/// An image column of a model, for [`delete_model_image`]: `ModelImageObserver::make($fieldName,
/// $hasThumbnail)`.
#[derive(Clone, Copy, Debug)]
pub struct ModelImage {
    pub column: &'static str,
    /// Whether the image has a `<name>_thumb.<ext>` thumbnail to delete with it.
    pub has_thumbnail: bool,
}

/// `ModelImageObserver`'s cleanup: deletes the image a model no longer uses (the value a write
/// replaced, or the deleted model's), with its thumbnail when it has one. The model write hook in
/// `models::writes` calls it; failures are ignored, as PHP's `rescue(report: false)` does, so a
/// missing disk never fails the write.
pub async fn delete_model_image(file_name: Option<&str>, image: ModelImage) {
    let Some(file_name) = file_name.filter(|name| !name.is_empty()) else {
        return;
    };

    let thumbnail = image.has_thumbnail.then(|| thumbnail_file_name(file_name));
    let storage = match laravel::resolve::<ImageStorage>().await {
        Ok(storage) => storage,
        Err(error) => return tracing::debug!("couldn't delete the image {file_name}: {error}"),
    };

    if let Err(error) = storage.delete(&[Some(file_name), thumbnail.as_deref()]).await {
        tracing::debug!("couldn't delete the image {file_name}: {error}");
    }
}

/// `cover.with.dots.png` → `cover.with.dots_thumb.png`. Without a dot, the whole name is both the
/// stem and the extension, as PHP's `Str::beforeLast` and `Str::afterLast` return it.
pub fn thumbnail_file_name(file_name: &str) -> String {
    let (stem, extension) = file_name.rsplit_once('.').unwrap_or((file_name, file_name));

    format!("{stem}_thumb.{extension}")
}
