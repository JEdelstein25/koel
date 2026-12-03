//! getID3's `playtime_seconds` for the formats lofty reads, which lofty rounds to the millisecond,
//! and the MP4 mime type getID3 reports.
//! Each function reads the fields getID3's module for that format reads and divides them in the
//! same order, so the f64 is the one PHP stores. `None` when the file doesn't have what getID3
//! computes the length from; the caller then keeps lofty's length.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// getID3's `fread_buffer_size`: how far from the end it looks for an Ogg file's last page.
const FREAD_BUFFER_SIZE: u64 = 32768;

/// The file, where its audio starts (after an ID3v2 tag) and ends (before ID3v1 and APE tags),
/// as getID3's `avdataoffset` and `avdataend` are before the format module runs.
struct Audio {
    file: File,
    size: u64,
    start: u64,
    end: u64,
}

impl Audio {
    fn open(path: &Path) -> Option<Self> {
        let file = File::open(path).ok()?;
        let size = file.metadata().ok()?.len();
        let mut audio = Self {
            file,
            size,
            start: 0,
            end: size,
        };
        let head = audio.read(0, 10);
        audio.start = id3v2_length(&head).min(size);
        let tail_start = size.saturating_sub(160);
        let tail = audio.read(tail_start, 160);
        audio.end = tail_start + audio_end(&tail) as u64;

        Some(audio)
    }

    /// Up to `len` bytes at `offset`, fewer at the end of the file.
    fn read(&self, offset: u64, len: usize) -> Vec<u8> {
        let mut buffer = Vec::with_capacity(len);
        let mut file = &self.file;
        if file.seek(SeekFrom::Start(offset)).is_ok() {
            let _ = file.take(len as u64).read_to_end(&mut buffer);
        }
        buffer
    }
}

/// The size of a leading ID3v2 tag, header and footer included.
pub(super) fn id3v2_length(head: &[u8]) -> u64 {
    if head.len() < 10 || &head[..3] != b"ID3" {
        return 0;
    }
    let size = head[6..10]
        .iter()
        .fold(0_u64, |size, byte| size << 7 | u64::from(byte & 0x7F));
    let footer = if head[5] & 0x10 != 0 { 10 } else { 0 };

    10 + size + footer
}

/// Where the audio in `tail` (the end of the file) ends: before a trailing ID3v1 tag and an APE
/// tag.
pub(super) fn audio_end(tail: &[u8]) -> usize {
    let mut end = tail.len();

    if end >= 128 && &tail[end - 128..end - 125] == b"TAG" {
        end -= 128;
    }
    if end >= 32 && &tail[end - 32..end - 24] == b"APETAGEX" {
        let footer = &tail[end - 32..end];
        let size = u32::from_le_bytes([footer[12], footer[13], footer[14], footer[15]]) as usize;
        let flags = u32::from_le_bytes([footer[20], footer[21], footer[22], footer[23]]);
        let header = if flags & 0x8000_0000 != 0 { 32 } else { 0 };
        end = end.saturating_sub(size + header);
    }

    end
}

fn le16(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?)))
}

fn le32(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?)))
}

fn be32(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?)))
}

fn nonzero(value: f64) -> Option<f64> {
    (value.is_finite() && value > 0.0).then_some(value)
}

/// FLAC (`module.audio.flac.php`): STREAMINFO's total samples ÷ sample rate.
pub(super) fn flac(path: &Path) -> Option<f64> {
    let audio = Audio::open(path)?;
    let head = audio.read(audio.start, 4 + 4 + 18);
    if head.get(..4)? != b"fLaC" || head[4] & 0x7F != 0 {
        return None;
    }
    let info = &head[8..];
    let sample_rate = (u64::from(info[10]) << 12) | (u64::from(info[11]) << 4) | (u64::from(info[12]) >> 4);
    let samples = (u64::from(info[13] & 0x0F) << 32) | be32(info, 14)?;

    nonzero(samples as f64 / sample_rate as f64)
}

/// The Ogg codecs lofty reads.
#[derive(Clone, Copy)]
pub(super) enum OggCodec {
    Vorbis,
    Opus,
    Speex,
}

