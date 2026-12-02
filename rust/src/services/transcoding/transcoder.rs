//! `App\Services\Transcoding\Transcoder`: ffmpeg's command line for an AAC transcode.

use std::fmt;
use std::path::{Path, PathBuf};

use laravel::cache;
use laravel::prelude::*;
use laravel::process::{self, Process};

use super::PreviewSection;
use crate::config::koel::Streaming;
use crate::helpers::cache_key;
use crate::helpers::php::float_to_string;

/// AAC sample rates up to 48 kHz. A source above that (hi-res FLAC at 88.2, 96 or 192 kHz) would
/// otherwise keep its rate, spending the bit rate on frequencies nobody hears; ffmpeg resamples it
/// to the nearest of these instead.
const SAMPLE_RATES_UP_TO_48_KHZ: &str = "7350|8000|11025|12000|16000|22050|24000|32000|44100|48000";

/// Laravel's `rememberForever`, as the cache stores it.
const FOREVER_SECONDS: i64 = 315_360_000;

/// `TranscodingFailedException`: ffmpeg exited with an error.
#[derive(Debug)]
pub struct TranscodingFailed(pub String);

impl fmt::Display for TranscodingFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            f.write_str("Transcoding failed.")
        } else {
            write!(f, "Transcoding failed: {}", self.0)
        }
    }
}

impl std::error::Error for TranscodingFailed {}

#[derive(Clone, Debug)]
pub struct Transcoder {
    /// Seconds; 0 lets ffmpeg run forever.
    timeout: u64,
    ffmpeg_path: PathBuf,
    aac_fast: bool,
}

impl Transcoder {
    pub fn new(timeout: u64, ffmpeg_path: impl Into<PathBuf>, aac_fast: bool) -> Self {
        Self {
            timeout,
            ffmpeg_path: ffmpeg_path.into(),
            aac_fast,
        }
    }

    /// `TRANSCODE_TIMEOUT`, `FFMPEG_PATH` and `TRANSCODE_AAC_FAST`.
    pub fn from_config() -> Self {
        let config = laravel::config();
        let streaming = config.section::<Streaming>();

        Self::new(
            streaming.transcode_timeout,
            streaming.ffmpeg_path.clone().unwrap_or_default(),
            streaming.aac_fast,
        )
    }

    /// Transcodes `source` to AAC at `bit_rate` kb/s in `destination` (an `.m4a`), only the
    /// preview section when there is one, creating the destination's directory.
    ///
    /// # Errors
    ///
    /// Fails with [`TranscodingFailed`] when ffmpeg exits with an error, and when it can't start
    /// or runs past the timeout.
    pub async fn transcode(
        &self,
        source: &str,
        destination: &Path,
        bit_rate: i64,
        preview_section: Option<PreviewSection>,
    ) -> laravel::Result<()> {
        if let Some(directory) = destination.parent() {
            tokio::fs::create_dir_all(directory).await?;
        }

        let mut command: Vec<String> = vec![self.ffmpeg_path.to_string_lossy().into_owned(), "-nostdin".into()];
        if let Some(section) = preview_section {
            command.extend([
                "-ss".into(),
                float_to_string(section.start),
                "-t".into(),
                float_to_string(section.duration),
            ]);
        }
        command.extend([
            "-i".into(),
            source.into(),
            "-vn".into(), // Strip video
            "-af".into(),
            format!("aformat=sample_rates={SAMPLE_RATES_UP_TO_48_KHZ}"),
        ]);
        command.extend(self.aac_encoder_arguments(bit_rate).await?);
        command.extend([
            "-threads".into(),
            "0".into(),
            "-movflags".into(),
            "+faststart".into(), // The moov atom first, for faster streaming
            "-y".into(),
            destination.to_string_lossy().into_owned(),
        ]);

        let process = Process::new(command);
        let process = if self.timeout == 0 {
            process.forever()
        } else {
            process.timeout(i64::try_from(self.timeout).unwrap_or(i64::MAX).seconds())
        };
        let result = process.run().await?;

        if result.failed() {
            return Err(TranscodingFailed(result.error_output().into_owned()).into());
        }

        Ok(())
    }

    /// Fraunhofer's libfdk_aac encodes better AAC than ffmpeg's own encoder at the same bit rate,
    /// but ffmpeg only ships with it when built with `--enable-nonfree`, so it is used whenever the
    /// installed ffmpeg has it.
    async fn aac_encoder_arguments(&self, bit_rate: i64) -> laravel::Result<Vec<String>> {
        let bit_rate = format!("{bit_rate}k");

        if self.has_fdk_aac_encoder().await? {
            return Ok(vec!["-c:a".into(), "libfdk_aac".into(), "-b:a".into(), bit_rate]);
        }

        let mut arguments = vec!["-c:a".into(), "aac".into(), "-b:a".into(), bit_rate];
        if self.aac_fast {
            arguments.extend(["-aac_coder".into(), "fast".into()]);
        }

        Ok(arguments)
    }

    /// Asked of each ffmpeg binary once, remembered by its path and modification time.
    async fn has_fdk_aac_encoder(&self) -> laravel::Result<bool> {
        let last_modified = std::fs::metadata(&self.ffmpeg_path)
            .ok()
            .filter(std::fs::Metadata::is_file)
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |elapsed| elapsed.as_secs());
        let path = self.ffmpeg_path.to_string_lossy().into_owned();
        let key = cache_key(&[&"ffmpeg has libfdk_aac", &path, &last_modified]);

        cache::remember(&key, FOREVER_SECONDS.seconds(), async || {
            let result = process::run([path.as_str(), "-hide_banner", "-encoders"]).await?;

            laravel::Result::Ok(result.output().contains(" libfdk_aac "))
        })
        .await
    }
}
