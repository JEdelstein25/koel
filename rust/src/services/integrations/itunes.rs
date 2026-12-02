//! Port of `App\Services\Integrations\ITunesService`: the iTunes Store page of a song, and the RSS
//! feed of an Apple Podcasts show. Both go through [`Connector::itunes`], which throws on every
//! `4xx` and `5xx` as PHP's `AlwaysThrowOnErrors` does.

use laravel::cache;
use laravel::prelude::*;
use serde_json::Value;

use crate::config::integrations::ITunes;
use crate::helpers::cache_key;
use crate::http::integrations::Connector;
use crate::models::{Album, Artist};

/// `ITunesService::used()`: `USE_ITUNES`, on unless set to false.
pub fn used() -> bool {
    laravel::config().section::<ITunes>().enabled
}

/// The iTunes Store URL of the first song iTunes finds for the track name, the album's name and
/// its artist's name, with koel's affiliate token as `at`. Kept a week in the default cache store.
/// `None` when iTunes finds nothing or the lookup fails (reported), as PHP's `rescue()` returns.
pub async fn get_track_url(track_name: &str, album: &Album) -> Option<String> {
    match fetch_track_url(track_name, album).await {
        Ok(url) => url,
        Err(error) => {
            laravel::report(error);
            None
        }
    }
}

async fn fetch_track_url(track_name: &str, album: &Album) -> laravel::Result<Option<String>> {
    let query = track_query(track_name, album).await?;
    let key = cache_key(&[&"iTunes track URL", &serialized_query(&query)]);

    if let Some(url) = cache::get::<String>(&key).await? {
        return Ok(Some(url));
    }

    let connector = Connector::itunes();
    let response: Value = connector.send(connector.get("search").query(query)).await?.json()?;

    // PHP reads `$response->resultCount` and `results[0]->trackViewUrl` from the decoded
    // object; a missing one is an error there too...
    let count = response
        .get("resultCount")
        .ok_or_else(|| laravel::Error::msg("iTunes answered without a resultCount"))?;
    if !crate::helpers::php::truthy_value(count) {
        // `Cache::remember` keeps the `null`, which reads as a miss, so nothing is kept.
        return Ok(None);
    }
    let track_url = response["results"][0]["trackViewUrl"]
        .as_str()
        .ok_or_else(|| laravel::Error::msg("iTunes answered without a trackViewUrl"))?;
    let url = with_query_param(track_url, "at", &laravel::config().section::<ITunes>().affiliate_id);

    cache::put(&key, &url, 1.week()).await?;
    Ok(Some(url))
}

/// The RSS feed URL of the podcast with the given Apple Podcasts ID, or `None` when Apple knows of
/// no public feed.
///
/// # Errors
///
/// Fails when the lookup does, as PHP's does.
pub async fn get_podcast_feed_url(apple_podcasts_id: &str) -> laravel::Result<Option<String>> {
    let connector = Connector::itunes();
    let request = connector
        .get("lookup")
        .query([("id", apple_podcasts_id), ("entity", "podcast")]);
    let response: Value = connector.send(request).await?.json()?;

    Ok(response["results"][0]["feedUrl"].as_str().map(ToOwned::to_owned))
}

/// `GetTrackRequest`'s query: the search term is the track name, then the album's name unless it's
/// Unknown Album, then the artist's name unless it's Unknown or Various Artists.
async fn track_query(track_name: &str, album: &Album) -> laravel::Result<[(&'static str, String); 4]> {
    let artist = match album.artist.try_loaded() {
        Some(artist) => artist.clone(),
        None => album.artist().first().await?,
    };
    // PHP reads `$album->artist->name`, an error when the album has no artist...
    let artist = artist.ok_or_else(|| laravel::Error::msg("the album has no artist"))?;

    let mut term = track_name.to_owned();
    if album.name() != Album::UNKNOWN_NAME {
        term = format!("{term} {}", album.name());
    }
    let artist_name = artist.name();
    if artist_name != Artist::UNKNOWN_NAME && artist_name != Artist::VARIOUS_NAME {
        term = format!("{term} {artist_name}");
    }

    Ok([
        ("term", term),
        ("media", "music".to_owned()),
        ("entity", "song".to_owned()),
        ("limit", "1".to_owned()),
    ])
}

/// PHP's `serialize($request->query())`, a Saloon `ArrayStore` holding the query, which the cache
/// key hashes, so both backends name the same lookup the same way.
fn serialized_query(query: &[(&'static str, String); 4]) -> String {
    let string = |value: &str| format!("s:{}:\"{value}\";", value.len());
    let mut entries = String::new();
    for (key, value) in query {
        entries.push_str(&string(key));
        // `limit` is the integer 1 in PHP.
        if *key == "limit" {
            entries.push_str(&format!("i:{value};"));
        } else {
            entries.push_str(&string(value));
        }
    }

    format!(
        "O:30:\"Saloon\\Repositories\\ArrayStore\":1:{{s:7:\"\0*\0data\";a:{}:{{{entries}}}}}",
        query.len()
    )
}

/// Laravel's `Uri::of($url)->withQuery([$name => $value])`: the URL's own query parameters stay,
/// decoded and encoded again the RFC 3986 way, and `name` replaces the parameter of that name or
/// comes last.
fn with_query_param(url: &str, name: &str, value: &str) -> String {
    let (url, fragment) = url
        .split_once('#')
        .map_or((url, None), |(url, fragment)| (url, Some(fragment)));
    let (base, query) = url.split_once('?').unwrap_or((url, ""));

    let mut pairs: Vec<(String, String)> = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(key), percent_decode(value))
        })
        .collect();
    match pairs.iter_mut().find(|(key, _)| key == name) {
        Some(pair) => pair.1 = value.to_owned(),
        None => pairs.push((name.to_owned(), value.to_owned())),
    }

    let query = pairs
        .iter()
        .map(|(key, value)| format!("{}={}", raw_url_encode(key), raw_url_encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    let fragment = fragment.map(|fragment| format!("#{fragment}")).unwrap_or_default();

    format!("{base}?{query}{fragment}")
}

/// `rawurldecode`, which leaves `+` alone.
fn percent_decode(value: &str) -> String {
    percent_encoding::percent_decode_str(value)
        .decode_utf8_lossy()
        .into_owned()
}

/// `rawurlencode`: everything but letters, digits and `-_.~`.
fn raw_url_encode(value: &str) -> String {
    const RESERVED: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');

    percent_encoding::utf8_percent_encode(value, RESERVED).to_string()
}

#[cfg(test)]
mod tests {
    use super::with_query_param;

    #[test]
    fn query_params_merge_like_laravels_uri() {
        // Each expectation is what `Uri::of($url)->withQuery(['at' => 'foo'])` returns in PHP.
        for (url, expected) in [
            ("https://itunes.apple.com/bar", "https://itunes.apple.com/bar?at=foo"),
            ("https://itunes.apple.com/bar?", "https://itunes.apple.com/bar?at=foo"),
            (
                "https://itunes.apple.com/bar?uo=4",
                "https://itunes.apple.com/bar?uo=4&at=foo",
            ),
            (
                "https://x.com/c?i=1&at=old&q=a+b%20c&f#frag",
                "https://x.com/c?i=1&at=foo&q=a%2Bb%20c&f=#frag",
            ),
            ("https://a.com/x?%41=%7e", "https://a.com/x?A=~&at=foo"),
        ] {
            assert_eq!(with_query_param(url, "at", "foo"), expected, "{url}");
        }
    }
}
