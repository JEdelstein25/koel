//! PHP's parsing of the dates podcast feeds carry, as timelib (PHP's date library) does it:
//! `DateTime::createFromFormat(DATE_RFC2822, ..)`, which poddle reads an episode's `pubDate`
//! with, and `Carbon::parse`, which koel reads a channel's `pubDate` and `lastBuildDate` with.
//! `rust/tests/fixtures/podcast/expected/dates.json` holds what PHP makes of a list of feed dates.

use laravel::time::civil::{Date, DateTime};
use laravel::time::tz::{Offset, TimeZone};
use laravel::time::{Timestamp, ToSpan};

use super::timezone_abbreviations::TIMEZONE_ABBREVIATIONS;

/// A date PHP parsed: its wall-clock time and the UTC offset it was given with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhpDateTime {
    local: DateTime,
    offset: Offset,
}

impl PhpDateTime {
    pub fn timestamp(&self) -> Timestamp {
        self.offset
            .to_timestamp(self.local)
            .expect("resolve only makes dates with an instant")
    }

    /// `format(DATE_RFC2822)`, which is `D, d M Y H:i:s O`: `Tue, 08 Jan 2019 01:15:00 +0000`.
    pub fn to_rfc2822(&self) -> String {
        let seconds = self.offset.seconds();
        let sign = if seconds < 0 { '-' } else { '+' };
        let year = self.local.year();

        format!(
            "{}, {:02} {} {}{:04} {:02}:{:02}:{:02} {sign}{:02}{:02}",
            self.local.strftime("%a"),
            self.local.day(),
            self.local.strftime("%b"),
            if year < 0 { "-" } else { "" },
            year.unsigned_abs(),
            self.local.hour(),
            self.local.minute(),
            self.local.second(),
            seconds.unsigned_abs() / 3600,
            seconds.unsigned_abs() % 3600 / 60,
        )
    }

    /// `format('c')`, which is `Y-m-d\TH:i:sP`: `2019-01-08T01:15:00+00:00`.
    pub fn to_iso8601(&self) -> String {
        let seconds = self.offset.seconds();
        let sign = if seconds < 0 { '-' } else { '+' };
        let year = self.local.year();

        format!(
            "{}{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{sign}{:02}:{:02}",
            if year < 0 { "-" } else { "" },
            year.unsigned_abs(),
            self.local.month(),
            self.local.day(),
            self.local.hour(),
            self.local.minute(),
            self.local.second(),
            seconds.unsigned_abs() / 3600,
            seconds.unsigned_abs() % 3600 / 60,
        )
    }
}

/// `DateTime::createFromFormat(DATE_RFC2822, $input)`, or `None` where PHP returns `false`.
///
/// timelib reads the format `D, d M Y H:i:s O` one character at a time: a weekday name (any word
/// of its relative-unit table, which also has `sec` and `week`), a literal comma, any spaces, a
/// day of one or two digits, a month name or Roman numeral, a year of up to four digits, an hour
/// of one or two digits, then minutes and seconds of exactly two, and a zone (an offset, an
/// abbreviation or a zone identifier), with nothing after it. Days and times out of range roll
/// over, then the date moves forward to the named weekday.
pub fn create_from_rfc2822(input: &str) -> Option<PhpDateTime> {
    let mut cursor = Cursor::new(input);

    let weekday = cursor.relative_weekday()?;
    cursor.literal(b',')?;
    cursor.eat_spaces();
    let day = cursor.number(2)?.0;
    cursor.eat_spaces();
    let month = cursor.month()?;
    cursor.eat_spaces();
    let year = cursor.number(4)?.0;
    cursor.eat_spaces();
    let hour = cursor.number(2)?.0;
    cursor.literal(b':')?;
    let minute = cursor.exact_number(2)?;
    cursor.literal(b':')?;
    let second = cursor.exact_number(2)?;
    cursor.eat_spaces();
    let zone = cursor.zone(true)??;
    if !cursor.done() {
        return None;
    }

    let local = roll_over(year, month, day, (hour, minute, second))?;

    resolve(on_weekday(local, Some(weekday))?, zone)
}

