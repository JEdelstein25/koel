//! Port of `App\Services\Image\ImageWriter`.

use std::io::Cursor;
use std::path::Path;

use image::codecs::avif::AvifEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageReader};
use laravel::container::singleton;

use super::ImageWritingConfig;
use crate::helpers::{HTTP_USER_AGENT, koel_user_agent};
use crate::services::safe_http::SafeHttp;

/// PHP's `PHP_MAXPATHLEN` on Linux: a longer source can't be a path.
const MAX_PATH_LENGTH: usize = 4096;

/// libavif's and rav1e's fastest speed, which PHP's `FastGdAvifEncoder` uses too: covers come out
/// at almost the same size several times faster.
const AVIF_SPEED: u8 = 10;

/// Decodes images from any source PHP's `ImageWriter` takes, scales them down and encodes them.
///
/// PHP picks the first of AVIF, WebP and JPEG that its GD or Imagick build can encode, which is
/// AVIF wherever libavif is installed (as in koel's Docker image and these orbs). This build always
/// encodes AVIF, so [`format`](Self::format) is always `avif`.
#[derive(Clone)]
pub struct ImageWriter {
    http: SafeHttp,
}

#[singleton]
async fn image_writer() -> laravel::Result<ImageWriter> {
    Ok(ImageWriter::new(SafeHttp::clone(
        &*laravel::resolve::<SafeHttp>().await?,
    )))
}

impl ImageWriter {
    pub fn new(http: SafeHttp) -> Self {
        Self { http }
    }

    /// The extension of the files [`encode`](Self::encode) produces.
    pub fn format(&self) -> &'static str {
        "avif"
    }

    /// Encodes `source` and writes it to `destination`.
    ///
    /// # Errors
    ///
    /// Fails as [`encode`](Self::encode) does, or when the file can't be written.
    pub async fn write(
        &self,
        destination: impl AsRef<Path>,
        source: impl AsRef<[u8]>,
        config: Option<ImageWritingConfig>,
    ) -> laravel::Result<()> {
        let bytes = self.encode(source, config).await?;
        let destination = destination.as_ref();

        tokio::fs::write(destination, bytes)
            .await
            .map_err(|error| laravel::Error::msg(format!("Failed to write {}: {error}", destination.display())))
    }

    /// Reads `source` (a data URI, base64 after a `base64,` marker, an HTTP(S) URL, a local file
    /// path, or raw image bytes), scales it down to `config.max_width`, blurs it if asked, and
    /// encodes it as [`format`](Self::format).
    ///
    /// # Errors
    ///
    /// Fails when a URL can't be fetched (or isn't public), the bytes aren't an image the decoder
    /// reads, or encoding produces nothing.
    pub async fn encode(
        &self,
        source: impl AsRef<[u8]>,
        config: Option<ImageWritingConfig>,
    ) -> laravel::Result<Vec<u8>> {
        let config = config.unwrap_or_default();
        let bytes = self.read_bytes(source.as_ref()).await?;
        let encoded = tokio::task::spawn_blocking(move || encode(&bytes, config))
            .await
            .map_err(|error| laravel::Error::msg(error.to_string()))??;

        if encoded.is_empty() {
            return Err(laravel::Error::msg("Encoding produced an empty image"));
        }

        Ok(encoded)
    }

    async fn read_bytes(&self, source: &[u8]) -> laravel::Result<Vec<u8>> {
        if let Some(data) = source.strip_prefix(b"data:") {
            // `Str::after('base64,')`: the whole string when the marker is missing. A payload that
            // isn't base64 (PHP's strict `base64_decode`, which accepts missing padding) decodes to
            // nothing, which then fails to decode as an image.
            let payload = find(data, b"base64,").map_or(source, |at| &data[at + b"base64,".len()..]);
            let payload = String::from_utf8_lossy(payload);

            return Ok(crate::helpers::php::base64_decode_strict(&payload).unwrap_or_default());
        }

        let Ok(text) = std::str::from_utf8(source) else {
            return Ok(source.to_vec());
        };

        if is_url(text) {
            return self.fetch(text).await;
        }

        if text.len() < MAX_PATH_LENGTH && Path::new(text).is_file() {
            return tokio::fs::read(text)
                .await
                .map_err(|error| laravel::Error::msg(format!("Failed to read {text}: {error}")));
        }

        Ok(source.to_vec())
    }

    /// Fetches an image through [`SafeHttp`], first as a browser, then as koel when the host
    /// refuses the browser with a 4xx: some hosts serve images only to browsers, while others, like
    /// Wikimedia, refuse clients posing as one.
    async fn fetch(&self, url: &str) -> laravel::Result<Vec<u8>> {
        let failed = |cause: String| laravel::Error::msg(format!("Failed to fetch image from URL: {url} ({cause})"));
        let get = async |user_agent: String| {
            self.http
                .with_headers([("User-Agent", user_agent)])
                .get(url)
                .await
                .map_err(|error| failed(error.to_string()))
        };

        let mut response = get(HTTP_USER_AGENT.to_owned()).await?;

        if response.status().is_client_error() {
            response = get(koel_user_agent()).await?;
        }

        let status = response.status();

        if status.is_client_error() || status.is_server_error() {
            return Err(failed(format!("HTTP request returned status code {}", status.as_u16())));
        }

        Ok(response.bytes().to_vec())
    }
}

