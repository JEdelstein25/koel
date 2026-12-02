//! Port of `app/Pipelines/Encyclopedia`: the lookups that find an artist's or album's
//! identifiers, image, tracks, year and Wikipedia summary, one request each, as plain functions.
//! Each takes what the previous one found and returns `None` when given `None`, so callers chain
//! them as PHP's pipelines do. Every answer, a missing one included, is remembered in the
//! encyclopedia store ([`try_remember`]), whose Rust entries PHP doesn't read (see
//! [`crate::cache`]).

use std::future::Future;

use laravel::cache;
use laravel::http::client::Response;
use laravel::time::ToSpan;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::cache::ENCYCLOPEDIA;
use crate::helpers::{cache_key, php};
use crate::http::integrations::Connector;
use crate::http::integrations::musicbrainz::MusicBrainzConnector;
use crate::services::integrations::musicbrainz_rate_limiter::MusicBrainzBusy;

/// Stored instead of nothing, since the store reports a stored `null` as missing.
const NOTHING_FOUND: &str = "__koel_nothing_found__";
/// How long a lookup that found nothing is remembered before it's asked again: a week.
const NOTHING_FOUND_DAYS: i64 = 7;
/// What Laravel's `forever` means: ten years, in seconds.
const FOREVER_SECONDS: i64 = 315_360_000;

/// How long a lookup that found something is remembered.
enum Ttl {
    Forever,
    /// Until the same time next month, as Carbon's `addMonth()`.
    Month,
}

/// Laravel's `Cache::store('encyclopedia')->forever($key, $value)`.
async fn remember_forever(key: &str, value: impl Serialize) -> laravel::Result<()> {
    cache::store(ENCYCLOPEDIA)?
        .put(key, value, FOREVER_SECONDS.seconds())
        .await
}

/// PHP's `TriesRemember`: the remembered answer for `key`, or else `lookup`'s, which is
/// remembered for `ttl`, or for a week when it found nothing. A busy MusicBrainz fails the
/// lookup without remembering anything, so it's asked again; any other failure is reported and
/// finds nothing, also without remembering anything.
///
/// A remembered value that doesn't read as `T` is looked up again.
async fn try_remember<T: Serialize + DeserializeOwned>(
    key: String,
    ttl: Ttl,
    lookup: impl Future<Output = laravel::Result<Option<T>>>,
) -> laravel::Result<Option<T>> {
    let store = cache::store(ENCYCLOPEDIA)?;
    if let Some(cached) = store.get::<Value>(&key).await? {
        if cached == NOTHING_FOUND {
            return Ok(None);
        }
        if let Ok(value) = serde_json::from_value(cached) {
            return Ok(Some(value));
        }
    }

    let found: laravel::Result<Option<T>> = async {
        let Some(value) = lookup.await? else {
            store.put(&key, NOTHING_FOUND, NOTHING_FOUND_DAYS.days()).await?;
            return Ok(None);
        };

        match ttl {
            Ttl::Forever => remember_forever(&key, &value).await?,
            Ttl::Month => store.put(&key, &value, 1.month()).await?,
        }
        Ok(Some(value))
    }
    .await;

    match found {
        Err(error) if error.is::<MusicBrainzBusy>() => Err(error),
        Err(error) => {
            laravel::report(error);
            Ok(None)
        }
        found => found,
    }
}

/// Saloon's `$response->json()`: the decoded body, with an empty body read as an empty array.
fn body(response: &Response) -> laravel::Result<Value> {
    if response.bytes().is_empty() {
        return Ok(Value::Array(Vec::new()));
    }
    Ok(response.json()?)
}

/// `$response->json($key)`, as a string; `None` when it's missing or not a string.
fn string_at(body: &Value, key: &str) -> Option<String> {
    php::get(body, key).and_then(Value::as_str).map(str::to_owned)
}

/// `GetMbidForArtist`: the MusicBrainz ID of the best match for the artist's name.
///
/// # Errors
///
/// Fails only when MusicBrainz is busy, or the encyclopedia store can't be read.
pub async fn get_mbid_for_artist(
    musicbrainz: &MusicBrainzConnector,
    name: Option<&str>,
) -> laravel::Result<Option<String>> {
    let Some(name) = name.filter(|name| php::truthy(name)) else {
        return Ok(None);
    };

    try_remember(cache_key(&[&"artist mbid", &name]), Ttl::Forever, async {
        let response = musicbrainz.send(musicbrainz.search_for_artist(name)).await?;

        Ok(string_at(&body(&response)?, "artists.0.id"))
    })
    .await
}

/// The album and artist names `get_release_and_release_group_mbids_for_album` searches for.
pub struct AlbumSearch<'a> {
    pub album: &'a str,
    pub artist: &'a str,
}

