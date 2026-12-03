//! Port of tests/Feature/OverviewTest.php: `GET api/overview`, `GET api/albums/random` and
//! `GET api/artists/random`. (HomeTest is ported in `app_shell.rs`; neither it nor OverviewTest
//! has a KoelPlus variant.)

use std::sync::Arc;

use app::enums::Edition;
use app::models::{Album, Artist, Interaction, JsonText, Podcast, PodcastState, PodcastUser, RadioStation, Song, User};
use app::services::license::LicenseStatus;
use app::services::token_manager;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::testing::TestResponse;
use laravel::time::Span;
use laravel::time::civil::DateTime;
use serde_json::{Value, json};

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn get(app: &Application, path: &str, user: &User) -> laravel::Result<TestResponse> {
    Ok(app.get(path).token(token(user).await?).header("Accept", "application/json").await)
}

fn days_ago(days: i64) -> DateTime {
    laravel::now().checked_sub(Span::new().days(days)).unwrap().datetime()
}

const SONG_KEYS: &[&str] = &[
    "type",
    "id",
    "title",
    "title_sort",
    "lyrics",
    "album_id",
    "album_name",
    "artist_id",
    "artist_name",
    "album_artist_id",
    "album_artist_name",
    "album_cover",
    "album_small_cover",
    "length",
    "liked",
    "rating",
    "play_count",
    "track",
    "track_label",
    "genre",
    "year",
    "disc",
    "is_public",
    "created_at",
    "mbid",
];

fn album_structure() -> Value {
    json!([
    "type",
    "id",
    "name",
    "artist_id",
    "artist_name",
    "cover",
    "small_cover",
    "created_at",
    "mbid",
    "year",
    "length",
    "rating",
    { "permissions": ["edit"] },
    ])
}

fn artist_structure() -> Value {
    json!([
    "type",
    "id",
    "name",
    "image",
    "album_cover",
    "created_at",
    "mbid",
    "rating",
    { "permissions": ["edit"] },
    ])
}

const PODCAST_KEYS: &[&str] = &[
    "type",
    "id",
    "url",
    "title",
    "image",
    "link",
    "description",
    "author",
    "favorite",
    "rating",
    "subscribed_at",
    "last_played_at",
    "state",
];

fn radio_station_structure() -> Value {
    json!([
    "type",
    "id",
    "name",
    "url",
    "homepage_url",
    "logo",
    "description",
    "is_public",
    "created_at",
    "favorite",
    { "permissions": ["edit", "delete"] },
    ])
}

fn overview_structure() -> Value {
    json!({
        "most_played_albums": { "*": album_structure() },
        "most_played_artists": { "*": artist_structure() },
        "most_played_songs": { "*": SONG_KEYS },
        "random_albums": { "*": album_structure() },
        "random_artists": { "*": artist_structure() },
        "recently_added_albums": { "*": album_structure() },
        "recently_added_artists": { "*": artist_structure() },
        "recently_added_songs": { "*": SONG_KEYS },
        "recently_added_episodes": { "*": SONG_KEYS },
        "recently_subscribed_podcasts": { "*": PODCAST_KEYS },
        "recently_added_radio_stations": { "*": radio_station_structure() },
        "recently_played_songs": { "*": SONG_KEYS },
        "least_played_songs": { "*": SONG_KEYS },
        "random_songs": { "*": SONG_KEYS },
        "similar_songs": { "*": SONG_KEYS },
    })
}

#[laravel::test]
async fn index(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = Artist::factory().create().await?;
    let album = create!(Album::factory() { artist: &artist }).await?;

    // Songs by the same artist, so that similar_songs has results.
    for _ in 0..10 {
        let song = create!(Song::factory() { artist: &artist, album: &album }).await?;
        create!(Interaction::factory() { user: &user, song: &song }).await?;
    }

    let response = get(&app, "/api/overview", &user).await?;
    response.assert_ok().assert_json_structure(overview_structure());

    // Every list the seeded data fills has its items.
    let body = response.json();
    for key in [
        "most_played_songs",
        "recently_played_songs",
        "recently_added_albums",
        "recently_added_artists",
        "recently_added_songs",
        "most_played_artists",
        "most_played_albums",
        "least_played_songs",
        "random_albums",
        "random_artists",
        "random_songs",
        "similar_songs",
    ] {
        assert!(!body[key].as_array().unwrap().is_empty(), "{key} has items");
    }

    Ok(())
}

#[laravel::test]
async fn list_newest_episodes_of_subscribed_podcasts_by_publish_date(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let podcast = Podcast::factory().create().await?;
    create!(PodcastUser {
        user_id: user.id,
        podcast: &podcast,
        state: JsonText(PodcastState::default()),
    })
    .await?;
    let older = create!(Song::factory().as_episode() { podcast: &podcast, created: days_ago(2) }).await?;
    let newer = create!(Song::factory().as_episode() { podcast: &podcast, created: days_ago(1) }).await?;
    Song::factory().as_episode().create().await?;

    let response = get(&app, "/api/overview", &user).await?;
    response.assert_ok();

    let ids = ids_at(&response.json(), "recently_added_episodes");
    assert_eq!(ids, [newer.id.to_string(), older.id.to_string()]);

    Ok(())
}

