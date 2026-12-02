//! Port of app/Services/AudioAnalysis: a song's integrated loudness, true peak and waveform, read
//! with ffmpeg and kept in `song_analyses`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use laravel::model::{create, update};
use laravel::process::Process;
use laravel::time::ToSpan;
use regex::Regex;

use crate::config::koel::{Scan, Streaming};
use crate::config::queue::RUST_QUEUE;
use crate::jobs::AnalyzeSongAudio;
use crate::models::{Song, SongAnalysis};

const WAVEFORM_POINT_COUNT: usize = 800;
const SQUARED_SAMPLE_RATE: u32 = 100;
/// How long ffmpeg may take over one song.
pub const TIMEOUT_SECONDS: i64 = 300;

/// `AudioAnalysisFailedException`: ffmpeg failed, or reported no loudness or true peak.
#[derive(Debug)]
pub struct AudioAnalysisFailed(pub String);

impl fmt::Display for AudioAnalysisFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            f.write_str("Audio analysis failed.")
        } else {
            write!(f, "Audio analysis failed: {}", self.0)
        }
    }
}

impl std::error::Error for AudioAnalysisFailed {}

/// `AudioAnalyzer`.
#[derive(Clone, Debug)]
pub struct AudioAnalyzer {
    ffmpeg_path: PathBuf,
}

impl AudioAnalyzer {
    pub fn new(ffmpeg_path: impl Into<PathBuf>) -> Self {
        Self {
            ffmpeg_path: ffmpeg_path.into(),
        }
    }

    /// The analyzer for `koel.streaming.ffmpeg_path`.
    pub fn from_config() -> Self {
        Self::new(
            laravel::config()
                .section::<Streaming>()
                .ffmpeg_path
                .clone()
                .unwrap_or_default(),
        )
    }

    /// Runs one ffmpeg pass that measures the EBU R128 loudness and true peak and writes the
    /// squared mono samples at 100 Hz to stdout, then saves the song's analysis, replacing any
    /// earlier one.
    ///
    /// # Errors
    ///
    /// Fails with [`AudioAnalysisFailed`] when ffmpeg fails or reports no measurable loudness or
    /// true peak, and when ffmpeg can't start, runs past [`TIMEOUT_SECONDS`] or the row can't be
    /// written.
    pub async fn analyze_song(&self, song: &Song, file_path: &Path) -> laravel::Result<()> {
        let filter = format!(
            "[0:a]asplit=2[loudness][waveform];\
             [loudness]ebur128=peak=true:framelog=quiet[loudness_out];\
             [waveform]aformat=sample_fmts=flt:channel_layouts=mono,aeval=val(0)*val(0),aresample={SQUARED_SAMPLE_RATE}[waveform_out]"
        );
        let result = Process::new([
            self.ffmpeg_path.as_os_str(),
            "-hide_banner".as_ref(),
            "-nostdin".as_ref(),
            "-i".as_ref(),
            file_path.as_os_str(),
            "-filter_complex".as_ref(),
            filter.as_ref(),
            "-map".as_ref(),
            "[loudness_out]".as_ref(),
            "-f".as_ref(),
            "null".as_ref(),
            "-".as_ref(),
            "-map".as_ref(),
            "[waveform_out]".as_ref(),
            "-f".as_ref(),
            "f32le".as_ref(),
            "-".as_ref(),
        ])
        .timeout(TIMEOUT_SECONDS.seconds())
        .run()
        .await?;

        let errors = result.error_output();
        if result.failed() {
            return Err(AudioAnalysisFailed(errors.into_owned()).into());
        }

        let (Some(loudness), Some(true_peak)) = (summary_value(&LOUDNESS, &errors), summary_value(&TRUE_PEAK, &errors))
        else {
            return Err(AudioAnalysisFailed(String::new()).into());
        };
        let waveform = waveform(result.output_bytes());

        match SongAnalysis::find(song.id.clone()).await? {
            Some(mut analysis) => {
                update!(analysis {
                    loudness: loudness,
                    true_peak: true_peak,
                    waveform: waveform,
                })
                .await?;
            }
            None => {
                create!(SongAnalysis {
                    song_id: song.id.clone(),
                    loudness: loudness,
                    true_peak: true_peak,
                    waveform: waveform,
                    ..
                })
                .await?;
            }
        }

        Ok(())
    }
}

