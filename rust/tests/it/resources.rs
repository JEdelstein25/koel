//! The library's API resources (app::http::resources) against what PHP's resources render for the
//! same rows: songs (Community, Plus, embedded, without user context, as a file, in a
//! collaborative playlist), an episode, albums and artists with and without covers, and the genre,
//! folder, statistic and excerpt search resources.
//!
//! `tests/fixtures/resources/php.json` holds the bodies PHP sent for each case, made by
//! `fixtures/resources/legacy.php` on rows this file seeds; the first test compares with it on
//! every engine. Where PHP is present, the second test renders the cases in PHP again on the
//! engine under test and compares Rust, PHP and the fixture byte for byte. Rerun it with
//! `KOEL_WRITE_RESOURCE_FIXTURES=1` to rewrite the fixture.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use app::enums::Edition;
use app::helpers::json_encode;
use app::http::resources::{self, Collaboration, ResourceContext};
use app::models::*;
use app::queries::{InUserContext, Viewer, albums, artists, songs};
use app::testing::SharedDatabase;
use app::values::{EpisodeMetadata, GenreSummary, LibraryStatistic, LibraryStatisticUnit};
use laravel::db::{self, col};
use laravel::model::{ModelList, create};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use laravel::time::civil::DateTime;
use serde_json::{Value, json};

const NOW: &str = "2026-12-01T12:00:00Z";
const CDN_URL: &str = "https://cdn.koel.test";

const S1: &str = "019ad000-0000-7000-8000-000000000001";
const S2: &str = "019ad000-0000-7000-8000-000000000002";
const E1: &str = "019ad000-0000-7000-8000-0000000000e1";
const PODCAST: &str = "019ad000-0000-7000-8000-0000000000c1";
const PLAYLIST: &str = "019ad000-0000-7000-8000-0000000000d1";
const ARTIST_1: &str = "01kc0000000000000000000a01";
const ARTIST_2: &str = "01kc0000000000000000000a02";
const ARTIST_3: &str = "01kc0000000000000000000a03";
const ALBUM_1: &str = "01kc0000000000000000000b01";
const ALBUM_2: &str = "01kc0000000000000000000b02";
const ALBUM_3: &str = "01kc0000000000000000000b03";
const ALBUM_4: &str = "01kc0000000000000000000b04";
const ROOT_FOLDER: &str = "019ad000-0000-7000-8000-0000000000f1";
const FOLDER: &str = "019ad000-0000-7000-8000-0000000000f2";
const OWN_UPLOADS: &str = "019ad000-0000-7000-8000-0000000000f3";
const ORPHAN_UPLOADS: &str = "019ad000-0000-7000-8000-0000000000f4";

fn fixture_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/resources/php.json")
}

fn legacy_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/resources/legacy.php")
}

fn at(time: &str) -> DateTime {
    time.parse().expect("a valid time")
}

fn resources_app() -> Application {
    app::testing::configure().with_env("CDN_URL", CDN_URL).create()
}

async fn user(name: &str, email: &str, public_id: &str, role: Role, avatar: Option<&str>) -> laravel::Result<User> {
    let organization = db::query!("SELECT id FROM organizations ORDER BY created_at, id")
        .scalar::<String>()
        .await?
        .expect("the seed rows have an organization");
    let preferences = UserPreferences::default().set("include_public_media", json!(true))?;
    let user = create!(User {
        organization_id: organization,
        public_id: public_id,
        name: name,
        email: email,
        password: "secret-password",
        preferences: preferences.to_column()?,
        avatar: avatar.map(str::to_owned),
    })
    .await?;
    user.sync_role(role).await?;

    Ok(user)
}

