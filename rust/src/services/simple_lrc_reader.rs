//! Port of `App\Services\SimpleLrcReader`: reads the `.lrc` file next to a media file, for songs
//! whose tags carry no lyrics.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default)]
pub struct SimpleLrcReader;

impl SimpleLrcReader {
    /// The trimmed contents of `song.lrc` (or `song.LRC`) next to `song.<ext>`, or an empty string
    /// when there is none or it can't be read. Bytes that aren't UTF-8 become U+FFFD.
    pub fn try_read_for_media_file(&self, media_file_path: impl AsRef<Path>) -> String {
        let media_file_path = media_file_path.as_ref().to_string_lossy();

        for extension in [".lrc", ".LRC"] {
            let path = lrc_file_path(&media_file_path, extension);

            if path.is_file()
                && let Ok(mut file) = File::open(&path)
            {
                let mut bytes = Vec::new();

                return match file.read_to_end(&mut bytes) {
                    Ok(_) => php_trim(&String::from_utf8_lossy(&bytes)).to_owned(),
                    Err(_) => String::new(),
                };
            }
        }

        String::new()
    }
}

/// PHP's `preg_replace('/\.[^.]+$/', $extension, $path)`: swaps everything from the last dot on,
/// and leaves a path whose last dot ends it, or that has none, unchanged.
fn lrc_file_path(media_file_path: &str, extension: &str) -> PathBuf {
    match media_file_path.rfind('.') {
        Some(dot) if dot + 1 < media_file_path.len() => format!("{}{extension}", &media_file_path[..dot]).into(),
        _ => media_file_path.into(),
    }
}

/// PHP's `trim()`, which strips only these bytes, not all Unicode whitespace.
fn php_trim(text: &str) -> &str {
    text.trim_matches([' ', '\t', '\n', '\r', '\0', '\x0B'])
}
