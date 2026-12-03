//! The search routes: tests/Feature/ExcerptSearchTest.php, tests/Feature/SongSearchTest.php,
//! tests/Feature/AlbumSearchTest.php, tests/Feature/ArtistSearchTest.php, and the validation PHP's
//! form requests do on the query string.

use std::sync::Arc;

use app::enums::Edition;
use app::models::{Album, Artist, Favorite, FavoriteableType, Podcast, Song, User};
use app::services::license::LicenseStatus;
use app::services::token_manager;
use laravel::db::values;
use laravel::model::create;
use laravel::model::update;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn get(app: &Application, path: &str, user: &User) -> laravel::Result<TestResponse> {
    Ok(app
        .get(path)
        .token(token(user).await?)
        .header("Accept", "application/json")
        .await)
}

async fn get_json(app: &Application, path: &str, user: &User) -> laravel::Result<Value> {
    let response = get(app, path, user).await?;
    response.assert_ok();
    Ok(response.json())
}

fn assert_keys(object: &Value, keys: &[&str]) {
    for key in keys {
        assert!(object.get(key).is_some(), "{key} missing from {object}");
    }
}

/// `SongResource::JSON_STRUCTURE`.
const SONG_KEYS: [&str; 25] = [
    "type", "id", "title", "title_sort", "lyrics", "album_id", "album_name", "artist_id", "artist_name",
    "album_artist_id", "album_artist_name", "album_cover", "album_small_cover", "length", "liked", "rating",
    "play_count", "track", "track_label", "genre", "year", "disc", "is_public", "created_at", "mbid",
];

/// `ArtistResource::JSON_STRUCTURE`.
const ARTIST_KEYS: [&str; 9] = ["type", "id", "name", "image", "album_cover", "created_at", "mbid", "rating", "permissions"];

/// `AlbumResource::JSON_STRUCTURE`.
const ALBUM_KEYS: [&str; 13] = [
    "type", "id", "name", "artist_id", "artist_name", "cover", "small_cover", "created_at", "mbid", "year",
    "length", "rating", "permissions",
];

/// `PodcastResource::JSON_STRUCTURE`.
const PODCAST_KEYS: [&str; 10] =
    ["type", "id", "url", "title", "image", "link", "description", "author", "favorite", "rating"];

/// `$user->podcasts()->attach($podcast)`, which leaves `state` NULL.
async fn subscribe(user: &User, podcast: &Podcast) -> laravel::Result<()> {
    laravel::db::table("podcast_user")
        .insert(values! {
            user_id: user.id,
            podcast_id: podcast.id.to_string(),
            state: None::<String>,
            created_at: app::models::now(),
            updated_at: app::models::now(),
        })
        .await?;

    Ok(())
}

fn ids(list: &Value) -> Vec<&str> {
    list.as_array().unwrap().iter().map(|item| item["id"].as_str().unwrap()).collect()
}

// tests/Feature/ExcerptSearchTest.php

#[laravel::test]
async fn excerpt_search_returns_the_resource_structures(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    create!(Song::factory() { owner: &user, raw_title: "Foo Song" }).await?;
    Song::factory().create().await?;
    create!(Artist::factory() { user: &user, raw_name: "Foo Fighters" }).await?;
    Artist::factory().create().await?;
    create!(Album::factory() { user: &user, raw_name: "Foo Number Five" }).await?;
    Album::factory().create().await?;
    let podcast = create!(Podcast::factory() { title: "Foo Podcast".to_owned() }).await?;
    subscribe(&user, &podcast).await?;

    let response = get(&app, "/api/search?q=foo", &user).await?;
    response.assert_ok();
    let body = response.json();

    assert_keys(&body["songs"][0], &SONG_KEYS);
    assert_keys(&body["artists"][0], &ARTIST_KEYS);
    assert_keys(&body["albums"][0], &ALBUM_KEYS);
    assert_keys(&body["podcasts"][0], &PODCAST_KEYS);
    assert_eq!(body["radio_stations"], json!([]));
    assert_eq!(ids(&body["songs"]), [body["songs"][0]["id"].as_str().unwrap()]);

    Ok(())
}

// tests/Feature/SongSearchTest.php

#[laravel::test]
async fn song_search_returns_the_song_structure(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    create!(Song::factory() { owner: &user, raw_title: "Foo Song" }).await?;
    create!(Song::factory() { owner: &user, raw_title: "Other Song" }).await?;

    let response = get(&app, "/api/search/songs?q=foo", &user).await?;
    response.assert_ok();
    let body = response.json();

    assert!(!body.as_array().unwrap().is_empty(), "{body}");
    assert_keys(&body[0], &SONG_KEYS);
    let titles: Vec<&str> = body.as_array().unwrap().iter().filter_map(|song| song["title"].as_str()).collect();
    assert!(titles.contains(&"Foo Song"), "{body}");

    Ok(())
}

// tests/Feature/AlbumSearchTest.php