/// The rows every case renders, with fixed keys and times. Owner, a manager, owns most of the
/// library; listener, a user, owns one album and song and has favorites, ratings, plays, a hidden
/// song, a podcast subscription and a song in owner's playlist.
async fn seed() -> laravel::Result<BTreeMap<&'static str, String>> {
    let created = at("2026-01-02T03:04:05");
    let owner = user("Owner", "owner@resources.test", "owner-public-id", Role::Manager, None).await?;
    let listener = user(
        "Listener",
        "listener@resources.test",
        "listener-public-id",
        Role::User,
        Some("listener-avatar.png"),
    )
    .await?;

    for (id, user_id, name, image, description) in [
        (
            ARTIST_1,
            owner.id,
            "Sigur R&oacute;s",
            Some("artist.jpg"),
            Some("An Icelandic band"),
        ),
        (ARTIST_2, owner.id, "Coverless Artist", None, None),
        (ARTIST_3, owner.id, Artist::UNKNOWN_NAME, Some(""), None),
    ] {
        create!(Artist {
            id: UlidKey::new(id),
            user_id: user_id,
            raw_name: name,
            image: image.map(str::to_owned),
            mbid: (id == ARTIST_1).then(|| "mbid-of-the-artist".to_owned()),
            description: description.map(str::to_owned),
            created: created,
        })
        .await?;
    }
    for (id, user_id, artist, name, cover, small_cover, year) in [
        (
            ALBUM_1,
            owner.id,
            ARTIST_1,
            "Takk...",
            "takk.jpg",
            Some("takk_thumb.jpg"),
            Some(2005),
        ),
        (
            ALBUM_2,
            listener.id,
            ARTIST_2,
            "Only a Cover",
            "only-cover.jpg",
            None,
            None,
        ),
        (ALBUM_3, owner.id, ARTIST_3, "No Cover", "", Some(""), Some(1999)),
        (ALBUM_4, owner.id, ARTIST_3, Album::UNKNOWN_NAME, "", None, None),
    ] {
        create!(Album {
            id: UlidKey::new(id),
            user_id: user_id,
            artist_id: UlidKey::new(artist),
            raw_name: name,
            cover: cover,
            small_cover: small_cover.map(str::to_owned),
            year: year,
            mbid: (id == ALBUM_1).then(|| "mbid-of-the-album".to_owned()),
            description: (id == ALBUM_1).then(|| "The fourth album".to_owned()),
            created: created,
        })
        .await?;
    }

    let glosoli = create!(Song {
        id: UuidKey::new(S1),
        owner_id: owner.id,
        album_id: UlidKey::new(ALBUM_1),
        artist_id: UlidKey::new(ARTIST_1),
        raw_title: "Gl\u{f3}s\u{f3}li",
        length: 372.5,
        track: 1,
        track_label: "A1",
        disc: 1,
        year: 2005,
        raw_lyrics: "Line one<br>Line <b>two</b> / three",
        path: "/resources/Takk/01 Glosoli.mp3",
        mtime: 1_i64,
        file_size: 9_876_543_i64,
        is_public: true,
        mbid: "mbid-of-the-song",
        created: created,
    })
    .await?;
    let rock = create!(Genre { name: "Rock" }).await?;
    let ambient = create!(Genre { name: "Ambient" }).await?;
    glosoli.genres().attach(&[rock.id, ambient.id]).await?;
    create!(SongAnalysis {
        song_id: UuidKey::new(S1),
        loudness: -9.5,
        true_peak: 1.0,
        waveform: json!([0.5, 1.0]),
    })
    .await?;

    create!(Song {
        id: UuidKey::new(S2),
        owner_id: listener.id,
        album_id: UlidKey::new(ALBUM_2),
        artist_id: UlidKey::new(ARTIST_2),
        raw_title: "",
        length: 200.0,
        disc: 0,
        raw_lyrics: "",
        path: "/resources/Only a Cover/untitled.flac",
        mtime: 1_i64,
        is_public: false,
        created: created,
    })
    .await?;

    let podcast = create!(Podcast {
        id: UuidKey::new(PODCAST),
        url: "https://podcast.resources.test/feed.xml",
        link: "https://podcast.resources.test/",
        title: "The Resources Show",
        image: "https://podcast.resources.test/cover.jpg",
        description: "A podcast",
        categories: JsonText(Vec::new()),
        explicit: false,
        language: "en",
        metadata: JsonText(ChannelMetadata {
            author: Some("Pod Caster".to_owned()),
            ..ChannelMetadata::default()
        }),
        added_by: owner.id,
        last_synced_at: created,
    })
    .await?;
    create!(Song {
        id: UuidKey::new(E1),
        podcast_id: UuidKey::new(PODCAST),
        raw_title: "Episode One",
        length: 1800.25,
        raw_lyrics: "",
        path: "https://podcast.resources.test/one.mp3",
        mtime: 1_i64,
        episode_guid: "one",
        episode_metadata: (EpisodeMetadata {
            link: Some("https://podcast.resources.test/one".to_owned()),
            description: Some("<p>The first one</p>".to_owned()),
            ..EpisodeMetadata::default()
        }),
        is_public: true,
        created: created,
    })
    .await?;
    create!(PodcastUser {
        user_id: listener.id,
        podcast: &podcast,
        state: JsonText(PodcastState::default()),
    })
    .await?;

    for (id, kind) in [(S1, FavoriteableType::Playable), (ALBUM_1, FavoriteableType::Album)] {
        create!(Favorite {
            user_id: listener.id,
            favoriteable_id: id,
            favoriteable_type: kind,
            created: created,
        })
        .await?;
    }
    for (id, kind, rating) in [
        (S1, RateableType::Playable, 4),
        (ALBUM_1, RateableType::Album, 3),
        (ARTIST_1, RateableType::Artist, 5),
    ] {
        create!(Rating {
            user_id: listener.id,
            rateable_id: id,
            rateable_type: kind,
            rating: rating,
        })
        .await?;
    }
    create!(Interaction {
        user_id: listener.id,
        song_id: UuidKey::new(S1),
        play_count: 7_i64,
        last_played_at: created,
    })
    .await?;
    create!(HiddenSong {
        user_id: listener.id,
        song_id: UuidKey::new(S1),
    })
    .await?;

    let playlist = create!(Playlist {
        id: UuidKey::new(PLAYLIST),
        name: "Collaborative",
        rules: JsonText(None),
    })
    .await?;
    for (user_id, role) in [
        (owner.id, PlaylistRole::Owner),
        (listener.id, PlaylistRole::Collaborator),
    ] {
        create!(PlaylistUser {
            user_id: user_id,
            playlist: &playlist,
            role: role,
        })
        .await?;
    }
    create!(PlaylistSong {
        playlist: &playlist,
        song_id: UuidKey::new(S1),
        user_id: listener.id,
        created: at("2026-11-20T09:30:00"),
    })
    .await?;

    create!(Folder {
        id: UuidKey::new(ROOT_FOLDER),
        path: "resources",
    })
    .await?;
    create!(Folder {
        id: UuidKey::new(FOLDER),
        parent_id: UuidKey::new(ROOT_FOLDER),
        path: "resources/Takk",
    })
    .await?;
    create!(Folder {
        id: UuidKey::new(OWN_UPLOADS),
        path: format!("__KOEL_UPLOADS_${}__", owner.id),
    })
    .await?;
    create!(Folder {
        id: UuidKey::new(ORPHAN_UPLOADS),
        path: "__KOEL_UPLOADS_$999999__",
    })
    .await?;

    Ok(BTreeMap::from([("owner", owner.email), ("listener", listener.email)]))
}