/// `Carbon::parse($input)` with koel's UTC default timezone, as the instant it names, for the
/// forms a feed date takes: an RFC 2822 date with or without the weekday, seconds or zone,
/// ISO 8601 (`2026-12-02T10:00:00Z`), `YYYY/MM/DD`, `MM/DD/YYYY`, `December 2, 2026`,
/// `2 December 2026`, 12-hour times, and `@<unix time>`. Like timelib it skips spaces, commas and
/// dots between parts, rejects days past 31 and times out of range (but rolls 31 February over),
/// moves the date forward to a weekday name, and ignores a second zone. `None` where PHP throws,
/// and for what this doesn't read, such as relative dates (`next monday`) or a time without a
/// date, which PHP takes as today.
pub fn parse(input: &str) -> Option<Timestamp> {
    let mut cursor = Cursor::new(input);
    cursor.skip_separators();

    if cursor.peek() == Some(b'@') {
        cursor.p += 1;
        let negative = cursor.peek() == Some(b'-');
        cursor.p += usize::from(negative);
        let (seconds, _) = cursor.number(19)?;
        cursor.skip_separators();
        return cursor
            .done()
            .then(|| Timestamp::from_second(if negative { -seconds } else { seconds }).ok())
            .flatten();
    }

    let weekday = cursor.weekday_name();
    cursor.skip_separators();
    let (year, month, day) = cursor.textual_or_numeric_date()?;

    let mut time = (0, 0, 0);
    let before_time = cursor.p;
    cursor.skip_separators();
    if matches!(cursor.peek(), Some(b'T' | b't')) && cursor.at(1).is_ascii_digit() {
        cursor.p += 1;
    }
    match cursor.time() {
        Some(parsed) => time = parsed,
        None => cursor.p = before_time,
    }

    let mut zone = None;
    for nth in 0..2 {
        cursor.skip_separators();
        if cursor.done() {
            break;
        }
        // timelib warns about a second zone and ignores it, without looking it up.
        let parsed = cursor.strtotime_zone(nth == 0)?;
        if nth == 0 {
            zone = Some(parsed);
        }
    }
    cursor.skip_separators();
    if !cursor.done() {
        return None;
    }

    let local = on_weekday(roll_over(year, month, day, time)?, weekday)?;
    let zone = zone.flatten().unwrap_or(Zone::Fixed(0));

    resolve(local, zone).map(|date| date.timestamp())
}

/// The date and time timelib normalizes the fields to: days past the month's end and times past
/// 23:59:59 carry over.
fn roll_over(year: i64, month: i64, day: i64, (hour, minute, second): (i64, i64, i64)) -> Option<DateTime> {
    Date::new(i16::try_from(year).ok()?, i8::try_from(month).ok()?, 1)
        .ok()?
        .to_datetime(laravel::time::civil::Time::midnight())
        .checked_add((day - 1).days())
        .ok()?
        // A span has one sign, so the time (never negative) goes on separately from the days.
        .checked_add(hour.hours().minutes(minute).seconds(second))
        .ok()
}

/// timelib's relative weekday with behavior 1: forward to the next such day, or the same day.
/// The number is the word's multiplier in timelib's table (0 is Sunday, 7 a week).
fn on_weekday(local: DateTime, weekday: Option<i64>) -> Option<DateTime> {
    let Some(weekday) = weekday else {
        return Some(local);
    };
    let mut ahead = weekday - i64::from(local.weekday().to_sunday_zero_offset());
    if ahead < 0 {
        ahead += 7;
    }

    local.checked_add(ahead.days()).ok()
}

/// The date in its zone, or `None` past the instants jiff represents (around the year 9999).
fn resolve(local: DateTime, zone: Zone) -> Option<PhpDateTime> {
    let date = match zone {
        Zone::Fixed(seconds) => PhpDateTime {
            local,
            offset: Offset::from_seconds(seconds).ok()?,
        },
        Zone::Named(time_zone) => {
            let zoned = time_zone.to_ambiguous_zoned_datetime(local).compatible().ok()?;

            PhpDateTime {
                local: zoned.datetime(),
                offset: zoned.offset(),
            }
        }
    };
    date.offset.to_timestamp(date.local).ok()?;

    Some(date)
}

