//! Ports of tests/Unit/Pipelines/Encyclopedia/*Test.php,
//! tests/Unit/Services/Integrations/CoverArtArchiveServiceTest.php and
//! tests/Integration/Services/Integrations/WikidataServiceTest.php, against the PHP fixtures in
//! tests/fixtures/{musicbrainz,wikidata,wikipedia,cover-art-archive}. PHP's tests mock the
//! pipeline steps inside WikidataService; here the service runs the real steps on faked HTTP.

use std::fmt::Display;
use std::path::Path;
use std::time::Duration;

use app::cache::ENCYCLOPEDIA;
use app::helpers::cache_key;
use app::http::integrations::Connector;
use app::http::integrations::musicbrainz::MusicBrainzConnector;
use app::models::{Album, Artist, Organization, User};
use app::pipelines::encyclopedia::{
    AlbumSearch, AlbumTrack, Recording, get_album_tracks_using_mbid, get_album_wikidata_id_using_release_group_mbid,
    get_album_year_using_release_mbid, get_artist_image_using_wikidata_id, get_artist_wikidata_id_using_mbid,
    get_mbid_for_artist, get_release_and_release_group_mbids_for_album, get_wikipedia_page_summary_using_page_title,
    get_wikipedia_page_title_using_wikidata_id,
};
use app::services::integrations::musicbrainz_rate_limiter::{MusicBrainzBusy, MusicBrainzRateLimiter};
use app::services::integrations::{cover_art_archive, wikidata};
use app::testing::{http_fixture, sent_path, sent_query};
use laravel::cache;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// A connector whose limiter never waits, as PHP's TestCase sets `requestIntervalSeconds: 0`.
fn musicbrainz() -> MusicBrainzConnector {
    MusicBrainzConnector::new(MusicBrainzRateLimiter::new("sync").request_interval(Duration::ZERO))
}

/// What the encyclopedia store holds under the key made of `parts`.
async fn cached(parts: &[&dyn Display]) -> laravel::Result<Option<Value>> {
    cache::store(ENCYCLOPEDIA)?.get(&cache_key(parts)).await
}

async fn cache(parts: &[&dyn Display], value: Value) -> laravel::Result<()> {
    cache::store(ENCYCLOPEDIA)?
        .put(&cache_key(parts), value, 1.month())
        .await
}

fn fixture(path: &str) -> Value {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/fixtures")
        .join(path);
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}

