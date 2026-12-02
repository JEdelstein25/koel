//! Converts synchronised lyrics (ID3v2 SYLT frames) to LRC text.

use serde_json::Value;

use super::encoding::tag_fixer;
use super::{html_entity_decode, php};

/// The LRC text of the first SYLT frame with usable lyrics, or an empty string when there is
/// none. `frames` is getID3's list of SYLT frames, each with `timestampformat` and `lyrics`, a
/// list of `{"data": "…", "timestamp": 12340}` entries.
pub fn from_sylt_frames(frames: &Value) -> String {
    for frame in php::values(frames) {
        // Format 2 is milliseconds from the start of the file. MPEG frame timestamps (format 1)
        // can't be converted reliably.
        if !frame.is_array() && !frame.is_object() {
            continue;
        }
        if php::get(frame, "timestampformat").map_or(0, php::int) != 2 {
            continue;
        }

        let lines = entries_to_lrc_lines(php::get(frame, "lyrics").unwrap_or(&Value::Null));

        if !lines.is_empty() {
            return lines.join("\n");
        }
    }

    String::new()
}

fn entries_to_lrc_lines(entries: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    let mut first_entry_seen = false;

    for entry in php::values(entries) {
        if !entry.is_array() && !entry.is_object() {
            continue;
        }

        let timestamp = php::get(entry, "timestamp").filter(|timestamp| !timestamp.is_null());

        // Only the first entry may leave out its timestamp, which marks the start of the file. A
        // later entry without one is malformed, so it's skipped rather than put at the start.
        if timestamp.is_none() && first_entry_seen {
            continue;
        }

        first_entry_seen = true;

        let data = php::get(entry, "data")
            .map_or_else(String::new, |data| php::string(data).unwrap_or_else(|| "Array".into()));
        let decoded = html_entity_decode(&tag_fixer::fix_str(&data));
        let text = php::trim(&decoded);

        if text.is_empty() {
            continue;
        }

        lines.push(format!("{}{text}", format_timestamp(timestamp.map_or(0, php::int))));
    }

    lines
}

fn format_timestamp(milliseconds: i64) -> String {
    let centiseconds = milliseconds.max(0) / 10;

    format!(
        "[{:02}:{:02}.{:02}]",
        centiseconds / 6000,
        (centiseconds % 6000) / 100,
        centiseconds % 100
    )
}
