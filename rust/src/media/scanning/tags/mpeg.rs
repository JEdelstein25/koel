//! getID3's MPEG audio frame search and length (`module.audio.mp3.php`), which decide whether
//! koel accepts an MP3 and how long it is. getID3 accepts the first frame header whose next 50
//! frames are valid too, even in a file of random bytes, and takes the length as audio bytes × 8 ÷
//! bitrate. Without a Xing, Info or VBRI header the bitrate is the frame bitrate when the first 50
//! frames agree, otherwise the mean bitrate of every frame; with one, it comes from the header's
//! frame and byte counts (or the LAME tag's CBR bitrate), and the header frame isn't counted.

use super::length::{audio_end, id3v2_length};

const VALID_CHECK_FRAMES: usize = 50;
const SYNC_SEEK_BUFFER: usize = 128 * 1024;
const SYNC_SEEK_ATTEMPTS: usize = 1000;

/// What getID3 finds in an MPEG audio file.
#[derive(Debug, PartialEq)]
pub(super) enum MpegLength {
    /// The length getID3 computes.
    Computed(f64),
    /// A free-format first frame: use lofty's length.
    FromHeader,
}

#[derive(Clone, Copy)]
struct Header {
    /// 0 for a free-format frame.
    bitrate: u32,
    frame_length: usize,
    version: u8,
    layer: u8,
    sample_rate: u32,
    channel_mode: u8,
}

/// Finds the audio as getID3 does and returns its length, or getID3's error.
pub(super) fn length(bytes: &[u8]) -> Result<MpegLength, String> {
    let start = (id3v2_length(bytes) as usize).min(bytes.len());
    let end = audio_end(bytes);

    if end <= start {
        return Err(format!("Invalid $sync_seek_buffer_size at offset {start}"));
    }

    let buffer_end = (start + SYNC_SEEK_BUFFER).min(end);
    let mut attempts = 0;
    let mut at = start;

    loop {
        if at + 1 >= buffer_end {
            return Err("Could not find valid MPEG synch before end of file".into());
        }

        if bytes[at] == 0xFF && bytes[at + 1] > 0xE0 {
            attempts += 1;
            if attempts >= SYNC_SEEK_ATTEMPTS {
                return Err(format!(
                    "Could not find valid MPEG audio synch after scanning {attempts} candidate offsets"
                ));
            }

            if let Some(first) = header_at(bytes, at) {
                if first.bitrate == 0 && at == start {
                    return Ok(MpegLength::FromHeader);
                }

                let vbr_header = has_vbr_header(bytes, at, first);
                let cbr = !vbr_header && frames_follow(bytes, at, first, end, true);

                if cbr || frames_follow(bytes, at, first, end, false) {
                    if vbr_header {
                        return Ok(MpegLength::Computed(vbr_header_length(bytes, at, first, start, end)));
                    }

                    let bitrate = if cbr {
                        f64::from(first.bitrate)
                    } else {
                        mean_bitrate(bytes, at, end)
                    };
                    if bitrate <= 0.0 {
                        return Err("Corrupt MP3 file: framecounter == zero".into());
                    }

                    return Ok(MpegLength::Computed((end - at) as f64 * 8.0 / bitrate));
                }
            }
        }

        at += 1;
        if at >= end {
            return Err("could not find valid MPEG synch before end of file".into());
        }
    }
}

/// `MPEGaudioHeaderValid` and the checks `decodeMPEGaudioHeader` adds, with the frame length.
fn header_at(bytes: &[u8], at: usize) -> Option<Header> {
    let head = bytes.get(at..at + 4)?;

    if (u16::from_be_bytes([head[0], head[1]]) & 0xFFE0) != 0xFFE0 {
        return None;
    }
    let version = (head[1] & 0x18) >> 3; // 0: 2.5, 1: reserved, 2: 2, 3: 1
    let layer = match (head[1] & 0x06) >> 1 {
        3 => 1,
        2 => 2,
        1 => 3,
        _ => return None,
    };
    let bitrate_index = usize::from((head[2] & 0xF0) >> 4);
    let sample_rate_index = usize::from((head[2] & 0x0C) >> 2);
    let padding = (head[2] & 0x02) >> 1;
    let channel_mode = (head[3] & 0xC0) >> 6;

    if version == 1 || bitrate_index == 15 || sample_rate_index == 3 {
        return None;
    }

    let bitrate = bitrate(version, layer, bitrate_index);
    let sample_rate = [
        [11025, 12000, 8000],
        [0, 0, 0],
        [22050, 24000, 16000],
        [44100, 48000, 32000],
    ][usize::from(version)][sample_rate_index];

    // Bitrates Layer II doesn't allow for the channel mode.
    if layer == 2 && bitrate != 0 {
        let allowed = if channel_mode == 3 {
            bitrate <= 192_000
        } else {
            bitrate == 64_000 || bitrate >= 96_000
        };
        if !allowed {
            return None;
        }
    }

    let frame_length = if bitrate == 0 {
        0
    } else {
        let (coefficient, slot) = match (version, layer) {
            (3, 1) => (48, 4),
            (3, _) => (144, 1),
            (_, 1) => (24, 4),
            (_, 2) => (144, 1),
            _ => (72, 1),
        };
        let length = (coefficient * bitrate as usize / sample_rate) / slot * slot;
        length + if padding == 1 { slot } else { 0 }
    };

    Some(Header {
        bitrate,
        frame_length,
        version,
        layer,
        sample_rate: sample_rate as u32,
        channel_mode,
    })
}