/// Ogg Vorbis, Opus and Speex (`module.audio.ogg.php`): the audio's bits ÷ its average bitrate,
/// which getID3 computes from the last page's granule position. Mathematically that's samples ÷
/// sample rate, but the f64 depends on where getID3 takes the audio to start (just after the
/// last comment) and end (where the last page starts).
pub(super) fn ogg(path: &Path, codec: OggCodec) -> Option<f64> {
    let audio = Audio::open(path)?;

    // The identification header on the first page gives the sample rate.
    let first = ogg_page(&audio, audio.start)?;
    let id = audio.read(first.body, 80);
    let sample_rate = match codec {
        OggCodec::Vorbis => le32(&id, 12)?,
        OggCodec::Opus => 48000,
        OggCodec::Speex => le32(&id, 36)?,
    };

    // The comment header starts the second page. getID3 counts the audio from the end of the last
    // comment (`ParseVorbisComments`), in its buffer's coordinates: the bytes it has read, with a
    // page header's length added for each further page it read before reaching that comment's
    // size, but not for the pages it reads for the comment itself.
    let second = ogg_page(&audio, first.next)?;
    let skip = match codec {
        OggCodec::Vorbis => 7,
        OggCodec::Opus => 8,
        OggCodec::Speex => 0,
    };
    let mut packet = audio.read(second.body, second.first_run as usize);
    let mut position = second.body + second.first_run;
    let mut headers = second.body - first.next;
    let read_page = |packet: &mut Vec<u8>, position: &mut u64, headers: &mut u64| -> bool {
        let Some(page) = ogg_page(&audio, *position).filter(|page| page.first_run > 0) else {
            return false;
        };
        *headers += page.body - *position;
        packet.extend(audio.read(page.body, page.first_run as usize));
        *position = page.body + page.first_run;
        true
    };
    let vendor = le32(&packet, skip)?;
    let mut offset = skip + 4 + vendor as usize;
    let count = le32(&packet, offset)?;
    offset += 4;
    let mut start = first.next + headers + offset as u64;
    'comments: for _ in 0..count.min(10000) {
        let data_offset = first.next + headers + offset as u64;
        if position < data_offset + 4 {
            read_page(&mut packet, &mut position, &mut headers);
        }
        let size = le32(&packet, offset)?;
        start = data_offset + size + 4;
        offset += 4;
        while packet.len().saturating_sub(offset) < size as usize {
            if size > audio.end || !read_page(&mut packet, &mut position, &mut headers) {
                break 'comments;
            }
        }
        offset += size as usize;
    }

    // The last page: getID3 searches the last 32 KiB before the end, backwards, for "OggS".
    let chunk_start = audio.end.saturating_sub(FREAD_BUFFER_SIZE);
    let mut chunk = audio.read(chunk_start, FREAD_BUFFER_SIZE as usize);
    chunk.reverse();
    let find = |from: usize| {
        chunk
            .get(from..)?
            .windows(4)
            .position(|window| window == b"SggO")
            .map(|position| position + from)
    };
    let mut position = find(0).filter(|position| *position > 0)?;
    if chunk.get(13..21) == Some(&[0xFF; 8][..]) {
        position = find(position + 1)?;
    }
    let end = audio.end.checked_sub(position as u64 + 4)?;
    let last = audio.read(end, 14);
    if last.get(..4)? != b"OggS" {
        return None;
    }
    let samples = u64::from_le_bytes(last.get(6..14)?.try_into().ok()?);
    if samples == 0 || samples > i64::MAX as u64 || end < start {
        return None;
    }

    let bits = ((end - start) * 8) as f64;
    let bitrate = bits * sample_rate as f64 / samples as f64;

    nonzero(bits / bitrate)
}

#[derive(Clone, Copy)]
struct OggPage {
    body: u64,
    /// `OggPageSegmentLength`: the segments up to the first shorter than 255 bytes.
    first_run: u64,
    next: u64,
}

fn ogg_page(audio: &Audio, at: u64) -> Option<OggPage> {
    let header = audio.read(at, 27 + 255);
    if header.get(..4)? != b"OggS" {
        return None;
    }
    let segments = usize::from(*header.get(26)?);
    let table = header.get(27..27 + segments)?;
    let length: u64 = table.iter().map(|byte| u64::from(*byte)).sum();
    let run = table
        .iter()
        .position(|byte| *byte < 255)
        .map_or(table.len(), |index| index + 1);
    let first_run = table[..run].iter().map(|byte| u64::from(*byte)).sum();
    let body = at + 27 + segments as u64;

    Some(OggPage {
        body,
        first_run,
        next: body + length,
    })
}

