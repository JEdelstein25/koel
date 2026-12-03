//! Reads the formats lofty can't (WMA, AC-3, DTS, AMR, Matroska, …) with ffprobe, filing the
//! tags under getID3's keys where koel reads them. ASF, Matroska, WebM, AU and TTA lengths are
//! read from the file as getID3 computes them; the others (AC-3, DTS, VOC, …) take where the last
//! audio packet ends, which is close to getID3's length but not always to the digit.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

use super::analyze::{Raw, TagSet};
use super::length;

pub(super) fn read(ffprobe: &Path, path: &Path, raw: &mut Raw) -> Result<(), String> {
    let output = Command::new(ffprobe)
        .args(["-v", "quiet", "-of", "json", "-show_format"])
        .args([
            "-show_entries",
            "packet=pts_time,duration_time",
            "-select_streams",
            "a:0",
        ])
        .arg(path)
        .output()
        .map_err(|error| format!("ffprobe failed: {error}"))?;

    let probed: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
    let Some(format) = probed.get("format") else {
        return Err("unable to determine file format".into());
    };
    let format_name = format.get("format_name").and_then(Value::as_str).unwrap_or_default();

    let packets_end = probed
        .get("packets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|packet| {
            Some(number(packet.get("pts_time")?)? + number(packet.get("duration_time")?).unwrap_or(0.0))
        })
        .fold(None, |end: Option<f64>, packet_end| {
            Some(end.map_or(packet_end, |end| end.max(packet_end)))
        });
    let asf = format_name.split(',').any(|name| name == "asf");
    let matroska = format_name.split(',').any(|name| name == "matroska");
    let getid3_length = match format_name {
        _ if asf => length::asf(path),
        _ if matroska => length::matroska(path),
        "au" => length::au(path),
        "tta" => length::tta(path),
        _ => None,
    };
    raw.playtime = getid3_length
        .or(packets_end)
        .or_else(|| format.get("duration").and_then(number));
    raw.mime = if matroska && is_webm(path) {
        "audio/webm"
    } else {
        mime_type(format_name)
    };

    // getID3 reads no tags from AU (ffprobe reports its annotation), VOC or AMR files.
    let untagged = format_name.split(',').any(|name| matches!(name, "au" | "voc" | "amr"));
    let mut tags = TagSet::default();
    if let Some(Value::Object(values)) = format.get("tags").filter(|_| !untagged) {
        for (key, value) in values {
            let Some(value) = value.as_str() else { continue };
            let key = key.to_lowercase();
            let key = match key.as_str() {
                // getID3's ASF keys for what ffprobe reports.
                "album_artist" | "wm/albumartist" if asf => "albumartist",
                "wm/year" | "date" | "year" if asf => "year",
                "wm/partofset" if asf => "partofset",
                "track" if asf => "track_number",
                // getID3 files Matroska's PART_NUMBER, which ffprobe calls track, as part_number.
                "track" if matroska => "part_number",
                key => key,
            };
            tags.push(key, value);
        }
    }
    raw.add(
        match (asf, matroska) {
            (true, _) => "asf",
            (_, true) => "matroska",
            _ => "ffprobe",
        },
        tags,
    );

    Ok(())
}

/// Whether the EBML header names the "webm" document type.
fn is_webm(path: &Path) -> bool {
    let mut head = [0; 64];
    let read = std::fs::File::open(path)
        .and_then(|mut file| std::io::Read::read(&mut file, &mut head))
        .unwrap_or(0);

    head[..read].windows(4).any(|window| window == b"webm")
}

fn number(value: &Value) -> Option<f64> {
    value.as_str()?.parse().ok()
}

/// getID3's MIME type for each format (`GetFileFormatArray` and the modules that refine it).
fn mime_type(format_name: &str) -> &'static str {
    let first = format_name.split(',').next().unwrap_or_default();

    match first {
        "asf" => "audio/x-ms-wma",
        "ac3" | "eac3" => "audio/ac3",
        "dts" => "audio/dts",
        "amr" => "audio/amr",
        "au" => "audio/basic",
        "rm" => "audio/x-realaudio",
        "matroska" => "audio/x-matroska",
        "mpc8" | "mpc" => "audio/x-musepack",
        "shn" => "audio/xmms-shn",
        "dsf" | "iff" => "audio/dsd",
        "voc" => "audio/voc",
        "aac" => "audio/aac",
        _ => "application/octet-stream",
    }
}