/// `GetReleaseAndReleaseGroupMbidsForAlbum`: the MusicBrainz IDs of the best matching release and
/// its release group, `(None, None)` when nothing matches. Remembers the artist IDs the release
/// credits as each artist's MBID along the way.
///
/// # Errors
///
/// Fails only when MusicBrainz is busy, or the encyclopedia store can't be read.
pub async fn get_release_and_release_group_mbids_for_album(
    musicbrainz: &MusicBrainzConnector,
    search: Option<AlbumSearch<'_>>,
) -> laravel::Result<(Option<String>, Option<String>)> {
    let Some(search) = search else {
        return Ok((None, None));
    };

    let key = cache_key(&[&"release and release group mbids", &search.album, &search.artist]);
    let mbids = try_remember(key, Ttl::Forever, async {
        let response = musicbrainz
            .send(musicbrainz.search_for_release(search.album, search.artist))
            .await?;
        let body = body(&response)?;

        // Opportunistically, cache the artist mbids as well.
        for credit in
            php::get(&body, "releases.0.artist-credit").map_or_else(Vec::new, |credits| php::values(credits).collect())
        {
            let name = php::get(credit, "artist.name")
                .and_then(php::string)
                .unwrap_or_default();
            let mbid = php::get(credit, "artist.id").cloned().unwrap_or(Value::Null);
            remember_forever(&cache_key(&[&"artist mbid", &name]), &mbid).await?;
        }

        Ok(php::get(&body, "releases.0.id")
            .filter(|id| !id.is_null())
            .map(|release| {
                (
                    release.as_str().map(str::to_owned),
                    string_at(&body, "releases.0.release-group.id"),
                )
            }))
    })
    .await?;

    Ok(mbids.unwrap_or_default())
}

/// `GetReleaseGroupMbidUsingReleaseMbid`.
///
/// # Errors
///
/// Fails only when MusicBrainz is busy, or the encyclopedia store can't be read.
pub async fn get_release_group_mbid_using_release_mbid(
    musicbrainz: &MusicBrainzConnector,
    release_mbid: Option<&str>,
) -> laravel::Result<Option<String>> {
    let Some(mbid) = release_mbid.filter(|mbid| php::truthy(mbid)) else {
        return Ok(None);
    };

    let key = cache_key(&[&"release group mbid from release mbid", &mbid]);
    try_remember(key, Ttl::Forever, async {
        let response = musicbrainz
            .send(musicbrainz.get_release_group_for_release(mbid))
            .await?;

        Ok(string_at(&body(&response)?, "release-group.id"))
    })
    .await
}

/// `GetAlbumYearUsingReleaseMbid`: the year of the release group's first release.
///
/// # Errors
///
/// Fails only when MusicBrainz is busy, or the encyclopedia store can't be read.
pub async fn get_album_year_using_release_mbid(
    musicbrainz: &MusicBrainzConnector,
    release_mbid: Option<&str>,
) -> laravel::Result<Option<i64>> {
    let Some(mbid) = release_mbid.filter(|mbid| php::truthy(mbid)) else {
        return Ok(None);
    };

    try_remember(
        cache_key(&[&"album year from release mbid", &mbid]),
        Ttl::Forever,
        async {
            let response = musicbrainz
                .send(musicbrainz.get_release_group_for_release(mbid))
                .await?;
            let date = php::get(&body(&response)?, "release-group.first-release-date")
                .and_then(php::string)
                .unwrap_or_default();

            Ok(parse_year(&date))
        },
    )
    .await
}

/// The year of `YYYY`, `YYYY-MM` or `YYYY-MM-DD`, as PHP's `/^(\d{4})(-\d{2}){0,2}$/`, whose `$`
/// also matches before a final newline.
fn parse_year(date: &str) -> Option<i64> {
    let date = date.strip_suffix('\n').unwrap_or(date);
    let (year, rest) = date.split_at_checked(4)?;
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    let parts: Vec<&str> = rest.split('-').skip(1).collect();
    let valid = digits(year)
        && (rest.is_empty() || rest.starts_with('-'))
        && parts.len() <= 2
        && parts.iter().all(|part| part.len() == 2 && digits(part));

    valid.then(|| year.parse().ok()).flatten()
}

/// A track of `get_album_tracks_using_mbid`, with only the fields koel uses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct AlbumTrack {
    pub title: Option<String>,
    pub length: Option<i64>,
    pub recording: Recording,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct Recording {
    pub id: Option<String>,
}

