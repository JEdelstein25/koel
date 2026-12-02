//! Reads MusicBrainz identifiers out of a getID3-shaped tag set.
//!
//! Where an identifier lives depends on the container: Vorbis comments expose them as plain tags,
//! whereas ID3v2 keeps them in TXXX frames keyed by their original description, and the recording
//! identifier in a UFID frame. `info` is the full analysis and `tags` the merged tag set, with
//! plain tags as lists (`{"musicbrainz_albumid": ["…"]}`), TXXX frames under `text`, and UFID
//! frames under `id3v2.UFID`.

use serde_json::Value;

use super::php;

const MUSICBRAINZ_UFID_OWNER: &str = "http://musicbrainz.org";

pub fn recording_mbid(info: &Value, tags: &Value) -> Option<String> {
    read(tags, "musicbrainz_trackid", None).or_else(|| mbid_from_ufid_frames(info))
}

pub fn album_mbid(tags: &Value) -> Option<String> {
    read(tags, "musicbrainz_albumid", Some("MusicBrainz Album Id"))
}

pub fn artist_mbid(tags: &Value) -> Option<String> {
    read(tags, "musicbrainz_artistid", Some("MusicBrainz Artist Id"))
}

pub fn album_artist_mbid(tags: &Value) -> Option<String> {
    read(tags, "musicbrainz_albumartistid", Some("MusicBrainz Album Artist Id"))
}

/// A "MusicBrainz Release Track Id" TXXX frame identifies the release track rather than the
/// recording, so only the UFID frame answers for the recording.
fn mbid_from_ufid_frames(info: &Value) -> Option<String> {
    let frames = php::get(info, "id3v2.UFID")?;

    php::values(frames)
        .find(|frame| php::get(frame, "ownerid").and_then(Value::as_str) == Some(MUSICBRAINZ_UFID_OWNER))
        .and_then(|frame| truthy_string(php::get(frame, "data")))
}

fn read(tags: &Value, tag_key: &str, txxx_description: Option<&str>) -> Option<String> {
    truthy_string(php::get(tags, &format!("{tag_key}.0"))).or_else(|| {
        let description = txxx_description?;

        tags.get("text")?
            .get(description)
            .and_then(|value| truthy_string(Some(value)))
    })
}

fn truthy_string(value: Option<&Value>) -> Option<String> {
    value.filter(|value| php::truthy_value(value)).and_then(php::string)
}