/// MP4 (`module.audio-video.quicktime.php`): the movie header's duration ÷ time scale, read as a
/// version 0 header whatever its version says.
pub(super) fn mp4(path: &Path) -> Option<f64> {
    let audio = Audio::open(path)?;
    let moov = find_atom(&audio, 0, audio.size, b"moov")?;
    let mvhd = find_atom(&audio, moov.0, moov.1, b"mvhd")?;
    let data = audio.read(mvhd.0, 20);
    let time_scale = be32(&data, 12)?;
    let duration = be32(&data, 16)?;
    if time_scale == 0 {
        return None;
    }

    nonzero(duration as f64 / time_scale as f64)
}

/// The data range of the first atom of this type among the atoms in `start..end`.
fn find_atom(audio: &Audio, start: u64, end: u64, name: &[u8; 4]) -> Option<(u64, u64)> {
    let mut at = start;
    while at + 8 <= end {
        let header = audio.read(at, 16);
        let mut size = be32(&header, 0)?;
        let mut data = at + 8;
        if size == 1 {
            size = u64::from_be_bytes(header.get(8..16)?.try_into().ok()?);
            data += 8;
        } else if size == 0 {
            size = end - at;
        }
        if size < data - at {
            return None;
        }
        if header.get(4..8)? == name {
            return Some((data, (at + size).min(end)));
        }
        at += size;
    }
    None
}

/// WAV (`module.audio-video.riff.php`): the first data chunk's bits ÷ the format's average bitrate.
pub(super) fn wav(path: &Path) -> Option<f64> {
    let audio = Audio::open(path)?;
    let mut at = audio.start + 12;
    let mut bitrate = None;
    while at + 8 <= audio.size {
        let header = audio.read(at, 8);
        let size = le32(&header, 4)?;
        match header.get(..4)? {
            b"fmt " => bitrate = Some(le32(&audio.read(at + 8, 16), 8)? * 8),
            b"data" => {
                let bitrate = bitrate.filter(|bitrate| *bitrate > 0)?;
                return nonzero((size * 8) as f64 / bitrate as f64);
            }
            _ => {}
        }
        at += 8 + size + (size & 1);
    }
    None
}

/// AIFF (`module.audio-video.riff.php`): COMM's sample frames ÷ its sample rate.
pub(super) fn aiff(path: &Path) -> Option<f64> {
    let audio = Audio::open(path)?;
    let mut at = audio.start + 12;
    while at + 8 <= audio.size {
        let header = audio.read(at, 8);
        let size = be32(&header, 4)?;
        if header.get(..4)? == b"COMM" {
            let comm = audio.read(at + 8, 18);
            let frames = be32(&comm, 2)?;
            let sample_rate = extended_float(comm.get(8..18)?);
            return nonzero(frames as f64 / sample_rate);
        }
        at += 8 + size + (size & 1);
    }
    None
}

/// An 80-bit IEEE 754 extended float, as AIFF stores sample rates.
fn extended_float(bytes: &[u8]) -> f64 {
    let sign = if bytes[0] & 0x80 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from(u16::from_be_bytes([bytes[0] & 0x7F, bytes[1]]));
    let mantissa = u64::from_be_bytes(bytes[2..10].try_into().unwrap_or_default());
    if exponent == 0 && mantissa == 0 {
        return 0.0;
    }

    sign * mantissa as f64 * 2_f64.powi(exponent - 16383 - 63)
}

