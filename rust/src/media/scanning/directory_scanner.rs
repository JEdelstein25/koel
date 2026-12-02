//! Port of `App\Services\Scanners\DirectoryScanner` and its scan strategies: gathers a
//! directory's media files, scans them, records the results in `scanned_files`, and announces the
//! scan with [`MediaScanCompleted`].
//!
//! With `jobs` above 1, up to that many files have their tags read at once on blocking threads,
//! while one writer applies the results to the database in the order the files were gathered, so
//! the rows a scan writes don't depend on `jobs` (section #4's decision; PHP runs `koel:scan:chunk`
//! processes instead, whose albums depend on which song lands first). The paths stay in memory:
//! PHP writes them to a file only for its worker processes.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use super::completion::MediaScanCompleted;
use super::configuration::ScanConfiguration;
use super::file_handler::IndividualFileHandler;
use super::recorder::{self, ScanRecorder, ScanSummary};
use super::result::ScanResult;
use super::tags::FileScanner;
use crate::config::koel::Koel;
use crate::helpers::collect_accepted_audio_extensions;

static MEDIA_FILE: LazyLock<Regex> = LazyLock::new(|| {
    let extensions: Vec<String> = collect_accepted_audio_extensions()
        .iter()
        .map(|extension| regex::escape(extension))
        .collect();

    Regex::new(&format!(r"(?i)\.({})$", extensions.join("|"))).expect("the extension pattern is valid")
});

/// What a scan reports while it runs, as PHP's `ScanEvent`s.
#[derive(Debug)]
pub enum ScanProgress<'a> {
    /// The files are gathered: this many will be scanned.
    PathsGathered(usize),
    /// A file is scanned.
    Scanned(&'a ScanResult),
}

/// Scans every media file under `directory` with up to `jobs` files read at once, calling
/// `on_progress` along the way, then dispatches [`MediaScanCompleted`]. The scan's
/// `scanned_files` rows are deleted at the end, whether it succeeds or not.
///
/// # Errors
///
/// Fails when the directory can't be read, or the database fails.
pub async fn scan(
    directory: &Path,
    config: &ScanConfiguration,
    jobs: usize,
    mut on_progress: impl FnMut(ScanProgress<'_>),
) -> laravel::Result<ScanSummary> {
    let mut recorder = recorder::start_scan().await?;
    let scan_id = recorder.scan_id().to_owned();

    let outcome = async {
        let paths = gather_files(directory)?;
        on_progress(ScanProgress::PathsGathered(paths.len()));

        laravel::search::without_syncing(async || {
            Box::pin(scan_paths(&paths, config, jobs, &mut recorder, &mut on_progress)).await
        })
        .await?;

        let summary = recorder.finish().await?;
        // PHP's ScanIndexer reindexes the scanned songs here when its search driver keeps an
        // index. Rust's engine searches the tables themselves (config/search.rs), so there's none.
        MediaScanCompleted {
            summary: summary.clone(),
        }
        .dispatch()
        .await?;

        Ok(summary)
    }
    .await;

    recorder::delete_scanned_files(&scan_id).await?;

    outcome
}

async fn scan_paths(
    paths: &[PathBuf],
    config: &ScanConfiguration,
    jobs: usize,
    recorder: &mut ScanRecorder,
    on_progress: &mut impl FnMut(ScanProgress<'_>),
) -> laravel::Result<()> {
    let mut handler = IndividualFileHandler::new(FileScanner::from_config());
    let mut in_flight = VecDeque::new();
    // A file reached twice, such as through two links, is handled again only after its first
    // write, as a sequential scan would.
    let mut seen = HashSet::new();

    for path in paths {
        let path = path.to_string_lossy().into_owned();
        let prepared = if seen.insert(path.clone()) {
            Some(handler.prepare(&path, config).await)
        } else {
            None
        };
        in_flight.push_back((path, prepared));

        while in_flight.len() >= jobs.max(1) {
            let (path, prepared) = in_flight.pop_front().expect("the queue isn't empty");
            finish(&mut handler, &path, prepared, config, recorder, on_progress).await?;
        }
    }

    while let Some((path, prepared)) = in_flight.pop_front() {
        finish(&mut handler, &path, prepared, config, recorder, on_progress).await?;
    }

    Ok(())
}

async fn finish(
    handler: &mut IndividualFileHandler,
    path: &str,
    prepared: Option<super::file_handler::Prepared>,
    config: &ScanConfiguration,
    recorder: &mut ScanRecorder,
    on_progress: &mut impl FnMut(ScanProgress<'_>),
) -> laravel::Result<()> {
    let result = match prepared {
        Some(prepared) => Box::pin(handler.finish(prepared, config)).await,
        None => Box::pin(handler.handle(path, config)).await,
    };
    on_progress(ScanProgress::Scanned(&result));

    recorder.record(result).await
}

/// `Scanner::gatherFiles`: the files under `directory` with an extension koel accepts, following
/// links, without unreadable directories and, when `IGNORE_DOT_FILES` is on, without anything
/// under a dot-named file or folder. They come in the order Symfony's Finder walks them: each
/// folder's entries in the order the folder lists them, a subfolder's files before the entries
/// after it. Each path is the file's real path.
///
/// # Errors
///
/// Fails when `directory` itself can't be read.
pub fn gather_files(directory: &Path) -> laravel::Result<Vec<PathBuf>> {
    let ignore_dot_files = laravel::config().section::<Koel>().ignore_dot_files;
    let mut files = Vec::new();
    walk(
        &std::fs::read_dir(directory)?.collect::<Vec<_>>(),
        ignore_dot_files,
        &mut files,
    );

    Ok(files)
}

fn walk(entries: &[std::io::Result<std::fs::DirEntry>], ignore_dot_files: bool, files: &mut Vec<PathBuf>) {
    for entry in entries.iter().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if ignore_dot_files && name.starts_with('.') {
            continue;
        }

        let path = entry.path();
        if path.is_dir() {
            if let Ok(children) = std::fs::read_dir(&path) {
                walk(&children.collect::<Vec<_>>(), ignore_dot_files, files);
            }
        } else if path.is_file()
            && MEDIA_FILE.is_match(&name)
            && let Ok(real_path) = std::fs::canonicalize(&path)
        {
            files.push(real_path);
        }
    }
}