fn query(pairs: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

// GetMbidForArtistTest

#[laravel::test]
async fn get_mbid(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("musicbrainz.org/*", http_fixture("musicbrainz/artist-search.json"))
        .prevent_stray_requests();

    let mbid = get_mbid_for_artist(&musicbrainz(), Some("Skid Row")).await?;

    assert_eq!(mbid.as_deref(), Some("6da0515e-a27d-449d-84cc-00713c38a140"));
    http.assert_sent(|request| {
        sent_path(request) == "https://musicbrainz.org/ws/2/artist"
            && sent_query(request) == query(&[("query", r#"artist:"Skid Row""#), ("limit", "1")])
    });
    assert_eq!(
        cached(&[&"artist mbid", &"Skid Row"]).await?,
        Some(json!("6da0515e-a27d-449d-84cc-00713c38a140"))
    );
    Ok(())
}

#[laravel::test]
async fn get_mbid_from_cache(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    cache(&[&"artist mbid", &"Skid Row"], json!("sample-mbid")).await?;

    let mbid = get_mbid_for_artist(&musicbrainz(), Some("Skid Row")).await?;

    assert_eq!(mbid.as_deref(), Some("sample-mbid"));
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn search_only_once_when_the_artist_is_unknown_to_musicbrainz(_app: Application) -> laravel::Result<()> {
    let http = client::fake().with("musicbrainz.org/*", client::response().json(json!({ "artists": [] })));

    assert_eq!(get_mbid_for_artist(&musicbrainz(), Some("Nobody At All")).await?, None);
    assert_eq!(get_mbid_for_artist(&musicbrainz(), Some("Nobody At All")).await?, None);

    http.assert_sent_count(1);
    Ok(())
}

#[laravel::test]
async fn forget_an_unknown_artist_after_a_while(app: Application) -> laravel::Result<()> {
    let http = client::fake().with("musicbrainz.org/*", client::response().json(json!({ "artists": [] })));
    app.freeze_time();

    get_mbid_for_artist(&musicbrainz(), Some("Nobody At All")).await?;
    app.travel(6.days());
    get_mbid_for_artist(&musicbrainz(), Some("Nobody At All")).await?;
    http.assert_sent_count(1);

    app.travel(2.days());
    get_mbid_for_artist(&musicbrainz(), Some("Nobody At All")).await?;
    http.assert_sent_count(2);
    Ok(())
}

#[laravel::test]
async fn just_pass_on_if_the_artist_name_is_null(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    assert_eq!(get_mbid_for_artist(&musicbrainz(), None).await?, None);
    assert_eq!(get_mbid_for_artist(&musicbrainz(), Some("")).await?, None);

    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn ask_again_when_musicbrainz_is_unavailable(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    for status in [503, 429, 500] {
        // Past the back-off the previous refusal started.
        app.travel(31.seconds());
        let _http = client::fake().with(
            "musicbrainz.org/*",
            client::response()
                .status(status)
                .json(json!({ "error": "The MusicBrainz web server is currently busy. Please try again later." })),
        );

        assert_eq!(
            get_mbid_for_artist(&musicbrainz(), Some("Motörhead")).await?,
            None,
            "{status}"
        );
        assert_eq!(cached(&[&"artist mbid", &"Motörhead"]).await?, None, "{status}");
    }
    Ok(())
}

#[laravel::test]
async fn remember_an_artist_musicbrainz_does_not_know(_app: Application) -> laravel::Result<()> {
    let _http = client::fake().with(
        "musicbrainz.org/*",
        client::response().status(404).json(json!({ "error": "Not Found" })),
    );

    assert_eq!(get_mbid_for_artist(&musicbrainz(), Some("Motörhead")).await?, None);

    assert!(cached(&[&"artist mbid", &"Motörhead"]).await?.is_some());
    Ok(())
}

#[laravel::test]
async fn remember_nothing_when_no_musicbrainz_slot_is_free(app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    app.freeze_time();
    let limiter = MusicBrainzRateLimiter::new("redis");
    limiter.take_request_slot().await?;

    let error = get_mbid_for_artist(&MusicBrainzConnector::new(limiter), Some("Skid Row"))
        .await
        .expect_err("the busy lookup was swallowed");

    assert!(error.is::<MusicBrainzBusy>(), "{error}");
    assert_eq!(cached(&[&"artist mbid", &"Skid Row"]).await?, None);
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn keep_the_lookup_when_the_default_cache_is_cleared(_app: Application) -> laravel::Result<()> {
    let http = client::fake().with(
        "musicbrainz.org/*",
        client::response().json(json!({ "artists": [{ "id": "kept-mbid" }] })),
    );

    get_mbid_for_artist(&musicbrainz(), Some("Skid Row")).await?;
    laravel::cache::flush().await?;
    let mbid = get_mbid_for_artist(&musicbrainz(), Some("Skid Row")).await?;

    assert_eq!(mbid.as_deref(), Some("kept-mbid"));
    http.assert_sent_count(1);
    Ok(())
}

// GetReleaseAndReleaseGroupMbidsForAlbumTest

fn slave_to_the_grind() -> Option<AlbumSearch<'static>> {
    Some(AlbumSearch {
        album: "Slave to the Grind",
        artist: "Skid Row",
    })
}

#[laravel::test]
async fn get_release_and_release_group_mbids(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("musicbrainz.org/*", http_fixture("musicbrainz/release-search.json"))
        .prevent_stray_requests();

    let mbids = get_release_and_release_group_mbids_for_album(&musicbrainz(), slave_to_the_grind()).await?;

    let expected = (
        Some("sample-release-mbid".to_owned()),
        Some("sample-release-group-mbid".to_owned()),
    );
    assert_eq!(mbids, expected);
    http.assert_sent(|request| {
        sent_path(request) == "https://musicbrainz.org/ws/2/release"
            && sent_query(request)
                == query(&[
                    ("query", r#"release:"Slave to the Grind" AND artist:"Skid Row""#),
                    ("limit", "1"),
                ])
    });
    assert_eq!(
        cached(&[&"release and release group mbids", &"Slave to the Grind", &"Skid Row"]).await?,
        Some(json!(["sample-release-mbid", "sample-release-group-mbid"]))
    );
    // The artist mbid should have been cached opportunistically, too.
    assert_eq!(
        cached(&[&"artist mbid", &"Skid Row"]).await?,
        Some(json!("sample-artist-mbid"))
    );
    Ok(())
}

#[laravel::test]
async fn get_release_and_release_group_mbids_from_cache(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    cache(
        &[&"release and release group mbids", &"Slave to the Grind", &"Skid Row"],
        json!(["sample-release-mbid", "sample-release-group-mbid"]),
    )
    .await?;

    let mbids = get_release_and_release_group_mbids_for_album(&musicbrainz(), slave_to_the_grind()).await?;

    assert_eq!(mbids.0.as_deref(), Some("sample-release-mbid"));
    assert_eq!(mbids.1.as_deref(), Some("sample-release-group-mbid"));
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn just_pass_on_if_the_album_search_is_null(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    assert_eq!(
        get_release_and_release_group_mbids_for_album(&musicbrainz(), None).await?,
        (None, None)
    );

    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn ask_again_for_an_unknown_release_only_after_a_while(app: Application) -> laravel::Result<()> {
    let http = client::fake().with("musicbrainz.org/*", client::response().json(json!({ "releases": [] })));
    app.freeze_time();
    let search = || {
        Some(AlbumSearch {
            album: "Nothing At All",
            artist: "Nobody",
        })
    };

    assert_eq!(
        get_release_and_release_group_mbids_for_album(&musicbrainz(), search()).await?,
        (None, None)
    );
    get_release_and_release_group_mbids_for_album(&musicbrainz(), search()).await?;
    http.assert_sent_count(1);

    app.travel(8.days());
    get_release_and_release_group_mbids_for_album(&musicbrainz(), search()).await?;
    http.assert_sent_count(2);
    Ok(())
}

// GetAlbumTracksUsingMbidTest

fn fixture_tracks() -> Vec<AlbumTrack> {
    let body = fixture("musicbrainz/recordings.json");
    body["media"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|medium| medium["tracks"].as_array().cloned().unwrap_or_default())
        .map(|track| AlbumTrack {
            title: track["title"].as_str().map(str::to_owned),
            length: track["length"].as_i64(),
            recording: Recording {
                id: track["recording"]["id"].as_str().map(str::to_owned),
            },
        })
        .collect()
}

#[laravel::test]
async fn get_recordings(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("musicbrainz.org/*", http_fixture("musicbrainz/recordings.json"))
        .prevent_stray_requests();
    let expected = fixture_tracks();
    assert!(expected.len() > 1, "the fixture has tracks");

    let tracks = get_album_tracks_using_mbid(&musicbrainz(), Some("sample-mbid")).await?;

    assert_eq!(tracks.as_ref(), Some(&expected));
    http.assert_sent(|request| {
        sent_path(request) == "https://musicbrainz.org/ws/2/release/sample-mbid"
            && sent_query(request) == query(&[("inc", "recordings")])
    });
    assert_eq!(
        cached(&[&"album tracks", &"sample-mbid"]).await?,
        Some(serde_json::to_value(&expected)?)
    );
    Ok(())
}

#[laravel::test]
async fn get_recordings_from_cache(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    let expected = fixture_tracks();
    cache(&[&"album tracks", &"sample-mbid"], serde_json::to_value(&expected)?).await?;

    let tracks = get_album_tracks_using_mbid(&musicbrainz(), Some("sample-mbid")).await?;

    assert_eq!(tracks, Some(expected));
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn just_pass_on_if_the_release_mbid_is_null(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    assert_eq!(get_album_tracks_using_mbid(&musicbrainz(), None).await?, None);

    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn ask_again_for_an_empty_track_list_only_after_a_while(app: Application) -> laravel::Result<()> {
    let http = client::fake().with("musicbrainz.org/*", client::response().json(json!({ "media": [] })));
    app.freeze_time();

    assert_eq!(
        get_album_tracks_using_mbid(&musicbrainz(), Some("sample-mbid")).await?,
        None
    );
    get_album_tracks_using_mbid(&musicbrainz(), Some("sample-mbid")).await?;
    http.assert_sent_count(1);

    app.travel(8.days());
    get_album_tracks_using_mbid(&musicbrainz(), Some("sample-mbid")).await?;
    http.assert_sent_count(2);
    Ok(())
}

// GetAlbumWikidataIdUsingReleaseGroupMbidTest

#[laravel::test]
async fn get_album_wikidata_id(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(
            "musicbrainz.org/*",
            http_fixture("musicbrainz/release-group-rel-urls.json"),
        )
        .prevent_stray_requests();

    let id = get_album_wikidata_id_using_release_group_mbid(&musicbrainz(), Some("sample-mbid")).await?;

    assert_eq!(id.as_deref(), Some("Q1929918"));
    http.assert_sent(|request| {
        sent_path(request) == "https://musicbrainz.org/ws/2/release-group/sample-mbid"
            && sent_query(request) == query(&[("inc", "url-rels")])
    });
    assert_eq!(
        cached(&[&"album wikidata id from release group mbid", &"sample-mbid"]).await?,
        Some(json!("Q1929918"))
    );
    Ok(())
}

#[laravel::test]
async fn get_album_wikidata_id_from_cache(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    cache(
        &[&"album wikidata id from release group mbid", &"sample-mbid"],
        json!("Q1929918"),
    )
    .await?;

    let id = get_album_wikidata_id_using_release_group_mbid(&musicbrainz(), Some("sample-mbid")).await?;

    assert_eq!(id.as_deref(), Some("Q1929918"));
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn just_pass_on_if_the_release_group_mbid_is_null(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    assert_eq!(
        get_album_wikidata_id_using_release_group_mbid(&musicbrainz(), None).await?,
        None
    );

    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn remember_a_release_group_musicbrainz_does_not_know(_app: Application) -> laravel::Result<()> {
    let http = client::fake().with(
        "musicbrainz.org/*",
        client::response().status(404).json(json!({ "error": "Not Found" })),
    );

    get_album_wikidata_id_using_release_group_mbid(&musicbrainz(), Some("sample-mbid")).await?;
    get_album_wikidata_id_using_release_group_mbid(&musicbrainz(), Some("sample-mbid")).await?;

    http.assert_sent_count(1);
    assert!(
        cached(&[&"album wikidata id from release group mbid", &"sample-mbid"])
            .await?
            .is_some()
    );
    Ok(())
}

// GetAlbumYearUsingReleaseMbidTest

#[laravel::test]
async fn read_the_year_of_the_first_release(_app: Application) -> laravel::Result<()> {
    for (name, first_release_date, year) in [
        ("a full date", json!("1991-09-24"), Some(1991)),
        ("a year and month", json!("1991-09"), Some(1991)),
        ("a bare year", json!("1991"), Some(1991)),
        ("no date", json!(""), None),
        ("a missing date", Value::Null, None),
        ("a year followed by junk", json!("1991invalid"), None),
    ] {
        let mbid = format!("sample-release-mbid-{}", name.replace(' ', "-"));
        let http = client::fake().with(
            "musicbrainz.org/*",
            client::response().json(json!({
                "date": "2011-01-01",
                "release-group": { "id": "sample-release-group-mbid", "first-release-date": first_release_date },
            })),
        );

        assert_eq!(
            get_album_year_using_release_mbid(&musicbrainz(), Some(&mbid)).await?,
            year,
            "{name}"
        );
        http.assert_sent(|request| {
            sent_path(request) == format!("https://musicbrainz.org/ws/2/release/{mbid}")
                && sent_query(request) == query(&[("inc", "release-groups")])
        });
    }
    Ok(())
}

#[laravel::test]
async fn get_album_year_from_cache(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    cache(&[&"album year from release mbid", &"sample-release-mbid"], json!(1991)).await?;

    assert_eq!(
        get_album_year_using_release_mbid(&musicbrainz(), Some("sample-release-mbid")).await?,
        Some(1991)
    );
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn just_pass_on_if_the_release_mbid_for_the_year_is_null(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    assert_eq!(get_album_year_using_release_mbid(&musicbrainz(), None).await?, None);

    http.assert_nothing_sent();
    Ok(())
}

// GetArtistWikidataIdUsingMbidTest

#[laravel::test]
async fn get_artist_wikidata_id(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("musicbrainz.org/*", http_fixture("musicbrainz/artist-rel-urls.json"))
        .prevent_stray_requests();

    let id = get_artist_wikidata_id_using_mbid(&musicbrainz(), Some("sample-mbid")).await?;

    assert_eq!(id.as_deref(), Some("Q461269"));
    http.assert_sent(|request| {
        sent_path(request) == "https://musicbrainz.org/ws/2/artist/sample-mbid"
            && sent_query(request) == query(&[("inc", "url-rels")])
    });
    assert_eq!(
        cached(&[&"artist wikidata id from mbid", &"sample-mbid"]).await?,
        Some(json!("Q461269"))
    );
    Ok(())
}

#[laravel::test]
async fn get_artist_wikidata_id_from_cache(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    cache(&[&"artist wikidata id from mbid", &"sample-mbid"], json!("Q461269")).await?;

    let id = get_artist_wikidata_id_using_mbid(&musicbrainz(), Some("sample-mbid")).await?;

    assert_eq!(id.as_deref(), Some("Q461269"));
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn just_pass_on_if_the_artist_mbid_is_null(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    assert_eq!(get_artist_wikidata_id_using_mbid(&musicbrainz(), None).await?, None);

    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn remember_an_artist_mbid_musicbrainz_does_not_know(_app: Application) -> laravel::Result<()> {
    let http = client::fake().with(
        "musicbrainz.org/*",
        client::response().status(404).json(json!({ "error": "Not Found" })),
    );

    get_artist_wikidata_id_using_mbid(&musicbrainz(), Some("sample-mbid")).await?;
    get_artist_wikidata_id_using_mbid(&musicbrainz(), Some("sample-mbid")).await?;

    http.assert_sent_count(1);
    assert!(
        cached(&[&"artist wikidata id from mbid", &"sample-mbid"])
            .await?
            .is_some()
    );
    Ok(())
}

// GetArtistImageUsingWikidataIdTest

const EXPECTED_IMAGE: &str =
    "https://commons.wikimedia.org/wiki/Special:FilePath/Skid%20Row%20live%201991.jpg?width=640";

#[laravel::test]
async fn pick_the_preferred_image_and_skip_deprecated_and_valueless_ones(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("www.wikidata.org/*", http_fixture("wikidata/entity-with-image.json"))
        .prevent_stray_requests();

    let image = get_artist_image_using_wikidata_id(&Connector::wikidata(), Some("Q461269")).await?;

    assert_eq!(image.as_deref(), Some(EXPECTED_IMAGE));
    http.assert_sent(|request| {
        sent_path(request) == "https://www.wikidata.org/wiki/Special:EntityData/Q461269"
            && request.has_header("accept", "application/json")
    });
    assert_eq!(
        cached(&[&"artist image from wikidata id", &"Q461269"]).await?,
        Some(json!(EXPECTED_IMAGE))
    );
    Ok(())
}

#[laravel::test]
async fn get_no_image_when_the_entity_has_none(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with("www.wikidata.org/*", http_fixture("wikidata/entity.json"))
        .prevent_stray_requests();

    assert_eq!(
        get_artist_image_using_wikidata_id(&Connector::wikidata(), Some("Q461269")).await?,
        None
    );
    Ok(())
}

#[laravel::test]
async fn get_artist_image_from_cache(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    cache(&[&"artist image from wikidata id", &"Q461269"], json!(EXPECTED_IMAGE)).await?;

    let image = get_artist_image_using_wikidata_id(&Connector::wikidata(), Some("Q461269")).await?;

    assert_eq!(image.as_deref(), Some(EXPECTED_IMAGE));
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn just_pass_on_if_the_wikidata_id_for_the_image_is_null(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    assert_eq!(
        get_artist_image_using_wikidata_id(&Connector::wikidata(), None).await?,
        None
    );

    http.assert_nothing_sent();
    Ok(())
}

// GetWikipediaPageTitleUsingWikidataIdTest

#[laravel::test]
async fn get_wikipedia_page_title(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("www.wikidata.org/*", http_fixture("wikidata/entity.json"))
        .prevent_stray_requests();

    let title = get_wikipedia_page_title_using_wikidata_id(&Connector::wikidata(), Some("Q461269")).await?;

    assert_eq!(title.as_deref(), Some("Skid Row (American band)"));
    http.assert_sent(|request| sent_path(request) == "https://www.wikidata.org/wiki/Special:EntityData/Q461269");
    assert_eq!(
        cached(&[&"wikipedia page title from wikidata id", &"Q461269"]).await?,
        Some(json!("Skid Row (American band)"))
    );
    Ok(())
}

#[laravel::test]
async fn get_wikipedia_page_title_from_cache(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    cache(
        &[&"wikipedia page title from wikidata id", &"Q461269"],
        json!("How’d that get in there?"),
    )
    .await?;

    let title = get_wikipedia_page_title_using_wikidata_id(&Connector::wikidata(), Some("Q461269")).await?;

    assert_eq!(title.as_deref(), Some("How’d that get in there?"));
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn just_pass_on_if_the_wikidata_id_for_the_title_is_null(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    assert_eq!(
        get_wikipedia_page_title_using_wikidata_id(&Connector::wikidata(), None).await?,
        None
    );

    http.assert_nothing_sent();
    Ok(())
}

// GetWikipediaPageSummaryUsingPageTitleTest

#[laravel::test]
async fn get_page_summary(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("en.wikipedia.org/*", http_fixture("wikipedia/artist-page-summary.json"))
        .prevent_stray_requests();
    app.freeze_time();
    let json = fixture("wikipedia/artist-page-summary.json");
    let expected = json!({
        "extract": json["extract"],
        "extract_html": json["extract_html"],
        "content_urls": { "desktop": { "page": json["content_urls"]["desktop"]["page"] } },
        "thumbnail": { "source": json["thumbnail"]["source"] },
    });

    let summary =
        get_wikipedia_page_summary_using_page_title(&Connector::wikipedia(), Some("Skid Row (American band)")).await?;

    assert_eq!(summary.as_ref(), Some(&expected));
    http.assert_sent(|request| {
        sent_path(request) == "https://en.wikipedia.org/api/rest_v1/page/summary/Skid%20Row%20(American%20band)"
    });
    let parts: [&dyn Display; 2] = [&"wikipedia page summary from page title", &"Skid Row (American band)"];
    assert_eq!(cached(&parts).await?, Some(expected));

    // Remembered until the same time next month, not for good.
    let next_month = laravel::now().checked_add(1.month())?;
    app.travel_to(next_month.timestamp() - 1.second());
    assert!(cached(&parts).await?.is_some());
    app.travel(1.second());
    assert_eq!(cached(&parts).await?, None);
    Ok(())
}

#[laravel::test]
async fn get_page_summary_from_cache(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    let summary = json!({ "Spider Man": "How’d that get in there?" });
    cache(
        &[&"wikipedia page summary from page title", &"Skid Row (American band)"],
        summary.clone(),
    )
    .await?;

    let found =
        get_wikipedia_page_summary_using_page_title(&Connector::wikipedia(), Some("Skid Row (American band)")).await?;

    assert_eq!(found, Some(summary));
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn just_pass_on_if_the_page_title_is_null(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    assert_eq!(
        get_wikipedia_page_summary_using_page_title(&Connector::wikipedia(), None).await?,
        None
    );

    http.assert_nothing_sent();
    Ok(())
}

// CoverArtArchiveServiceTest

const RELEASE_MBID: &str = "c771f7fc-9e62-4349-a2e3-ceaf7122bf5b";
const RELEASE_GROUP_MBID: &str = "1b022e01-4da6-387b-8658-8678046e4cef";
const EXPECTED_COVER: &str =
    "https://coverartarchive.org/release/c771f7fc-9e62-4349-a2e3-ceaf7122bf5b/30501372565-1200.jpg";

/// The user who owns the artists and albums below.
async fn owner() -> laravel::Result<User> {
    let organization = Organization::default_organization().await?;

    create!(User {
        organization_id: &organization.id,
        name: "Owner",
        email: "owner@koel.test",
        password: "secret-password",
        ..
    })
    .await
}

async fn album(mbid: Option<&str>) -> laravel::Result<Album> {
    let artist = artist(None).await?;
    let album = create!(Album {
        user_id: artist.user_id,
        artist: &artist,
        artist_name: artist.name(),
        raw_name: "Slave to the Grind",
        mbid: mbid,
    })
    .await?;
    Ok(album)
}

/// MusicBrainz's answer with the release's group, which the service looks up with the
/// application's limiter.
fn release_group_of_the_release() -> client::FakeResponse {
    client::response().json(json!({ "release-group": { "id": RELEASE_GROUP_MBID } }))
}

#[laravel::test]
async fn find_the_front_cover_of_the_release(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(
            &format!("coverartarchive.org/release/{RELEASE_MBID}"),
            http_fixture("cover-art-archive/front-cover.json"),
        )
        .prevent_stray_requests();

    let cover = cover_art_archive::try_get_album_cover(&album(Some(RELEASE_MBID)).await?).await?;

    assert_eq!(cover.as_deref(), Some(EXPECTED_COVER));
    http.assert_sent_count(1);
    Ok(())
}

#[laravel::test]
async fn fall_back_to_the_release_group_when_the_release_has_no_cover(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("musicbrainz.org/*", release_group_of_the_release())
        .with(
            &format!("coverartarchive.org/release/{RELEASE_MBID}"),
            client::response().status(404),
        )
        .with(
            &format!("coverartarchive.org/release-group/{RELEASE_GROUP_MBID}"),
            http_fixture("cover-art-archive/front-cover.json"),
        )
        .prevent_stray_requests();

    let cover = cover_art_archive::try_get_album_cover(&album(Some(RELEASE_MBID)).await?).await?;

    assert_eq!(cover.as_deref(), Some(EXPECTED_COVER));
    http.assert_sent(|request| {
        sent_path(request) == format!("https://coverartarchive.org/release-group/{RELEASE_GROUP_MBID}")
    });
    http.assert_sent(|request| {
        sent_path(request) == format!("https://musicbrainz.org/ws/2/release/{RELEASE_MBID}")
            && sent_query(request) == query(&[("inc", "release-groups")])
    });
    Ok(())
}

#[laravel::test]
async fn find_nothing_when_neither_the_release_nor_its_group_has_a_cover(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with("musicbrainz.org/*", release_group_of_the_release())
        .with(
            &format!("coverartarchive.org/release/{RELEASE_MBID}"),
            client::response().status(404),
        )
        .with(
            &format!("coverartarchive.org/release-group/{RELEASE_GROUP_MBID}"),
            client::response().status(404),
        )
        .prevent_stray_requests();

    assert_eq!(
        cover_art_archive::try_get_album_cover(&album(Some(RELEASE_MBID)).await?).await?,
        None
    );
    Ok(())
}

#[laravel::test]
async fn ask_the_archive_for_nothing_when_the_album_has_no_identifier(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    assert_eq!(cover_art_archive::try_get_album_cover(&album(None).await?).await?, None);

    http.assert_nothing_sent();
    Ok(())
}

fn without_musicbrainz() -> Application {
    app::testing::configure().with_env("USE_MUSICBRAINZ", "false").create()
}

#[laravel::test(app = without_musicbrainz)]
async fn ask_the_archive_for_nothing_when_musicbrainz_is_disabled(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    assert_eq!(
        cover_art_archive::try_get_album_cover(&album(Some(RELEASE_MBID)).await?).await?,
        None
    );

    http.assert_nothing_sent();
    Ok(())
}

// WikidataServiceTest

async fn artist(mbid: Option<&str>) -> laravel::Result<Artist> {
    create!(Artist {
        user_id: owner().await?.id,
        raw_name: "Skid Row",
        mbid: mbid,
    })
    .await
}

#[laravel::test]
async fn get_the_artist_image(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("musicbrainz.org/*", http_fixture("musicbrainz/artist-rel-urls.json"))
        .with("www.wikidata.org/*", http_fixture("wikidata/entity-with-image.json"))
        .prevent_stray_requests();

    let image = wikidata::try_get_artist_image(&artist(Some("6da0515e-a27d-449d-84cc-00713c38a140")).await?).await?;

    assert_eq!(image.as_deref(), Some(EXPECTED_IMAGE));
    http.assert_sent(|request| {
        sent_path(request) == "https://musicbrainz.org/ws/2/artist/6da0515e-a27d-449d-84cc-00713c38a140"
    });
    http.assert_sent(|request| sent_path(request) == "https://www.wikidata.org/wiki/Special:EntityData/Q461269");
    Ok(())
}

#[laravel::test]
async fn get_no_artist_image_without_an_artist_mbid(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    assert_eq!(wikidata::try_get_artist_image(&artist(None).await?).await?, None);

    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn get_no_artist_image_when_musicbrainz_is_disabled(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    assert_eq!(
        wikidata::try_get_artist_image(&artist(Some("6da0515e-a27d-449d-84cc-00713c38a140")).await?).await?,
        None
    );

    http.assert_nothing_sent();
    Ok(())
}