/// One case: a resource, its row and who it renders for.
fn case(name: &str, resource: &str, id: &str, viewer: Option<&str>, edition: &str) -> Value {
    json!({
        "name": name,
        "resource": resource,
        "id": id,
        "viewer": viewer,
        "edition": edition,
        "embed": false,
        "musicbrainz": true,
        "user_context": true,
    })
}

fn with(mut case: Value, key: &str, value: Value) -> Value {
    case[key] = value;
    case
}

fn cases() -> Vec<Value> {
    let listener = Some("listener");
    let owner = Some("owner");
    let embedded = |case: Value| with(case, "embed", json!(true));

    vec![
        case("song/community", "song", S1, listener, "community"),
        case("song/plus/external", "song", S1, listener, "plus"),
        case("song/plus/own", "song", S1, owner, "plus"),
        case("song/plus/untitled-private", "song", S2, listener, "plus"),
        with(
            case("song/no-musicbrainz", "song", S1, listener, "community"),
            "musicbrainz",
            json!(false),
        ),
        with(
            case("song/without-user-context", "song", S1, owner, "community"),
            "user_context",
            json!(false),
        ),
        with(
            case("song/plus/without-user-context", "song", S1, owner, "plus"),
            "user_context",
            json!(false),
        ),
        embedded(case("song/embedded/community", "song", S1, listener, "community")),
        embedded(case("song/embedded/plus", "song", S1, listener, "plus")),
        case("episode/community", "song", E1, listener, "community"),
        case("episode/plus", "song", E1, listener, "plus"),
        embedded(case("episode/embedded/plus", "song", E1, listener, "plus")),
        case("song-file", "song_file", S1, listener, "community"),
        case("collaborative-song", "collaborative_song", S1, listener, "plus"),
        case(
            "album/community/cover-and-thumbnail",
            "album",
            ALBUM_1,
            listener,
            "community",
        ),
        case("album/community/manager", "album", ALBUM_1, owner, "community"),
        case("album/plus/own", "album", ALBUM_1, owner, "plus"),
        case("album/plus/external", "album", ALBUM_1, listener, "plus"),
        case("album/community/cover-only", "album", ALBUM_2, owner, "community"),
        case("album/community/no-cover", "album", ALBUM_3, owner, "community"),
        case("album/community/unknown", "album", ALBUM_4, owner, "community"),
        with(
            case("album/no-musicbrainz", "album", ALBUM_1, listener, "community"),
            "musicbrainz",
            json!(false),
        ),
        embedded(case("album/embedded", "album", ALBUM_1, listener, "community")),
        case("artist/community/image", "artist", ARTIST_1, listener, "community"),
        case("artist/community/manager", "artist", ARTIST_1, owner, "community"),
        case("artist/plus/own", "artist", ARTIST_1, owner, "plus"),
        case("artist/plus/external", "artist", ARTIST_1, listener, "plus"),
        case(
            "artist/community/album-cover",
            "artist",
            ARTIST_2,
            listener,
            "community",
        ),
        case("artist/community/unknown", "artist", ARTIST_3, owner, "community"),
        embedded(case("artist/embedded", "artist", ARTIST_1, listener, "plus")),
        case("folder/regular", "folder", FOLDER, listener, "community"),
        case("folder/uploads/own", "folder", OWN_UPLOADS, owner, "community"),
        case(
            "folder/uploads/someone-elses",
            "folder",
            OWN_UPLOADS,
            listener,
            "community",
        ),
        case("folder/uploads/guest", "folder", OWN_UPLOADS, None, "community"),
        case(
            "folder/uploads/deleted-user",
            "folder",
            ORPHAN_UPLOADS,
            owner,
            "community",
        ),
        with(
            case("genre", "genre", "", listener, "community"),
            "length",
            json!(1234.5),
        ),
        with(
            case("genre/whole-length", "genre", "", listener, "community"),
            "length",
            json!(600.0),
        ),
        case(
            "library-statistic/count",
            "library_statistic",
            "songs",
            listener,
            "community",
        ),
        case(
            "library-statistic/bytes",
            "library_statistic",
            "storage",
            listener,
            "community",
        ),
        json!({
            "name": "excerpt-search",
            "resource": "excerpt_search",
            "viewer": "listener",
            "edition": "community",
            "embed": false,
            "musicbrainz": true,
            "user_context": true,
            "songs": [S1],
            "artists": [ARTIST_1],
            "albums": [ALBUM_1],
        }),
    ]
}

