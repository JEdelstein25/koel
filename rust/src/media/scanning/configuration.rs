//! Port of `App\Values\Scanning\ScanConfiguration` and `App\Exceptions\InvalidScanTagsException`.

use std::fmt;

use crate::enums::Edition;

/// The tags a scan can be told to ignore or to read alone (`--ignore`, `--only`).
pub const TAGS: [&str; 11] = [
    "title",
    "title_sort",
    "album",
    "artist",
    "albumartist",
    "track",
    "disc",
    "year",
    "genre",
    "lyrics",
    "cover",
];

/// How a scan writes what it reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanConfiguration {
    /// The user who owns new songs, and their artists and albums.
    pub owner_id: i64,
    /// Whether new songs are public.
    pub make_public: bool,
    /// The tags (or other keys of the scanned information) to leave alone on songs that already
    /// exist. New songs take everything.
    pub ignores: Vec<String>,
    /// Whether to write files whose modification time hasn't changed.
    pub force: bool,
    /// Whether to put songs in the media browser's folders: true for local storage, false for
    /// cloud storage.
    pub extract_folder_structure: bool,
    /// The edition koel runs as, which decides whether artists are shared (Community) or kept
    /// per user (Plus). PHP's `Artist::getOrCreate` asks the license service; Rust passes it in.
    pub edition: Edition,
}

impl ScanConfiguration {
    /// `ScanConfiguration::make($owner)` with its defaults: private, nothing ignored, not
    /// forced, folders extracted, on Community.
    pub fn new(owner_id: i64) -> Self {
        Self {
            owner_id,
            make_public: false,
            ignores: Vec::new(),
            force: false,
            extract_folder_structure: true,
            edition: Edition::Community,
        }
    }

    pub(crate) fn ignores(&self, key: &str) -> bool {
        self.ignores.iter().any(|ignored| ignored == key)
    }

    /// `resolveIgnoredTags`: the tags to ignore given the `--ignore` and `--only` options, each
    /// a list of comma-separated tags. `--only` ignores every other tag.
    ///
    /// # Errors
    ///
    /// Fails when both options are given, when `--only` names no tag, or names a tag that isn't
    /// one of [`TAGS`].
    pub fn resolve_ignored_tags(
        ignore_options: &[impl AsRef<str>],
        only_options: &[impl AsRef<str>],
    ) -> Result<Vec<String>, InvalidScanTags> {
        let ignored = parse_tags(ignore_options);
        let only = parse_tags(only_options);

        if only_options.is_empty() {
            return Ok(ignored);
        }
        if only.is_empty() {
            return Err(InvalidScanTags::NoTagsInOnly);
        }
        if !ignored.is_empty() {
            return Err(InvalidScanTags::BothIgnoredAndOnly);
        }

        let unknown: Vec<String> = only
            .iter()
            .filter(|tag| !TAGS.contains(&tag.as_str()))
            .cloned()
            .collect();
        if !unknown.is_empty() {
            return Err(InvalidScanTags::UnknownTags(unknown));
        }

        let mut resolved: Vec<String> = TAGS
            .iter()
            .filter(|tag| !only.iter().any(|only| only == *tag))
            .map(|tag| (*tag).to_owned())
            .collect();
        resolved.sort();

        Ok(resolved)
    }
}

/// The options split on commas, trimmed, without blanks or duplicates, sorted.
fn parse_tags(options: &[impl AsRef<str>]) -> Vec<String> {
    let mut tags: Vec<String> = options
        .iter()
        .flat_map(|option| option.as_ref().split(','))
        .map(|tag| crate::helpers::php::trim(tag).to_owned())
        .filter(|tag| crate::helpers::php::truthy(tag))
        .collect();
    tags.sort();
    tags.dedup();

    tags
}

/// `InvalidScanTagsException`: `--ignore` and `--only` don't make sense together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InvalidScanTags {
    BothIgnoredAndOnly,
    NoTagsInOnly,
    UnknownTags(Vec<String>),
}

impl fmt::Display for InvalidScanTags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BothIgnoredAndOnly => f.write_str("Use either --ignore or --only, not both."),
            Self::NoTagsInOnly => f.write_str("Give at least one tag to --only."),
            Self::UnknownTags(tags) => write!(f, "Unknown tag(s): {}", tags.join(", ")),
        }
    }
}

impl std::error::Error for InvalidScanTags {}
