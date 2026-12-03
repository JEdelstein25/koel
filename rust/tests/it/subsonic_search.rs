//! Subsonic search: ports of tests/Feature/Subsonic/Search2Test and Search3Test.

use app::models::{Album, Artist, Song, User};
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::Value;

async fn get(app: &Application, endpoint: &str, user: &User, query: &str) -> laravel::Result<Value> {
    let key = user.subsonic_api_key.as_deref().expect("new users get a key");
    let response = app
        .get(format!("/rest/{endpoint}.view?apiKey={key}&f=json&{query}"))
        .await;
    response.assert_ok();

    let body: Value = response.json();
    Ok(body["subsonic-response"].clone())
}

fn assert_ok(response: &Value) {
    assert_eq!(response["status"], "ok", "{response}");
}

fn assert_error(response: &Value, code: i64) {
    assert_eq!(response["status"], "failed", "{response}");
    assert_eq!(response["error"]["code"], code, "{response}");
}

fn names(list: &Value, key: &str, field: &str) -> Vec<String> {
    list[key]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .map(|item| item[field].as_str().expect("a name").to_owned())
        .collect()
}

/// An artist with an album and a song on it, all the user's.
async fn radiohead_library(user: &User, song_title: &str) -> laravel::Result<(Artist, Album, Song)> {
    let artist = create!(Artist::factory() { user: user, raw_name: "Radiohead" }).await?;
    let album = create!(Album::factory() { user: user, artist: &artist, raw_name: "In Rainbows" }).await?;
    let song = create!(Song::factory() { album: &album, owner_id: user.id, raw_title: song_title }).await?;

    Ok((artist, album, song))
}

// Search2Test

#[laravel::test]
async fn search2_returns_albums_as_child_elements_under_search_result_2_wrapper(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    radiohead_library(&user, "Radiohead Karma").await?;

    let response = get(&app, "search2", &user, "query=Radiohead").await?;

    assert_ok(&response);
    let payload = &response["searchResult2"];
    assert!(names(payload, "artist", "name").contains(&"Radiohead".to_owned()), "{payload}");
    assert!(names(payload, "album", "title").contains(&"In Rainbows".to_owned()), "{payload}");
    assert!(names(payload, "song", "title").contains(&"Radiohead Karma".to_owned()), "{payload}");

    for album in payload["album"].as_array().expect("albums") {
        assert_eq!(album["isDir"], true, "{album}");
    }
    Ok(())
}

// Search3Test

#[laravel::test]
async fn search3_returns_artist_album_and_song_matches(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    radiohead_library(&user, "Radiohead Karma").await?;

    let response = get(&app, "search3", &user, "query=Radiohead").await?;

    assert_ok(&response);
    let payload = &response["searchResult3"];
    assert!(names(payload, "artist", "name").contains(&"Radiohead".to_owned()), "{payload}");
    Ok(())
}

#[laravel::test]
async fn blank_query_browses_entire_library(app: Application) -> laravel::Result<()> {
    for (query, name) in [
        ("query=", "empty query"),
        ("query=%22%22", "two quote marks, what Symfonium and DSub send"),
        ("query=%27%27", "two apostrophes"),
        ("query=%20%20", "whitespace only"),
        ("", "no query param at all"),
    ] {
        let user = User::factory().create().await?;
        radiohead_library(&user, "Weird Fishes").await?;

        let response = get(&app, "search3", &user, query).await?;

        assert_ok(&response);
        let payload = &response["searchResult3"];
        assert!(names(payload, "artist", "name").contains(&"Radiohead".to_owned()), "{name}: {payload}");
        assert!(names(payload, "album", "name").contains(&"In Rainbows".to_owned()), "{name}: {payload}");
        assert!(names(payload, "song", "title").contains(&"Weird Fishes".to_owned()), "{name}: {payload}");
    }
    Ok(())
}

#[laravel::test]
async fn browsing_honors_offset_and_count(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let mut song_ids = Vec::new();

    for letter in ["A", "B", "C"] {
        let artist = create!(Artist::factory() { user: &user, raw_name: format!("Artist {letter}") }).await?;
        let album = create!(Album::factory() { user: &user, artist: &artist, raw_name: format!("Album {letter}") }).await?;
        let song = create!(Song::factory() { album: &album, owner_id: user.id }).await?;
        song_ids.push(song.id.to_string());
    }
    song_ids.sort();

    let response = get(
        &app,
        "search3",
        &user,
        "query=&artistCount=1&artistOffset=1&albumCount=1&albumOffset=1&songCount=1&songOffset=1",
    )
    .await?;

    let payload = &response["searchResult3"];
    assert_eq!(names(payload, "artist", "name"), vec!["Artist B"], "{payload}");
    assert_eq!(names(payload, "album", "name"), vec!["Album B"], "{payload}");
    let song_id = payload["song"][0]["id"].as_str().expect("a song id");
    assert_eq!(song_id, song_ids[1], "{payload}");
    Ok(())
}

#[laravel::test]
async fn search_honors_offset(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    for letter in ["A", "B", "C"] {
        let artist = create!(Artist::factory() { user: &user, raw_name: format!("Pearl Artist {letter}") }).await?;
        let album = create!(Album::factory() { user: &user, artist: &artist, raw_name: format!("Pearl Album {letter}") }).await?;
        create!(Song::factory() { album: &album, owner_id: user.id, raw_title: format!("Pearl Song {letter}") }).await?;
    }

    let mut artist_names = Vec::new();
    let mut album_names = Vec::new();
    let mut song_titles = Vec::new();

    for offset in 0..3 {
        let response = get(
            &app,
            "search3",
            &user,
            &format!("query=Pearl&artistCount=1&artistOffset={offset}&albumCount=1&albumOffset={offset}&songCount=1&songOffset={offset}"),
        )
        .await?;

        let payload = &response["searchResult3"];
        artist_names.extend(names(payload, "artist", "name"));
        album_names.extend(names(payload, "album", "name"));
        song_titles.extend(names(payload, "song", "title"));
    }

    artist_names.sort();
    album_names.sort();
    song_titles.sort();
    assert_eq!(
        artist_names,
        ["Pearl Artist A", "Pearl Artist B", "Pearl Artist C"],
        "{artist_names:?}"
    );
    assert_eq!(album_names, ["Pearl Album A", "Pearl Album B", "Pearl Album C"], "{album_names:?}");
    assert_eq!(song_titles, ["Pearl Song A", "Pearl Song B", "Pearl Song C"], "{song_titles:?}");
    Ok(())
}

#[laravel::test]
async fn rejects_negative_offset(app: Application) -> laravel::Result<()> {
    for offset_param in ["artistOffset", "albumOffset", "songOffset"] {
        let user = User::factory().create().await?;

        let response = get(&app, "search3", &user, &format!("query=&{offset_param}=-1")).await?;

        assert_error(&response, 10);
    }
    Ok(())
}

#[laravel::test]
async fn honors_artist_count_limit(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    for name in ["Pearl Jam", "Pearl Harbor", "Pearl S Buck"] {
        let artist = create!(Artist::factory() { user: &user, raw_name: name }).await?;
        create!(Album::factory() { user: &user, artist: &artist, raw_name: name }).await?;
    }

    let response = get(&app, "search3", &user, "query=Pearl&artistCount=1").await?;

    let payload = &response["searchResult3"];
    assert_eq!(payload["artist"].as_array().map(Vec::len), Some(1), "{payload}");
    Ok(())
}