/// `GetAlbumTracksUsingMbid`: the tracks of every medium of the release, in order.
///
/// # Errors
///
/// Fails only when MusicBrainz is busy, or the encyclopedia store can't be read.
pub async fn get_album_tracks_using_mbid(
    musicbrainz: &MusicBrainzConnector,
    release_mbid: Option<&str>,
) -> laravel::Result<Option<Vec<AlbumTrack>>> {
    let Some(mbid) = release_mbid.filter(|mbid| php::truthy(mbid)) else {
        return Ok(None);
    };

    try_remember(cache_key(&[&"album tracks", &mbid]), Ttl::Forever, async {
        let response = musicbrainz.send(musicbrainz.get_recordings(mbid)).await?;
        let body = body(&response)?;
        let media = php::get(&body, "media").map_or_else(Vec::new, |media| php::values(media).collect());
        let tracks: Vec<AlbumTrack> = media
            .into_iter()
            .filter_map(|medium| php::get(medium, "tracks"))
            .flat_map(php::values)
            .map(|track| AlbumTrack {
                title: php::get(track, "title").and_then(php::string),
                length: php::get(track, "length").and_then(Value::as_i64),
                recording: Recording {
                    id: string_at(track, "recording.id"),
                },
            })
            .collect();

        Ok((!tracks.is_empty()).then_some(tracks))
    })
    .await
}

/// The ID after the last `/` of the first `wikidata` relation's URL, such as `Q461269` from
/// `https://www.wikidata.org/wiki/Q461269`.
fn wikidata_id_in_relations(body: &Value) -> Option<String> {
    let relation = php::get(body, "relations")
        .map(php::values)?
        .find(|relation| php::get(relation, "type").and_then(Value::as_str) == Some("wikidata"))?;
    let resource = string_at(relation, "url.resource").unwrap_or_default();

    Some(resource.rsplit('/').next().unwrap_or_default().to_owned())
}

/// `GetArtistWikidataIdUsingMbid`.
///
/// # Errors
///
/// Fails only when MusicBrainz is busy, or the encyclopedia store can't be read.
pub async fn get_artist_wikidata_id_using_mbid(
    musicbrainz: &MusicBrainzConnector,
    mbid: Option<&str>,
) -> laravel::Result<Option<String>> {
    let Some(mbid) = mbid.filter(|mbid| php::truthy(mbid)) else {
        return Ok(None);
    };

    try_remember(
        cache_key(&[&"artist wikidata id from mbid", &mbid]),
        Ttl::Forever,
        async {
            let response = musicbrainz.send(musicbrainz.get_artist_url_relationships(mbid)).await?;

            Ok(wikidata_id_in_relations(&body(&response)?))
        },
    )
    .await
}

/// `GetAlbumWikidataIdUsingReleaseGroupMbid`.
///
/// # Errors
///
/// Fails only when MusicBrainz is busy, or the encyclopedia store can't be read.
pub async fn get_album_wikidata_id_using_release_group_mbid(
    musicbrainz: &MusicBrainzConnector,
    release_group_mbid: Option<&str>,
) -> laravel::Result<Option<String>> {
    let Some(mbid) = release_group_mbid.filter(|mbid| php::truthy(mbid)) else {
        return Ok(None);
    };

    let key = cache_key(&[&"album wikidata id from release group mbid", &mbid]);
    try_remember(key, Ttl::Forever, async {
        let response = musicbrainz
            .send(musicbrainz.get_release_group_url_relationships(mbid))
            .await?;

        Ok(wikidata_id_in_relations(&body(&response)?))
    })
    .await
}

/// Wikidata's "image" property.
const IMAGE_PROPERTY: &str = "P18";
/// The width of the image Wikimedia Commons is asked for.
const IMAGE_WIDTH: u32 = 640;

/// `GetArtistImageUsingWikidataId`: the Wikimedia Commons URL of the entity's image. Of several,
/// a preferred one outranks the rest, and a deprecated one or one without a value is never used.
///
/// # Errors
///
/// Fails only when the encyclopedia store can't be read.
pub async fn get_artist_image_using_wikidata_id(
    wikidata: &Connector,
    wikidata_id: Option<&str>,
) -> laravel::Result<Option<String>> {
    let Some(id) = wikidata_id.filter(|id| php::truthy(id)) else {
        return Ok(None);
    };

    try_remember(
        cache_key(&[&"artist image from wikidata id", &id]),
        Ttl::Forever,
        async {
            let response = wikidata.send(wikidata.get(&entity_data_path(id))).await?;
            let body = body(&response)?;
            let statements = body
                .get("entities")
                .and_then(|entities| entities.get(id))
                .and_then(|entity| php::get(entity, &format!("claims.{IMAGE_PROPERTY}")));
            let usable: Vec<&Value> = statements
                .map(php::values)
                .into_iter()
                .flatten()
                .filter(|statement| php::get(statement, "mainsnak.snaktype").and_then(Value::as_str) == Some("value"))
                .filter(|statement| statement.get("rank").and_then(Value::as_str) != Some("deprecated"))
                .collect();
            let statement = usable
                .iter()
                .find(|statement| statement.get("rank").and_then(Value::as_str) == Some("preferred"))
                .or(usable.first());
            let file_name = statement
                .and_then(|statement| php::get(statement, "mainsnak.datavalue.value"))
                .and_then(php::string)
                .filter(|name| php::truthy(name));

            Ok(file_name.map(|name| {
                format!(
                    "https://commons.wikimedia.org/wiki/Special:FilePath/{}?width={IMAGE_WIDTH}",
                    php::rawurlencode(&name)
                )
            }))
        },
    )
    .await
}

