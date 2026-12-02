//! A podcast episode's metadata, stored as JSON in `songs.episode_metadata`: poddle's
//! `EpisodeMetadata` read through koel's `EpisodeMetadataCast`.

use std::borrow::Cow;

use laravel::db::{AnyRow, Decode, Nullable, Value};
use laravel::time::civil;
use laravel::time::{ToSpan, Weekday};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::helpers::php;

/// The cast reads a value it can't make sense of, including SQL NULL, as metadata whose fields are
/// all empty, and writes JSON with the keys of poddle's `toArray`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpisodeMetadata {
    pub link: Option<String>,
    /// RFC 2822, such as `Mon, 01 Jan 2024 10:00:00 +0000`.
    pub pub_date: Option<String>,
    pub description: Option<String>,
    /// In seconds.
    pub duration: Option<i64>,
    pub image: Option<String>,
    pub explicit: Option<bool>,
    pub transcripts: Vec<Transcript>,
    pub episode: Option<i64>,
    pub season: Option<i64>,
    #[serde(rename = "type")]
    pub kind: Option<EpisodeType>,
    pub block: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transcript {
    pub url: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub language: Option<String>,
    pub rel: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EpisodeType {
    Full,
    Trailer,
    Bonus,
}

impl EpisodeMetadata {
    /// What `EpisodeMetadataCast::get` returns for a stored value.
    pub fn from_json_text(value: Option<&str>) -> Self {
        value
            .and_then(|value| serde_json::from_str::<Json>(value).ok())
            .and_then(|data| Self::from_array(&data))
            .unwrap_or_default()
    }

    /// poddle's `EpisodeMetadata::fromArray`, with PHP's coercions of loosely typed values.
    /// `None` is where PHP throws, which the cast turns into empty metadata.
    fn from_array(data: &Json) -> Option<Self> {
        if !matches!(data, Json::Array(_) | Json::Object(_)) {
            return None;
        }
        let get = |key| php::get(data, key).filter(|value| !value.is_null());

        Some(Self {
            link: optional(get("link"), nullable_string)?,
            pub_date: optional(get("pub_date"), |value| parse_date(&nullable_string(value)?))?.flatten(),
            description: optional(get("description"), nullable_string)?,
            duration: parse_duration(get("duration"))?,
            image: optional(get("image"), nullable_string)?,
            explicit: optional(get("explicit"), nullable_bool)?,
            transcripts: transcripts(php::get(data, "transcripts"))?,
            episode: get("episode").map(php::int),
            season: get("season").map(php::int),
            kind: match get("type") {
                None => None,
                Some(value) => match nullable_string(value)?.as_str() {
                    "full" => Some(EpisodeType::Full),
                    "trailer" => Some(EpisodeType::Trailer),
                    "bonus" => Some(EpisodeType::Bonus),
                    _ => None,
                },
            },
            block: get("block").map(validate_boolean),
        })
    }

    /// poddle's `toJson`, which is PHP's `json_encode` of `toArray`.
    fn to_json(&self) -> String {
        crate::helpers::json_encode(&serde_json::to_value(self).expect("episode metadata serializes"))
    }
}

/// A missing value is `Some(None)`; one `read` rejects is `None`, where PHP throws.
fn optional<T>(value: Option<&Json>, read: impl Fn(&Json) -> Option<T>) -> Option<Option<T>> {
    match value {
        None => Some(None),
        Some(value) => read(value).map(Some),
    }
}

/// A scalar passed to a `?string` parameter; an array is a `TypeError`.
fn nullable_string(value: &Json) -> Option<String> {
    match value {
        Json::Number(number) => Some(php_number(number)),
        other => php::string(other),
    }
}

/// PHP prints a whole float without a fraction: `1.0` is `"1"`.
fn php_number(number: &serde_json::Number) -> String {
    match number.as_f64() {
        Some(float) if number.is_f64() && float.fract() == 0.0 && float.abs() < 1e15 => format!("{float:.0}"),
        _ => number.to_string(),
    }
}

/// A scalar passed to a `?bool` parameter; an array is a `TypeError`.
fn nullable_bool(value: &Json) -> Option<bool> {
    match value {
        Json::Array(_) | Json::Object(_) => None,
        other => Some(php::truthy_value(other)),
    }
}

/// `filter_var($value, FILTER_VALIDATE_BOOLEAN)`.
fn validate_boolean(value: &Json) -> bool {
    match value {
        Json::Bool(value) => *value,
        Json::Array(_) | Json::Object(_) | Json::Null => false,
        other => nullable_string(other)
            .is_some_and(|value| matches!(php::trim(&value).to_lowercase().as_str(), "1" | "true" | "on" | "yes")),
    }
}

/// `parseDuration(string|int|null)`: `h:m:s`, `m:s` or seconds; `Err` where PHP throws.
fn parse_duration(value: Option<&Json>) -> Option<Option<i64>> {
    let Some(value) = value else {
        return Some(None);
    };
    let text = match value {
        Json::Bool(value) => i64::from(*value).to_string(),
        Json::Number(number) => php_number(number),
        Json::String(value) => value.clone(),
        _ => return None,
    };
    if !php::truthy(&text) {
        return Some(None);
    }

    // sscanf("%d:%d:%d"): each %d skips whitespace and reads a signed integer.
    let mut parts = Vec::new();
    let mut rest = text.as_str();
    while parts.len() < 3 {
        let Some(number) = php::leading_int(rest) else { break };
        parts.push(number);
        let trimmed = rest.trim_start();
        let sign = usize::from(trimmed.starts_with(['+', '-']));
        let digits = trimmed[sign..]
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(trimmed.len() - sign);
        rest = &trimmed[sign + digits..];
        match rest.strip_prefix(':') {
            Some(after) if parts.len() < 3 => rest = after,
            _ => break,
        }
    }

    match parts[..] {
        [seconds] => Some(Some(seconds)),
        [minutes, seconds] => Some(Some(minutes * 60 + seconds)),
        [hours, minutes, seconds] => Some(Some(hours * 3600 + minutes * 60 + seconds)),
        _ => None,
    }
}

fn transcripts(value: Option<&Json>) -> Option<Vec<Transcript>> {
    let Some(value) = value else {
        return Some(Vec::new());
    };
    if !matches!(value, Json::Array(_) | Json::Object(_)) {
        return None;
    }

    php::values(value)
        .map(|item| {
            if !matches!(item, Json::Array(_) | Json::Object(_)) {
                return None;
            }
            let field = |key| php::get(item, key).filter(|value| !value.is_null());

            Some(Transcript {
                url: nullable_string(field("url")?)?,
                kind: nullable_string(field("type")?)?,
                language: optional(field("language"), nullable_string)?,
                rel: optional(field("rel"), nullable_string)?,
            })
        })
        .collect()
}

/// `DateTime::createFromFormat(DATE_RFC2822, ...)` formatted back with `DATE_RFC2822`. PHP rolls
/// days and times that are out of range over, and moves the date forward to the named weekday.
/// `""` and `"0"` are no date; `None` is where PHP throws.
fn parse_date(input: &str) -> Option<Option<String>> {
    if !php::truthy(input) {
        return Some(None);
    }

    let (weekday, rest) = input.split_once(',')?;
    let weekday = weekday_named(weekday)?;
    let mut fields = rest.split(' ').filter(|field| !field.is_empty());
    let day: i64 = digits(fields.next()?, 1, 2)?.parse().ok()?;
    let month = month_named(fields.next()?)?;
    let year: i16 = digits(fields.next()?, 1, 4)?.parse().ok()?;
    let mut time = fields.next()?.split(':');
    let hour: i64 = digits(time.next()?, 1, 2)?.parse().ok()?;
    let minute: i64 = digits(time.next()?, 2, 2)?.parse().ok()?;
    let second: i64 = digits(time.next()?, 2, 2)?.parse().ok()?;
    let offset = offset_minutes(fields.next()?)?;
    if time.next().is_some() || fields.next().is_some() || rest.ends_with(' ') {
        return None;
    }

    let mut moment = civil::date(year, month, 1)
        .at(0, 0, 0, 0)
        .checked_add((day - 1).days())
        .ok()?
        .checked_add(hour.hours().minutes(minute).seconds(second))
        .ok()?;
    let ahead = (weekday.to_monday_zero_offset() - moment.weekday().to_monday_zero_offset()).rem_euclid(7);
    moment = moment.checked_add(i64::from(ahead).days()).ok()?;

    let sign = if offset < 0 { '-' } else { '+' };
    Some(Some(format!(
        "{} {sign}{:02}{:02}",
        moment.strftime("%a, %d %b %Y %H:%M:%S"),
        offset.abs() / 60,
        offset.abs() % 60
    )))
}

fn digits(value: &str, min: usize, max: usize) -> Option<&str> {
    (value.len() >= min && value.len() <= max && value.bytes().all(|byte| byte.is_ascii_digit())).then_some(value)
}

const WEEKDAYS: [(&str, Weekday); 7] = [
    ("monday", Weekday::Monday),
    ("tuesday", Weekday::Tuesday),
    ("wednesday", Weekday::Wednesday),
    ("thursday", Weekday::Thursday),
    ("friday", Weekday::Friday),
    ("saturday", Weekday::Saturday),
    ("sunday", Weekday::Sunday),
];

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// A full or three-letter English name, in any case.
fn named(name: &str, full: &str) -> bool {
    let name = name.to_lowercase();

    name == full || name == full[..3]
}

fn weekday_named(name: &str) -> Option<Weekday> {
    WEEKDAYS
        .iter()
        .find(|(full, _)| named(name, full))
        .map(|(_, weekday)| *weekday)
}

fn month_named(name: &str) -> Option<i8> {
    let index = MONTHS.iter().position(|full| named(name, full))?;

    i8::try_from(index + 1).ok()
}

/// A zone `O` accepts: `+h`, `+hh`, `+hhmm`, `+hh:mm`, or a common abbreviation.
fn offset_minutes(zone: &str) -> Option<i32> {
    const ABBREVIATIONS: [(&str, i32); 12] = [
        ("Z", 0),
        ("UT", 0),
        ("UTC", 0),
        ("GMT", 0),
        ("EST", -5),
        ("EDT", -4),
        ("CST", -6),
        ("CDT", -5),
        ("MST", -7),
        ("MDT", -6),
        ("PST", -8),
        ("PDT", -7),
    ];
    if let Some((_, hours)) = ABBREVIATIONS.iter().find(|(name, _)| zone.eq_ignore_ascii_case(name)) {
        return Some(hours * 60);
    }

    let sign = match zone.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let rest = &zone[1..];
    let (hours, minutes) = match rest.split_once(':') {
        Some((hours, minutes)) => (digits(hours, 1, 2)?, digits(minutes, 2, 2)?),
        None if rest.len() <= 2 => (digits(rest, 1, 2)?, "0"),
        None => {
            let rest = digits(rest, 3, 4)?;
            rest.split_at(rest.len() - 2)
        }
    };

    Some(sign * (hours.parse::<i32>().ok()? * 60 + minutes.parse::<i32>().ok()?))
}

impl Decode for EpisodeMetadata {
    const NULLABLE: bool = true;

    fn decode(row: &AnyRow, index: usize) -> laravel::Result<Self> {
        Ok(Self::from_json_text(Option::<String>::decode(row, index)?.as_deref()))
    }
}

impl Nullable for EpisodeMetadata {
    fn null() -> Value<'static> {
        Value::Text(None)
    }
}

impl From<EpisodeMetadata> for Value<'_> {
    fn from(metadata: EpisodeMetadata) -> Self {
        (&metadata).into()
    }
}

impl From<&EpisodeMetadata> for Value<'_> {
    fn from(metadata: &EpisodeMetadata) -> Self {
        Value::Text(Some(Cow::Owned(metadata.to_json())))
    }
}

impl From<&&EpisodeMetadata> for Value<'_> {
    fn from(metadata: &&EpisodeMetadata) -> Self {
        (*metadata).into()
    }
}