#[laravel::test]
async fn list_recently_subscribed_podcasts_first(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let earlier = Podcast::factory().create().await?;
    let later = Podcast::factory().create().await?;
    create!(PodcastUser {
        user_id: user.id,
        podcast: &earlier,
        created: days_ago(1),
        state: JsonText(PodcastState::default()),
    })
    .await?;
    create!(PodcastUser {
        user_id: user.id,
        podcast: &later,
        state: JsonText(PodcastState::default()),
    })
    .await?;
    Podcast::factory().create().await?;

    let response = get(&app, "/api/overview", &user).await?;
    response.assert_ok();

    let ids = ids_at(&response.json(), "recently_subscribed_podcasts");
    assert_eq!(ids, [later.id.to_string(), earlier.id.to_string()]);

    Ok(())
}

#[laravel::test]
async fn list_recently_added_radio_stations_first(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let older = create!(RadioStation::factory() { user_id: user.id, created: days_ago(1) }).await?;
    let newer = create!(RadioStation::factory() { user_id: user.id }).await?;

    let response = get(&app, "/api/overview", &user).await?;
    response.assert_ok();

    let ids = ids_at(&response.json(), "recently_added_radio_stations");
    assert_eq!(ids, [newer.id.to_string(), older.id.to_string()]);

    Ok(())
}

fn podcasts_and_radio_disabled() -> Application {
    app::testing::configure()
        .with_env("PODCASTS_ENABLED", "false")
        .with_env("RADIO_ENABLED", "false")
        .create()
}

#[laravel::test(app = podcasts_and_radio_disabled)]
async fn leave_out_podcasts_and_radio_when_disabled(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let podcast = Podcast::factory().create().await?;
    create!(PodcastUser {
        user_id: user.id,
        podcast: &podcast,
        state: JsonText(PodcastState::default()),
    })
    .await?;
    create!(Song::factory().as_episode() { podcast: &podcast }).await?;
    create!(RadioStation::factory() { user_id: user.id }).await?;

    let response = get(&app, "/api/overview", &user).await?;
    response.assert_ok();

    let body = response.json();
    for key in ["recently_added_episodes", "recently_subscribed_podcasts", "recently_added_radio_stations"] {
        assert_eq!(body[key].as_array().unwrap().len(), 0, "{key} is empty");
    }

    Ok(())
}

#[laravel::test]
async fn fetch_random_albums(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    // `Album::factory()->has(Song::factory())->createMany(3)`: an album a song belongs to.
    for _ in 0..3 {
        let album = Album::factory().create().await?;
        create!(Song::factory() { album: &album }).await?;
    }

    let response = get(&app, "/api/albums/random", &user).await?;
    response.assert_ok();
    assert_eq!(response.json().as_array().unwrap().len(), 3);
    response.assert_json_structure(json!([{ "*": album_structure() }]));

    Ok(())
}

#[laravel::test]
async fn fetch_random_artists(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    // `Artist::factory()->has(Album::factory())->createMany(3)`: an artist with an album.
    for _ in 0..3 {
        let artist = Artist::factory().create().await?;
        create!(Album::factory() { artist: &artist }).await?;
    }

    let response = get(&app, "/api/artists/random", &user).await?;
    response.assert_ok();
    assert_eq!(response.json().as_array().unwrap().len(), 3);
    response.assert_json_structure(json!([{ "*": artist_structure() }]));

    Ok(())
}

/// The overview as Plus: the songs carry the analysis keys `SongResource` adds in Plus, which
/// Community leaves out.
#[laravel::test]
async fn index_as_plus(app: Application) -> laravel::Result<()> {
    plus(&app);
    let user = User::factory().create().await?;
    let artist = Artist::factory().create().await?;
    let album = create!(Album::factory() { artist: &artist }).await?;
    for _ in 0..10 {
        let song = create!(Song::factory() { artist: &artist, album: &album }).await?;
        create!(Interaction::factory() { user: &user, song: &song }).await?;
    }

    let response = get(&app, "/api/overview", &user).await?;
    response.assert_ok().assert_json_structure(overview_structure());

    let first = &response.json()["most_played_songs"][0];
    assert!(first.get("loudness").is_some(), "a Plus song has loudness");
    assert!(first.get("hidden").is_some(), "a Plus song has hidden");

    Ok(())
}

/// The `id` of every item of `key`, in order.
fn ids_at(body: &Value, key: &str) -> Vec<String> {
    body[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}