/// Monkey's Audio (`module.audio.monkey.php`): samples ÷ sample rate, from the 74 header bytes
/// getID3 reads (so a 3.98+ header's sample rate keeps only its low 16 bits).
pub(super) fn ape(path: &Path) -> Option<f64> {
    let audio = Audio::open(path)?;
    let header = audio.read(audio.start, 74);
    if header.get(..4)? != b"MAC " {
        return None;
    }
    let version = le16(&header, 4)?;
    let (samples, sample_rate) = if version < 3980 {
        let compression = le16(&header, 6)?;
        let samples_per_frame = match version {
            3950.. => 73728 * 4,
            3900.. => 73728,
            3800.. if compression == 4000 => 73728,
            _ => 9216,
        };
        let frames = le32(&header, 24)? as i64;
        (
            (frames - 1) * samples_per_frame + le32(&header, 28)? as i64,
            le32(&header, 12)?,
        )
    } else {
        let frames = le32(&header, 64)? as i64;
        (
            (frames - 1) * le32(&header, 56)? as i64 + le32(&header, 60)? as i64,
            le16(&header, 72)?,
        )
    };
    if sample_rate == 0 {
        return None;
    }

    nonzero(samples as f64 / sample_rate as f64)
}

/// Musepack (`module.audio.mpc.php`): SV8's stream header samples ÷ frequency, or SV7's frames.
pub(super) fn musepack(path: &Path) -> Option<f64> {
    const FREQUENCIES: [u64; 4] = [44100, 48000, 37800, 32000];
    let audio = Audio::open(path)?;
    let header = audio.read(audio.start, 28);

    if header.starts_with(b"MPCK") {
        let mut at = audio.start + 4;
        while at < audio.end {
            let packet = audio.read(at, 64);
            let (size, size_length) = sv8_integer(packet.get(2..)?)?;
            if packet.get(..2)? == b"SH" {
                let mut offset = 2 + size_length + 4 + 1;
                let (samples, length) = sv8_integer(packet.get(offset..)?)?;
                offset += length;
                let (_, length) = sv8_integer(packet.get(offset..)?)?;
                offset += length;
                let data = u16::from_be_bytes(packet.get(offset..offset + 2)?.try_into().ok()?);
                let frequency = *FREQUENCIES.get(usize::from((data & 0xE000) >> 13))?;
                return nonzero(samples as f64 / frequency as f64);
            }
            if size == 0 {
                return None;
            }
            at += size;
        }
        None
    } else if header.starts_with(b"MP+") {
        if header[3] & 0x0F != 7 {
            return None;
        }
        let frames = le32(&header, 4)? as i64;
        let flags = le32(&header, 8)?;
        let frequency = FREQUENCIES[((flags & 0x0003_0000) >> 16) as usize];
        let last_frame = ((le32(&header, 20)? & 0x7FF0_0000) >> 20) as i64;
        let samples = ((frames - 1) * 1152 + last_frame) * 2;

        nonzero(samples as f64 / (2 * frequency) as f64)
    } else {
        None
    }
}

/// SV8's variable-length integer and how many bytes it takes (at most 9).
fn sv8_integer(bytes: &[u8]) -> Option<(u64, usize)> {
    let mut value = 0_u64;
    for (index, byte) in bytes.iter().take(9).enumerate() {
        value = (value << 7) | u64::from(byte & 0x7F);
        if byte & 0x80 == 0 {
            return Some((value, index + 1));
        }
    }
    None
}

/// WavPack (`module.audio.wavpack.php`): the first block's total samples ÷ the stored RIFF
/// header's sample rate (lofty's, which comes from the same file).
pub(super) fn wavpack(path: &Path, sample_rate: u32) -> Option<f64> {
    let audio = Audio::open(path)?;
    let header = audio.read(audio.start, 32);
    if header.get(..4)? != b"wvpk" || sample_rate == 0 {
        return None;
    }

    nonzero(le32(&header, 12)? as f64 / f64::from(sample_rate))
}

/// ADTS AAC (`module.audio.aac.php`): the frames counted to the end, scaled by how much of the
/// file they cover.
pub(super) fn adts(path: &Path) -> Option<f64> {
    const RATES: [u64; 12] = [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000,
    ];
    let audio = Audio::open(path)?;
    let mut at = audio.start;
    let mut frames = 0_u64;
    let mut sample_rate = 0;
    loop {
        let header = audio.read(at, 9);
        if header.len() != 9 || u16::from_be_bytes([header[0], header[1]]) >> 4 != 0x0FFF {
            return None;
        }
        let fields = be32(&header, 2)?;
        if frames == 0 {
            sample_rate = *RATES.get(((fields & 0x3C00_0000) >> 26) as usize)?;
        }
        let frame_length = (fields & 0x0003_FFE0) >> 5;
        if frame_length == 0 {
            return None;
        }
        at += frame_length;
        frames += 1;
        if frames >= 1_000_000 || at + 10 >= audio.end {
            break;
        }
    }

    nonzero((audio.end as f64 / at as f64) * ((frames * 1024) as f64 / sample_rate as f64))
}

