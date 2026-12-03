//! Port of `App\Services\Scanners\FileScanner` and `App\Values\Scanning\ScanInformation`: reads
//! a media file's tags and audio properties the way koel read them through getID3.
//!
//! [`analyze`] reads the file with lofty (or ffprobe, for the formats lofty can't read) into the
//! array getID3's `analyze()` and `CopyTagsToComments()` return: `tags` per tag type with
//! getID3's key names, the merged `comments`, `id3v2.SYLT` and `id3v2.UFID`, `playtime_seconds`
//! and `mime_type`. [`ScanInformation::from_get_id3_info`] is then a line-for-line port of PHP's
//! `fromGetId3Info`, so the #62 helpers (`mbid_reader`, `synced_lyrics_converter`) read the
//! same structure they read in PHP. Embedded pictures travel next to that array, because their
//! bytes don't fit in JSON.

mod analyze;
mod ffprobe;
mod id3v2;
mod length;
mod mpeg;

use std::fmt;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use md5::{Digest, Md5};
use regex::Regex;
use serde_json::{Map, Value, json};
use xxhash_rust::xxh3::Xxh3;

use crate::config::koel::Streaming;
use crate::helpers::encoding::tag_fixer;
use crate::helpers::{get_mtime, html_entity_decode, mbid_reader, php, sort_title, synced_lyrics_converter};
use crate::services::simple_lrc_reader::SimpleLrcReader;

pub use analyze::{Analysis, analyze};

/// `App\Models\Album::UNKNOWN_NAME`.
pub const UNKNOWN_ALBUM: &str = "Unknown Album";
/// `App\Models\Artist::UNKNOWN_NAME`.
pub const UNKNOWN_ARTIST: &str = "Unknown Artist";
/// `App\Models\Artist::VARIOUS_NAME`.
pub const VARIOUS_ARTISTS: &str = "Various Artists";

/// `App\Exceptions\UnreadableMediaFileException`: the file has no audio koel can read. The
/// message is getID3's first error, or "Empty file" when it found no duration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadableMediaFile(pub String);

impl fmt::Display for UnreadableMediaFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UnreadableMediaFile {}

/// An embedded picture, as getID3 puts it in `comments.picture`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cover {
    pub data: Vec<u8>,
    /// The MIME type getID3 reports: the one a FLAC picture block declares, otherwise the one
    /// its bytes show, or an empty string when they aren't an image.
    pub image_mime: String,
    pub image_width: Option<u32>,
    pub image_height: Option<u32>,
}

impl Cover {
    pub(crate) fn from_bytes(data: Vec<u8>, declared_mime: Option<&str>) -> Self {
        let size = imagesize::blob_size(&data).ok();
        let detected = imagesize::image_type(&data).ok().and_then(image_mime);
        let image_mime = declared_mime
            .map(str::to_owned)
            .or_else(|| detected.map(str::to_owned))
            .unwrap_or_default();

        Self {
            image_width: size.and_then(|size| u32::try_from(size.width).ok()),
            image_height: size.and_then(|size| u32::try_from(size.height).ok()),
            data,
            image_mime,
        }
    }
}

/// PHP's `image_type_to_mime_type` for the types `getimagesize` detects.
fn image_mime(image_type: imagesize::ImageType) -> Option<&'static str> {
    use imagesize::ImageType;

    Some(match image_type {
        ImageType::Jpeg => "image/jpeg",
        ImageType::Png => "image/png",
        ImageType::Gif => "image/gif",
        ImageType::Bmp => "image/bmp",
        ImageType::Webp => "image/webp",
        ImageType::Tiff => "image/tiff",
        ImageType::Ico => "image/vnd.microsoft.icon",
        ImageType::Psd => "image/psd",
        ImageType::Heif(imagesize::Compression::Av1) => "image/avif",
        _ => return None,
    })
}

/// The fields of PHP's `ScanInformation::toArray()`.
#[derive(Clone, Debug, PartialEq)]
pub struct ScanInformation {
    pub title: String,
    pub title_sort: Option<String>,
    pub album_name: String,
    pub artist_name: String,
    pub album_artist_name: String,
    pub mbid: Option<String>,
    pub album_mbid: Option<String>,
    pub artist_mbid: Option<String>,
    pub album_artist_mbid: Option<String>,
    pub track: i64,
    pub track_label: Option<String>,
    pub disc: i64,
    pub year: Option<i64>,
    pub genre: String,
    pub lyrics: String,
    pub length: f64,
    pub cover: Option<Cover>,
    pub path: String,
    /// The file's `xxh128` hash in PHP's `hash_file('xxh128')` form, 32 lowercase hex digits.
    pub hash: String,
    pub mtime: i64,
    pub mime_type: String,
    pub file_size: u64,
}

