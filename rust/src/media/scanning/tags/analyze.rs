//! Reads a media file into the array getID3's `analyze()` and `CopyTagsToComments()` build:
//! tags per tag type under getID3's key names, in the order its `HandleAllTags` lists the types,
//! then merged into `comments` the way `CopyTagsToComments` merges them.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use indexmap::IndexMap;
use lofty::ape::ApeTag;
use lofty::config::{ParseOptions, ParsingMode};
use lofty::file::{AudioFile, FileType};
use lofty::id3::v1::Id3v1Tag;
use lofty::id3::v2::Id3v2Tag;
use lofty::mp4::{AtomData, AtomIdent, Ilst};
use lofty::ogg::OggPictureStorage;
use lofty::ogg::tag::VorbisComments;
use lofty::picture::Picture;
use lofty::probe::Probe;
use lofty::tag::ItemValue;
use serde_json::{Map, Value, json};

use super::length::{self, OggCodec};
use super::mpeg::{self, MpegLength};
use super::{Cover, ffprobe, id3v2};

/// getID3's analysis of a file.
#[derive(Clone, Debug, Default)]
pub struct Analysis {
    /// `tags`, `comments` (without `picture`), `id3v2.SYLT`, `id3v2.UFID`, `playtime_seconds`
    /// and `mime_type`.
    pub info: Value,
    /// `comments.picture`.
    pub pictures: Vec<Cover>,
    /// getID3's first error, which makes koel reject the file.
    pub error: Option<String>,
}

/// One tag type's values: each key holds a list, except `text` (ID3v2 TXXX frames), which maps
/// descriptions to values.
#[derive(Clone, Debug, Default)]
pub(super) struct TagSet(IndexMap<String, Value>);

impl TagSet {
    /// Adds a value as `HandleAllTags` keeps it: trimmed of spaces and line breaks, and dropped
    /// when that leaves nothing.
    pub fn push(&mut self, key: &str, value: &str) {
        let value = value.trim_matches([' ', '\r', '\n', '\t']);
        if !value.is_empty() {
            self.push_raw(key, value.into());
        }
    }

    /// [`push`](Self::push) for the readers that drop PHP-empty values (`""` and `"0"`) first.
    pub fn push_nonempty(&mut self, key: &str, value: &str) {
        if !php_empty_str(value) {
            self.push(key, value);
        }
    }

    pub fn push_raw(&mut self, key: &str, value: Value) {
        match self.0.entry(key.to_owned()).or_insert_with(|| json!([])) {
            Value::Array(values) => values.push(value),
            Value::Object(values) => {
                let index = values.len().to_string();
                values.insert(index, value);
            }
            _ => {}
        }
    }

    /// Files a value under a string key, as getID3 files TXXX frames by description. Without a
    /// key, or when the key is taken, the value gets the next index.
    pub fn insert_keyed(&mut self, key: &str, sub_key: Option<&str>, value: &str) {
        let Value::Object(values) = self.0.entry(key.to_owned()).or_insert_with(|| json!({})) else {
            return;
        };
        let sub_key = match sub_key {
            Some(sub_key) if !values.contains_key(sub_key) => sub_key.to_owned(),
            _ => values.len().to_string(),
        };
        values.insert(sub_key, value.into());
    }

    pub fn take(&mut self, key: &str) -> Option<Vec<Value>> {
        match self.0.shift_remove(key) {
            Some(Value::Array(values)) => Some(values),
            Some(other) => {
                self.0.insert(key.to_owned(), other);
                None
            }
            None => None,
        }
    }

    pub fn contains(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }

    pub fn first_str(&self, key: &str) -> Option<String> {
        self.0.get(key)?.get(0)?.as_str().map(str::to_owned)
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// What a reader found in a file, before it becomes getID3's array.
#[derive(Default)]
pub(super) struct Raw {
    /// Tag types in `HandleAllTags` order.
    pub types: Vec<(&'static str, TagSet)>,
    pub pictures: Vec<Cover>,
    pub sylt: Vec<Value>,
    pub ufid: Vec<Value>,
    pub playtime: Option<f64>,
    pub mime: &'static str,
}

impl Raw {
    pub fn add(&mut self, tag_type: &'static str, tags: TagSet) {
        if tags.is_empty() {
            return;
        }
        match self.types.iter_mut().find(|(name, _)| *name == tag_type) {
            Some((_, existing)) => existing.0.extend(tags.0),
            None => self.types.push((tag_type, tags)),
        }
    }

    fn add_id3v1(&mut self, tag: Option<&Id3v1Tag>) {
        let Some(tag) = tag else { return };
        let mut tags = TagSet::default();

        for (key, value) in [("title", &tag.title), ("artist", &tag.artist), ("album", &tag.album)] {
            if let Some(value) = value {
                tags.push(key, value.trim_end_matches([' ', '\0']));
            }
        }
        if let Some(year) = tag.year {
            tags.push("year", &format!("{year:04}"));
        }
        if let Some(comment) = &tag.comment {
            tags.push("comment", comment.trim_end_matches([' ', '\0']));
        }
        if let Some(track) = tag.track_number.filter(|track| *track > 0) {
            tags.push_raw("track_number", track.into());
        }
        if let Some(genre) = tag.genre {
            tags.push("genre", &id3v2::id3v1_genre(usize::from(genre)));
        }

        self.add("id3v1", tags);
    }

    fn add_id3v2(&mut self, tag: Option<&Id3v2Tag>) {
        let Some(tag) = tag else { return };
        let read = id3v2::read(tag);

        self.add("id3v2", read.tags);
        self.pictures.extend(read.pictures);
        self.sylt.extend(read.sylt);
        self.ufid.extend(read.ufid);
    }

    /// getID3's `module.tag.apetag.php`: lowercased keys, null-separated values, `tracknumber`
    /// filed as `track_number`, and the "Cover Art (…)" items as pictures.
    fn add_ape(&mut self, tag: Option<&ApeTag>) {
        let Some(tag) = tag else { return };
        let mut tags = TagSet::default();

        for item in tag {
            let key = item.key().to_lowercase();

            if key.starts_with("cover art (") {
                let bytes = match item.value() {
                    ItemValue::Binary(bytes) => bytes.clone(),
                    ItemValue::Text(text) | ItemValue::Locator(text) => text.clone().into_bytes(),
                };
                let data = bytes.splitn(2, |byte| *byte == 0).nth(1).unwrap_or_default().to_vec();
                if imagesize::image_type(&data).is_ok() {
                    self.pictures.push(Cover::from_bytes(data, None));
                }
                continue;
            }

            let (ItemValue::Text(text) | ItemValue::Locator(text)) = item.value() else {
                continue;
            };
            let key = if key == "tracknumber" {
                "track_number".to_owned()
            } else {
                key
            };
            for value in text.split('\0') {
                tags.push(&key, value);
            }
        }

        self.add("ape", tags);
    }

    /// getID3's Vorbis comments: lowercased keys; pictures from METADATA_BLOCK_PICTURE.
    fn add_vorbis_comments(&mut self, tag: Option<&VorbisComments>) {
        let Some(tag) = tag else { return };
        let mut tags = TagSet::default();

        for (key, value) in tag.items() {
            tags.push(&key.to_lowercase(), value);
        }
        for (picture, _) in tag.pictures() {
            self.pictures.push(cover(picture, false));
        }

        self.add("vorbiscomment", tags);
    }

    /// getID3's QuickTime reader (`CopyToAppropriateCommentsSection`).
    fn add_ilst(&mut self, tag: Option<&Ilst>) {
        let Some(tag) = tag else { return };
        let mut tags = TagSet::default();

        for picture in tag.pictures().into_iter().flatten() {
            self.pictures.push(cover(picture, false));
        }

        for atom in tag {
            let (key, fourcc) = match atom.ident() {
                AtomIdent::Fourcc(fourcc) => match quicktime_key(fourcc) {
                    Some(key) => (key.to_owned(), *fourcc),
                    None => continue,
                },
                AtomIdent::Freeform { name, .. } => (name.to_string(), *b"----"),
            };

            for data in atom.data() {
                let value: Value = match data {
                    AtomData::UTF8(text) | AtomData::UTF16(text) => text.as_str().into(),
                    AtomData::Picture(picture) => {
                        self.pictures.push(cover(picture, false));
                        continue;
                    }
                    AtomData::SignedInteger(number) => (*number).into(),
                    AtomData::UnsignedInteger(number) => (*number).into(),
                    AtomData::Bool(flag) => u8::from(*flag).into(),
                    AtomData::Unknown { data, .. } => match &fourcc {
                        b"trkn" | b"disk" => {
                            let number = big_endian(data.get(2..4).unwrap_or_default());
                            let total = big_endian(data.get(4..6).unwrap_or_default());
                            let mut text = if number == 0 { String::new() } else { number.to_string() };
                            if total != 0 {
                                text.push_str(&format!("/{total}"));
                            }
                            text.into()
                        }
                        b"gnre" => {
                            let id = big_endian(&data[..data.len().min(4)]);
                            id3v2::id3v1_genre(usize::try_from(id).unwrap_or(usize::MAX).wrapping_sub(1)).into()
                        }
                        b"cpil" | b"pgap" | b"pcst" | b"hdvd" => big_endian(&data[..data.len().min(1)]).into(),
                        _ => big_endian(&data[..data.len().min(4)]).into(),
                    },
                };

                // getID3 skips empty values; genres may be separated by semicolons.
                if !php_truthy(&value) {
                    continue;
                }
                match (&key[..], value.as_str()) {
                    ("genre", Some(genres)) => {
                        for genre in genres.split(';') {
                            push_unique(&mut tags, &key, genre.into());
                        }
                    }
                    _ => push_unique(&mut tags, &key, value),
                }
            }
        }

        self.add("quicktime", tags);
    }
}

fn push_unique(tags: &mut TagSet, key: &str, value: Value) {
    if let Some(Value::Array(values)) = tags.0.get(key)
        && values.contains(&value)
    {
        return;
    }
    match value {
        Value::String(text) => tags.push(key, &text),
        value => tags.push_raw(key, value),
    }
}

fn big_endian(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |value, byte| value << 8 | u64::from(*byte))
}

/// getID3's `handyatomtranslatorarray`.
fn quicktime_key(fourcc: &[u8; 4]) -> Option<&'static str> {
    Some(match fourcc {
        b"\xA9alb" => "album",
        b"\xA9ART" | b"\xA9art" => "artist",
        b"\xA9aut" => "author",
        b"\xA9cmt" | b"\xA9com" => "comment",
        b"\xA9cpy" | b"cprt" => "copyright",
        b"\xA9day" => "creation_date",
        b"\xA9gen" | b"gnre" => "genre",
        b"\xA9grp" => "grouping",
        b"\xA9lyr" => "lyrics",
        b"\xA9nam" => "title",
        b"\xA9ope" | b"\xA9wrt" => "composer",
        b"\xA9too" => "encoding_tool",
        b"\xA9trk" | b"trkn" => "track_number",
        b"aART" => "album_artist",
        b"cpil" => "compilation",
        b"desc" => "description",
        b"disk" => "disc_number",
        b"soaa" => "sort_album_artist",
        b"soal" => "sort_album",
        b"soar" => "sort_artist",
        b"soco" => "sort_composer",
        b"sonm" => "sort_title",
        b"tmpo" => "bpm",
        _ => return None,
    })
}

/// getID3's RIFF INFO keys (`getid3_riff::parseComments`) for the chunks koel could read.
fn riff_info_key(key: &str) -> Option<&'static str> {
    Some(match key {
        "IART" => "artist",
        "ICMT" | "____" => "comment",
        "ICRD" => "creationdate",
        "IGNR" => "genre",
        "INAM" => "title",
        "IPRD" => "product",
        "IPRT" => "part",
        "ITRK" => "track_number",
        "IMUS" => "composer",
        _ => return None,
    })
}

