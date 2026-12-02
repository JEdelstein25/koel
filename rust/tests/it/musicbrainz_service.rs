//! Ports of tests/Unit/Services/Integrations/MusicBrainzServiceTest.php,
//! tests/Integration/Services/Integrations/MusicBrainzServiceTest.php and
//! tests/Integration/Services/Integrations/MbidServiceTest.php.
//!
//! PHP's integration tests mock the pipeline steps; here the services run the real steps (and
//! their encyclopedia store) on faked HTTP, answering with the PHP fixtures in
//! tests/fixtures/{musicbrainz,wikidata,wikipedia} or with the step outputs PHP's mocks return. A
//! step that throws in PHP's mocks is a failing request here, which the step itself turns into
//! "nothing found", so the services' own rescue is covered by the unit tests at the top.

use std::path::Path;
use std::time::Duration;

use app::models::{Album, Artist, Song};
use app::services::integrations::mbid;
use app::services::integrations::musicbrainz::{
    get_album_information, get_artist_information, rescue_unless_musicbrainz_is_busy,
};
use app::services::integrations::musicbrainz_rate_limiter::{MusicBrainzBusy, MusicBrainzRateLimiter};
use app::testing::{http_fixture, sent_path, sent_query};
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const ARTIST_SEARCH: &str = "musicbrainz.org/ws/2/artist?*";
const ARTIST_RELATIONS: &str = "musicbrainz.org/ws/2/artist/*";
const RELEASE_SEARCH: &str = "musicbrainz.org/ws/2/release?*";
const RECORDINGS: &str = "musicbrainz.org/ws/2/release/*inc=recordings";
const RELEASE_GROUP: &str = "musicbrainz.org/ws/2/release/*inc=release-groups";
const RELEASE_GROUP_RELATIONS: &str = "musicbrainz.org/ws/2/release-group/*";
const WIKIDATA: &str = "www.wikidata.org/*";
const WIKIPEDIA: &str = "en.wikipedia.org/*";

/// The application's MusicBrainz limiter never waits, as PHP's TestCase sets
/// `requestIntervalSeconds: 0`.
fn unlimited(app: &Application) {
    app.swap(MusicBrainzRateLimiter::new("sync").request_interval(Duration::ZERO));
}

fn fixture(path: &str) -> Value {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/fixtures")
        .join(path);
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}

fn without_musicbrainz() -> Application {
    app::testing::configure().with_env("USE_MUSICBRAINZ", "false").create()
}

async fn artist(name: &str, mbid: Option<&str>) -> laravel::Result<Artist> {
    create!(Artist::factory() {
        raw_name: name,
        mbid: mbid,
    })
    .await
}

// Unit: MusicBrainzServiceTest

#[laravel::test]
async fn rethrow_when_musicbrainz_is_busy(_app: Application) -> laravel::Result<()> {
    let error = rescue_unless_musicbrainz_is_busy(async { Err::<&str, _>(MusicBrainzBusy.into()) }, async || {
        Ok("fallback")
    })
    .await
    .expect_err("the busy lookup was rescued");

    assert!(error.is::<MusicBrainzBusy>(), "{error}");
    Ok(())
}

#[laravel::test]
async fn fall_back_on_other_failures(_app: Application) -> laravel::Result<()> {
    let result = rescue_unless_musicbrainz_is_busy(async { Err::<&str, _>(laravel::Error::msg("Boom")) }, async || {
        Ok("fallback")
    })
    .await?;

    assert_eq!(result, "fallback");
    Ok(())
}

#[laravel::test]
async fn return_none_on_other_failures_without_a_fallback(_app: Application) -> laravel::Result<()> {
    let result = rescue_unless_musicbrainz_is_busy(
        async { Err::<Option<String>, _>(laravel::Error::msg("Boom")) },
        async || Ok(None),
    )
    .await?;

    assert_eq!(result, None);
    Ok(())
}

// Integration: MusicBrainzServiceTest

