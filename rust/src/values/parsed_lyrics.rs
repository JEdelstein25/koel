//! Port of `App\Values\ParsedLyrics`: raw lyrics split into plain or LRC-timed lines, for
//! Subsonic's `getLyricsBySongId` alone.

use std::sync::LazyLock;

use regex::Regex;

use crate::helpers::php;

/// One line: `start` in milliseconds when the lyrics are synced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LyricsLine {
    pub start: Option<i64>,
    pub value: String,
}

/// Parsed lyrics: synced when at least one line carried a timestamp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedLyrics {
    pub synced: bool,
    pub offset: i64,
    pub lines: Vec<LyricsLine>,
}

/// `\r\n`, `\r` or `\n`, which is how PHP splits the lines.
static LINE_BREAKS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\r\n|\r|\n").expect("the line break pattern is valid"));

/// `^\s*\[offset:\s*([+-]?\d+)\s*]\s*$`, the whole line an offset tag.
static OFFSET_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*\[offset:\s*([+-]?\d+)\s*]\s*$").expect("the offset pattern is valid"));

/// `^\s*((?:\[\d{1,2}:\d{2}(?:[.:]\d{1,3})?]\s*)+)(.*)$`: one or more timestamp tags, then the
/// line's text.
static TIMED_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*((?:\[\d{1,2}:\d{2}(?:[.:]\d{1,3})?]\s*)+)(.*)$").expect("the timed line pattern is valid")
});

/// `\[(\d{1,2}):(\d{2})(?:[.:](\d{1,3}))?]`, one timestamp tag.
static TIMESTAMP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[(\d{1,2}):(\d{2})(?:[.:](\d{1,3}))?]").expect("the timestamp pattern is valid"));

impl ParsedLyrics {
    /// `fromRawLyrics`: `[mm:ss.frac]` tags make a line synced, and one line may carry several
    /// tags, which become one entry each. Anything without a tag is a plain line. A non-empty
    /// `[offset:..]` tag shifts every line, as the `offset` field.
    #[must_use]
    pub fn from_raw(raw: &str) -> Self {
        let raw = php::trim(raw);
        if raw.is_empty() {
            return Self {
                synced: false,
                offset: 0,
                lines: Vec::new(),
            };
        }

        let mut offset = 0i64;
        let mut timed: Vec<(i64, String)> = Vec::new();
        let mut plain: Vec<LyricsLine> = Vec::new();

        for line in LINE_BREAKS.split(raw) {
            if let Some(offsets) = OFFSET_TAG.captures(line) {
                offset = php::intval(&offsets[1]);
                continue;
            }

            if let Some(line_parts) = TIMED_LINE.captures(line) {
                let text = php::trim(&line_parts[2]).to_owned();

                for tag in TIMESTAMP.captures_iter(&line_parts[1]) {
                    let mut start = php::intval(&tag[1]) * 60_000 + php::intval(&tag[2]) * 1000;
                    let fraction = tag.get(3).map_or("", |digits| digits.as_str());

                    if !fraction.is_empty() {
                        let seconds: f64 = format!("0.{fraction}").parse().expect("the fraction is a number");
                        // PHP's `round`, half away from zero.
                        start += (seconds * 1000.0).round() as i64;
                    }

                    timed.push((start, text.clone()));
                }

                continue;
            }

            plain.push(LyricsLine {
                start: None,
                value: line.to_owned(),
            });
        }

        if timed.is_empty() {
            return Self {
                synced: false,
                offset,
                lines: plain,
            };
        }

        timed.sort_by_key(|&(start, _)| start);

        Self {
            synced: true,
            offset,
            lines: timed
                .into_iter()
                .map(|(start, value)| LyricsLine {
                    start: Some(start),
                    value,
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started_lines(lines: &[(i64, &str)]) -> Vec<LyricsLine> {
        lines
            .iter()
            .map(|&(start, value)| LyricsLine {
                start: Some(start),
                value: value.to_owned(),
            })
            .collect()
    }

    fn plain_lines(values: &[&str]) -> Vec<LyricsLine> {
        values
            .iter()
            .map(|&value| LyricsLine {
                start: None,
                value: value.to_owned(),
            })
            .collect()
    }

    #[test]
    fn parses_plain_lyrics_as_unsynced() {
        let lyrics = ParsedLyrics::from_raw("Line one\nLine two\nLine three");

        assert!(!lyrics.synced);
        assert_eq!(lyrics.offset, 0);
        assert_eq!(lyrics.lines, plain_lines(&["Line one", "Line two", "Line three"]));
    }

    #[test]
    fn parses_lrc_lyrics_as_synced_with_millisecond_offsets() {
        let lyrics = ParsedLyrics::from_raw("[00:12.34]First line\n[01:05.06]Second line");

        assert!(lyrics.synced);
        assert_eq!(
            lyrics.lines,
            started_lines(&[(12_340, "First line"), (65_060, "Second line")])
        );
    }

    #[test]
    fn handles_missing_and_three_digit_fractions() {
        let lyrics = ParsedLyrics::from_raw("[00:30]No fraction\n[00:01.500]Millis");

        assert!(lyrics.synced);
        assert_eq!(
            lyrics.lines,
            started_lines(&[(1500, "Millis"), (30_000, "No fraction")])
        );
    }

    #[test]
    fn expands_repeated_timestamps_on_one_line_into_separate_entries() {
        let lyrics = ParsedLyrics::from_raw("[00:10.00][00:20.00][00:30.00]Chorus");

        assert!(lyrics.synced);
        assert_eq!(
            lyrics.lines,
            started_lines(&[(10_000, "Chorus"), (20_000, "Chorus"), (30_000, "Chorus")])
        );
    }

    #[test]
    fn extracts_offset_metadata_and_sorts_by_start() {
        let lyrics = ParsedLyrics::from_raw("[offset:-250]\n[00:10.00]Later\n[00:05.00]Earlier");

        assert!(lyrics.synced);
        assert_eq!(lyrics.offset, -250);
        assert_eq!(lyrics.lines, started_lines(&[(5000, "Earlier"), (10_000, "Later")]));
    }

    #[test]
    fn ignores_non_timestamp_tags_in_synced_lyrics() {
        let lyrics = ParsedLyrics::from_raw("[ar:Radiohead]\n[ti:Karma Police]\n[00:00.00]Karma police");

        assert!(lyrics.synced);
        assert_eq!(lyrics.lines, started_lines(&[(0, "Karma police")]));
    }

    #[test]
    fn empty_lyrics_yield_no_lines() {
        let lyrics = ParsedLyrics::from_raw("   ");

        assert!(!lyrics.synced);
        assert_eq!(lyrics.lines, Vec::new());
    }
}