#[laravel::test]
async fn album_search_returns_the_matching_album(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let matching = create!(Album::factory() { user: &user, raw_name: "Foo Bar" }).await?;
    create!(Album::factory() { user: &user, raw_name: "Something Else" }).await?;

    let response = get(&app, "/api/search/albums?q=foo", &user).await?;
    response.assert_ok();
    let body = response.json();

    assert_eq!(body.as_array().unwrap().len(), 1, "{body}");
    assert_keys(&body[0], &ALBUM_KEYS);
    assert_eq!(body[0]["id"], matching.id.to_string());

    Ok(())
}

#[laravel::test]
async fn album_search_only_favorites(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let favorite = create!(Album::factory() { user: &user, raw_name: "Foo Bar" }).await?;
    create!(Album::factory() { user: &user, raw_name: "Foo Baz" }).await?;
    create!(Favorite::factory() {
        user_id: user.id,
        favoriteable_type: FavoriteableType::Album,
        favoriteable_id: favorite.id.to_string(),
    })
    .await?;

    let response = get(&app, "/api/search/albums?q=foo&favorites_only=1", &user).await?;
    response.assert_ok();
    let body = response.json();

    assert_eq!(body.as_array().unwrap().len(), 1, "{body}");
    assert_eq!(body[0]["id"], favorite.id.to_string());

    Ok(())
}

// tests/Feature/ArtistSearchTest.php

#[laravel::test]
async fn artist_search_returns_the_matching_artist(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let matching = create!(Artist::factory() { user: &user, raw_name: "Foo Bar" }).await?;
    create!(Artist::factory() { user: &user, raw_name: "Something Else" }).await?;

    let response = get(&app, "/api/search/artists?q=foo", &user).await?;
    response.assert_ok();
    let body = response.json();

    assert_eq!(body.as_array().unwrap().len(), 1, "{body}");
    assert_keys(&body[0], &ARTIST_KEYS);
    assert_eq!(body[0]["id"], matching.id.to_string());

    Ok(())
}

#[laravel::test]
async fn artist_search_only_favorites(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let favorite = create!(Artist::factory() { user: &user, raw_name: "Foo Bar" }).await?;
    create!(Artist::factory() { user: &user, raw_name: "Foo Baz" }).await?;
    create!(Favorite::factory() {
        user_id: user.id,
        favoriteable_type: FavoriteableType::Artist,
        favoriteable_id: favorite.id.to_string(),
    })
    .await?;

    let response = get(&app, "/api/search/artists?q=foo&favorites_only=1", &user).await?;
    response.assert_ok();
    let body = response.json();

    assert_eq!(body.as_array().unwrap().len(), 1, "{body}");
    assert_eq!(body[0]["id"], favorite.id.to_string());

    Ok(())
}

// The form requests' validation of the query string.

#[laravel::test]
async fn missing_q_is_a_422(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    get(&app, "/api/search", &user)
        .await?
        .assert_status(422)
        .assert_json_path("message", "The q field is required.");
    get(&app, "/api/search/songs", &user)
        .await?
        .assert_status(422)
        .assert_json_path("message", "The q field is required.");

    Ok(())
}
#[laravel::test]
async fn blank_q_is_a_422(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    get(&app, "/api/search?q=", &user).await?.assert_status(422);
    get(&app, "/api/search/albums?q=", &user).await?.assert_status(422);

    Ok(())
}

/// A `q` array passes `SearchRequest`'s `required` rule and then PHP's typed `string` parameter
/// throws: a `500`. `ListSearchRequest`'s `string` rule answers a `422` first.
#[laravel::test]
async fn array_q(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    get(&app, "/api/search?q[]=foo", &user).await?.assert_status(500);
    let response = get(&app, "/api/search/albums?q[]=foo", &user).await?;
    response.assert_status(422);
    assert!(
        response.json()["errors"]["q"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message == "The q must be a string."),
        "{}",
        response.json()
    );

    Ok(())
}

/// `favorites_only` runs PHP's `boolean` rule: only `1` and `0` (and the JSON booleans) pass, while
/// `$request->boolean()` still reads the words as booleans.
#[laravel::test]
async fn favorites_only_validation(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    create!(Album::factory() { user: &user, raw_name: "Foo Bar" }).await?;

    get(&app, "/api/search/albums?q=foo&favorites_only=abc", &user)
        .await?
        .assert_status(422);
    get(&app, "/api/search/albums?q=foo&favorites_only=true", &user)
        .await?
        .assert_status(422);
    get(&app, "/api/search/albums?q=foo&favorites_only=0", &user).await?.assert_ok();

    Ok(())
}