fn cover(picture: &Picture, declared: bool) -> Cover {
    let mime = picture.mime_type().map(|mime| mime.as_str().to_owned());
    Cover::from_bytes(picture.data().to_vec(), if declared { mime.as_deref() } else { None })
}

pub(crate) fn php_empty_str(value: &str) -> bool {
    value.is_empty() || value == "0"
}

pub(crate) fn php_truthy_str(value: &str) -> bool {
    !php_empty_str(value)
}

pub(crate) fn php_truthy(value: &Value) -> bool {
    crate::helpers::php::truthy_value(value)
}

enum ReadError {
    /// lofty doesn't know the format.
    Unrecognized,
    Failed(String),
}

impl From<lofty::error::FileParseError> for ReadError {
    fn from(error: lofty::error::FileParseError) -> Self {
        ReadError::Failed(error.to_string())
    }
}

impl From<std::io::Error> for ReadError {
    fn from(error: std::io::Error) -> Self {
        ReadError::Failed(error.to_string())
    }
}

/// Analyzes a file as getID3 does. Formats lofty can't read go to ffprobe when it's available.
pub fn analyze(path: &Path, ffprobe_path: Option<&Path>) -> Analysis {
    let mut raw = Raw::default();

    let error = match read_with_lofty(path, &mut raw) {
        Ok(()) => None,
        Err(ReadError::Failed(error)) => Some(error),
        Err(ReadError::Unrecognized) => match ffprobe_path {
            Some(ffprobe) => ffprobe::read(ffprobe, path, &mut raw).err(),
            None => Some("unable to determine file format".into()),
        },
    };

    finish(raw, error)
}

