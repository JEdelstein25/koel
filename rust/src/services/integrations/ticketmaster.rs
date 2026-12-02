//! Port of `App\Services\Integrations\TicketmasterService`: an artist's upcoming events from
//! Ticketmaster's Discovery API, near the listener when there are any.

use laravel::cache;
use laravel::prelude::*;
use laravel::time::civil::{Date, DateTime};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::integrations::Ticketmaster;
use crate::helpers::{cache_key, php};
use crate::http::integrations::Connector;
use crate::models::Artist;
use crate::services::{geolocation, license};

/// `TicketmasterService::used()`: Plus with `TICKETMASTER_API_KEY` set.
pub async fn used() -> laravel::Result<bool> {
    let has_key = laravel::config()
        .section::<Ticketmaster>()
        .key
        .as_deref()
        .is_some_and(php::truthy);

    Ok(has_key && license::is_plus().await?)
}

/// `ArtistEventSearchResult`: the events, and whether they are in the listener's country.
#[derive(Debug)]
pub struct ArtistEventSearchResult {
    pub events: Vec<TicketmasterEvent>,
    pub nearby: bool,
}

/// `TicketmasterEvent`, kept in the cache as its `toArray()`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TicketmasterEvent {
    pub id: String,
    pub name: String,
    pub url: String,
    pub image: String,
    pub dates: EventDates,
    pub venue: TicketmasterVenue,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventDates {
    pub start: Option<String>,
    pub end: Option<String>,
}

/// `TicketmasterVenue`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TicketmasterVenue {
    pub name: String,
    pub url: String,
    pub city: String,
    pub country: String,
}

impl TicketmasterEvent {
    /// `LiveEventResource`: the event's `toArray()` with `type` last.
    pub fn resource(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "url": self.url,
            "image": self.image,
            "dates": { "start": self.dates.start, "end": self.dates.end },
            "venue": {
                "name": self.venue.name,
                "url": self.venue.url,
                "city": self.venue.city,
                "country": self.venue.country,
            },
            "type": "live-events",
        })
    }

    /// `TicketmasterEvent::fromArray()`. Fails where PHP's typed constructor or Carbon would throw,
    /// which fails the whole search.
    fn from_api(data: &Value) -> laravel::Result<Self> {
        let venue = array(data, data.pointer("/_embedded/venues/0"))?;

        Ok(Self {
            id: string(data.get("id"))?,
            name: string(data.get("name"))?,
            url: string(data.get("url"))?,
            image: string(data.pointer("/images/0/url"))?,
            dates: EventDates {
                start: date(data.pointer("/dates/start"))?,
                end: date(data.pointer("/dates/end"))?,
            },
            venue: TicketmasterVenue {
                name: string(venue.get("name"))?,
                url: string(venue.get("url"))?,
                city: string(venue.pointer("/city/name"))?,
                country: string(venue.pointer("/country/name"))?,
            },
        })
    }
}

/// `Arr::get($data, $key, [])` handed to an `array` parameter: `$data` and the value must be
/// arrays (JSON objects or lists), and a missing value is an empty one.
fn array<'a>(data: &Value, value: Option<&'a Value>) -> laravel::Result<&'a Value> {
    static EMPTY: Value = Value::Null;
    if !(data.is_object() || data.is_array()) {
        return Err(laravel::Error::msg(format!(
            "a Ticketmaster item isn't an object: {data}"
        )));
    }

    match value {
        None => Ok(&EMPTY),
        Some(value @ (Value::Object(_) | Value::Array(_))) => Ok(value),
        Some(other) => Err(laravel::Error::msg(format!(
            "a Ticketmaster field isn't an object: {other}"
        ))),
    }
}

/// `Arr::get($data, $key, '')` handed to a `string` parameter: missing is `''`, and PHP's
/// coercion turns numbers and booleans into text; `null`, arrays and objects throw a TypeError.
fn string(value: Option<&Value>) -> laravel::Result<String> {
    match value {
        None => Ok(String::new()),
        Some(Value::String(text)) => Ok(text.clone()),
        Some(Value::Number(number)) => Ok(number.to_string()),
        Some(Value::Bool(bool)) => Ok(if *bool { "1".into() } else { String::new() }),
        Some(other) => Err(laravel::Error::msg(format!("a Ticketmaster field isn't text: {other}"))),
    }
}

/// `TicketmasterEvent::tryParseDate()`: `null` for no date (missing or empty), `Sat, 5 Apr 2025,
/// 19:30` with a local time, `Sat, 5 Apr 2025` without; anything Carbon can't read fails.
fn date(data: Option<&Value>) -> laravel::Result<Option<String>> {
    let data = match data {
        None => return Ok(None),
        Some(Value::Array(items)) if items.is_empty() => return Ok(None),
        Some(Value::Object(fields)) if fields.is_empty() => return Ok(None),
        Some(data) => data,
    };
    let invalid = || laravel::Error::msg(format!("Ticketmaster sent a date Carbon can't read: {data}"));
    let local_date = data.get("localDate").and_then(Value::as_str);

    match data.get("localTime").filter(|time| php::truthy_value(time)) {
        Some(time) => {
            let text = format!(
                "{} {}",
                local_date.unwrap_or_default(),
                time.as_str().ok_or_else(invalid)?
            );
            let at = DateTime::strptime("%Y-%m-%d %H:%M:%S", &text).map_err(|_| invalid())?;
            Ok(Some(at.strftime("%a, %-d %b %Y, %H:%M").to_string()))
        }
        None => {
            let day = Date::strptime("%Y-%m-%d", local_date.ok_or_else(invalid)?).map_err(|_| invalid())?;
            Ok(Some(day.strftime("%a, %-d %b %Y").to_string()))
        }
    }
}