#[laravel::test]
async fn get_the_artist_information(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let http = client::fake()
        .with(ARTIST_SEARCH, http_fixture("musicbrainz/artist-search.json"))
        .with(ARTIST_RELATIONS, http_fixture("musicbrainz/artist-rel-urls.json"))
        .with(WIKIDATA, http_fixture("wikidata/entity.json"))
        .with(WIKIPEDIA, http_fixture("wikipedia/artist-page-summary.json"))
        .prevent_stray_requests();

    let info = get_artist_information(&artist("Skid Row", None).await?).await?;

    assert_eq!(
        serde_json::to_value(info)?,
        json!({
            "url": "https://en.wikipedia.org/wiki/Skid_Row_(American_band)",
            "image": "https://upload.wikimedia.org/wikipedia/commons/thumb/3/3b/2023_Sweden_Rock_-_3330_%2853049443466%29.jpg/330px-2023_Sweden_Rock_-_3330_%2853049443466%29.jpg",
            "bio": {
                "summary": "Skid Row is an American rock band formed in 1986…",
                "full": "<p><b>Skid Row</b> is an American rock band formed in 1986…</p>",
            },
        })
    );
    http.assert_sent(|request| {
        sent_path(request) == "https://musicbrainz.org/ws/2/artist"
            && sent_query(request)["query"] == r#"artist:"Skid Row""#
    });
    http.assert_sent(|request| {
        sent_path(request) == "https://musicbrainz.org/ws/2/artist/6da0515e-a27d-449d-84cc-00713c38a140"
    });
    http.assert_sent(|request| sent_path(request) == "https://www.wikidata.org/wiki/Special:EntityData/Q461269");
    http.assert_sent(|request| {
        sent_path(request).starts_with("https://en.wikipedia.org/api/rest_v1/page/summary/Skid")
    });
    Ok(())
}

#[laravel::test]
async fn look_up_the_artist_by_its_stored_mbid_without_searching(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let http = client::fake()
        .with(ARTIST_RELATIONS, http_fixture("musicbrainz/artist-rel-urls.json"))
        .with(WIKIDATA, http_fixture("wikidata/entity.json"))
        .with(WIKIPEDIA, http_fixture("wikipedia/artist-page-summary.json"))
        .prevent_stray_requests();

    let info = get_artist_information(&artist("Skid Row", Some("mbid-from-tags")).await?).await?;

    assert!(info.is_some());
    http.assert_sent(|request| sent_path(request) == "https://musicbrainz.org/ws/2/artist/mbid-from-tags");
    http.assert_not_sent(|request| sent_path(request) == "https://musicbrainz.org/ws/2/artist");
    Ok(())
}

#[laravel::test]
async fn get_no_artist_information_upon_any_error_in_the_pipeline(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = client::fake()
        .with(ARTIST_SEARCH, http_fixture("musicbrainz/artist-search.json"))
        .with(ARTIST_RELATIONS, client::response().status(500))
        .prevent_stray_requests();

    assert_eq!(get_artist_information(&artist("Skid Row", None).await?).await?, None);
    Ok(())
}