fn read_with_lofty(path: &Path, raw: &mut Raw) -> Result<(), ReadError> {
    if std::fs::metadata(path)?.len() == 0 {
        return Err(ReadError::Failed("Invalid $sync_seek_buffer_size at offset 0".into()));
    }

    if starts_like_ffprobe_format(path)? {
        return Err(ReadError::Unrecognized);
    }

    let options = ParseOptions::new()
        .parsing_mode(ParsingMode::BestAttempt)
        .implicit_conversions(false)
        .read_cover_art(true);
    let probe = Probe::open(path)?.options(options).guess_file_type()?;
    let Some(file_type) = probe.file_type() else {
        return Err(ReadError::Unrecognized);
    };
    let mut reader = probe.into_inner();
    reader.seek(SeekFrom::Start(0))?;

    // getID3's length where it can be computed as getID3 does, else lofty's (to the millisecond).
    let seconds = |getid3: Option<f64>, duration: std::time::Duration| getid3.or(Some(duration.as_secs_f64()));

    match file_type {
        FileType::Mpeg => {
            // getID3 decides whether there is audio and how long it is; lofty reads the tags,
            // and when it can't, getID3's verdict stands without them.
            let length = mpeg::length(&std::fs::read(path)?).map_err(ReadError::Failed)?;
            raw.mime = "audio/mpeg";
            let file = match (lofty::mpeg::MpegFile::read_from(&mut reader, options), &length) {
                (Ok(file), _) => file,
                (Err(_), MpegLength::Computed(playtime)) => {
                    raw.playtime = Some(*playtime);
                    return Ok(());
                }
                (Err(error), MpegLength::FromHeader) => return Err(error.into()),
            };
            raw.add_id3v1(file.id3v1());
            raw.add_id3v2(file.id3v2());
            raw.add_ape(file.ape());
            raw.playtime = match length {
                MpegLength::Computed(playtime) => Some(playtime),
                MpegLength::FromHeader => seconds(None, file.properties().duration()),
            };
        }
        FileType::Aac => {
            let file = lofty::aac::AacFile::read_from(&mut reader, options)?;
            raw.add_id3v1(file.id3v1());
            raw.add_id3v2(file.id3v2());
            raw.playtime = seconds(length::adts(path), file.properties().duration());
            raw.mime = "audio/aac";
        }
        FileType::Flac => {
            let file = lofty::flac::FlacFile::read_from(&mut reader, options)?;
            raw.add_id3v2(file.id3v2());
            for (picture, _) in file.pictures() {
                raw.pictures.push(cover(picture, true));
            }
            raw.add_vorbis_comments(file.vorbis_comments());
            raw.playtime = seconds(length::flac(path), file.properties().duration());
            raw.mime = "audio/flac";
        }
        FileType::Vorbis => {
            let file = lofty::ogg::VorbisFile::read_from(&mut reader, options)?;
            raw.add_vorbis_comments(Some(file.vorbis_comments()));
            raw.playtime = seconds(length::ogg(path, OggCodec::Vorbis), file.properties().duration());
            raw.mime = "application/ogg";
        }
        FileType::Opus => {
            let file = lofty::ogg::OpusFile::read_from(&mut reader, options)?;
            raw.add_vorbis_comments(Some(file.vorbis_comments()));
            raw.playtime = seconds(length::ogg(path, OggCodec::Opus), file.properties().duration());
            raw.mime = "audio/ogg; codecs=opus";
        }
        FileType::Speex => {
            let file = lofty::ogg::SpeexFile::read_from(&mut reader, options)?;
            raw.add_vorbis_comments(Some(file.vorbis_comments()));
            raw.playtime = seconds(length::ogg(path, OggCodec::Speex), file.properties().duration());
            raw.mime = "audio/speex";
        }
        FileType::Mp4 => {
            let file = lofty::mp4::Mp4File::read_from(&mut reader, options)?;
            raw.add_ilst(file.ilst());
            raw.playtime = seconds(length::mp4(path), file.properties().duration());
            raw.mime = length::mp4_mime(path).unwrap_or("audio/mp4");
        }
        FileType::Wav => {
            let file = lofty::iff::wav::WavFile::read_from(&mut reader, options)?;
            if let Some(info) = file.riff_info() {
                let mut tags = TagSet::default();
                for (key, value) in info {
                    if let Some(key) = riff_info_key(key) {
                        tags.push(key, value);
                    }
                }
                raw.add("riff", tags);
            }
            raw.add_id3v2(file.id3v2());
            raw.playtime = seconds(length::wav(path), file.properties().duration());
            raw.mime = "audio/wav";
        }
        FileType::Aiff => {
            let file = lofty::iff::aiff::AiffFile::read_from(&mut reader, options)?;
            if let Some(chunks) = file.text_chunks() {
                // getID3 looks the author chunk up under the wrong key, so it never reads it.
                let mut tags = TagSet::default();
                if let Some(name) = &chunks.name {
                    tags.push("title", name);
                }
                if let Some(copyright) = &chunks.copyright {
                    tags.push("copyright", copyright);
                }
                for annotation in chunks.annotations.iter().flatten() {
                    tags.push("comment", annotation);
                }
                raw.add("riff", tags);
            }
            raw.add_id3v2(file.id3v2());
            raw.playtime = seconds(length::aiff(path), file.properties().duration());
            raw.mime = "audio/x-aiff";
        }
        FileType::Ape => {
            let file = lofty::ape::ApeFile::read_from(&mut reader, options)?;
            raw.add_id3v1(file.id3v1());
            raw.add_id3v2(file.id3v2());
            raw.add_ape(file.ape());
            raw.playtime = seconds(length::ape(path), file.properties().duration());
            raw.mime = "audio/x-monkeys-audio";
        }
        FileType::Mpc => {
            let file = lofty::musepack::MpcFile::read_from(&mut reader, options)?;
            raw.add_id3v1(file.id3v1());
            raw.add_id3v2(file.id3v2());
            raw.add_ape(file.ape());
            raw.playtime = seconds(
                length::musepack(path),
                match file.properties() {
                    lofty::musepack::MpcProperties::Sv8(properties) => properties.duration(),
                    lofty::musepack::MpcProperties::Sv7(properties) => properties.duration(),
                    lofty::musepack::MpcProperties::Sv4to6(properties) => properties.duration(),
                },
            );
            raw.mime = "audio/x-musepack";
        }
        FileType::WavPack => {
            let file = lofty::wavpack::WavPackFile::read_from(&mut reader, options)?;
            raw.add_id3v1(file.id3v1());
            raw.add_ape(file.ape());
            // getID3 takes a WavPack file's length only from the RIFF header the wavpack tool
            // stores; files without one, such as ffmpeg's, have none and are rejected.
            raw.playtime = if wavpack_has_riff_header(path)? {
                seconds(
                    length::wavpack(path, file.properties().sample_rate()),
                    file.properties().duration(),
                )
            } else {
                None
            };
            raw.mime = "application/octet-stream";
        }
        _ => return Err(ReadError::Unrecognized),
    }

    Ok(())
}