async fn song_row(id: &str, viewer: &Viewer, user_context: bool) -> laravel::Result<InUserContext<Song>> {
    let query = if user_context {
        songs::with_user_context(songs::table(), viewer, Default::default())
    } else {
        songs::table()
    };
    let row = query
        .filter(col("songs.id").eq(id))
        .first::<InUserContext<Song>>()
        .await?
        .unwrap_or_else(|| panic!("song {id} is visible"));

    Ok(resources::load_song_relations(vec![row], viewer.edition)
        .await?
        .remove(0))
}

async fn album_row(id: &str, viewer: &Viewer) -> laravel::Result<InUserContext<Album>> {
    let row = albums::with_user_context(albums::table(), viewer, Default::default())
        .filter(col("albums.id").eq(id))
        .first::<InUserContext<Album>>()
        .await?
        .unwrap_or_else(|| panic!("album {id} is visible"));

    Ok(resources::load_album_relations(vec![row]).await?.remove(0))
}

async fn artist_row(id: &str, viewer: &Viewer) -> laravel::Result<InUserContext<Artist>> {
    Ok(artists::with_user_context(artists::table(), viewer, Default::default())
        .filter(col("artists.id").eq(id))
        .first::<InUserContext<Artist>>()
        .await?
        .unwrap_or_else(|| panic!("artist {id} is visible")))
}

