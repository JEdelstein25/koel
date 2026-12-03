//! `FetchListeningStatisticsController` and `ListeningStatisticsRequest`.

use laravel::http::{Request, Response};
use laravel::prelude::*;
use laravel::time::tz::TimeZone;
use laravel::validation::InvalidInput;
use serde_json::{Value, json};

use super::viewing;
use crate::enums::ListeningPeriod;
use crate::helpers::timezone_identifiers::TIMEZONE_IDENTIFIERS;
use crate::http::{QueryParam, php_json, query_param, resources};
use crate::models::User;
use crate::repositories::plays::ListeningSummary;
use crate::services::listening_statistics_service;

/// `ListeningStatisticsRequest`: `period` is `required` and one of `ListeningPeriod`'s values;
/// `timezone` is `nullable` and one of PHP's zones, `UTC` when missing. The zone is `None` when
/// the parameter is blank, which `$request->string()` reads as `''`, a zone Carbon refuses later.
fn input(request: &Request) -> laravel::Result<(ListeningPeriod, Option<TimeZone>)> {
    let mut errors = InvalidInput::new();

    let period = match query_param(request, "period") {
        QueryParam::Missing | QueryParam::Null => {
            errors.add("period", "The period field is required.");
            None
        }
        QueryParam::Text(value) => ListeningPeriod::from_value(&value),
        QueryParam::Array => None,
    };
    if period.is_none() && errors.is_empty() {
        errors.add("period", "The selected period is invalid.");
    }

    let timezone = match query_param(request, "timezone") {
        QueryParam::Missing => Some(Some("UTC".to_owned())),
        QueryParam::Null => Some(None),
        QueryParam::Text(value) if TIMEZONE_IDENTIFIERS.contains(&value.as_str()) => Some(Some(value)),
        QueryParam::Text(_) | QueryParam::Array => None,
    };
    if timezone.is_none() {
        errors.add("timezone", "The timezone must be a valid zone.");
    }

    match (period, timezone) {
        (Some(period), Some(timezone)) => Ok((period, timezone.map(|name| TimeZone::get(&name)).transpose()?)),
        _ => Err(errors.into()),
    }
}

fn summary(summary: &ListeningSummary) -> Value {
    json!({
        "plays": summary.plays,
        "listening_time": summary.listening_time,
        "song_count": summary.song_count,
        "artist_count": summary.artist_count,
    })
}

/// `GET api/me/listening-statistics`: the `ListeningStatisticsResource` of the user's listening.
pub async fn index(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let (period, timezone) = input(&request)?;
    // Carbon refuses the blank zone once PHP counts the streak: an `InvalidTimeZoneException`.
    let Some(timezone) = timezone else {
        return Err(laravel::Error::msg("Unknown or bad timezone ()"));
    };
    let (viewer, context) = viewing(&user).await?;
    let statistics = listening_statistics_service::get_statistics(&viewer, period, &timezone).await?;

    Ok(php_json(&json!({
        "summary": summary(&statistics.summary),
        "top_songs": statistics.top_songs.iter().map(|entry| json!({
            "plays": entry.plays,
            "song": resources::song(&entry.song, &context),
        })).collect::<Vec<_>>(),
        "top_artists": statistics.top_artists.iter().map(|entry| json!({
            "listening_time": entry.listening_time,
            "artist": resources::artist(&entry.artist, &context),
            "album_cover": entry.album_cover,
        })).collect::<Vec<_>>(),
        "top_albums": statistics.top_albums.iter().map(|entry| json!({
            "listening_time": entry.listening_time,
            "album": resources::album(&entry.album, &context),
        })).collect::<Vec<_>>(),
        "top_genres": statistics.top_genres.iter().map(|genre| json!({
            "id": genre.id,
            "name": genre.name,
            "listening_time": genre.listening_time,
        })).collect::<Vec<_>>(),
        "hourly_listening": statistics.hourly_listening.iter().map(|(hour, listening)| json!({
            "hour": hour,
            "plays": listening.plays,
            "listening_time": listening.listening_time,
        })).collect::<Vec<_>>(),
        "previous_summary": statistics.previous_summary.as_ref().map(summary),
        "discoveries": statistics.discoveries.map(|discoveries| json!({
            "song_count": discoveries.song_count,
            "artist_count": discoveries.artist_count,
        })),
        "streak": {
            "current_days": statistics.streak.current_days,
            "longest_days": statistics.streak.longest_days,
        },
    })))
}