static LOUDNESS: LazyLock<Regex> = LazyLock::new(|| summary_pattern("Integrated loudness", "I", "LUFS"));
static TRUE_PEAK: LazyLock<Regex> = LazyLock::new(|| summary_pattern("True peak", "Peak", "dBFS"));

/// `parseSummaryValue`'s pattern for a value of ebur128's summary.
fn summary_pattern(section: &str, label: &str, unit: &str) -> Regex {
    Regex::new(&format!(r"{section}:\s+{label}:\s+(-?\d+(?:\.\d+)?) {unit}")).expect("valid pattern")
}

fn summary_value(pattern: &Regex, output: &str) -> Option<f64> {
    pattern.captures(output)?[1].parse().ok()
}

/// `computeWaveform`: the samples split into at most 800 equal chunks (the last may be shorter),
/// each the square root of its mean, rounded to 3 decimals. As PHP's `array` cast writes them,
/// whole numbers are stored as integers (`0`, not `0.0`).
fn waveform(squared_samples: &[u8]) -> serde_json::Value {
    let samples: Vec<f64> = squared_samples
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| f64::from(f32::from_le_bytes(*bytes)))
        .collect();
    let per_point = samples.len().div_ceil(WAVEFORM_POINT_COUNT).max(1);

    samples
        .chunks(per_point)
        .map(|chunk| {
            let mean = chunk.iter().sum::<f64>() / chunk.len() as f64;
            let point = (mean.max(0.0).sqrt() * 1000.0).round() / 1000.0;
            if point.fract() == 0.0 {
                serde_json::Value::from(point as i64)
            } else {
                serde_json::Value::from(point)
            }
        })
        .collect()
}

/// `AnalyzeAudioOnScan`: queues the analysis of each scanned or uploaded song when audio
/// analysis is on (`ANALYZE_AUDIO_ON_SCAN`), the license is Plus and ffmpeg is executable.
#[derive(Clone, Debug, Default)]
pub struct AnalyzeAudioOnScan {
    pub enabled: bool,
    pub ffmpeg_path: Option<PathBuf>,
    /// `AUDIO_ANALYSIS_QUEUE`.
    pub queue: Option<String>,
}

impl AnalyzeAudioOnScan {
    pub fn from_config() -> Self {
        let config = laravel::config();
        let scan = config.section::<Scan>();

        Self {
            enabled: scan.analyze_audio,
            ffmpeg_path: config.section::<Streaming>().ffmpeg_path.clone(),
            queue: scan.analysis_queue.clone(),
        }
    }

    /// Queues [`AnalyzeSongAudio`] for the song (or runs it now, as koel's `Dispatcher` does when
    /// it doesn't queue). A failure is reported and the scan goes on, as PHP's `rescue()` does.
    pub async fn analyze_song_if_enabled(&self, song: &Song) {
        if let Err(error) = self.dispatch(song).await {
            laravel::report(error);
        }
    }

    async fn dispatch(&self, song: &Song) -> laravel::Result<()> {
        if !self.can_analyze().await? {
            return Ok(());
        }

        let job = AnalyzeSongAudio { song: song.clone() };
        if crate::jobs::should_queue() {
            laravel::queue::dispatch(job).on_queue(self.queue_name()).await?;

            Ok(())
        } else {
            laravel::queue::dispatch_sync(job).await
        }
    }

    /// The queue the job joins: Rust's own, or `AUDIO_ANALYSIS_QUEUE` after Rust's name and a
    /// dash, so a PHP worker listening on `AUDIO_ANALYSIS_QUEUE` never takes the Rust job.
    pub fn queue_name(&self) -> String {
        match self.queue.as_deref() {
            Some(queue) if !queue.is_empty() => format!("{RUST_QUEUE}-{queue}"),
            _ => RUST_QUEUE.to_owned(),
        }
    }

    async fn can_analyze(&self) -> laravel::Result<bool> {
        if !self.enabled || !crate::services::license::is_plus().await? {
            return Ok(false);
        }

        Ok(self.ffmpeg_path.as_deref().is_some_and(is_executable))
    }
}

/// PHP's `is_executable`.
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    path.metadata()
        .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
}