/// What the Rust resources render for each case, as the bodies PHP sends.
async fn render(users: &BTreeMap<&'static str, String>) -> laravel::Result<BTreeMap<String, String>> {
    let mut bodies = BTreeMap::new();
    for case in cases() {
        let edition = if case["edition"] == "plus" {
            Edition::Plus
        } else {
            Edition::Community
        };
        let viewer_user = match case["viewer"].as_str() {
            Some(name) => Some(
                User::query()
                    .filter(User::email.eq(users[name].as_str()))
                    .first()
                    .await?
                    .expect("the viewer exists"),
            ),
            None => None,
        };
        let id = case["id"].as_str().unwrap_or_default();
        if case["resource"] == "folder" {
            let folder = Folder::find_or_fail(UuidKey::new(id)).await?;
            let uploader = match folder.uploader_id() {
                Some(uploader_id) => User::find(uploader_id).await?,
                None => None,
            };
            let body = resources::folder(&folder, uploader.as_ref(), viewer_user.as_ref().map(|user| user.id));
            bodies.insert(case["name"].as_str().unwrap().to_owned(), json_encode(&body));
            continue;
        }

        let user = viewer_user.expect("the other cases have a viewer");
        let viewer = Viewer::new(&user, edition).await?;
        let mut context = if case["embed"] == true {
            ResourceContext::embedding(edition, |song| format!("stream:{}", song.id))
        } else {
            ResourceContext::for_user(&user, edition).await?
        };
        context.musicbrainz_enabled = case["musicbrainz"] == true;
        let user_context = case["user_context"] == true;

        let body = match case["resource"].as_str().unwrap() {
            "song" if user_context => resources::song(&song_row(id, &viewer, true).await?, &context),
            "song" => {
                let mut bare = [song_row(id, &viewer, false).await?.model];
                bare.load(Song::analysis).await?;
                resources::song(&bare[0], &context)
            }
            "song_file" => resources::song_file(&song_row(id, &viewer, true).await?, &context),
            "collaborative_song" => {
                let added = PlaylistSong::query()
                    .filter(PlaylistSong::playlist_id.eq(UuidKey::new(PLAYLIST)))
                    .filter(PlaylistSong::song_id.eq(UuidKey::new(id)))
                    .with(PlaylistSong::user)
                    .first()
                    .await?
                    .expect("the song is in the playlist");
                let collaboration = Collaboration {
                    public_id: added.user.public_id.clone(),
                    name: added.user.name.clone(),
                    email: added.user.email.clone(),
                    avatar: added.user.avatar.clone(),
                    added_at: added.created,
                };
                resources::collaborative_song(&song_row(id, &viewer, true).await?, &collaboration, &context)
            }
            "album" => resources::album(&album_row(id, &viewer).await?, &context),
            "artist" => resources::artist(&artist_row(id, &viewer).await?, &context),
            "genre" => resources::genre(&GenreSummary {
                public_id: "genre-public-id".to_owned(),
                name: "Rock/Ambient".to_owned(),
                song_count: 3,
                length: case["length"].as_f64().unwrap(),
            }),
            "library_statistic" => resources::library_statistic(&if id == "storage" {
                LibraryStatistic {
                    key: "storage".to_owned(),
                    label: "Storage used".to_owned(),
                    value: 1024,
                    unit: LibraryStatisticUnit::Bytes,
                    used: Some(1024),
                    limit: Some(2048),
                }
            } else {
                LibraryStatistic {
                    key: "songs".to_owned(),
                    label: "Songs".to_owned(),
                    value: 701,
                    unit: LibraryStatisticUnit::Count,
                    used: None,
                    limit: None,
                }
            }),
            "excerpt_search" => resources::excerpt_search(
                vec![resources::song(&song_row(S1, &viewer, true).await?, &context)],
                vec![resources::artist(&artist_row(ARTIST_1, &viewer).await?, &context)],
                vec![resources::album(&album_row(ALBUM_1, &viewer).await?, &context)],
                Vec::new(),
                Vec::new(),
            ),
            other => panic!("unknown resource {other}"),
        };
        bodies.insert(case["name"].as_str().unwrap().to_owned(), json_encode(&body));
    }

    Ok(bodies)
}

