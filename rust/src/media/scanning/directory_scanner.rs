//! A sequential port of `App\Services\Scanners\DirectoryScanner`: gathers a directory's media files
//! and hands each to the [`IndividualFileHandler`]. Parallel workers, scan records and the cleanup
//! after a scan are #112's.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use super::configuration::ScanConfiguration;
use super::file_handler::IndividualFileHandler;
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

/// How many files a scan wrote, skipped and couldn't read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanSummary {
    pub success_count: usize,
    pub skipped_count: usize,
    pub error_count: usize,
}

impl ScanSummary {
    fn record(&mut self, result: &ScanResult) {
        if result.is_success() {
            self.success_count += 1;
        } else if result.is_skipped() {
            self.skipped_count += 1;
        } else {
            self.error_count += 1;
        }
    }
}

/// Scans every media file under `directory`, one after another, calling `on_result` with each
/// file's result.
///
/// # Errors
///
/// Fails when the directory can't be read.
pub async fn scan(
    directory: &Path,
    config: &ScanConfiguration,
    mut on_result: impl FnMut(&ScanResult),
) -> laravel::Result<ScanSummary> {
    let paths = gather_files(directory)?;
    let mut handler = IndividualFileHandler::new(FileScanner::from_config());
    let mut summary = ScanSummary::default();

    for path in paths {
        let result = handler.handle(&path.to_string_lossy(), config).await;
        summary.record(&result);
        on_result(&result);
    }

    Ok(summary)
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
