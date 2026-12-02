//! Port of tests/Feature/ObjectStorage/S3Test.php: the S3 Lambda song routes, plus
//! ObjectStorageAuthenticate and what an update of an existing song answers.

use app::enums::SongStorageType;
use app::models::{Album, Artist, Song};
use app::repositories::users;
use laravel::db::col;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn path(app_key: Option<&str>) -> String {
    match app_key {
        Some(key) => format!("/api/os/s3/song?appKey={}", urlencoding(key)),
        None => "/api/os/s3/song".to_owned(),
    }
}

fn urlencoding(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

fn app_key() -> String {
    laravel::config().app.key.clone().expect("the test app has a key")
}

fn sample(tags: Value) -> Value {
    json!({ "bucket": "koel", "key": "sample.mp3", "tags": tags })
}

fn koel_song() -> Value {
    sample(json!({
        "title": "A Koel Song",
        "album": "Koel Testing Vol. 1",
        "artist": "Koel",
        "lyrics": "When you wake up, turn your radio on, and you'll hear this simple song",
        "duration": 10,
        "track": 5,
    }))
}

async fn song_at(path: &str) -> Option<Song> {
    Song::query().filter(col("path").eq(path)).first().await.unwrap()
}

#[laravel::test]
async fn storing_a_song(app: Application) {
    let admin = users::get_or_create_first_admin().await.unwrap();

    app.post(path(Some(&app_key())))
        .json(koel_song())
        .await
        .assert_status(200)
        .assert_json_path("title", "A Koel Song")
        .assert_json_path("storage", "s3-lambda");

    let song = song_at("s3://koel/sample.mp3").await.expect("the song");
    let album = Album::find_or_fail(song.album_id.clone().unwrap()).await.unwrap();
    let artist = Artist::find_or_fail(song.artist_id.clone().unwrap()).await.unwrap();
    assert_eq!(song.title(), "A Koel Song");
    assert_eq!(album.name(), "Koel Testing Vol. 1");
    assert_eq!(artist.name(), "Koel");
    assert_eq!(song.lyrics(), "When you wake up, turn your radio on, and you'll hear this simple song");
    assert_eq!(song.length, 10.0);
    assert_eq!(song.track, Some(5));
    assert_eq!(song.owner_id, Some(admin.id));
    assert!(song.is_public);
    assert_eq!(song.storage, SongStorageType::S3Lambda);
    // PHP leaves the denormalized names NULL for Lambda songs.
    assert_eq!((song.artist_name, song.album_name), (None, None));
}

#[laravel::test]
async fn removing_a_song(app: Application) {
    create!(Song::factory() { path: "s3://koel/sample.mp3" }).await.unwrap();

    app.delete(path(Some(&app_key())))
        .json(json!({ "bucket": "koel", "key": "sample.mp3" }))
        .await
        .assert_no_content();
    assert!(song_at("s3://koel/sample.mp3").await.is_none());

    app.delete(path(Some(&app_key())))
        .json(json!({ "bucket": "koel", "key": "sample.mp3" }))
        .await
        .assert_status(404);
}

#[laravel::test]
async fn the_app_key_must_match(app: Application) {
    users::get_or_create_first_admin().await.unwrap();

    for key in [None, Some("nope"), Some(" ")] {
        app.post(path(key)).json(koel_song()).await.assert_status(401);
        app.delete(path(key))
            .json(json!({ "bucket": "koel", "key": "sample.mp3" }))
            .await
            .assert_status(401);
    }
    // The key in the body counts when the query has none.
    let mut body = koel_song();
    body["appKey"] = app_key().into();
    app.post(path(None)).json(body).await.assert_status(200);

    app.post(path(Some(&app_key())))
        .json(sample(json!({ "duration": "ten" })))
        .await
        .assert_status(422)
        .assert_json_path_where::<Value>("errors", |errors| {
            errors["tags.duration"] == json!(["The tags.duration must be a number."])
        });
}

#[laravel::test]
async fn posting_an_existing_song_updates_it_and_answers_with_the_relations_loaded_before(app: Application) {
    let mut admin = users::get_or_create_first_admin().await.unwrap();
    update!(admin { preferences: Some("{}".to_owned()) }).await.unwrap();
    app.post(path(Some(&app_key()))).json(koel_song()).await.assert_status(200);

    let mut renamed = koel_song();
    renamed["tags"]["album"] = "Koel Testing Vol. 2".into();
    app.post(path(Some(&app_key())))
        .json(renamed.clone())
        .await
        .assert_status(200)
        .assert_json_path("album.name", "Koel Testing Vol. 1")
        .assert_json_path("owner.email", admin.email.as_str());
    let song = song_at("s3://koel/sample.mp3").await.unwrap();
    assert_eq!(
        Album::find_or_fail(song.album_id.unwrap()).await.unwrap().name(),
        "Koel Testing Vol. 2"
    );

    // PHP's JSON encoding fails on an owner whose preferences are NULL, after the update.
    update!(admin { preferences: None::<String> }).await.unwrap();
    renamed["tags"]["title"] = "Renamed".into();
    app.post(path(Some(&app_key()))).json(renamed).await.assert_server_error();
    assert_eq!(song_at("s3://koel/sample.mp3").await.unwrap().title(), "Renamed");
}
