//! getID3's reading of an ID3v2 tag (`module.tag.id3v2.php`) on top of lofty's frames: the frame
//! short names it files values under, its genre and track post-processing, and its SYLT parser,
//! whose quirks koel's lyrics depend on.

use lofty::id3::v2::{Frame, Id3v2Tag, Id3v2Version};
use serde_json::{Map, Value, json};

use super::Cover;
use super::analyze::TagSet;
use crate::helpers::encoding::tag_fixer;

pub(super) struct Id3v2 {
    pub tags: TagSet,
    pub sylt: Vec<Value>,
    pub ufid: Vec<Value>,
    pub pictures: Vec<Cover>,
}

/// getID3's `FrameNameShortLookup` for the text frames koel reads. lofty has already upgraded
/// ID3v2.2 frame IDs to their ID3v2.3 and 2.4 names.
fn short_name(id: &str) -> Option<&'static str> {
    Some(match id {
        "TIT2" => "title",
        "TPE1" => "artist",
        "TPE2" => "band",
        "TALB" => "album",
        "TRCK" => "track_number",
        "TPOS" => "part_of_a_set",
        "TYER" => "year",
        "TDAT" => "date",
        "TDRC" => "recording_time",
        "TORY" => "original_year",
        "TDOR" => "original_release_time",
        "TCON" => "genre",
        "TCMP" | "TCP" => "part_of_a_compilation",
        "TSOT" | "TST" => "title_sort_order",
        "TSOA" => "album_sort_order",
        "TSOP" => "performer_sort_order",
        "TSO2" | "TS2" => "album_artist_sort_order",
        "TCOM" => "composer",
        _ => return None,
    })
}

pub(super) fn read(tag: &Id3v2Tag) -> Id3v2 {
    let major = match tag.original_version() {
        Id3v2Version::V2 => 2,
        Id3v2Version::V3 => 3,
        Id3v2Version::V4 => 4,
    };
    let mut tags = TagSet::default();
    let mut sylt = Vec::new();
    let mut ufid = Vec::new();
    let mut pictures = Vec::new();

    for frame in tag {
        let id = frame.id().as_str();

        match frame {
            Frame::Text(frame) => {
                if let Some(name) = short_name(id) {
                    // Every text frame may hold several null-separated values.
                    for value in frame.value.split('\0') {
                        tags.push_nonempty(name, value);
                    }
                }
            }
            Frame::Timestamp(frame) => {
                if let Some(name) = short_name(id) {
                    tags.push_nonempty(name, &frame.timestamp.to_string());
                }
            }
            Frame::UserText(frame) => {
                let content = frame.content.trim_matches(PHP_TRIM);
                if super::analyze::php_empty_str(content) {
                    continue;
                }
                let description = frame.description.trim_matches(PHP_TRIM);
                tags.insert_keyed("text", (!description.is_empty()).then_some(description), content);
            }
            Frame::UnsynchronizedText(frame) => tags.push_nonempty("unsynchronised_lyric", &frame.content),
            Frame::Comment(frame) => tags.push_nonempty("comment", &frame.content),
            Frame::Picture(frame) => {
                pictures.push(Cover::from_bytes(frame.picture.data().to_vec(), None));
            }
            Frame::UniqueFileIdentifier(frame) => ufid.push(json!({
                "ownerid": frame.owner,
                "data": String::from_utf8_lossy(&frame.identifier),
            })),
            Frame::Binary(frame) if id == "SYLT" => sylt.push(parse_sylt(&frame.data, major)),
            _ => {}
        }
    }

    // getID3's post-processing, in its order.
    if let Some(genres) = tags.take("genre") {
        let mut parsed: Vec<String> = Vec::new();
        for genre in genres.iter().filter_map(Value::as_str) {
            for genre in parse_genre(genre, major) {
                if !parsed.contains(&genre) {
                    parsed.push(genre);
                }
            }
        }
        for genre in parsed {
            tags.push_raw("genre", genre.into());
        }
    }

    if let Some(tracks) = tags.take("track_number") {
        for track in tracks {
            match track.as_str().and_then(|track| track.split_once('/')) {
                Some((number, total)) => {
                    tags.push_raw("track_number", number.into());
                    tags.push_raw("totaltracks", total.into());
                }
                None => tags.push_raw("track_number", track),
            }
        }
    }

    if !tags.contains("year")
        && let Some(time) = tags.first_str("recording_time")
        && let Some(year) = time
            .trim()
            .get(..4)
            .filter(|year| year.bytes().all(|byte| byte.is_ascii_digit()))
    {
        tags.push_raw("year", year.into());
    }

    Id3v2 {
        tags,
        sylt,
        ufid,
        pictures,
    }
}

const PHP_TRIM: [char; 6] = [' ', '\t', '\n', '\r', '\0', '\x0B'];