enum Zone {
    /// An offset or abbreviation, in seconds east of UTC.
    Fixed(i32),
    Named(TimeZone),
}

/// timelib's relative units, which a `D` or `l` in a format reads as a weekday: the multiplier is
/// the weekday (0 is Sunday). `weekday` is `TIMELIB_SPECIAL_WEEKDAY`, 1.
const RELATIVE_UNITS: &[(&str, i64)] = &[
    ("ms", 1000),
    ("msec", 1000),
    ("msecs", 1000),
    ("millisecond", 1000),
    ("milliseconds", 1000),
    ("µs", 1),
    ("usec", 1),
    ("usecs", 1),
    ("µsec", 1),
    ("µsecs", 1),
    ("microsecond", 1),
    ("microseconds", 1),
    ("sec", 1),
    ("secs", 1),
    ("second", 1),
    ("seconds", 1),
    ("min", 1),
    ("mins", 1),
    ("minute", 1),
    ("minutes", 1),
    ("hour", 1),
    ("hours", 1),
    ("day", 1),
    ("days", 1),
    ("week", 7),
    ("weeks", 7),
    ("fortnight", 14),
    ("fortnights", 14),
    ("forthnight", 14),
    ("forthnights", 14),
    ("month", 1),
    ("months", 1),
    ("year", 1),
    ("years", 1),
    ("mondays", 1),
    ("monday", 1),
    ("mon", 1),
    ("tuesdays", 2),
    ("tuesday", 2),
    ("tue", 2),
    ("wednesdays", 3),
    ("wednesday", 3),
    ("wed", 3),
    ("thursdays", 4),
    ("thursday", 4),
    ("thu", 4),
    ("fridays", 5),
    ("friday", 5),
    ("fri", 5),
    ("saturdays", 6),
    ("saturday", 6),
    ("sat", 6),
    ("sundays", 0),
    ("sunday", 0),
    ("sun", 0),
    ("weekday", 1),
    ("weekdays", 1),
];

/// The part of [`RELATIVE_UNITS`] strtotime reads as a weekday name.
const WEEKDAY_NAMES: std::ops::Range<usize> = 34..57;

const MONTHS: &[(&str, i64)] = &[
    ("jan", 1),
    ("feb", 2),
    ("mar", 3),
    ("apr", 4),
    ("may", 5),
    ("jun", 6),
    ("jul", 7),
    ("aug", 8),
    ("sep", 9),
    ("sept", 9),
    ("oct", 10),
    ("nov", 11),
    ("dec", 12),
    ("i", 1),
    ("ii", 2),
    ("iii", 3),
    ("iv", 4),
    ("v", 5),
    ("vi", 6),
    ("vii", 7),
    ("viii", 8),
    ("ix", 9),
    ("x", 10),
    ("xi", 11),
    ("xii", 12),
    ("january", 1),
    ("february", 2),
    ("march", 3),
    ("april", 4),
    ("june", 6),
    ("july", 7),
    ("august", 8),
    ("september", 9),
    ("october", 10),
    ("november", 11),
    ("december", 12),
];

fn lookup(table: &[(&str, i64)], word: &[u8]) -> Option<i64> {
    let word = word.to_ascii_lowercase();

    table
        .iter()
        .find(|(name, _)| name.as_bytes() == word.as_slice())
        .map(|(_, value)| *value)
}

/// `timelib_lookup_abbr`: a name shorter than six characters in timelib's table, case-insensitively.
fn abbreviation(word: &[u8]) -> Option<i32> {
    if word.len() >= 6 {
        return None;
    }
    let word = std::str::from_utf8(word).ok()?.to_ascii_lowercase();
    if word == "utc" || word == "gmt" {
        return Some(0);
    }

    TIMEZONE_ABBREVIATIONS
        .iter()
        .find(|(name, _)| *name == word)
        .map(|(_, offset)| *offset)
}