/// ASF/WMA (`module.audio-video.asf.php`): the File Properties object's play duration (in 100 ns
/// units) minus its preroll (in ms).
pub(super) fn asf(path: &Path) -> Option<f64> {
    const HEADER: [u8; 16] = *b"\x30\x26\xB2\x75\x8E\x66\xCF\x11\xA6\xD9\x00\xAA\x00\x62\xCE\x6C";
    const FILE_PROPERTIES: [u8; 16] = *b"\xA1\xDC\xAB\x8C\x47\xA9\xCF\x11\x8E\xE4\x00\xC0\x0C\x20\x53\x65";
    let audio = Audio::open(path)?;
    let header = audio.read(audio.start, 30);
    if header.get(..16)? != HEADER {
        return None;
    }
    let objects = le32(&header, 24)?;
    let mut at = audio.start + 30;
    for _ in 0..objects {
        let object = audio.read(at, 88);
        let size = u64::from_le_bytes(object.get(16..24)?.try_into().ok()?);
        if object.get(..16)? == FILE_PROPERTIES {
            let play_duration = u64::from_le_bytes(object.get(64..72)?.try_into().ok()?);
            let preroll = u64::from_le_bytes(object.get(80..88)?.try_into().ok()?);
            return nonzero((play_duration as f64 / 10_000_000.0) - (preroll as f64 / 1000.0));
        }
        if size < 24 {
            return None;
        }
        at += size;
    }
    None
}

/// Sun AU (`module.audio.au.php`): the data size ÷ (sample rate × channels × bits per sample ÷ 8).
pub(super) fn au(path: &Path) -> Option<f64> {
    let audio = Audio::open(path)?;
    let header = audio.read(audio.start, 24);
    if header.get(..4)? != b".snd" {
        return None;
    }
    let bits: u64 = match be32(&header, 12)? {
        1 | 2 | 11 | 27 => 8,
        3 | 12 | 18 | 19 | 20 => 16,
        4 | 13 => 24,
        5 | 6 | 14 => 32,
        7 => 64,
        23 => 4,
        25 => 3,
        26 => 5,
        _ => return None,
    };
    let bitrate = be32(&header, 16)? * be32(&header, 20)? * bits;

    nonzero(be32(&header, 8)? as f64 / (bitrate as f64 / 8.0))
}

/// True Audio (`module.audio.tta.php`): samples ÷ sample rate, at the offsets of each header
/// version.
pub(super) fn tta(path: &Path) -> Option<f64> {
    let audio = Audio::open(path)?;
    let header = audio.read(audio.start, 26);
    if header.get(..3)? != b"TTA" {
        return None;
    }
    let (samples, sample_rate) = match header.get(3)? {
        1..=3 => (le32(&header, 12)?, le32(&header, 8)?),
        b'2' => (le32(&header, 16)?, le32(&header, 12)?),
        b'1' => (le32(&header, 14)?, le32(&header, 10)?),
        _ => return None,
    };

    nonzero(samples as f64 / sample_rate as f64)
}

/// Matroska and WebM (`module.audio-video.matroska.php`): the segment info's duration × (its
/// timecode scale ÷ 10⁹).
pub(super) fn matroska(path: &Path) -> Option<f64> {
    const SEGMENT: u64 = 0x1853_8067;
    const INFO: u64 = 0x1549_A966;
    const TIMECODE_SCALE: u64 = 0x2A_D7B1;
    const DURATION: u64 = 0x4489;
    let audio = Audio::open(path)?;

    let (segment, segment_end) = ebml_child(&audio, audio.start, audio.size, SEGMENT)?;
    let (info, info_end) = ebml_child(&audio, segment, segment_end, INFO)?;
    let mut scale = 1_000_000_u64;
    let mut duration = None;
    let mut at = info;
    while at < info_end {
        let (id, data, size) = ebml_element(&audio, at, info_end)?;
        let bytes = audio.read(data, size.min(8) as usize);
        match id {
            TIMECODE_SCALE => scale = bytes.iter().fold(0, |value, byte| value << 8 | u64::from(*byte)),
            DURATION => {
                duration = match bytes.len() {
                    4 => Some(f64::from(f32::from_be_bytes(bytes[..4].try_into().ok()?))),
                    8 => Some(f64::from_be_bytes(bytes[..8].try_into().ok()?)),
                    _ => None,
                }
            }
            _ => {}
        }
        at = data + size;
    }

    nonzero(duration? * (scale as f64 / 1_000_000_000.0))
}