/// getID3's `ParseID3v2GenreString`: "(13)" and "13" become the ID3v1 genre name, and ID3v2.3
/// genres separated by "/" or ";" are split.
fn parse_genre(genre: &str, major: u8) -> Vec<String> {
    const SLASHED: [&str; 4] = ["Pop/Funk", "Cut-up/DJ", "RnB/Swing", "Funk / Soul"];

    let mut genre = genre.to_owned();

    if major == 3 && !genre.contains('\0') {
        if genre.contains('/') {
            genre = genre.replace('/', "\0");
            for slashed in SLASHED {
                genre = replace_ignore_case(&genre, &slashed.replace('/', "\0"), slashed);
            }
        }
        genre = genre.replace(';', "\0");
    }

    if !genre.contains('\0') {
        genre = PARENTHESIZED_ID.replace_all(&genre, "$1\0").into_owned();
    }

    genre
        .split('\0')
        .map(|element| element.trim_matches(PHP_TRIM))
        .filter(|element| super::analyze::php_truthy_str(element))
        .map(|element| {
            if element.len() <= 3 && element.bytes().all(|byte| byte.is_ascii_digit()) {
                id3v1_genre(element.parse().unwrap_or(255))
            } else {
                element.replace("((", "(")
            }
        })
        .collect()
}

static PARENTHESIZED_ID: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"\(([0-9]{1,3})\)").expect("the genre id pattern is valid"));

fn replace_ignore_case(haystack: &str, needle: &str, replacement: &str) -> String {
    let lower = haystack.to_ascii_lowercase();
    let needle_lower = needle.to_ascii_lowercase();
    let mut result = String::with_capacity(haystack.len());
    let mut at = 0;

    while let Some(found) = lower[at..].find(&needle_lower) {
        result.push_str(&haystack[at..at + found]);
        result.push_str(replacement);
        at += found + needle.len();
    }
    result.push_str(&haystack[at..]);

    result
}

/// getID3's `LookupGenreName` for a numeric ID: the ID3v1 genre list with Winamp's extensions; an
/// unknown ID gives an empty string, which koel treats as no genre.
pub(super) fn id3v1_genre(index: usize) -> String {
    lofty::id3::v1::GENRES
        .get(index)
        .map_or_else(String::new, |genre| (*genre).to_owned())
}

/// getID3's SYLT parser, including its bugs: the content descriptor becomes the first entry, and
/// after the first entry it reads a 4-byte timestamp only when the byte after a terminator is
/// zero, so every later entry loses the byte its timestamp took (koel issue reproduced by the
/// `lyrics/sylt-*.mp3` fixtures). Entry text is returned as getID3 returns it, raw and
/// unconverted, here made UTF-8 by `TagFixer`.
fn parse_sylt(data: &[u8], major: u8) -> Value {
    let encoding = data.first().copied().unwrap_or(0);
    let mut terminator: &[u8] = match encoding {
        1 | 2 | 255 => b"\0\0",
        _ => b"\0",
    };
    if (major <= 3 && encoding > 1) || (major == 4 && encoding > 3) {
        terminator = b"\0";
    }

    let timestamp_format = data.get(4).copied().unwrap_or(0);
    let content_type = data.get(5).copied().unwrap_or(0);
    let mut remaining = data.get(6..).unwrap_or_default();
    let mut lyrics: Vec<Map<String, Value>> = Vec::new();
    let mut index = 0;

    while !remaining.is_empty() {
        let Some(mut position) = find(remaining, terminator) else {
            break;
        };
        if remaining.get(position + terminator.len()) == Some(&0) {
            position += 1;
        }

        let entry = entry_at(&mut lyrics, index);
        entry.insert("data".into(), text(&remaining[..position]).into());

        remaining = remaining.get(position + terminator.len()..).unwrap_or_default();
        if !remaining.is_empty() {
            if index == 0 && remaining[0] != 0 {
                // getID3 takes the timestamp of the first entry to be omitted.
            } else {
                let timestamp = remaining[..remaining.len().min(4)]
                    .iter()
                    .fold(0_u64, |value, byte| value << 8 | u64::from(*byte));
                entry_at(&mut lyrics, index).insert("timestamp".into(), timestamp.into());
                remaining = remaining.get(4..).unwrap_or_default();
            }
            index += 1;
        }
    }

    json!({
        "timestampformat": timestamp_format,
        "contenttypeid": content_type,
        "encodingid": encoding,
        "lyrics": lyrics,
    })
}

fn entry_at(lyrics: &mut Vec<Map<String, Value>>, index: usize) -> &mut Map<String, Value> {
    if lyrics.len() <= index {
        lyrics.resize_with(index + 1, Map::new);
    }

    &mut lyrics[index]
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// Raw tag bytes as a string: UTF-8 stays, anything else goes through `TagFixer` as PHP's
/// `SyncedLyricsConverter` would have converted it.
fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(&tag_fixer::fix(bytes)).into_owned()
}