/// Whether the audio (after any ID3v2 tag) starts with the signature getID3 knows a format by
/// that lofty can't read (`GetFileFormatArray`). lofty would otherwise scan past it and take
/// stray sync bytes for AAC or MPEG audio.
fn starts_like_ffprobe_format(path: &Path) -> std::io::Result<bool> {
    let mut head = vec![0; 64 * 1024];
    let read = File::open(path)?.read(&mut head)?;
    head.truncate(read);

    let mut start = 0;
    if head.len() >= 10 && &head[..3] == b"ID3" {
        let size = head[6..10]
            .iter()
            .fold(0_usize, |size, byte| size << 7 | usize::from(byte & 0x7F));
        start = 10 + size + if head[5] & 0x10 != 0 { 10 } else { 0 };
    }
    let audio = head.get(start..).unwrap_or_default();
    let starts = |magic: &[u8]| audio.starts_with(magic);

    const ASF: &[u8] = b"\x30\x26\xB2\x75\x8E\x66\xCF\x11\xA6\xD9\x00\xAA\x00\x62\xCE\x6C";
    Ok([
        &b"\x0B\x77"[..],
        b".snd",
        b"#!AMR\x0A",
        b"2BIT",
        b"DSD ",
        b"FRM8",
        b"\x7F\xFE\x80\x01",
        b"LPAC",
        b"OFR",
        b"*RIFF",
        b"RKA",
        b"ajkg",
        b"tBaK",
        b"TTA",
        b"Creative Voice File",
        b"TWIN",
        ASF,
        b"\x1A\x45\xDF\xA3",
        b".RMF",
        b".ra",
        b"ADIF",
    ]
    .into_iter()
    .any(starts)
        || (audio.len() >= 8 && &audio[4..8] == b"\x57\x90\x75\x36")
        || (audio.len() >= 4
            && (2..=8).contains(&audio[0])
            && &audio[1..3] == b"ds"
            && matches!(audio[3], b's' | b'2'))
        || (audio.len() >= 3 && &audio[..2] == b"LA" && matches!(audio[2], b'0'..=b'4')))
}