/// `searchEventForArtist()`: no events for Unknown and Various Artists; otherwise the events in the
/// listener's country (from their IP, else `TICKETMASTER_DEFAULT_COUNTRY_CODE`), and when there
/// are none, the events anywhere, which aren't `nearby`.
///
/// # Errors
///
/// Fails only when the geolocation lookup fails; Ticketmaster's failures find no events.
pub async fn search_events_for_artist(artist: &Artist, ip: &str) -> laravel::Result<ArtistEventSearchResult> {
    if !artist.is_standard() {
        return Ok(ArtistEventSearchResult {
            events: Vec::new(),
            nearby: true,
        });
    }

    let name = artist.name();
    let country_code = match geolocation::country_code_from_ip(ip).await? {
        Some(code) if php::truthy(&code) => code,
        _ => laravel::config().section::<Ticketmaster>().default_country_code.clone(),
    };

    if !php::truthy(&country_code) {
        return Ok(ArtistEventSearchResult {
            events: search_events(&name, None).await,
            nearby: true,
        });
    }

    let nearby = search_events(&name, Some(&country_code)).await;
    if !nearby.is_empty() {
        return Ok(ArtistEventSearchResult {
            events: nearby,
            nearby: true,
        });
    }

    Ok(ArtistEventSearchResult {
        events: search_events(&name, None).await,
        nearby: false,
    })
}

/// The artist's events in the country (or anywhere), remembered a day, an empty list included.
/// A failure is reported and finds nothing, without remembering anything.
async fn search_events(artist_name: &str, country_code: Option<&str>) -> Vec<TicketmasterEvent> {
    let work = async {
        let key = cache_key(&[
            &"Ticketmaster events",
            &artist_name,
            &country_code.unwrap_or("any country"),
        ]);
        if let Some(events) = cache::get::<Vec<TicketmasterEvent>>(&key).await? {
            return Ok(events);
        }

        let events = match attraction_id_for_artist(artist_name).await {
            Some(id) if php::truthy(&id) => fetch_events(&id, country_code).await?,
            _ => Vec::new(),
        };
        cache::put(&key, &events, 1.day()).await?;

        Ok::<_, laravel::Error>(events)
    };

    work.await.unwrap_or_else(|error| {
        laravel::report(error);
        Vec::new()
    })
}

/// `EventSearchRequest`.
async fn fetch_events(attraction_id: &str, country_code: Option<&str>) -> laravel::Result<Vec<TicketmasterEvent>> {
    let mut query = vec![("attractionId", attraction_id)];
    // `array_filter()` drops a missing country.
    if let Some(code) = country_code.filter(|code| php::truthy(code)) {
        query.push(("countryCode", code));
    }
    query.push(("classificationName[0]", "Music"));

    let connector = Connector::ticketmaster();
    let body: Value = connector
        .send(connector.get("events.json").query(query))
        .await?
        .json()?;

    embedded(&body, "events")
        .iter()
        .map(TicketmasterEvent::from_api)
        .collect()
}

/// The id of the attraction named like the artist, ignoring case, remembered a month. `None` when
/// none is (which isn't remembered, as Laravel reads a stored `null` as missing) or the lookup fails.
async fn attraction_id_for_artist(artist_name: &str) -> Option<String> {
    let work = async {
        let key = cache_key(&[&"Ticketmaster attraction id", &artist_name]);
        if let Some(id) = cache::get::<String>(&key).await? {
            return Ok(Some(id));
        }

        // `AttractionSearchRequest`.
        let connector = Connector::ticketmaster();
        let request = connector.get("attractions.json").query([
            ("keyword", artist_name),
            ("size", "5"),
            ("classificationName[0]", "Music"),
        ]);
        let body: Value = connector.send(request).await?.json()?;

        let wanted = artist_name.to_lowercase();
        let mut id = None;
        // `TicketmasterAttraction::fromArray()` on each, then the first exact match.
        for attraction in embedded(&body, "attractions") {
            let attraction_id = required_string(attraction.get("id"))?;
            let name = required_string(attraction.get("name"))?;
            string(attraction.get("url"))?;
            string(attraction.pointer("/images/0/url"))?;
            if id.is_none() && name.to_lowercase() == wanted {
                id = Some(attraction_id);
            }
        }

        if let Some(id) = &id {
            cache::put(&key, id, 1.month()).await?;
        }
        Ok::<_, laravel::Error>(id)
    };

    work.await.unwrap_or_else(|error| {
        laravel::report(error);
        None
    })
}

/// `Arr::get($data, $key)` for a `string` parameter without a default: missing throws too.
fn required_string(value: Option<&Value>) -> laravel::Result<String> {
    match value {
        None => Err(laravel::Error::msg("a Ticketmaster attraction lacks its id or name")),
        value => string(value),
    }
}

/// `$response->json("_embedded.$name", [])`.
fn embedded<'a>(body: &'a Value, name: &str) -> &'a [Value] {
    match body.get("_embedded").and_then(|embedded| embedded.get(name)) {
        Some(Value::Array(items)) => items,
        _ => &[],
    }
}