/// The queries take the viewer and the edition explicitly. In Community every song is accessible
/// to every user; in Plus a stranger sees only their own, and others' public songs of their
/// organization when they include public media.
#[laravel::test]
async fn search_respects_the_viewer_and_edition(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let mut stranger = User::factory().create().await?;
    create!(Song::factory() { owner: &owner, raw_title: "Foo Private", is_public: false }).await?;
    create!(Song::factory() { owner: &owner, raw_title: "Foo Public" }).await?;

    fn titles_of(list: &Value) -> Vec<&str> {
        list.as_array().unwrap().iter().filter_map(|song| song["title"].as_str()).collect()
    }

    // Community: all songs are accessible by all users.
    let community = get_json(&app, "/api/search/songs?q=foo", &stranger).await?;
    assert!(titles_of(&community).contains(&"Foo Private"), "{community}");

    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);

    // The owner sees both.
    let own = get_json(&app, "/api/search/songs?q=foo", &owner).await?;
    assert!(titles_of(&own).contains(&"Foo Private"), "{own}");

    // A stranger who excludes public media sees neither of another user's songs.
    let preferences = app::models::UserPreferences::default().set("include_public_media", json!(false))?;
    update!(stranger { preferences: preferences.to_column()? }).await?;
    let none = get_json(&app, "/api/search/songs?q=foo", &stranger).await?;
    assert!(titles_of(&none).is_empty(), "{none}");

    // One who includes public media (the default preference) sees the public song only.
    let preferences = app::models::UserPreferences::default().set("include_public_media", json!(true))?;
    update!(stranger { preferences: preferences.to_column()? }).await?;
    let public = get_json(&app, "/api/search/songs?q=foo", &stranger).await?;
    let titles = titles_of(&public);
    assert!(titles.contains(&"Foo Public") && !titles.contains(&"Foo Private"), "{public}");

    Ok(())
}

/// The JSON body's input wins over the query string's on these GET routes (`getInputSource()->all()
/// + $this->query->all()`), with PHP's coercion of the typed `string` parameter on top. A form
/// body is ignored: a GET's input source is the JSON bag or the query bag, never the form body.
#[laravel::test]
async fn json_body_input(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    create!(Song::factory() { owner: &user, raw_title: "Foo Body" }).await?;
    create!(Album::factory() { user: &user, raw_name: "Bar Body" }).await?;

    async fn body_get(
        app: &Application,
        path: &str,
        user: &User,
        body: Value,
    ) -> laravel::Result<TestResponse> {
        Ok(app.get(path).token(token(user).await?).json(body).await)
    }

    // The body's q is the search, without a query string.
    let found = body_get(&app, "/api/search/songs", &user, json!({"q": "Foo Body"})).await?;
    found.assert_ok();
    let titles: Vec<String> = found
        .json()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|song| song["title"].as_str().map(ToOwned::to_owned))
        .collect();
    assert!(titles.contains(&"Foo Body".to_owned()), "{titles:?}");

    // The body's q wins over the query string's, even when the body's is null or a number: PHP's
    // array union keeps the body's key, `required` fails on the null, and the typed string
    // parameter coerces the number.
    let response = body_get(&app, "/api/search/songs?q=body", &user, json!({"q": "Nope"})).await?;
    response.assert_ok();
    assert!(response.json().as_array().unwrap().is_empty(), "{}", response.json());

    body_get(&app, "/api/search/songs?q=body", &user, json!({"q": null}))
        .await?
        .assert_status(422);
    body_get(&app, "/api/search/songs?q=body", &user, json!({"q": ""}))
        .await?
        .assert_status(422);
    let response = body_get(&app, "/api/search/songs?q=body", &user, json!({"q": 123})).await?;
    response.assert_ok();
    assert!(response.json().as_array().unwrap().is_empty(), "{}", response.json());

    // A JSON object is an array to PHP's `json_decode`, so it is the TypeError; a JSON boolean
    // coerces (`true` is `"1"`), and the list routes' string rule 422s the boolean instead.
    body_get(&app, "/api/search?q=body", &user, json!({"q": {"a": "Foo"}}))
        .await?
        .assert_status(500);
    body_get(&app, "/api/search/songs?q=body", &user, json!({"q": true}))
        .await?
        .assert_ok();
    body_get(&app, "/api/search/albums?q=body", &user, json!({"q": true}))
        .await?
        .assert_status(422);

    // `favorites_only` as a JSON null is present, so the boolean rule fails on it; as `true` it
    // passes and filters the album list to the user's favorites.
    let response = body_get(&app, "/api/search/albums?q=body", &user, json!({"favorites_only": null})).await?;
    response.assert_status(422);
    assert!(
        response.json()["errors"]["favorites_only"][0] == "The favorites only field must be true or false.",
        "{}",
        response.json()
    );
    let response = body_get(&app, "/api/search/albums?q=body", &user, json!({"favorites_only": true})).await?;
    response.assert_ok();
    assert!(response.json().as_array().unwrap().is_empty(), "{}", response.json());

    // A form body isn't the input source of a GET: the query string's q is the search.
    let response = app
        .get("/api/search/songs?q=body")
        .token(token(&user).await?)
        .form(json!({"q": "Nope"}))
        .await;
    response.assert_ok();
    let titles: Vec<String> = response
        .json()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|song| song["title"].as_str().map(ToOwned::to_owned))
        .collect();
    assert!(titles.contains(&"Foo Body".to_owned()), "{titles:?}");

    Ok(())
}
