//! Search on the `database` engine finds what PHP's TNTSearch finds (#221, #226's rule): every
//! exact or whole-word match, in any order, with Unknown and Various Artists left out as PHP's
//! search documents leave them out.
//!
//! The parity check at the end has PHP write a library into a fresh TNTSearch index and search it
//! for a fixed query list; it returns early where there's no PHP, as in Rust CI.

use std::collections::BTreeMap;
use std::path::Path;

use app::models::search::SearchKeys;
use app::models::{Album, Artist, Genre, JsonText, Playlist, Podcast, RadioStation, Song, User};
use app::testing::SharedDatabase;
use app::values::EpisodeMetadata;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use regex::Regex;
use serde_json::Value;

const LIMIT: u64 = 1000;

async fn admin() -> laravel::Result<User> {
    User::query()
        .filter(User::email.eq("admin@koel.test"))
        .first_or_fail()
        .await
}

async fn found<M: SearchKeys>(terms: &str, key: &M::Key) -> laravel::Result<bool>
where
    M::Key: PartialEq,
{
    Ok(M::search_keys(terms, LIMIT).await?.contains(key))
}

async fn artist(name: &str) -> laravel::Result<Artist> {
    create!(Artist {
        user_id: admin().await?.id,
        raw_name: name
    })
    .await
}

async fn album(name: &str, artist: &Artist) -> laravel::Result<Album> {
    create!(Album {
        user_id: artist.user_id,
        artist: artist,
        artist_name: artist.name(),
        raw_name: name,
    })
    .await
}

async fn song(title: &str, album: &Album) -> laravel::Result<Song> {
    create!(Song {
        owner_id: album.user_id,
        album: album,
        album_name: album.name(),
        artist_id: album.artist_id.clone(),
        artist_name: album.artist_name.clone(),
        raw_title: title,
        length: 1.0,
        raw_lyrics: "",
        path: format!("/music/{}.mp3", laravel::str::uuid()),
        mtime: 1_i64,
    })
    .await
}

#[laravel::test(app = app::testing::php_final_fixture)]
async fn writing_each_model_changes_what_search_finds(_app: Application) -> laravel::Result<()> {
    let admin = admin().await?;

    let mut artist = artist("Zebrahead Quartet").await?;
    let mut album = album("Zebra Crossing", &artist).await?;
    let mut song = song("Zebra Song", &album).await?;
    let mut genre = create!(Genre { name: "Zebracore" }).await?;
    let mut playlist = create!(Playlist {
        name: "Zebra Mix",
        description: "For stripes",
        rules: JsonText::<Option<Vec<_>>>::default(),
        ..
    })
    .await?;
    let mut podcast = create!(Podcast {
        url: "https://zebra.koel.test/feed.xml",
        link: "https://zebra.koel.test/",
        title: "Zebra Talk",
        image: "",
        author: "Zed",
        description: "",
        categories: JsonText::<Vec<_>>::default(),
        explicit: false,
        language: "en",
        metadata: JsonText::<app::models::ChannelMetadata>::default(),
        added_by: admin.id,
        last_synced_at: app::models::now(),
    })
    .await?;
    let mut station = create!(RadioStation {
        user_id: admin.id,
        name: "Zebra FM",
        url: "https://zebra.koel.test/stream",
        ..
    })
    .await?;

    assert!(found::<Artist>("zebrahead", &artist.id).await?);
    assert!(found::<Album>("zebra crossing", &album.id).await?);
    assert!(found::<Song>("Zebra Song", &song.id).await?);
    assert!(found::<Genre>("zebracore", &genre.id).await?);
    assert!(found::<Playlist>("stripes", &playlist.id).await?);
    assert!(found::<Podcast>("zed", &podcast.id).await?);
    assert!(found::<RadioStation>("zebra fm", &station.id).await?);

    update!(artist {
        raw_name: "Okapi Quartet"
    })
    .await?;
    update!(album {
        raw_name: "Okapi Crossing",
        artist_name: "Okapi Quartet"
    })
    .await?;
    update!(song {
        raw_title: "Okapi Song",
        artist_name: "Okapi Quartet"
    })
    .await?;
    update!(genre { name: "Okapicore" }).await?;
    update!(playlist {
        description: "For spots"
    })
    .await?;
    update!(podcast { author: "Ozzy" }).await?;
    update!(station { name: "Okapi FM" }).await?;

    assert!(!found::<Artist>("zebrahead", &artist.id).await?);
    assert!(found::<Artist>("okapi quartet", &artist.id).await?);
    assert!(!found::<Album>("zebra", &album.id).await?);
    assert!(found::<Album>("okapi crossing", &album.id).await?);
    assert!(!found::<Song>("zebra", &song.id).await?);
    assert!(found::<Song>("okapi song", &song.id).await?);
    assert!(!found::<Genre>("zebracore", &genre.id).await?);
    assert!(found::<Genre>("okapicore", &genre.id).await?);
    assert!(!found::<Playlist>("stripes", &playlist.id).await?);
    assert!(found::<Playlist>("spots", &playlist.id).await?);
    assert!(!found::<Podcast>("zed", &podcast.id).await?);
    assert!(found::<Podcast>("ozzy", &podcast.id).await?);
    assert!(!found::<RadioStation>("zebra", &station.id).await?);
    assert!(found::<RadioStation>("okapi fm", &station.id).await?);

    song.clone().delete().await?;
    album.clone().delete().await?;
    artist.clone().delete().await?;
    genre.clone().delete().await?;
    playlist.clone().delete().await?;
    podcast.clone().delete().await?;
    station.clone().delete().await?;

    assert!(!found::<Song>("okapi", &song.id).await?);
    assert!(!found::<Album>("okapi", &album.id).await?);
    assert!(!found::<Artist>("okapi", &artist.id).await?);
    assert!(!found::<Genre>("okapicore", &genre.id).await?);
    assert!(!found::<Playlist>("spots", &playlist.id).await?);
    assert!(!found::<Podcast>("ozzy", &podcast.id).await?);
    assert!(!found::<RadioStation>("okapi", &station.id).await?);

    Ok(())
}