#[laravel::test]
async fn get_no_information_for_unknown_or_various_artists(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    for name in [Artist::UNKNOWN_NAME, Artist::VARIOUS_NAME] {
        assert_eq!(get_artist_information(&artist(name, None).await?).await?, None);
    }

    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn get_no_information_when_musicbrainz_is_disabled(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    let artist = artist("Skid Row", None).await?;
    let album = album_of(&artist, &[]).await?;

    assert_eq!(get_artist_information(&artist).await?, None);
    assert_eq!(get_album_information(&album).await?, None);

    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn pass_on_a_busy_musicbrainz(app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    app.freeze_time();
    // A limiter that doesn't wait for a slot, whose only slot this second is taken.
    let limiter = MusicBrainzRateLimiter::new("redis");
    limiter.take_request_slot().await?;
    app.swap(limiter);
    let artist = artist("Skid Row", None).await?;

    let error = get_artist_information(&artist)
        .await
        .expect_err("the busy lookup was rescued");
    assert!(error.is::<MusicBrainzBusy>(), "{error}");
    let error = get_album_information(&album_of(&artist, &[]).await?)
        .await
        .expect_err("the busy lookup was rescued");
    assert!(error.is::<MusicBrainzBusy>(), "{error}");

    http.assert_nothing_sent();
    Ok(())
}

/// The fixture's tracks, as MusicBrainz lists them on the release.
fn fixture_tracks() -> Vec<Value> {
    fixture("musicbrainz/recordings.json")["media"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|medium| medium["tracks"].as_array().unwrap().clone())
        .collect()
}

/// Wikidata's entity `id`, whose English Wikipedia page is `title`.
fn wikidata_entity(id: &str, title: &str) -> client::FakeResponse {
    client::response().json(json!({ "entities": { id: { "sitelinks": { "enwiki": { "title": title } } } } }))
}

#[laravel::test]
async fn get_the_album_information(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let wikidata_id = fixture("musicbrainz/release-group-rel-urls.json")["relations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|relation| relation["type"] == "wikidata")
        .and_then(|relation| {
            relation["url"]["resource"]
                .as_str()?
                .rsplit('/')
                .next()
                .map(str::to_owned)
        })
        .unwrap();
    let http = client::fake()
        .with(RELEASE_SEARCH, http_fixture("musicbrainz/release-search.json"))
        .with(RECORDINGS, http_fixture("musicbrainz/recordings.json"))
        .with(
            RELEASE_GROUP_RELATIONS,
            http_fixture("musicbrainz/release-group-rel-urls.json"),
        )
        .with(WIKIDATA, wikidata_entity(&wikidata_id, "Slave to the Grind"))
        .with(WIKIPEDIA, http_fixture("wikipedia/album-page-summary.json"))
        .prevent_stray_requests();
    let album = album_of(&artist("Skid Row", None).await?, &[]).await?;

    let info = get_album_information(&album).await?.expect("album information");

    let summary = fixture("wikipedia/album-page-summary.json");
    assert_eq!(info.url.as_deref(), summary["content_urls"]["desktop"]["page"].as_str());
    assert_eq!(info.cover.as_deref(), summary["thumbnail"]["source"].as_str());
    assert!(!info.wiki.full.is_empty());
    let tracks = serde_json::to_value(&info.tracks)?;
    assert_eq!(tracks.as_array().unwrap().len(), fixture_tracks().len());
    assert_eq!(
        tracks[0],
        json!({
            "title": "Make It",
            "length": 225,
            "url": "https://musicbrainz.org/recording/fe67ff29-a470-4c5c-9b0a-080162bae8dd",
        })
    );
    http.assert_sent(|request| {
        sent_path(request) == "https://musicbrainz.org/ws/2/release"
            && sent_query(request)["query"].contains(r#"release:"Slave to the Grind""#)
            && sent_query(request)["query"].contains(r#"artist:"Skid Row""#)
    });
    http.assert_sent(|request| sent_path(request) == "https://musicbrainz.org/ws/2/release/sample-release-mbid");
    http.assert_sent(|request| {
        sent_path(request) == "https://musicbrainz.org/ws/2/release-group/sample-release-group-mbid"
    });
    Ok(())
}

#[laravel::test]
async fn use_a_known_release_identifier_instead_of_searching(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let http = client::fake()
        .with(
            RELEASE_GROUP,
            client::response().json(json!({ "release-group": { "id": "sample-release-group-mbid" } })),
        )
        .with(RECORDINGS, client::response().json(json!({ "media": [] })))
        .with(
            RELEASE_GROUP_RELATIONS,
            http_fixture("musicbrainz/release-group-rel-urls.json"),
        )
        .with(WIKIDATA, wikidata_entity("Q1929918", "Slave to the Grind"))
        .with(WIKIPEDIA, http_fixture("wikipedia/album-page-summary.json"))
        .prevent_stray_requests();
    let mut album = album_of(&artist("Skid Row", None).await?, &[]).await?;
    album.set_mbid_if_missing(Some("release-mbid-from-tags")).await?;

    assert!(get_album_information(&album).await?.is_some());

    http.assert_not_sent(|request| sent_path(request) == "https://musicbrainz.org/ws/2/release");
    http.assert_sent(|request| {
        sent_path(request) == "https://musicbrainz.org/ws/2/release/release-mbid-from-tags"
            && sent_query(request)["inc"] == "recordings"
    });
    http.assert_sent(|request| {
        sent_path(request) == "https://musicbrainz.org/ws/2/release-group/sample-release-group-mbid"
    });
    Ok(())
}

#[laravel::test]
async fn link_to_the_release_on_musicbrainz_when_wikipedia_has_nothing(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = client::fake()
        .with(RELEASE_SEARCH, http_fixture("musicbrainz/release-search.json"))
        .with(RECORDINGS, http_fixture("musicbrainz/recordings.json"))
        .with(
            RELEASE_GROUP_RELATIONS,
            client::response().json(json!({ "relations": [] })),
        )
        .prevent_stray_requests();
    let album = album_of(&artist("Skid Row", None).await?, &[]).await?;

    let info = get_album_information(&album).await?.expect("album information");

    assert_eq!(
        info.url.as_deref(),
        Some("https://musicbrainz.org/release/sample-release-mbid")
    );
    assert_eq!(info.cover, None);
    assert_eq!(info.tracks.len(), fixture_tracks().len());
    Ok(())
}

#[laravel::test]
async fn get_no_album_information_upon_any_error_in_the_pipeline(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = client::fake()
        .with(RELEASE_SEARCH, client::response().status(500))
        .prevent_stray_requests();
    let album = album_of(&artist("Skid Row", None).await?, &[]).await?;

    assert_eq!(get_album_information(&album).await?, None);
    Ok(())
}

#[laravel::test]
async fn get_no_information_for_an_unidentifiable_album(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    let unknown_album = create!(Album::factory() {
        artist: &artist("Skid Row", None).await?,
        raw_name: Album::UNKNOWN_NAME,
    })
    .await?;
    let by_unknown_artist = album_of(&artist(Artist::UNKNOWN_NAME, None).await?, &[]).await?;

    assert_eq!(get_album_information(&unknown_album).await?, None);
    assert_eq!(get_album_information(&by_unknown_artist).await?, None);

    http.assert_nothing_sent();
    Ok(())
}

// Integration: MbidServiceTest

/// "Slave to the Grind" by `artist`, with a song of each title.
async fn album_of(artist: &Artist, titles: &[&str]) -> laravel::Result<Album> {
    let album = create!(Album::factory() {
        artist: artist,
        artist_name: artist.name(),
        raw_name: "Slave to the Grind",
    })
    .await?;
    for title in titles {
        create!(Song::factory() {
            album: &album,
            raw_title: *title,
        })
        .await?;
    }

    Ok(album)
}

async fn make_album_with(titles: &[&str]) -> laravel::Result<Album> {
    album_of(&artist("Skid Row", None).await?, titles).await
}

/// MusicBrainz finds `sample-artist-mbid` for any artist name.
fn fake_artist_lookup(http: client::HttpFake) -> client::HttpFake {
    http.with(
        ARTIST_SEARCH,
        client::response().json(json!({ "artists": [{ "id": "sample-artist-mbid" }] })),
    )
}

/// MusicBrainz finds the release `sample-album-mbid` for any album, with a track of each title.
fn fake_album_lookups(http: client::HttpFake, titles: &[&str]) -> client::HttpFake {
    let tracks: Vec<Value> = titles
        .iter()
        .enumerate()
        .map(|(index, title)| {
            json!({
                "id": format!("track-mbid-{index}"),
                "title": title,
                "recording": { "id": format!("recording-mbid-{index}") },
            })
        })
        .collect();

    http.with(
        RELEASE_SEARCH,
        client::response().json(json!({ "releases": [{ "id": "sample-album-mbid" }] })),
    )
    .with(
        RECORDINGS,
        client::response().json(json!({ "media": [{ "tracks": tracks }] })),
    )
}

/// MusicBrainz dates any release's group 1991.
fn fake_year_lookup(http: client::HttpFake) -> client::HttpFake {
    http.with(
        RELEASE_GROUP,
        client::response().json(json!({ "release-group": { "first-release-date": "1991-06-11" } })),
    )
}

async fn song_mbids(album: &Album) -> laravel::Result<Vec<(String, Option<String>)>> {
    let mut songs: Vec<(String, Option<String>)> = album
        .songs()
        .get()
        .await?
        .into_iter()
        .map(|song| (song.title(), song.mbid))
        .collect();
    songs.sort();

    Ok(songs)
}

async fn first_song_mbid(album: &Album) -> laravel::Result<Option<String>> {
    Ok(song_mbids(album).await?.remove(0).1)
}

async fn fresh_album(album: &Album) -> laravel::Result<Album> {
    Album::find_or_fail(album.id.clone()).await
}

async fn fresh_artist(artist: &Artist) -> laravel::Result<Artist> {
    Artist::find_or_fail(artist.id.clone()).await
}

#[laravel::test]
async fn fetch_and_store_artist_mbid(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = fake_artist_lookup(client::fake()).prevent_stray_requests();
    let mut artist = artist("Skid Row", None).await?;

    mbid::fetch_and_store_artist_mbid(&mut artist).await;

    assert_eq!(artist.mbid.as_deref(), Some("sample-artist-mbid"));
    assert_eq!(fresh_artist(&artist).await?.mbid.as_deref(), Some("sample-artist-mbid"));
    Ok(())
}

#[laravel::test]
async fn keep_existing_artist_mbid(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = fake_artist_lookup(client::fake()).prevent_stray_requests();
    let mut artist = artist("Skid Row", Some("mbid-from-tags")).await?;

    mbid::fetch_and_store_artist_mbid(&mut artist).await;

    assert_eq!(fresh_artist(&artist).await?.mbid.as_deref(), Some("mbid-from-tags"));
    Ok(())
}

#[laravel::test]
async fn store_nothing_when_the_artist_is_unknown_to_musicbrainz(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = client::fake()
        .with(ARTIST_SEARCH, client::response().json(json!({ "artists": [] })))
        .prevent_stray_requests();
    let mut artist = artist("Skid Row", None).await?;

    mbid::fetch_and_store_artist_mbid(&mut artist).await;

    assert_eq!(fresh_artist(&artist).await?.mbid, None);
    Ok(())
}

#[laravel::test]
async fn store_nothing_for_an_unknown_artist(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = fake_artist_lookup(client::fake()).prevent_stray_requests();
    let mut artist = artist(Artist::UNKNOWN_NAME, None).await?;

    mbid::fetch_and_store_artist_mbid(&mut artist).await;

    assert_eq!(fresh_artist(&artist).await?.mbid, None);
    Ok(())
}

#[laravel::test]
async fn fetch_and_store_album_and_recording_mbids(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = fake_album_lookups(client::fake(), &["Monkey Business", "Slave to the Grind"]).prevent_stray_requests();
    let mut album = make_album_with(&["Monkey Business", "Slave to the Grind"]).await?;

    mbid::fetch_and_store_album_mbids(&mut album).await;

    assert_eq!(fresh_album(&album).await?.mbid.as_deref(), Some("sample-album-mbid"));
    assert_eq!(
        song_mbids(&album).await?,
        [
            ("Monkey Business".to_owned(), Some("recording-mbid-0".to_owned())),
            ("Slave to the Grind".to_owned(), Some("recording-mbid-1".to_owned())),
        ]
    );
    Ok(())
}

#[laravel::test]
async fn keep_existing_album_and_recording_mbids(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = fake_album_lookups(client::fake(), &["Monkey Business"]).prevent_stray_requests();
    let mut album = make_album_with(&["Monkey Business"]).await?;
    album.set_mbid_if_missing(Some("album-mbid-from-tags")).await?;
    let mut song = album.songs().first().await?.expect("a song");
    song.set_mbid_if_missing(Some("recording-mbid-from-tags")).await?;

    mbid::fetch_and_store_album_mbids(&mut album).await;

    assert_eq!(fresh_album(&album).await?.mbid.as_deref(), Some("album-mbid-from-tags"));
    assert_eq!(
        first_song_mbid(&album).await?.as_deref(),
        Some("recording-mbid-from-tags")
    );
    Ok(())
}

#[laravel::test]
async fn skip_the_artist_search_when_the_mbid_is_already_known(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    let mut artist = artist("Skid Row", Some("mbid-from-tags")).await?;

    mbid::fetch_and_store_artist_mbid(&mut artist).await;

    assert_eq!(fresh_artist(&artist).await?.mbid.as_deref(), Some("mbid-from-tags"));
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn look_up_recordings_using_the_known_album_mbid_without_searching(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let http = client::fake()
        .with(
            RECORDINGS,
            client::response().json(json!({
                "media": [{ "tracks": [{ "title": "Monkey Business", "recording": { "id": "recording-mbid-0" } }] }],
            })),
        )
        .prevent_stray_requests();
    let mut album = make_album_with(&["Monkey Business"]).await?;
    album.set_mbid_if_missing(Some("album-mbid-from-tags")).await?;

    mbid::fetch_and_store_album_mbids(&mut album).await;

    http.assert_sent(|request| sent_path(request) == "https://musicbrainz.org/ws/2/release/album-mbid-from-tags");
    http.assert_not_sent(|request| sent_path(request) == "https://musicbrainz.org/ws/2/release");
    assert_eq!(first_song_mbid(&album).await?.as_deref(), Some("recording-mbid-0"));
    Ok(())
}

#[laravel::test]
async fn match_recordings_regardless_of_title_casing_and_padding(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = fake_album_lookups(client::fake(), &["  MONKEY BUSINESS "]).prevent_stray_requests();
    let mut album = make_album_with(&["Monkey Business"]).await?;

    mbid::fetch_and_store_album_mbids(&mut album).await;

    assert_eq!(first_song_mbid(&album).await?.as_deref(), Some("recording-mbid-0"));
    Ok(())
}

#[laravel::test]
async fn store_no_recording_mbid_when_the_release_is_a_different_album(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = fake_album_lookups(client::fake(), &["A Totally Different Song"]).prevent_stray_requests();
    let mut album = make_album_with(&["Monkey Business"]).await?;

    mbid::fetch_and_store_album_mbids(&mut album).await;

    assert_eq!(fresh_album(&album).await?.mbid.as_deref(), Some("sample-album-mbid"));
    assert_eq!(first_song_mbid(&album).await?, None);
    Ok(())
}

#[laravel::test]
async fn store_no_recording_mbid_for_ambiguous_titles(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = fake_album_lookups(client::fake(), &["Monkey Business", "Monkey Business"]).prevent_stray_requests();
    let mut album = make_album_with(&["Monkey Business"]).await?;

    mbid::fetch_and_store_album_mbids(&mut album).await;

    assert_eq!(first_song_mbid(&album).await?, None);
    Ok(())
}

#[laravel::test]
async fn store_nothing_when_the_album_is_unknown_to_musicbrainz(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = client::fake()
        .with(RELEASE_SEARCH, client::response().json(json!({ "releases": [] })))
        .prevent_stray_requests();
    let mut album = make_album_with(&["Monkey Business"]).await?;

    mbid::fetch_and_store_album_mbids(&mut album).await;

    assert_eq!(fresh_album(&album).await?.mbid, None);
    Ok(())
}

fn with_lastfm() -> Application {
    app::testing::configure()
        .with_envs([
            ("LASTFM_API_KEY", "key"),
            ("LASTFM_API_SECRET", "secret"),
            ("USE_MUSICBRAINZ", "true"),
        ])
        .create()
}

/// Only one service ever supplies entries, and Last.fm wins when configured; identifiers must
/// not depend on that, since they are useful regardless of who writes the prose.
#[laravel::test(app = with_lastfm)]
async fn fetch_and_store_even_when_lastfm_supplies_encyclopedia_entries(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = fake_artist_lookup(client::fake()).prevent_stray_requests();
    let mut artist = artist("Skid Row", None).await?;

    mbid::fetch_and_store_artist_mbid(&mut artist).await;

    assert_eq!(fresh_artist(&artist).await?.mbid.as_deref(), Some("sample-artist-mbid"));
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn store_nothing_when_musicbrainz_is_disabled(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    // Let every lookup succeed, so nothing being stored can only be the disabled flag's doing.
    let http = fake_album_lookups(fake_artist_lookup(client::fake()), &["Monkey Business"]);
    let mut artist = artist("Skid Row", None).await?;
    let mut album = make_album_with(&["Monkey Business"]).await?;

    mbid::fetch_and_store_artist_mbid(&mut artist).await;
    mbid::fetch_and_store_album_mbids(&mut album).await;

    assert_eq!(fresh_artist(&artist).await?.mbid, None);
    assert_eq!(fresh_album(&album).await?.mbid, None);
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn store_no_recording_mbid_when_two_songs_share_a_title(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = fake_album_lookups(client::fake(), &["Monkey Business"]).prevent_stray_requests();
    let mut album = make_album_with(&["Monkey Business", "Monkey Business"]).await?;

    mbid::fetch_and_store_album_mbids(&mut album).await;

    assert_eq!(fresh_album(&album).await?.mbid.as_deref(), Some("sample-album-mbid"));
    assert!(song_mbids(&album).await?.iter().all(|(_, mbid)| mbid.is_none()));
    Ok(())
}

#[laravel::test]
async fn store_nothing_while_musicbrainz_is_busy(app: Application) -> laravel::Result<()> {
    let http = fake_album_lookups(fake_artist_lookup(client::fake()), &["Monkey Business"]);
    app.freeze_time();
    let limiter = MusicBrainzRateLimiter::new("redis");
    limiter.take_request_slot().await?;
    app.swap(limiter);
    let mut artist = artist("Skid Row", None).await?;
    let mut album = make_album_with(&["Monkey Business"]).await?;

    mbid::fetch_and_store_artist_mbid(&mut artist).await;
    mbid::fetch_and_store_album_mbids(&mut album).await;

    assert_eq!(fresh_artist(&artist).await?.mbid, None);
    assert_eq!(fresh_album(&album).await?.mbid, None);
    http.assert_nothing_sent();
    Ok(())
}

async fn album_with_year(mbid: Option<&str>, year: Option<i32>) -> laravel::Result<Album> {
    create!(Album::factory() { mbid: mbid, year: year }).await
}

#[laravel::test]
async fn fetch_and_store_album_year(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = fake_year_lookup(client::fake()).prevent_stray_requests();
    let mut album = album_with_year(Some("sample-album-mbid"), None).await?;

    mbid::fetch_and_store_album_year(&mut album).await;

    assert_eq!(album.year, Some(1991));
    assert_eq!(fresh_album(&album).await?.year, Some(1991));
    Ok(())
}

#[laravel::test]
async fn keep_the_year_the_tags_supplied(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    let mut album = album_with_year(Some("sample-album-mbid"), Some(2011)).await?;

    mbid::fetch_and_store_album_year(&mut album).await;

    assert_eq!(fresh_album(&album).await?.year, Some(2011));
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn look_up_no_year_without_an_album_mbid(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    let mut album = album_with_year(None, None).await?;

    mbid::fetch_and_store_album_year(&mut album).await;

    assert_eq!(fresh_album(&album).await?.year, None);
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn store_no_year_when_musicbrainz_has_none(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = client::fake()
        .with(RELEASE_GROUP, client::response().json(json!({ "release-group": {} })))
        .prevent_stray_requests();
    let mut album = album_with_year(Some("sample-album-mbid"), None).await?;

    mbid::fetch_and_store_album_year(&mut album).await;

    assert_eq!(fresh_album(&album).await?.year, None);
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn look_up_no_year_when_musicbrainz_is_disabled(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    let mut album = album_with_year(Some("sample-album-mbid"), None).await?;

    mbid::fetch_and_store_album_year(&mut album).await;

    assert_eq!(fresh_album(&album).await?.year, None);
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn fetch_the_year_of_an_album_matched_in_the_same_request(app: Application) -> laravel::Result<()> {
    unlimited(&app);
    let _http = fake_year_lookup(fake_album_lookups(client::fake(), &["Monkey Business"])).prevent_stray_requests();
    let mut album = make_album_with(&["Monkey Business"]).await?;
    laravel::model::update!(album { year: None }).await?;

    mbid::fetch_and_store_album_mbids(&mut album).await;
    mbid::fetch_and_store_album_year(&mut album).await;

    assert_eq!(album.mbid.as_deref(), Some("sample-album-mbid"));
    assert_eq!(fresh_album(&album).await?.year, Some(1991));
    Ok(())
}

/// The value a parallel scan stored first wins: a stale copy of the record without an MBID or
/// year doesn't overwrite it.
#[laravel::test]
async fn store_no_mbid_or_year_over_one_stored_meanwhile(_app: Application) -> laravel::Result<()> {
    let album = album_with_year(None, None).await?;
    let mut stale = album.clone();
    let mut current = album.clone();
    current.set_mbid_if_missing(Some("stored-first")).await?;
    current.set_year_if_missing(Some(1991)).await?;

    stale.set_mbid_if_missing(Some("stored-second")).await?;
    stale.set_year_if_missing(Some(2011)).await?;

    let fresh = fresh_album(&album).await?;
    assert_eq!((fresh.mbid.as_deref(), fresh.year), (Some("stored-first"), Some(1991)));
    assert_eq!((stale.mbid, stale.year), (None, None));

    let mut song = Song::factory().create().await?;
    let mut stale_song = song.clone();
    song.set_mbid_if_missing(Some("stored-first")).await?;
    stale_song.set_mbid_if_missing(Some("stored-second")).await?;
    assert_eq!(
        Song::find_or_fail(song.id.clone()).await?.mbid.as_deref(),
        Some("stored-first")
    );
    Ok(())
}