static VINYL_TRACK_LABEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^([a-z]{1,2}\d{0,3})(/\d+)?$").expect("the vinyl label pattern is valid"));

impl ScanInformation {
    /// Port of `ScanInformation::fromGetId3Info`. `info` is getID3's analysis after
    /// `CopyTagsToComments`; `pictures` is its `comments.picture`.
    pub fn from_get_id3_info(info: &Value, pictures: &[Cover], path: &Path, original_file_name: Option<&str>) -> Self {
        // PHP merges id3v1, id3v2, comments, and vorbiscomment in that order, the later winning.
        let mut tags = Map::new();
        for key in ["tags.id3v1", "tags.id3v2", "comments", "tags.vorbiscomment"] {
            if let Some(Value::Object(values)) = php::get(info, key) {
                tags.extend(values.clone());
            }
        }
        let tags = Value::Object(tags);

        let mut album_artist_name = fix(get_tag(
            &tags,
            &["albumartist", "album_artist", "album artist", "band"],
            "".into(),
        ));

        // A song explicitly marked as part of a compilation but without an album artist belongs
        // to the umbrella "Various Artists" artist.
        let is_compilation = filter_bool(&get_tag(&tags, &["part_of_a_compilation", "compilation"], "".into()));

        if !php::truthy_value(&album_artist_name) && is_compilation {
            album_artist_name = VARIOUS_ARTISTS.into();
        }

        let synced_lyrics = synced_lyrics_converter::from_sylt_frames(&wrap(php::get(info, "id3v2.SYLT")));
        let lyrics = if synced_lyrics.is_empty() {
            decode(fix(get_tag(
                &tags,
                &[
                    "unsynchronised_lyric",
                    "unsychronised_lyric",
                    "unsyncedlyrics",
                    "lyrics",
                ],
                "".into(),
            )))
        } else {
            synced_lyrics
        };

        let track_tag = to_string(&get_tag(&tags, &["track", "tracknumber", "track_number"], "".into()));
        let track_label = VINYL_TRACK_LABEL
            .captures(&track_tag)
            .map(|captures| captures[1].to_owned());
        let track = match &track_label {
            Some(label) => {
                php::leading_int(&label.chars().filter(char::is_ascii_digit).collect::<String>()).unwrap_or(0)
            }
            None => php::leading_int(&track_tag).unwrap_or(0),
        };

        let file_name = original_file_name.map_or_else(|| path.to_string_lossy().into_owned(), str::to_owned);
        let path_string = path.to_string_lossy().into_owned();

        Self {
            title: decode(fix(get_tag(&tags, &["title"], pathinfo_filename(&file_name).into()))),
            title_sort: title_sort(&tags),
            album_name: decode(fix(get_tag(&tags, &["album"], UNKNOWN_ALBUM.into()))),
            artist_name: decode(fix(get_tag(&tags, &["artist"], UNKNOWN_ARTIST.into()))),
            album_artist_name: decode(album_artist_name),
            mbid: mbid_reader::recording_mbid(info, &tags),
            album_mbid: mbid_reader::album_mbid(&tags),
            artist_mbid: mbid_reader::artist_mbid(&tags),
            album_artist_mbid: mbid_reader::album_artist_mbid(&tags),
            track,
            track_label,
            disc: php::int(&get_tag(
                &tags,
                &["discnumber", "disc_number", "part_of_a_set"],
                1.into(),
            )),
            year: Some(php::int(&get_tag(&tags, &["year", "date"], "".into()))).filter(|year| *year != 0),
            genre: to_string(&fix(get_tag(&tags, &["genre"], "".into()))),
            lyrics,
            length: php::get(info, "playtime_seconds").map_or(0.0, float),
            cover: pictures.first().cloned(),
            hash: file_hash(path).unwrap_or_default(),
            mtime: get_mtime(path),
            mime_type: php::get(info, "mime_type")
                .map(to_string)
                .map(|mime| mime.to_lowercase())
                .filter(|mime| php::truthy(mime))
                .unwrap_or_else(|| "audio/mpeg".into()),
            file_size: std::fs::metadata(path).map_or(0, |metadata| metadata.len()),
            path: path_string,
        }
    }
}

/// Port of `FileScanner`: reads a media file into a [`ScanInformation`].
#[derive(Clone, Debug, Default)]
pub struct FileScanner {
    /// ffprobe, used for the formats lofty can't read. Without it those files are unreadable.
    pub ffprobe_path: Option<PathBuf>,
}