/// The data range of the first element with this ID among the elements in `start..end`.
fn ebml_child(audio: &Audio, start: u64, end: u64, wanted: u64) -> Option<(u64, u64)> {
    let mut at = start;
    while at < end {
        let (id, data, size) = ebml_element(audio, at, end)?;
        if id == wanted {
            return Some((data, (data + size).min(end)));
        }
        at = data + size;
    }
    None
}

/// An element's ID, where its data starts, and its size (to `end` when unknown).
fn ebml_element(audio: &Audio, at: u64, end: u64) -> Option<(u64, u64, u64)> {
    let bytes = audio.read(at, 12);
    let id_length = bytes.first()?.leading_zeros() as usize + 1;
    if id_length > 4 {
        return None;
    }
    let id = bytes
        .get(..id_length)?
        .iter()
        .fold(0, |value, byte| value << 8 | u64::from(*byte));
    let size_bytes = bytes.get(id_length..)?;
    let size_length = size_bytes.first()?.leading_zeros() as usize + 1;
    if size_length > 8 {
        return None;
    }
    let mut size = u64::from(size_bytes[0]) & (0xFF >> size_length);
    let mut unknown = size == (0xFF >> size_length);
    for byte in size_bytes.get(1..size_length)? {
        size = size << 8 | u64::from(*byte);
        unknown &= *byte == 0xFF;
    }
    let data = at + (id_length + size_length) as u64;
    if unknown {
        size = end.saturating_sub(data);
    }

    Some((id, data, size))
}

/// MP4's mime type as getID3's quicktime module reports it: `audio/mp4` when a sample description
/// is `mp4a` (AAC) and no enabled track has a width, `video/mp4` when one has, and its default,
/// `video/quicktime`, for anything else, such as ALAC.
pub(super) fn mp4_mime(path: &Path) -> Option<&'static str> {
    let audio = Audio::open(path)?;
    let (moov, moov_end) = find_atom(&audio, 0, audio.size, b"moov")?;
    let mut aac = false;
    let mut width = 0;
    for (trak, trak_end) in atoms(&audio, moov, moov_end, b"trak") {
        if let Some((tkhd, _)) = find_atom(&audio, trak, trak_end, b"tkhd") {
            let data = audio.read(tkhd, 80);
            if be32(&data, 0).is_some_and(|flags| flags & 1 != 0) {
                width = width.max(be32(&data, 76).unwrap_or(0));
            }
        }
        let stsd = [b"mdia", b"minf", b"stbl", b"stsd"]
            .iter()
            .try_fold((trak, trak_end), |(start, end), name| {
                find_atom(&audio, start, end, name)
            });
        if let Some((stsd, stsd_end)) = stsd {
            let mut at = stsd + 8;
            for _ in 0..be32(&audio.read(stsd, 8), 4).unwrap_or(0) {
                let entry = audio.read(at, 8);
                let (Some(size), Some(format)) = (be32(&entry, 0), entry.get(4..8)) else {
                    break;
                };
                aac |= format.eq_ignore_ascii_case(b"mp4a");
                if size < 8 || at + size > stsd_end {
                    break;
                }
                at += size;
            }
        }
    }

    Some(match (aac, width) {
        (true, 0) => "audio/mp4",
        (true, _) => "video/mp4",
        _ => "video/quicktime",
    })
}

/// The data ranges of every atom of this type among the atoms in `start..end`.
fn atoms(audio: &Audio, start: u64, end: u64, name: &[u8; 4]) -> Vec<(u64, u64)> {
    let mut found = Vec::new();
    let mut at = start;
    while let Some((data, data_end)) = find_atom(audio, at, end, name) {
        found.push((data, data_end));
        at = data_end;
    }
    found
}
