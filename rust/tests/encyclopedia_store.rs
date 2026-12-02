//! The encyclopedia store shares its entries with PHP: each backend reads what the other's own code
//! remembered (fixtures/encyclopedia_store/legacy.php is PHP's side), and the PHP
//! `serialize()` format the store reads and writes.

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::time::Duration;

use app::cache::{ENCYCLOPEDIA, from_php, to_php};
use app::helpers::cache_key;
use app::http::integrations::Connector;
use app::http::integrations::musicbrainz::MusicBrainzConnector;
use app::models::{Album, Artist, User};
use app::pipelines::encyclopedia::{get_mbid_for_artist, get_wikipedia_page_summary_using_page_title};
use app::services::integrations::lastfm_service;
use app::services::integrations::musicbrainz_rate_limiter::MusicBrainzRateLimiter;
use app::testing::{SharedDatabase, http_fixture};
use laravel::cache;
use laravel::db;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn legacy_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/encyclopedia_store/legacy.php")
}

fn musicbrainz() -> MusicBrainzConnector {
    MusicBrainzConnector::new(MusicBrainzRateLimiter::new("sync").request_interval(Duration::ZERO))
}

fn key(parts: &Value) -> String {
    let parts: Vec<String> = parts
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part.as_str().unwrap().to_owned())
        .collect();
    let parts: Vec<&dyn Display> = parts.iter().map(|part| part as &dyn Display).collect();
    cache_key(&parts)
}

/// Kamelot and their album Epica, owned by the fixture's first user.
async fn kamelot_and_epica() -> laravel::Result<(Artist, Album)> {
    let user = User::query().first().await?.expect("the fixture has a user");
    let artist = create!(Artist {
        user_id: user.id,
        raw_name: "Kamelot"
    })
    .await?;
    let album = create!(Album {
        user_id: user.id,
        artist: &artist,
        artist_name: artist.name(),
        raw_name: "Epica",
    })
    .await?;

    Ok((artist, album))
}

fn with_lastfm(shared: &SharedDatabase) -> Application {
    shared
        .configure()
        .with_envs([("LASTFM_API_KEY", "key"), ("LASTFM_API_SECRET", "secret")])
        .create()
}

#[laravel::test]
async fn rust_reads_what_php_wrote(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_encyclopedia_php_wrote") else {
        return Ok(());
    };
    let written: Value = serde_json::from_str(&shared.php(&legacy_script(), &["write"], ""))?;

    with_lastfm(&shared)
        .scope(async || {
            let store = cache::store(ENCYCLOPEDIA)?;
            for (name, entry) in written.as_object().unwrap() {
                let read: Option<Value> = store.get(&key(&entry["parts"])).await?;
                if name == "object" {
                    assert_eq!(read, None, "a PHP object is a miss");
                } else {
                    assert_eq!(read.as_ref(), Some(&entry["value"]), "{name}");
                }
            }

            // Rust's own lookups take PHP's answers without asking anyone.
            let http = client::fake().prevent_stray_requests();
            assert_eq!(
                get_mbid_for_artist(&musicbrainz(), Some("Skid Row")).await?,
                written["artist_mbid"]["value"].as_str().map(str::to_owned)
            );
            assert_eq!(get_mbid_for_artist(&musicbrainz(), Some("Nobody At All")).await?, None);
            assert_eq!(
                get_wikipedia_page_summary_using_page_title(&Connector::wikipedia(), Some("Skid Row (American band)"))
                    .await?
                    .as_ref(),
                Some(&written["wikipedia_summary"]["value"])
            );
            let (artist, album) = kamelot_and_epica().await?;
            let artist_info = lastfm_service::get_artist_information(&artist).await;
            let album_info = lastfm_service::get_album_information(&album).await;
            assert_eq!(serde_json::to_value(artist_info)?, written["lastfm_artist"]["value"]);
            assert_eq!(serde_json::to_value(album_info)?, written["lastfm_album"]["value"]);
            http.assert_sent_count(0);

            Ok::<_, laravel::Error>(())
        })
        .await
}