fn bitrate(version: u8, layer: u8, index: usize) -> u32 {
    const V1: [[u32; 15]; 3] = [
        [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448],
        [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384],
        [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
    ];
    const V2_LAYER1: [u32; 15] = [0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256];
    const V2_LAYER23: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

    let kbps = match (version, layer) {
        (3, layer) => V1[usize::from(layer - 1)][index],
        (_, 1) => V2_LAYER1[index],
        _ => V2_LAYER23[index],
    };

    kbps * 1000
}

/// `XingVBRidOffset`: where a Xing or Info header sits in the frame.
fn xing_offset(header: Header) -> usize {
    match (header.version, header.channel_mode == 3) {
        (3, true) => 21,
        (3, false) => 36,
        (2, true) => 13,
        _ => 21,
    }
}

/// A Xing or Info header in the side-information slot, or a VBRI header at 36 bytes.
fn has_vbr_header(bytes: &[u8], at: usize, header: Header) -> bool {
    let tag = |offset: usize| bytes.get(at + offset..at + offset + 4);

    matches!(tag(xing_offset(header)), Some(b"Xing" | b"Info")) || tag(36) == Some(b"VBRI")
}

/// getID3's length of a file whose first frame (at `at`) holds a VBRI, Xing or Info header:
/// the audio after that frame × 8 ÷ the bitrate the header implies (`decodeMPEGaudioHeader` and
/// `getOnlyMPEGaudioInfo`'s playtime), in getID3's order of operations.
fn vbr_header_length(bytes: &[u8], at: usize, header: Header, start: usize, end: usize) -> f64 {
    let be32 = |offset: usize| {
        bytes
            .get(at + offset..at + offset + 4)
            .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    };
    let sample_rate = f64::from(header.sample_rate);
    let channels = if header.channel_mode == 3 { 1.0 } else { 2.0 };

    let mut bitrate = f64::from(header.bitrate);
    let mut frame_length = header.frame_length;
    let mut bitrate_mode = "vbr";
    let mut expected_bytes = 0_u32;
    let vbr_frames: Option<u32>;
    let mut vbr_bytes: Option<u32> = None;

    if bytes.get(at + 36..at + 40) == Some(b"VBRI") {
        vbr_bytes = Some(be32(46));
        vbr_frames = Some(be32(50));
        expected_bytes = be32(46);
    } else {
        let xing = xing_offset(header);
        let flags = be32(xing + 4);
        vbr_frames = (flags & 1 != 0).then(|| be32(xing + 8));
        if flags & 2 != 0 {
            vbr_bytes = Some(be32(xing + 12));
        }

        if let Some(frames) = vbr_frames.filter(|frames| *frames > 0) {
            let used = match vbr_bytes.filter(|bytes| *bytes > 0) {
                Some(bytes) => f64::from(bytes),
                None => (end - start) as f64,
            };
            let frame_length_float = used / f64::from(frames);
            bitrate = if header.layer == 1 {
                (frame_length_float / 4.0) * sample_rate * (2.0 / channels) / 12.0
            } else {
                frame_length_float * sample_rate * (2.0 / channels) / 144.0
            };
            frame_length = frame_length_float.floor() as usize;
        }

        if bytes.get(at + xing + 120..at + xing + 124) == Some(b"LAME")
            && lame_tag_version(bytes, at + xing + 120) >= 3090
        {
            // getID3's offsets assume the Xing header at 0x24, so they shift with it.
            let vbr_method = bytes.get(at + xing + 0xA5 - 0x24).map_or(0, |byte| byte & 0x0F);
            bitrate_mode = match vbr_method {
                0x01 | 0x08 => "cbr",
                0x02 | 0x09 => "abr",
                0x03..=0x06 => "vbr",
                0x00 => "unk",
                0x0F => "res",
                _ => "",
            };
            let audio_bytes = be32(xing + 0xB8 - 0x24);
            expected_bytes = if audio_bytes > 0 {
                audio_bytes
            } else {
                vbr_bytes.unwrap_or(0)
            };

            if vbr_method == 1 {
                bitrate = closest_standard_bitrate(f64::from(header.bitrate));
            }
        }
    }

    let mut end = end;
    let audio_bytes = end - at;
    if expected_bytes > 0 && expected_bytes as usize + 1 == audio_bytes {
        end -= 1;
    }

    if let Some(frames) = vbr_frames.filter(|frames| *frames > 0)
        && matches!(bitrate_mode, "vbr" | "abr")
    {
        let samples_per_frame = match (header.version, header.layer) {
            (3, 1) => 384.0,
            (0 | 2, 3) => 576.0,
            _ => 1152.0,
        };
        let vbr_bitrate = vbr_bytes.map_or(0.0, |bytes| {
            ((f64::from(bytes) / f64::from(frames)) * 8.0) * (sample_rate / samples_per_frame)
        });
        if vbr_bitrate > 0.0 {
            bitrate = vbr_bitrate;
        }
    }

    let header_frame = if vbr_frames.is_some() { frame_length } else { 0 };
    (end as f64 - at as f64 - header_frame as f64) * 8.0 / bitrate
}

/// The LAME version a Xing tag names, as getID3 compares it (major × 1000 + minor), or 0.
fn lame_tag_version(bytes: &[u8], at: usize) -> u32 {
    let long_version = bytes.get(at + 4..(at + 20).min(bytes.len())).unwrap_or_default();
    let numeric: Vec<u8> = long_version
        .iter()
        .copied()
        .take_while(|byte| byte.is_ascii_digit() || *byte == b'.' || byte.is_ascii_lowercase())
        .collect();
    if numeric.is_empty() {
        return 0;
    }
    let mut parts = numeric.split(|byte| *byte == b'.').map(|part| {
        // PHP's intval: the leading digits.
        part.iter()
            .take_while(|byte| byte.is_ascii_digit())
            .fold(0_u32, |value, digit| {
                value.saturating_mul(10).saturating_add(u32::from(digit - b'0'))
            })
    });
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);

    major.saturating_mul(1000).saturating_add(minor)
}