impl FileScanner {
    /// A scanner that finds ffprobe next to the configured ffmpeg (`FFMPEG_PATH` or `PATH`).
    pub fn from_config() -> Self {
        let ffmpeg = laravel::config().section::<Streaming>().ffmpeg_path.clone();

        Self {
            ffprobe_path: ffmpeg
                .map(|ffmpeg| ffmpeg.with_file_name("ffprobe"))
                .filter(|ffprobe| ffprobe.is_file()),
        }
    }

    /// Reads the file at `path`. `original_file_name` names an upload whose temporary file has
    /// another name, for the title fallback.
    pub fn scan(
        &self,
        path: impl AsRef<Path>,
        original_file_name: Option<&str>,
    ) -> Result<ScanInformation, UnreadableMediaFile> {
        let path = std::fs::canonicalize(path.as_ref()).map_err(|error| {
            UnreadableMediaFile(format!("Could not open \"{}\" ({error})", path.as_ref().display()))
        })?;

        let analysis = analyze(&path, self.ffprobe_path.as_deref());

        let has_playtime = php::get(&analysis.info, "playtime_seconds").is_some_and(php::truthy_value);
        match analysis.error {
            Some(error) => return Err(UnreadableMediaFile(error)),
            None if !has_playtime => return Err(UnreadableMediaFile("Empty file".into())),
            None => {}
        }

        let mut info =
            ScanInformation::from_get_id3_info(&analysis.info, &analysis.pictures, &path, original_file_name);

        if info.lyrics.is_empty() {
            info.lyrics = SimpleLrcReader.try_read_for_media_file(&path);
        }

        Ok(info)
    }
}

/// PHP's `hash_file('md5', $path)`: `File::hash($path, 'md5')`, koel's legacy hash.
pub fn md5_file_hash(path: impl AsRef<Path>) -> std::io::Result<String> {
    let mut reader = BufReader::with_capacity(1 << 16, File::open(path)?);
    let mut hasher = Md5::new();
    let mut buffer = vec![0; 1 << 16];

    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }

    Ok(crate::helpers::lower_hex(&hasher.finalize()))
}

/// PHP's `hash_file('xxh128', $path)`.
pub fn file_hash(path: impl AsRef<Path>) -> std::io::Result<String> {
    let mut reader = BufReader::with_capacity(1 << 16, File::open(path)?);
    let mut hasher = Xxh3::new();
    let mut buffer = vec![0; 1 << 16];

    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }

    Ok(format!("{:032x}", hasher.digest128()))
}

/// `ScanInformation::getTag`: the first entry of the first key whose first entry is truthy.
/// When none is, the last key's first entry if it exists, else the default.
fn get_tag(tags: &Value, keys: &[&str], default: Value) -> Value {
    let mut value = None;

    for key in keys {
        value = tags.get(*key).and_then(|values| php::get(values, "0"));

        if value.is_some_and(php::truthy_value) {
            break;
        }
    }

    value.filter(|value| !value.is_null()).cloned().unwrap_or(default)
}

fn title_sort(tags: &Value) -> Option<String> {
    let title_sort = sort_title::clean(&decode(fix(get_tag(
        tags,
        &["title_sort_order", "titlesort", "sort_title"],
        "".into(),
    ))));

    Some(title_sort).filter(|title_sort| !title_sort.is_empty())
}

/// `TagFixer::fix`, which leaves anything but a non-empty string as it is.
fn fix(value: Value) -> Value {
    match value {
        Value::String(text) if !text.is_empty() => Value::String(tag_fixer::fix_str(&text).into_owned()),
        value => value,
    }
}

/// `html_entity_decode` of a value cast to string.
fn decode(value: Value) -> String {
    html_entity_decode(&to_string(&value))
}

fn to_string(value: &Value) -> String {
    php::string(value).unwrap_or_else(|| "Array".into())
}

/// PHP's `(float)` cast.
fn float(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or_default(),
        Value::String(text) => text.trim_start().parse().unwrap_or_else(|_| php::int(value) as f64),
        value => php::int(value) as f64,
    }
}

/// `filter_var($value, FILTER_VALIDATE_BOOLEAN)`.
fn filter_bool(value: &Value) -> bool {
    match value {
        Value::Bool(value) => *value,
        value => php::string(value)
            .is_some_and(|text| matches!(text.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes")),
    }
}

/// `Arr::wrap`.
fn wrap(value: Option<&Value>) -> Value {
    match value {
        None | Some(Value::Null) => json!([]),
        Some(value @ (Value::Array(_) | Value::Object(_))) => value.clone(),
        Some(value) => json!([value]),
    }
}

/// `pathinfo($path, PATHINFO_FILENAME)`: the base name without its last extension.
fn pathinfo_filename(path: &str) -> &str {
    let base = path.rsplit('/').next().unwrap_or(path);

    base.rfind('.').map_or(base, |dot| &base[..dot])
}