/// Each body as `helpers::json_encode` writes the fixture's JSON, which is the bytes PHP sent.
fn fixture() -> BTreeMap<String, String> {
    let fixture: serde_json::Map<String, Value> =
        serde_json::from_str(&std::fs::read_to_string(fixture_path()).expect("the fixture exists"))
            .expect("the fixture is JSON");

    fixture
        .into_iter()
        .map(|(name, body)| (name, json_encode(&body)))
        .collect()
}

fn assert_bodies(rust: &BTreeMap<String, String>, expected: &BTreeMap<String, String>, source: &str) {
    assert_eq!(
        rust.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>(),
        "the cases rendered"
    );
    for (name, body) in rust {
        assert_eq!(body, &expected[name], "{name}: Rust left, {source} right");
    }
}

#[laravel::test(app = resources_app)]
async fn resources_render_what_php_rendered(app: Application) -> laravel::Result<()> {
    app.travel_to(NOW.parse::<Timestamp>()?);
    let users = seed().await?;

    assert_bodies(&render(&users).await?, &fixture(), "the PHP fixture");

    Ok(())
}

/// Renders every case in PHP on this engine and compares it with Rust and with the fixture.
#[laravel::test]
async fn php_renders_the_same_resources(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_resources_compare") else {
        return Ok(());
    };
    let app = shared.configure().with_env("CDN_URL", CDN_URL).create();
    app.travel_to(NOW.parse::<Timestamp>()?);

    let (users, rust) = app
        .scope(async || {
            let users = seed().await?;
            let rust = render(&users).await?;
            Ok::<_, laravel::Error>((users, rust))
        })
        .await?;
    let input = json!({
        "now": NOW,
        "cdn_url": CDN_URL,
        "users": users,
        "playlist": PLAYLIST,
        "cases": cases(),
    });
    let php: BTreeMap<String, String> = serde_json::from_str(&shared.php(&legacy_script(), &[], &input.to_string()))?;

    if std::env::var_os("KOEL_WRITE_RESOURCE_FIXTURES").is_some() {
        let mut fixture = serde_json::Map::new();
        for (name, body) in &php {
            fixture.insert(name.clone(), serde_json::from_str(body)?);
        }
        std::fs::write(fixture_path(), serde_json::to_string_pretty(&fixture)? + "\n")?;
    }

    assert_bodies(&php, &fixture(), "the fixture (PHP left)");
    assert_bodies(&rust, &php, "PHP");

    Ok(())
}