#[laravel::test(app = app::testing::php_final_fixture)]
async fn unknown_and_various_artists_stay_out(_app: Application) -> laravel::Result<()> {
    let unknown = Artist::query()
        .filter(Artist::raw_name.eq(Artist::UNKNOWN_NAME))
        .first()
        .await?;
    let unknown = match unknown {
        Some(artist) => artist,
        None => artist(Artist::UNKNOWN_NAME).await?,
    };
    let various = artist(Artist::VARIOUS_NAME).await?;
    let unnamed = artist("").await?;
    let orchestra = artist("Unknown Mortal Orchestra").await?;

    let hello = song("Hello", &album("Mystery Tapes", &unknown).await?).await?;
    let compilation = album("Summer Hits", &various).await?;
    let pleasures = song("Unknown Pleasures", &compilation).await?;
    let ghosts = song("Ghosts", &album("II", &orchestra).await?).await?;
    let mut untitled = song("", &compilation).await?;
    update!(untitled {
        path: "/music/Various Untitled Groove.mp3"
    })
    .await?;

    for artist in [&unknown, &various, &unnamed] {
        assert!(
            !Artist::search_keys("", LIMIT).await?.contains(&artist.id),
            "{:?} is searchable",
            artist.raw_name
        );
    }
    assert!(found::<Artist>("unknown", &orchestra.id).await?);
    assert!(!found::<Artist>("unknown artist", &unknown.id).await?);
    assert!(!found::<Artist>("various", &various.id).await?);

    // Not by the artist...
    assert!(!found::<Song>("unknown artist", &hello.id).await?);
    assert!(!found::<Song>("various", &pleasures.id).await?);
    assert!(!found::<Album>("various", &compilation.id).await?);
    // ...but by the title, and by a standard artist.
    assert!(found::<Song>("hello", &hello.id).await?);
    assert!(found::<Song>("unknown", &pleasures.id).await?);
    assert!(found::<Song>("unknown", &ghosts.id).await?);
    assert!(found::<Album>("summer hits", &compilation.id).await?);
    // An untitled song by its file name, as PHP's title falls back to it.
    assert!(found::<Song>("untitled groove", &untitled.id).await?);

    Ok(())
}

#[laravel::test(app = app::testing::php_final_fixture)]
async fn an_episode_is_found_by_its_description(_app: Application) -> laravel::Result<()> {
    let episode = create!(Song {
        raw_title: "Episode One",
        length: 1.0,
        raw_lyrics: "",
        path: "https://podcast.koel.test/1.mp3",
        mtime: 1_i64,
        episode_metadata: (EpisodeMetadata {
            description: Some("A talk about café culture / \"news\"".into()),
            ..Default::default()
        }),
    })
    .await?;

    // PHP's JSON stores these as `caf\u00e9`, `\/` and `\"`...
    for terms in ["culture", "café culture", "culture / \"news\""] {
        assert!(found::<Song>(terms, &episode.id).await?, "{terms}");
    }
    assert!(!found::<Song>("tea", &episode.id).await?);

    Ok(())
}