/// PHP's `strtol` of the digits at the start, which is 0 when there are none.
fn strtol(digits: &[u8]) -> i64 {
    digits
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .fold(0i64, |number, digit| {
            number.saturating_mul(10).saturating_add(i64::from(digit - b'0'))
        })
}

struct Cursor<'a> {
    s: &'a [u8],
    p: usize,
}

impl<'a> Cursor<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            s: input.as_bytes(),
            p: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.p).copied()
    }

    /// The byte `offset` past the cursor, NUL past the end as in C.
    fn at(&self, offset: usize) -> u8 {
        self.s.get(self.p + offset).copied().unwrap_or(0)
    }

    fn done(&self) -> bool {
        self.p >= self.s.len()
    }

    fn take_while(&mut self, accept: impl Fn(u8) -> bool) -> &'a [u8] {
        let start = self.p;
        while self.peek().is_some_and(&accept) {
            self.p += 1;
        }

        &self.s[start..self.p]
    }

    fn literal(&mut self, byte: u8) -> Option<()> {
        (self.peek() == Some(byte)).then(|| self.p += 1)
    }

    /// `timelib_eat_spaces`: spaces, tabs, no-break spaces and narrow no-break spaces.
    fn eat_spaces(&mut self) {
        loop {
            if matches!(self.peek(), Some(b' ' | b'\t')) {
                self.p += 1;
            } else if self.s[self.p..].starts_with("\u{202f}".as_bytes()) {
                self.p += 3;
            } else if self.s[self.p..].starts_with("\u{a0}".as_bytes()) {
                self.p += 2;
            } else {
                break;
            }
        }
    }

    /// What strtotime's scanner skips between tokens: whitespace, newlines, commas and dots.
    fn skip_separators(&mut self) {
        loop {
            self.eat_spaces();
            if matches!(self.peek(), Some(b',' | b'.' | b'\n')) {
                self.p += 1;
            } else {
                break;
            }
        }
    }

    /// Up to `max` digits, which must start at the cursor, with how many there were.
    fn number(&mut self, max: usize) -> Option<(i64, usize)> {
        let start = self.p;
        while self.p - start < max && self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.p += 1;
        }
        let digits = &self.s[start..self.p];

        (!digits.is_empty()).then(|| (strtol(digits), digits.len()))
    }

    fn exact_number(&mut self, length: usize) -> Option<i64> {
        match self.number(length)? {
            (number, read) if read == length => Some(number),
            _ => None,
        }
    }

    /// `timelib_lookup_relunit`: a word up to a separator, looked up among the relative units.
    fn relative_weekday(&mut self) -> Option<i64> {
        let word = self.take_while(|byte| !b" ,\t;:/.-()".contains(&byte));

        lookup(RELATIVE_UNITS, word)
    }

    /// A weekday name strtotime reads, which moves the date forward to that day.
    fn weekday_name(&mut self) -> Option<i64> {
        let start = self.p;
        let word = self.take_while(|byte| byte.is_ascii_alphabetic());
        let weekday = lookup(&RELATIVE_UNITS[WEEKDAY_NAMES], word);
        if weekday.is_none() {
            self.p = start;
        }

        weekday
    }

    /// `timelib_lookup_month`: a run of ASCII letters naming a month.
    fn month(&mut self) -> Option<i64> {
        let word = self.take_while(|byte| byte.is_ascii_alphabetic());

        lookup(MONTHS, word)
    }

    /// `timelib_parse_zone`. Its abbreviation and identifier lookups apply only when `look_up`.
    fn zone(&mut self, look_up: bool) -> Option<Option<Zone>> {
        let mut parentheses = 0;
        while let Some(byte @ (b' ' | b'\t' | b'(')) = self.peek() {
            parentheses += usize::from(byte == b'(');
            self.p += 1;
        }
        if self.s[self.p..].starts_with(b"GMT") && matches!(self.at(3), b'+' | b'-') {
            self.p += 3;
        }

        let zone = match self.peek() {
            Some(sign @ (b'+' | b'-')) => {
                self.p += 1;
                let seconds = self.tz_correction()?;
                Zone::Fixed(if sign == b'-' { -seconds } else { seconds })
            }
            _ => {
                let word = self.take_while(|byte| byte.is_ascii_alphanumeric() || b"/_-+".contains(&byte));
                if !look_up {
                    Zone::Fixed(0)
                } else {
                    match abbreviation(word) {
                        Some(offset) => Zone::Fixed(offset),
                        None => {
                            let name = std::str::from_utf8(word).ok()?;
                            Zone::Named(TimeZone::get(name).ok()?)
                        }
                    }
                }
            }
        };

        while parentheses > 0 && self.peek() == Some(b')') {
            self.p += 1;
            parentheses -= 1;
        }

        Some(look_up.then_some(zone))
    }

    /// `timelib_parse_tz_cor`: the digits and colons after the sign of an offset, in seconds.
    fn tz_correction(&mut self) -> Option<i32> {
        let s = self.take_while(|byte| byte.is_ascii_digit() || byte == b':');
        let hours = |digits: &[u8]| strtol(digits) * 3600;
        let seconds = match s.len() {
            1 | 2 => hours(s),
            3 | 4 if s[1] == b':' => hours(s) + strtol(&s[2..]) * 60,
            3 | 4 if s[2] == b':' => hours(s) + strtol(&s[3..]) * 60,
            3 | 4 => {
                let number = strtol(s);
                number / 100 * 3600 + number % 100 * 60
            }
            5 if s[2] == b':' => hours(s) + strtol(&s[3..]) * 60,
            6 => {
                let number = strtol(s);
                number / 10000 * 3600 + number / 100 % 100 * 60 + number % 100
            }
            8 if s[2] == b':' && s[5] == b':' => hours(s) + strtol(&s[3..]) * 60 + strtol(&s[6..]),
            _ => return None,
        };

        i32::try_from(seconds).ok()
    }

    /// A zone as strtotime's scanner reads it: `GMT+hh:mm` or an offset, an abbreviation of up to
    /// six letters in optional parentheses, or a capitalized zone identifier.
    fn strtotime_zone(&mut self, look_up: bool) -> Option<Option<Zone>> {
        let start = self.p;
        if self.s[self.p..].starts_with(b"GMT") && matches!(self.at(3), b'+' | b'-')
            || matches!(self.peek(), Some(b'+' | b'-'))
        {
            return self.zone(look_up);
        }

        let identifier = self.identifier_length();
        if identifier > 0 {
            let name = std::str::from_utf8(&self.s[start..start + identifier]).ok()?;
            self.p += identifier;
            return Some(if look_up {
                Some(Zone::Named(TimeZone::get(name).ok()?))
            } else {
                None
            });
        }

        let open = self.literal(b'(').is_some();
        let word = self.take_while(|byte| byte.is_ascii_alphabetic());
        if word.is_empty() || word.len() > 6 {
            return None;
        }
        if open || self.peek() == Some(b')') {
            self.literal(b')');
        }
        if !look_up {
            return Some(None);
        }

        let zone = match abbreviation(word) {
            Some(offset) => Zone::Fixed(offset),
            None => Zone::Named(TimeZone::get(std::str::from_utf8(word).ok()?).ok()?),
        };

        Some(Some(zone))
    }

    /// The length of `[A-Z][a-z]+([_/-][A-Za-z]+)+` at the cursor, or 0.
    fn identifier_length(&self) -> usize {
        let s = &self.s[self.p..];
        if !s.first().is_some_and(u8::is_ascii_uppercase) {
            return 0;
        }
        let mut end = 1 + s[1..].iter().take_while(|byte| byte.is_ascii_lowercase()).count();
        if end == 1 {
            return 0;
        }
        let mut parts = 0;
        while s.get(end).is_some_and(|byte| b"_/-".contains(byte)) {
            let letters = s[end + 1..]
                .iter()
                .take_while(|byte| byte.is_ascii_alphabetic())
                .count();
            if letters == 0 {
                break;
            }
            end += 1 + letters;
            parts += 1;
        }

        if parts > 0 { end } else { 0 }
    }

    /// A year of up to four digits, with timelib's two-digit year window.
    fn year(&mut self) -> Option<i64> {
        let (year, length) = self.number(4)?;
        if self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            return None;
        }

        Some(match year {
            year if length >= 4 || year >= 100 => year,
            year if year < 70 => year + 2000,
            year => year + 1900,
        })
    }

    /// A day of the month, 0 to 31, of one or two digits.
    fn day(&mut self) -> Option<i64> {
        let (day, _) = self.number(2)?;

        (day <= 31 && !self.peek().is_some_and(|byte| byte.is_ascii_digit())).then_some(day)
    }

    /// A month of one or two digits, 1 to 12.
    fn numeric_month(&mut self) -> Option<i64> {
        let (month, _) = self.number(2)?;

        (1..=12).contains(&month).then_some(month)
    }

    fn textual_or_numeric_date(&mut self) -> Option<(i64, i64, i64)> {
        let start = self.p;

        // YYYY-MM-DD and YYYY/MM/DD.
        if let Some((year, 4)) = self.number(4)
            && let Some(separator @ (b'-' | b'/')) = self.peek()
        {
            self.p += 1;
            let month = self.numeric_month()?;
            self.literal(separator)?;
            return Some((year, month, self.day()?));
        }
        self.p = start;

        // MM/DD/YYYY.
        if let Some((month, _)) = self.number(2)
            && self.literal(b'/').is_some()
        {
            if !(1..=12).contains(&month) {
                return None;
            }
            let day = self.day()?;
            self.literal(b'/')?;
            return Some((self.year()?, month, day));
        }
        self.p = start;

        let gap = |cursor: &mut Self| {
            cursor.eat_spaces();
            while matches!(cursor.peek(), Some(b'.' | b'-')) {
                cursor.p += 1;
                cursor.eat_spaces();
            }
        };

        // 2 December 2026.
        if let Some(day) = self.day() {
            gap(self);
            let month = self.month()?;
            gap(self);
            return Some((self.year()?, month, day));
        }
        self.p = start;

        // December 2, 2026 (with st, nd, rd or th after the day).
        let month = self.month()?;
        gap(self);
        let day = self.day()?;
        self.take_while(|byte| b",.stndrh\t ".contains(&byte));

        Some((self.year()?, month, day))
    }

    /// `HH:MM[:SS[.frac]]` (or with dots), with an optional `am` or `pm`, in range.
    fn time(&mut self) -> Option<(i64, i64, i64)> {
        let (mut hour, _) = self.number(2)?;
        if !matches!(self.peek(), Some(b':' | b'.')) {
            return None;
        }
        self.p += 1;
        let (minute, _) = self.number(2)?;
        let mut second = 0;
        if matches!(self.peek(), Some(b':' | b'.')) && self.at(1).is_ascii_digit() {
            self.p += 1;
            second = self.number(2)?.0;
            if self.peek() == Some(b'.') && self.at(1).is_ascii_digit() {
                self.p += 1;
                self.take_while(|byte| byte.is_ascii_digit());
            }
        }
        if hour > 24 || minute > 59 || second > 60 {
            return None;
        }

        let before_meridian = self.p;
        self.eat_spaces();
        let meridian = match (
            self.peek().map(|byte| byte.to_ascii_lowercase()),
            self.at(1).to_ascii_lowercase(),
        ) {
            (Some(b'a'), b'm') => Some(0),
            (Some(b'p'), b'm') => Some(12),
            _ => None,
        };
        match meridian {
            Some(add) if (1..=12).contains(&hour) && !self.at(2).is_ascii_alphabetic() => {
                self.p += 2;
                hour = hour % 12 + add;
            }
            _ => self.p = before_meridian,
        }

        Some((hour, minute, second))
    }
}