#[laravel::test]
async fn php_reads_what_rust_wrote(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_encyclopedia_rust_wrote") else {
        return Ok(());
    };

    let (parts, written) = with_lastfm(&shared)
        .scope(async || {
            let http = client::fake()
                .with("musicbrainz.org/*Skid*", http_fixture("musicbrainz/artist-search.json"))
                .with("musicbrainz.org/*", client::response().json(json!({ "artists": [] })))
                .with("en.wikipedia.org/*", http_fixture("wikipedia/artist-page-summary.json"))
                .with(
                    "ws.audioscrobbler.com/*artist.getInfo*",
                    http_fixture("lastfm/artist.json"),
                )
                .with(
                    "ws.audioscrobbler.com/*album.getInfo*",
                    http_fixture("lastfm/album.json"),
                )
                .prevent_stray_requests();
            let (artist, album) = kamelot_and_epica().await?;
            // The MusicBrainz rate limiter's row, which a Rust migration adds to PHP's schema.
            db::query!("CREATE TABLE musicbrainz_rate_limit (id SMALLINT PRIMARY KEY, next_slot_at BIGINT NOT NULL)")
                .statement()
                .await?;
            db::query!("INSERT INTO musicbrainz_rate_limit (id, next_slot_at) VALUES (1, 0)")
                .statement()
                .await?;

            let written = json!({
                "artist_mbid": get_mbid_for_artist(&musicbrainz(), Some("Skid Row")).await?,
                "nothing_found": "__koel_nothing_found__",
                "wikipedia_summary": get_wikipedia_page_summary_using_page_title(
                    &Connector::wikipedia(),
                    Some("Skid Row (American band)"),
                )
                .await?,
                "lastfm_artist": lastfm_service::get_artist_information(&artist).await,
                "lastfm_album": lastfm_service::get_album_information(&album).await,
                "nul": "before\0after",
            });
            assert_eq!(get_mbid_for_artist(&musicbrainz(), Some("Nobody At All")).await?, None);
            cache::store(ENCYCLOPEDIA)?
                .put(&cache_key(&[&"nul byte"]), "before\0after", 315_360_000.seconds())
                .await?;
            http.assert_sent_count(5);
            assert!(
                written.as_object().unwrap().values().all(|value| !value.is_null()),
                "{written}"
            );

            // PHP's keys, `serialize()`d values, and base64 only for the NUL byte where PHP uses it.
            let nul: String = db::table("encyclopedia_cache")
                .filter(db::col("key").eq(format!("laravel{}", cache_key(&[&"nul byte"]))))
                .value("value")
                .await?
                .expect("the NUL entry is stored");
            let base64 = matches!(
                db::default_connection()?.driver(),
                db::Driver::Postgres | db::Driver::Sqlite
            );
            assert_eq!(nul == "czoxMjoiYmVmb3JlAGFmdGVyIjs=", base64, "{nul:?}");

            Ok::<_, laravel::Error>((
                json!({
                    "artist_mbid": ["artist mbid", "Skid Row"],
                    "nothing_found": ["artist mbid", "Nobody At All"],
                    "wikipedia_summary": ["wikipedia page summary from page title", "Skid Row (American band)"],
                    "lastfm_artist": ["lastfm artist information", "Kamelot"],
                    "lastfm_album": ["lastfm album information", "Epica", "Kamelot"],
                    "nul": ["nul byte"],
                }),
                written,
            ))
        })
        .await?;

    let read: Value = serde_json::from_str(&shared.php(&legacy_script(), &["read"], &parts.to_string()))?;

    for (name, value) in written.as_object().unwrap() {
        assert_eq!(&read[name], value, "{name}");
    }
    assert_eq!(read["lastfm_artist.made"], written["lastfm_artist"]);
    assert_eq!(read["lastfm_album.made"], written["lastfm_album"]);
    Ok(())
}

#[test]
fn serialize_like_php() {
    // What PHP's serialize() gives for the same arrays and scalars.
    let cases = [
        (json!(null), "N;"),
        (json!(true), "b:1;"),
        (json!(false), "b:0;"),
        (json!(-42), "i:-42;"),
        (json!(245.5), "d:245.5;"),
        (json!(0.1), "d:0.1;"),
        (json!("héllo"), r#"s:6:"héllo";"#),
        (json!("say \"hi\";"), r#"s:9:"say "hi";";"#),
        (json!([]), "a:0:{}"),
        (json!(["a", 1]), r#"a:2:{i:0;s:1:"a";i:1;i:1;}"#),
        // Canonical decimal keys are integers in PHP; "01", "-0" and "1.5" stay strings.
        (
            json!({ "7": "x", "-3": "y", "01": "z", "-0": "w", "1.5": "v" }),
            r#"a:5:{i:7;s:1:"x";i:-3;s:1:"y";s:2:"01";s:1:"z";s:2:"-0";s:1:"w";s:3:"1.5";s:1:"v";}"#,
        ),
        (
            json!({ "bio": { "summary": "", "full": "" }, "url": null }),
            r#"a:2:{s:3:"bio";a:2:{s:7:"summary";s:0:"";s:4:"full";s:0:"";}s:3:"url";N;}"#,
        ),
    ];

    for (value, php) in cases {
        assert_eq!(to_php(&value), php, "{value}");
    }
}

#[test]
fn unserialize_like_php() {
    let read = |php: &str| from_php(php.as_bytes());

    // Keys 0..n-1 in order make a list; anything else an object with string keys.
    assert_eq!(read(r#"a:2:{i:0;s:1:"a";i:1;d:2.5;}"#), Some(json!(["a", 2.5])));
    assert_eq!(
        read(r#"a:2:{i:1;s:1:"a";i:0;s:1:"b";}"#),
        Some(json!({ "1": "a", "0": "b" }))
    );
    assert_eq!(read(r#"a:1:{i:5;b:0;}"#), Some(json!({ "5": false })));
    assert_eq!(read("d:245;"), Some(json!(245.0)));
    assert_eq!(
        read(r#"s:22:"__koel_nothing_found__";"#),
        Some(json!("__koel_nothing_found__"))
    );
    // A string's length is in bytes, and its quotes and semicolons are its own.
    assert_eq!(read(r#"s:9:"say "hi";";"#), Some(json!("say \"hi\";")));

    // Objects, references, enums, INF and malformed input are misses.
    for php in [
        r#"O:8:"stdClass":0:{}"#,
        r#"C:11:"ArrayObject":21:{x:i:0;a:0:{};m:a:0:{}}"#,
        r#"a:2:{i:0;s:1:"a";i:1;R:2;}"#,
        r#"E:7:"Foo:Bar";"#,
        "d:INF;",
        r#"s:5:"abc";"#,
        "i:1;i:2;",
        "a:1:{i:0;N;",
        "",
    ] {
        assert_eq!(read(php), None, "{php}");
    }
    for value in [
        json!({ "a": [1, 2.5, null, true, "x"], "b": { "c": "" } }),
        json!(["before\0after"]),
    ] {
        assert_eq!(read(&to_php(&value)), Some(value));
    }
}