/// `ClosestStandardMP3Bitrate`.
fn closest_standard_bitrate(bitrate: f64) -> f64 {
    const STANDARD: [f64; 17] = [
        320000.0, 256000.0, 224000.0, 192000.0, 160000.0, 128000.0, 112000.0, 96000.0, 80000.0, 64000.0, 56000.0,
        48000.0, 40000.0, 32000.0, 24000.0, 16000.0, 8000.0,
    ];
    let rounded = (bitrate / 1000.0).round() * 1000.0;
    if rounded > STANDARD[0] {
        let digits = format!("{bitrate}").len() as i32;
        let scale = 10_f64.powi(digits - 2);
        return (bitrate / scale).round() * scale;
    }
    let mut closest = STANDARD[0];
    for standard in STANDARD {
        if rounded >= standard + (closest - standard) / 2.0 {
            break;
        }
        closest = standard;
    }

    closest
}

/// `RecursiveFrameScanning`: whether the next 50 frames are valid (and, as CBR, share the first
/// frame's bitrate), or the data ends first.
fn frames_follow(bytes: &[u8], at: usize, first: Header, end: usize, as_cbr: bool) -> bool {
    let mut next = if first.bitrate == 0 {
        at + 1
    } else {
        at + first.frame_length
    };

    for _ in 0..VALID_CHECK_FRAMES {
        if next + 4 >= end {
            return true;
        }

        match header_at(bytes, next) {
            Some(header) => {
                if as_cbr && header.bitrate != first.bitrate {
                    return false;
                }
                if header.frame_length == 0 {
                    return false;
                }
                next += header.frame_length;
            }
            None if first.frame_length > 0 && next + first.frame_length > end => return true,
            None => return false,
        }
    }

    true
}

/// The bitrate histogram's mean: every frame from the first until one isn't valid.
fn mean_bitrate(bytes: &[u8], mut at: usize, end: usize) -> f64 {
    let mut total = 0_u64;
    let mut frames = 0_u64;

    while at < end
        && let Some(header) = header_at(bytes, at)
    {
        if header.frame_length == 0 {
            at += 1;
        } else {
            total += u64::from(header.bitrate);
            frames += 1;
            at += header.frame_length;
        }
    }

    if frames == 0 { 0.0 } else { total as f64 / frames as f64 }
}