/// Whether a WavPack block carries an ID_RIFF_HEADER metadata sub-block.
fn wavpack_has_riff_header(path: &Path) -> std::io::Result<bool> {
    let mut bytes = Vec::new();
    File::open(path)?.read_to_end(&mut bytes)?;
    let mut block = bytes.windows(4).position(|window| window == b"wvpk");

    while let Some(start) = block {
        let Some(header) = bytes.get(start..start + 32) else {
            break;
        };
        let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        let end = (start + 8 + size).min(bytes.len());
        let mut at = start + 32;

        while at + 2 <= end {
            let id = bytes[at];
            let (length, header_length) = if id & 0x80 != 0 {
                let Some(length) = bytes.get(at + 1..at + 4) else { break };
                (
                    usize::from(length[0]) | usize::from(length[1]) << 8 | usize::from(length[2]) << 16,
                    4,
                )
            } else {
                (usize::from(bytes[at + 1]), 2)
            };
            if id & 0x3F == 0x21 && length > 0 {
                return Ok(true);
            }
            at += header_length + length * 2;
        }

        block = (bytes.get(end..end + 4) == Some(b"wvpk")).then_some(end);
    }

    Ok(false)
}

/// Builds getID3's array: `tags` per type, `comments` merged by `CopyTagsToComments`, and the
/// rest of what koel reads.
fn finish(raw: Raw, error: Option<String>) -> Analysis {
    let mut tags = Map::new();
    for (tag_type, set) in &raw.types {
        tags.insert(
            (*tag_type).to_owned(),
            Value::Object(set.0.clone().into_iter().collect()),
        );
    }

    let mut info = Map::new();
    info.insert("tags".into(), Value::Object(tags));
    info.insert("comments".into(), Value::Object(copy_tags_to_comments(&raw.types)));
    let mut id3v2 = Map::new();
    if !raw.sylt.is_empty() {
        id3v2.insert("SYLT".into(), raw.sylt.into());
    }
    if !raw.ufid.is_empty() {
        id3v2.insert("UFID".into(), raw.ufid.into());
    }
    info.insert("id3v2".into(), Value::Object(id3v2));
    if let Some(playtime) = raw.playtime.filter(|playtime| *playtime > 0.0) {
        info.insert("playtime_seconds".into(), playtime.into());
    }
    if !raw.mime.is_empty() {
        info.insert("mime_type".into(), raw.mime.into());
    }

    Analysis {
        info: Value::Object(info),
        pictures: raw.pictures,
        error,
    }
}

