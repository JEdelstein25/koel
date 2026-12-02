//! getID3's MPEG audio frame search and length (`module.audio.mp3.php`), which decide whether
//! koel accepts an MP3 and how long it is. getID3 accepts the first frame header whose next 50
//! frames are valid too, even in a file of random bytes, and for a file without a Xing, Info or
//! VBRI header takes the length as audio bytes × 8 ÷ bitrate: the frame bitrate when the first
//! 50 frames agree, otherwise the mean bitrate of every frame. lofty's length is used for files
//! with a Xing, Info or VBRI header, where both agree.

const VALID_CHECK_FRAMES: usize = 50;
const SYNC_SEEK_BUFFER: usize = 128 * 1024;
const SYNC_SEEK_ATTEMPTS: usize = 1000;

/// What getID3 finds in an MPEG audio file.
#[derive(Debug, PartialEq)]
pub(super) enum MpegLength {
    /// No VBR header: the length getID3 computes.
    Computed(f64),
    /// A Xing, Info or VBRI header (or a free-format first frame): use lofty's length.
    FromHeader,
}

#[derive(Clone, Copy)]
struct Header {
    /// 0 for a free-format frame.
    bitrate: u32,
    frame_length: usize,
    version: u8,
    channel_mode: u8,
}

/// Finds the audio as getID3 does and returns its length, or getID3's error.
pub(super) fn length(bytes: &[u8]) -> Result<MpegLength, String> {
    let start = id3v2_length(bytes);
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
                        return Ok(MpegLength::FromHeader);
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

/// The size of a leading ID3v2 tag, header and footer included.
fn id3v2_length(bytes: &[u8]) -> usize {
    if bytes.len() < 10 || &bytes[..3] != b"ID3" {
        return 0;
    }
    let size = bytes[6..10]
        .iter()
        .fold(0_usize, |size, byte| size << 7 | usize::from(byte & 0x7F));
    let footer = if bytes[5] & 0x10 != 0 { 10 } else { 0 };

    (10 + size + footer).min(bytes.len())
}

/// Where the audio ends: before a trailing ID3v1 tag and an APE tag.
fn audio_end(bytes: &[u8]) -> usize {
    let mut end = bytes.len();

    if end >= 128 && &bytes[end - 128..end - 125] == b"TAG" {
        end -= 128;
    }
    if end >= 32 && &bytes[end - 32..end - 24] == b"APETAGEX" {
        let footer = &bytes[end - 32..end];
        let size = u32::from_le_bytes([footer[12], footer[13], footer[14], footer[15]]) as usize;
        let flags = u32::from_le_bytes([footer[20], footer[21], footer[22], footer[23]]);
        let header = if flags & 0x8000_0000 != 0 { 32 } else { 0 };
        end = end.saturating_sub(size + header);
    }

    end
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

/// A Xing or Info header in the side-information slot, or a VBRI header at 36 bytes.
fn has_vbr_header(bytes: &[u8], at: usize, header: Header) -> bool {
    let xing_offset = match (header.version == 3, header.channel_mode == 3) {
        (true, true) => 21,
        (true, false) => 36,
        (false, true) => 13,
        (false, false) => 21,
    };
    let tag = |offset: usize| bytes.get(at + offset..at + offset + 4);

    matches!(tag(xing_offset), Some(b"Xing" | b"Info")) || tag(36) == Some(b"VBRI")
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