/// `GetEntityDataRequest`'s endpoint.
fn entity_data_path(id: &str) -> String {
    format!("Special:EntityData/{id}")
}

/// `GetWikipediaPageTitleUsingWikidataId`: the title of the entity's English Wikipedia page.
///
/// # Errors
///
/// Fails only when the encyclopedia store can't be read.
pub async fn get_wikipedia_page_title_using_wikidata_id(
    wikidata: &Connector,
    wikidata_id: Option<&str>,
) -> laravel::Result<Option<String>> {
    let Some(id) = wikidata_id.filter(|id| php::truthy(id)) else {
        return Ok(None);
    };

    let key = cache_key(&[&"wikipedia page title from wikidata id", &id]);
    try_remember(key, Ttl::Forever, async {
        let response = wikidata.send(wikidata.get(&entity_data_path(id))).await?;
        let body = body(&response)?;

        Ok(body
            .get("entities")
            .and_then(|entities| entities.get(id))
            .and_then(|entity| string_at(entity, "sitelinks.enwiki.title")))
    })
    .await
}

/// The fields of a page summary koel uses, as dot paths.
const SUMMARY_FIELDS: [&str; 4] = [
    "extract",
    "extract_html",
    "content_urls.desktop.page",
    "thumbnail.source",
];

/// `GetWikipediaPageSummaryUsingPageTitle`: the page's summary with only `extract`,
/// `extract_html`, `content_urls.desktop.page` and `thumbnail.source`, those it has. Remembered
/// for a month, as summaries change.
///
/// # Errors
///
/// Fails only when the encyclopedia store can't be read.
pub async fn get_wikipedia_page_summary_using_page_title(
    wikipedia: &Connector,
    page_title: Option<&str>,
) -> laravel::Result<Option<Value>> {
    let Some(title) = page_title.filter(|title| php::truthy(title)) else {
        return Ok(None);
    };

    let key = cache_key(&[&"wikipedia page summary from page title", &title]);
    try_remember(key, Ttl::Month, async {
        let response = wikipedia.send(wikipedia.get(&format!("page/summary/{title}"))).await?;

        Ok(trim_summary_to_used_fields(&body(&response)?))
    })
    .await
}

/// `Arr::undot(Arr::only(Arr::dot($summary), SUMMARY_FIELDS))`, or `None` for an empty summary.
fn trim_summary_to_used_fields(summary: &Value) -> Option<Value> {
    if !php::truthy_value(summary) {
        return None;
    }

    let mut trimmed = Map::new();
    for field in SUMMARY_FIELDS {
        let segments: Vec<&str> = field.split('.').collect();
        let (leaf, parents) = segments.split_last().unwrap_or((&field, &[]));
        // `Arr::dot` keeps a leaf only when every segment above it is an array.
        let Some(value) = parents
            .iter()
            .try_fold(summary, |value, segment| value.as_object()?.get(*segment))
            .and_then(Value::as_object)
            .and_then(|parent| parent.get(*leaf))
            .filter(|value| !matches!(value, Value::Object(map) if !map.is_empty()))
            .filter(|value| !matches!(value, Value::Array(list) if !list.is_empty()))
        else {
            continue;
        };

        let mut target = &mut trimmed;
        for segment in parents {
            target = target
                .entry(*segment)
                .or_insert_with(|| Value::Object(Map::new()))
                .as_object_mut()
                .expect("only objects are inserted");
        }
        target.insert((*leaf).to_owned(), value.clone());
    }

    Some(Value::Object(trimmed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_the_year_as_phps_pattern_does() {
        for (date, year) in [
            ("1991-09-24", Some(1991)),
            ("1991-09", Some(1991)),
            ("1991", Some(1991)),
            ("1991\n", Some(1991)),
            ("", None),
            ("1991invalid", None),
            ("1991-9", None),
            ("1991-09-24-01", None),
            ("199", None),
            ("1991-09-", None),
        ] {
            assert_eq!(parse_year(date), year, "{date:?}");
        }
    }
}