/// `getid3_lib::CopyTagsToComments`. ID3v1 and RIFF go last, so their values only count for keys
/// no other tag type has; a later, longer value that extends an earlier one (more than 10 bytes
/// long) replaces it. Then `tracknumber` and `track` are renamed `track_number` when that key is
/// free.
fn copy_tags_to_comments(types: &[(&'static str, TagSet)]) -> Map<String, Value> {
    let mut ordered: Vec<&(&'static str, TagSet)> =
        types.iter().filter(|(t, _)| !matches!(*t, "id3v1" | "riff")).collect();
    for last in ["id3v1", "riff"] {
        ordered.extend(types.iter().filter(|(t, _)| *t == last));
    }

    let mut comments: Map<String, Value> = Map::new();

    for (tag_type, set) in ordered {
        for (name, data) in &set.0 {
            let entries: Vec<(Option<&str>, &Value)> = match data {
                Value::Object(values) => values
                    .iter()
                    .map(|(key, value)| (Some(key.as_str()).filter(|key| !is_digits(key)), value))
                    .collect(),
                Value::Array(values) => values.iter().map(|value| (None, value)).collect(),
                _ => continue,
            };

            'values: for (key, value) in entries {
                if !php_truthy(value) {
                    continue;
                }
                let trimmed = value.as_str().map(|text| crate::helpers::php::trim(text).to_owned());

                if let Some(existing) = comments.get_mut(name).filter(|existing| php_truthy(existing))
                    && let Some(new) = &trimmed
                {
                    if *tag_type == "id3v1" {
                        for old in values_of(existing) {
                            let old = php_string(old);
                            if new.len() <= crate::helpers::php::trim(&old).len()
                                && old.as_bytes().starts_with(new.as_bytes())
                            {
                                break 'values;
                            }
                            if new.as_bytes() == crate::helpers::php::trim_bytes(&latin1_prefix(&old, 30)) {
                                break 'values;
                            }
                        }
                    } else {
                        replace_extended(existing, new);
                    }
                }

                let existing = comments.get(name);
                let duplicate = match (&trimmed, existing) {
                    (Some(new), Some(existing)) if php_truthy(existing) => {
                        values_of(existing).any(|old| php_string(old) == *new)
                    }
                    _ => false,
                };
                if value.is_array() || value.is_object() || !duplicate {
                    let value = trimmed.map_or_else(|| value.clone(), Value::String);
                    let slot = comments.entry(name.clone()).or_insert_with(|| json!([]));
                    match (key, slot) {
                        (Some(key), Value::Object(values)) => {
                            values.insert(key.to_owned(), value);
                        }
                        (Some(key), slot @ Value::Array(_)) => {
                            let Value::Array(values) = std::mem::take(slot) else {
                                unreachable!()
                            };
                            let mut object: Map<String, Value> = values
                                .into_iter()
                                .enumerate()
                                .map(|(i, v)| (i.to_string(), v))
                                .collect();
                            object.insert(key.to_owned(), value);
                            *slot = Value::Object(object);
                        }
                        (None, Value::Array(values)) => values.push(value),
                        (None, Value::Object(values)) => {
                            let index = values.len().to_string();
                            values.insert(index, value);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    for bad in ["tracknumber", "track"] {
        if comments.contains_key(bad) && !comments.contains_key("track_number") {
            let value = comments.remove(bad).unwrap_or_default();
            comments.insert("track_number".into(), value);
        }
    }

    comments
}

/// A later value that starts with an earlier one longer than 10 bytes replaces it.
fn replace_extended(existing: &mut Value, new: &str) {
    let slots: Box<dyn Iterator<Item = &mut Value>> = match existing {
        Value::Array(values) => Box::new(values.iter_mut()),
        Value::Object(values) => Box::new(values.values_mut()),
        _ => return,
    };

    for slot in slots {
        let old = php_string(slot);
        if old.len() > 10 && new.len() > crate::helpers::php::trim(&old).len() && new.starts_with(&old) {
            *slot = new.into();
            break;
        }
    }
}

fn values_of(value: &Value) -> Box<dyn Iterator<Item = &Value> + '_> {
    crate::helpers::php::values(value)
}

fn php_string(value: &Value) -> String {
    crate::helpers::php::string(value).unwrap_or_default()
}

/// `substr(mb_convert_encoding($value, 'ISO-8859-1', 'UTF-8'), 0, $length)`.
fn latin1_prefix(value: &str, length: usize) -> Vec<u8> {
    value
        .chars()
        .map(|character| u8::try_from(u32::from(character)).unwrap_or(b'?'))
        .take(length)
        .collect()
}

fn is_digits(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_digit())
}