fn on_meilisearch() -> Application {
    app::testing::configure()
        .with_env("SCOUT_DRIVER", "meilisearch")
        .create()
}

#[laravel::test(app = on_meilisearch)]
async fn any_scout_driver_searches_the_database(app: Application) -> laravel::Result<()> {
    assert_eq!(
        app.config().section::<app::config::search::Scout>().driver,
        "meilisearch"
    );
    let genre = create!(Genre { name: "Meilicore" }).await?;

    assert!(found::<Genre>("meilicore", &genre.id).await?);

    Ok(())
}

/// Whether `text` is `query` or holds it as whole words, ignoring case.
fn whole_word(text: &str, query: &str) -> bool {
    let pattern = format!(
        r"(?i)(?:^|[^\p{{L}}\p{{N}}]){}(?:$|[^\p{{L}}\p{{N}}])",
        regex::escape(query)
    );
    Regex::new(&pattern).expect("a valid pattern").is_match(text)
}

#[test]
fn whole_word_matches() {
    assert!(whole_word("Love Me Do", "love"));
    assert!(whole_word("Sigur Rós", "sigur rós"));
    assert!(whole_word("A talk / news", "news"));
    assert!(!whole_word("Lovely Day", "love"));
    assert!(!whole_word("Glove", "love"));
}

const QUERIES: &[&str] = &[
    "love",
    "Love Me Do",
    "unknown",
    "various",
    "artist",
    "summer",
    "sigur rós",
    "glósóli",
    "takk",
    "café",
    "news",
    "jane",
    "coffee",
    "Untitled Groove",
    "road",
    "post-rock",
    "hello",
    "fm",
];

/// The fields of a `toSearchableArray()` that a search matches as text.
const NOT_TEXT: &[&str] = &["id", "owner_id", "user_id", "type"];

#[laravel::test]
async fn every_whole_word_match_php_finds_is_found(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_search_parity") else {
        return Ok(());
    };
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/search/legacy.php");
    let php: BTreeMap<String, BTreeMap<String, Vec<Value>>> =
        serde_json::from_str(&shared.php(&script, &[], &serde_json::to_string(QUERIES)?))?;

    let mut compared = 0;
    let mut missing = Vec::new();
    shared
        .app()
        .scope(async || {
            for (query, models) in &php {
                for (model, documents) in models {
                    let expected: Vec<String> = documents
                        .iter()
                        .filter(|document| {
                            document.as_object().unwrap().iter().any(|(field, value)| {
                                !NOT_TEXT.contains(&field.as_str())
                                    && value.as_str().is_some_and(|text| whole_word(text, query))
                            })
                        })
                        .map(|document| key(&document["id"]))
                        .collect();
                    if expected.is_empty() {
                        continue;
                    }
                    let actual = rust_keys(model, query).await?;
                    for key in expected {
                        compared += 1;
                        if !actual.contains(&key) {
                            missing.push(format!("{model} {key} for {query:?}"));
                        }
                    }
                }
            }
            Ok::<_, laravel::Error>(())
        })
        .await?;

    assert!(missing.is_empty(), "PHP finds what Rust doesn't: {missing:#?}");
    // The library's whole-word matches, so a broken PHP index can't pass by finding nothing.
    assert!(compared >= 25, "only {compared} whole-word matches compared");

    Ok(())
}

fn key(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

async fn rust_keys(model: &str, query: &str) -> laravel::Result<Vec<String>> {
    async fn keys<M: SearchKeys>(query: &str) -> laravel::Result<Vec<String>>
    where
        M::Key: serde::Serialize,
    {
        Ok(M::search_keys(query, LIMIT)
            .await?
            .iter()
            .map(|found| key(&serde_json::to_value(found).expect("a key serializes")))
            .collect())
    }

    match model {
        "Song" => keys::<Song>(query).await,
        "Album" => keys::<Album>(query).await,
        "Artist" => keys::<Artist>(query).await,
        "Genre" => keys::<Genre>(query).await,
        "Playlist" => keys::<Playlist>(query).await,
        "Podcast" => keys::<Podcast>(query).await,
        "RadioStation" => keys::<RadioStation>(query).await,
        other => panic!("PHP searched an unknown model {other}"),
    }
}