/// Laravel's `Str::isUrl` for what koel can fetch: an absolute URL with a host.
fn is_url(text: &str) -> bool {
    url::Url::parse(text).is_ok_and(|url| url.has_host())
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// Decodes `bytes` (applying their EXIF orientation, as Intervention's auto-orientation does),
/// scales the image down, blurs it, and encodes it as AVIF.
fn encode(bytes: &[u8], config: ImageWritingConfig) -> laravel::Result<Vec<u8>> {
    let unreadable = |error: image::ImageError| laravel::Error::msg(format!("Unable to decode the image: {error}"));
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| laravel::Error::msg(error.to_string()))?
        .into_decoder()
        .map_err(unreadable)?;
    let orientation = decoder.orientation().map_err(unreadable)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(unreadable)?;
    image.apply_orientation(orientation);

    if image.width() > config.max_width {
        let (width, height) = scaled_down(image.width(), image.height(), config.max_width);
        image = image.resize_exact(width, height, FilterType::Lanczos3);
    }

    if let Some(passes) = config.blur.filter(|passes| *passes > 0) {
        // GD's blur filter is a 3×3 binomial kernel, each pass adding a variance of 1/2 per axis,
        // so `passes` of it are one Gaussian with this sigma...
        #[allow(clippy::cast_precision_loss, reason = "a handful of blur passes")]
        let sigma = (passes as f32 / 2.0).sqrt();
        image = image.blur(sigma);
    }

    let image = if image.color().has_alpha() {
        DynamicImage::ImageRgba8(image.to_rgba8())
    } else {
        DynamicImage::ImageRgb8(image.to_rgb8())
    };

    let mut encoded = Vec::new();
    image
        .write_with_encoder(AvifEncoder::new_with_speed_quality(
            &mut encoded,
            AVIF_SPEED,
            config.quality.min(100),
        ))
        .map_err(|error| laravel::Error::msg(format!("Unable to encode the image: {error}")))?;

    Ok(encoded)
}

/// Intervention's `scaleDown(width:)`: the height follows the aspect ratio, rounded, and is at
/// least one pixel.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the height is positive and no taller than the image"
)]
fn scaled_down(width: u32, height: u32, max_width: u32) -> (u32, u32) {
    let ratio = f64::from(width) / f64::from(height);
    let scaled_height = (f64::from(max_width) / ratio).round().max(1.0) as u32;

    (max_width, scaled_height)
}

#[cfg(test)]
mod tests {
    use super::scaled_down;

    #[test]
    fn scaling_down_keeps_the_aspect_ratio_and_rounds_the_height() {
        assert_eq!(scaled_down(512, 512, 32), (32, 32));
        assert_eq!(scaled_down(1000, 333, 640), (640, 213));
        assert_eq!(scaled_down(3, 2, 2), (2, 1));
        assert_eq!(scaled_down(1000, 1, 10), (10, 1));
    }
}
