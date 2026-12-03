//! Subsonic album lists and random songs: ports of tests/Feature/Subsonic/GetAlbumListTest,
//! GetAlbumList2Test, GetRandomSongsTest, GetSongsByGenreTest and QueryCountTest's
//! listSubsonicAlbums.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use app::models::{Album, Artist, Favorite, FavoriteableType, Genre, Interaction, Song, User};
use laravel::db::{self, col};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::Span;
use laravel::time::civil::DateTime;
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

/// `SongResource::JSON_STRUCTURE` and `AlbumChildResource::JSON_STRUCTURE`.
const SONG_KEYS: [&str; 10] = [
    "id", "parent", "isDir", "title", "duration", "created", "albumId", "artistId", "type", "isVideo",
];
const ALBUM_CHILD_KEYS: [&str; 7] = ["id", "parent", "isDir", "title", "artist", "artistId", "created"];

fn names(response: &Value, key: &str) -> Vec<String> {
    response[key]["album"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .map(|album| album["name"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn titles(response: &Value) -> Vec<String> {
    response["albumList"]["album"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .map(|album| album["title"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn song_ids(response: &Value, key: &str) -> Vec<String> {
    response[key]["song"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .map(|song| song["id"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn days_ago(days: i64) -> DateTime {
    laravel::now().checked_sub(Span::new().days(days)).unwrap().datetime()
}

/// Sets `albums.created_at` directly, as the PHP tests' factories do.
async fn touch_created_at(albums: &[(String, DateTime)]) -> laravel::Result<()> {
    for (id, at) in albums {
        db::table("albums")
            .filter(col("id").eq(id))
            .update(db::values! { created_at: at })
            .await?;
    }
    Ok(())
}

fn minutes_ago(minutes: i64) -> DateTime {
    laravel::now().checked_sub(Span::new().minutes(minutes)).unwrap().datetime()
}

async fn album_of(user: &User, artist: &Artist, name: &str, year: Option<i32>) -> laravel::Result<Album> {
    create!(Album::factory() { user: user, artist: artist, raw_name: name, year: year }).await
}

async fn song_on(user: &User, album: &Album) -> laravel::Result<Song> {
    create!(Song::factory() { album: album, artist_id: album.artist_id.clone(), owner_id: user.id }).await
}

async fn attach(genre: &Genre, song: &Song) -> laravel::Result<()> {
    db::table("genre_song")
        .insert(db::values! { genre_id: genre.id, song_id: song.id.to_string() })
        .await?;
    Ok(())
}

// GetAlbumListTest

#[laravel::test]
async fn get_album_list_newest_returns_albums_as_child_elements(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user }).await?;
    let older = album_of(&user, &artist, "Older", None).await?;
    let newer = album_of(&user, &artist, "Newer", None).await?;
    touch_created_at(&[(older.id.to_string(), days_ago(10)), (newer.id.to_string(), laravel::now().datetime())]).await?;

    let response = get(&app, "getAlbumList", &user, "type=newest&size=2").await?;

    assert_ok(&response);
    assert_eq!(titles(&response), ["Newer", "Older"]);
    for child in response["albumList"]["album"].as_array().unwrap() {
        assert_eq!(child["isDir"], true);
        for key in ALBUM_CHILD_KEYS {
            assert!(child.get(key).is_some(), "{key} missing from {child}");
        }
    }
    Ok(())
}

// GetAlbumList2Test

#[laravel::test]
async fn get_album_list2_newest_returns_recent_albums(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user }).await?;
    let older = album_of(&user, &artist, "Older", None).await?;
    let newer = album_of(&user, &artist, "Newer", None).await?;
    touch_created_at(&[(older.id.to_string(), days_ago(10)), (newer.id.to_string(), laravel::now().datetime())]).await?;

    let response = get(&app, "getAlbumList2", &user, "type=newest&size=2").await?;

    assert_ok(&response);
    assert_eq!(names(&response, "albumList2"), ["Newer", "Older"]);
    Ok(())
}

#[laravel::test]
async fn get_album_list2_newest_respects_offset(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user }).await?;
    let oldest = album_of(&user, &artist, "Oldest", None).await?;
    let middle = album_of(&user, &artist, "Middle", None).await?;
    let newest = album_of(&user, &artist, "Newest", None).await?;
    let created = [
        (oldest.id.to_string(), days_ago(20)),
        (middle.id.to_string(), days_ago(10)),
        (newest.id.to_string(), laravel::now().datetime()),
    ];
    touch_created_at(&created).await?;

    assert_eq!(
        names(&get(&app, "getAlbumList2", &user, "type=newest&size=1&offset=0").await?, "albumList2"),
        ["Newest"]
    );
    assert_eq!(
        names(&get(&app, "getAlbumList2", &user, "type=newest&size=1&offset=1").await?, "albumList2"),
        ["Middle"]
    );
    Ok(())
}

#[laravel::test]
async fn get_album_list2_alphabetical_by_name_respects_offset_and_size(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user }).await?;
    for name in ["Alpha", "Bravo", "Charlie", "Delta"] {
        album_of(&user, &artist, name, None).await?;
    }

    let response = get(&app, "getAlbumList2", &user, "type=alphabeticalByName&size=2&offset=1").await?;

    assert_eq!(names(&response, "albumList2"), ["Bravo", "Charlie"]);
    Ok(())
}

#[laravel::test]
async fn get_album_list2_random_returns_requested_number(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user }).await?;
    for _ in 0..5 {
        let album = album_of(&user, &artist, "Album", None).await?;
        song_on(&user, &album).await?;
    }

    let response = get(&app, "getAlbumList2", &user, "type=random&size=3").await?;

    assert_ok(&response);
    assert_eq!(names(&response, "albumList2").len(), 3);
    Ok(())
}

#[laravel::test]
async fn get_album_list2_starred_returns_only_favorited_albums(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user }).await?;
    let favorited = album_of(&user, &artist, "Liked", None).await?;
    album_of(&user, &artist, "NotLiked", None).await?;
    create!(Favorite::factory() {
        user_id: user.id,
        favoriteable_type: FavoriteableType::Album,
        favoriteable_id: favorited.id.to_string(),
    })
    .await?;

    let response = get(&app, "getAlbumList2", &user, "type=starred").await?;

    assert_eq!(names(&response, "albumList2"), ["Liked"]);
    Ok(())
}

#[laravel::test]
async fn get_album_list2_frequent_returns_at_most_requested_size(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user }).await?;
    for _ in 0..3 {
        album_of(&user, &artist, "Album", None).await?;
    }

    let response = get(&app, "getAlbumList2", &user, "type=frequent&size=2").await?;

    assert_ok(&response);
    assert!(names(&response, "albumList2").len() <= 2, "{}", response);
    Ok(())
}

#[laravel::test]
async fn get_album_list2_recent_returns_most_recently_played_albums(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user }).await?;
    let stale = album_of(&user, &artist, "Stale", None).await?;
    let recent = album_of(&user, &artist, "Recent", None).await?;
    let unplayed = album_of(&user, &artist, "Unplayed", None).await?;
    for (album, count, at) in [
        (&stale, 5, days_ago(7)),
        (&recent, 1, minutes_ago(5)),
        (&unplayed, 0, days_ago(0)),
    ] {
        let song = song_on(&user, album).await?;
        if count > 0 {
            create!(Interaction::factory() { user: &user, song: &song, play_count: count, last_played_at: at })
                .await?;
        }
    }

    let response = get(&app, "getAlbumList2", &user, "type=recent&size=10").await?;

    assert_ok(&response);
    assert_eq!(names(&response, "albumList2"), ["Recent", "Stale"]);
    Ok(())
}

#[laravel::test]
async fn get_album_list2_by_year_ascending_returns_albums_in_range(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user }).await?;
    album_of(&user, &artist, "Old", Some(1965)).await?;
    album_of(&user, &artist, "Mid", Some(1980)).await?;
    album_of(&user, &artist, "New", Some(2020)).await?;

    let response = get(&app, "getAlbumList2", &user, "type=byYear&fromYear=1960&toYear=1990&size=10").await?;

    assert_eq!(names(&response, "albumList2"), ["Old", "Mid"]);
    Ok(())
}

#[laravel::test]
async fn get_album_list2_by_year_descending_reverses_sort_when_from_greater_than_to(app: Application)
-> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user }).await?;
    album_of(&user, &artist, "Old", Some(1965)).await?;
    album_of(&user, &artist, "Mid", Some(1980)).await?;
    album_of(&user, &artist, "New", Some(2020)).await?;

    let response = get(&app, "getAlbumList2", &user, "type=byYear&fromYear=2026&toYear=0&size=10").await?;

    assert_eq!(names(&response, "albumList2"), ["New", "Mid", "Old"]);
    Ok(())
}

#[laravel::test]
async fn get_album_list2_by_year_without_from_year_returns_code_10(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = get(&app, "getAlbumList2", &user, "type=byYear&toYear=2000").await?;

    assert_error(&response, 10);
    Ok(())
}

#[laravel::test]
async fn get_album_list2_alphabetical_by_artist_sorts_by_artist_then_album_name(app: Application)
-> laravel::Result<()> {
    let user = User::factory().create().await?;
    let alice = create!(Artist::factory() { user: &user, raw_name: "Alice" }).await?;
    let bob = create!(Artist::factory() { user: &user, raw_name: "Bob" }).await?;
    album_of(&user, &alice, "Z Album", None).await?;
    album_of(&user, &alice, "A Album", None).await?;
    album_of(&user, &bob, "A Album", None).await?;

    let response = get(&app, "getAlbumList2", &user, "type=alphabeticalByArtist&size=10").await?;

    let tuples: Vec<(String, String)> = response["albumList2"]["album"]
        .as_array()
        .unwrap()
        .iter()
        .map(|album| {
            (
                album["artist"].as_str().unwrap().to_owned(),
                album["name"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        tuples,
        [("Alice", "A Album"), ("Alice", "Z Album"), ("Bob", "A Album")].map(|(a, b)| (a.to_owned(), b.to_owned()))
    );
    Ok(())
}

#[laravel::test]
async fn get_album_list2_by_genre_returns_albums_with_songs_in_that_genre(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user }).await?;
    let rock = create!(Genre::factory() { name: "Rock" }).await?;
    let jazz = create!(Genre::factory() { name: "Jazz" }).await?;
    let matching = album_of(&user, &artist, "Rock Album", None).await?;
    let other = album_of(&user, &artist, "Jazz Album", None).await?;
    attach(&rock, &song_on(&user, &matching).await?).await?;
    attach(&jazz, &song_on(&user, &other).await?).await?;

    let response = get(&app, "getAlbumList2", &user, "type=byGenre&genre=Rock&size=10").await?;

    assert_eq!(names(&response, "albumList2"), ["Rock Album"]);
    Ok(())
}

#[laravel::test]
async fn get_album_list2_by_genre_without_genre_returns_code_10(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = get(&app, "getAlbumList2", &user, "type=byGenre").await?;

    assert_error(&response, 10);
    Ok(())
}

#[laravel::test]
async fn get_album_list2_unsupported_type_returns_code_10(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = get(&app, "getAlbumList2", &user, "type=bogus").await?;

    assert_error(&response, 10);
    Ok(())
}

#[laravel::test]
async fn get_album_list2_missing_type_returns_code_10(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = get(&app, "getAlbumList2", &user, "").await?;

    assert_error(&response, 10);
    Ok(())
}

// GetRandomSongsTest

#[laravel::test]
async fn get_random_songs_returns_requested_number(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    for _ in 0..5 {
        Song::factory().create().await?;
    }

    let response = get(&app, "getRandomSongs", &user, "size=3").await?;

    assert_ok(&response);
    let songs = song_ids(&response, "randomSongs");
    assert_eq!(songs.len(), 3);
    for song in response["randomSongs"]["song"].as_array().unwrap() {
        for key in SONG_KEYS {
            assert!(song.get(key).is_some(), "{key} missing from {song}");
        }
    }
    Ok(())
}

#[laravel::test]
async fn get_random_songs_defaults_size_when_omitted(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    for _ in 0..15 {
        Song::factory().create().await?;
    }

    let response = get(&app, "getRandomSongs", &user, "").await?;

    assert_eq!(song_ids(&response, "randomSongs").len(), 10);
    Ok(())
}

#[laravel::test]
async fn get_random_songs_rejects_size_over_500(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = get(&app, "getRandomSongs", &user, "size=9001").await?;

    assert_error(&response, 10);
    Ok(())
}

#[laravel::test]
async fn get_random_songs_rejects_size_below_one(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    for size in ["0", "-1"] {
        let response = get(&app, "getRandomSongs", &user, &format!("size={size}")).await?;
        assert_error(&response, 10);
    }
    Ok(())
}

#[laravel::test]
async fn get_random_songs_keeps_only_songs_in_the_requested_genre(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let jazz = create!(Genre::factory() { name: "Jazz" }).await?;
    let jazz_song = create!(Song::factory() { owner_id: user.id }).await?;
    attach(&jazz, &jazz_song).await?;
    for _ in 0..3 {
        Song::factory().create().await?;
    }

    let response = get(&app, "getRandomSongs", &user, "genre=Jazz").await?;

    assert_eq!(song_ids(&response, "randomSongs"), [jazz_song.id.to_string()]);
    Ok(())
}

#[laravel::test]
async fn get_random_songs_keeps_only_songs_from_the_requested_years(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let nineties = create!(Song::factory() { owner_id: user.id, year: 1995 }).await?;
    create!(Song::factory() { owner_id: user.id, year: 2005 }).await?;

    let response = get(&app, "getRandomSongs", &user, "fromYear=1990&toYear=1999").await?;

    assert_eq!(song_ids(&response, "randomSongs"), [nineties.id.to_string()]);
    Ok(())
}

// GetSongsByGenreTest

#[laravel::test]
async fn get_songs_by_genre_returns_songs_from_the_named_genre(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let rock = create!(Genre::factory() { name: "Rock" }).await?;
    let mut ids = Vec::new();
    for _ in 0..3 {
        let song = create!(Song::factory() { owner_id: user.id }).await?;
        attach(&rock, &song).await?;
        ids.push(song.id.to_string());
    }

    let response = get(&app, "getSongsByGenre", &user, "genre=Rock").await?;

    assert_ok(&response);
    let songs = song_ids(&response, "songsByGenre");
    assert_eq!(songs.len(), 3);
    for song in response["songsByGenre"]["song"].as_array().unwrap() {
        for key in SONG_KEYS {
            assert!(song.get(key).is_some(), "{key} missing from {song}");
        }
    }
    Ok(())
}

#[laravel::test]
async fn get_songs_by_genre_unknown_genre_returns_code_70(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = get(&app, "getSongsByGenre", &user, "genre=DoesNotExist").await?;

    assert_error(&response, 70);
    Ok(())
}

#[laravel::test]
async fn get_songs_by_genre_missing_genre_returns_code_10(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = get(&app, "getSongsByGenre", &user, "").await?;

    assert_error(&response, 10);
    Ok(())
}

// QueryCountTest::listSubsonicAlbums

#[laravel::test]
async fn get_album_list2_runs_as_many_queries_for_many_albums_as_for_few(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let queries = Arc::new(AtomicUsize::new(0));
    let counter = queries.clone();
    db::listen(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    });

    let mut counts = Vec::new();
    for albums in [2, 8] {
        let artist = create!(Artist::factory() { user: &user }).await?;
        for _ in 0..albums {
            let album = album_of(&user, &artist, "Album", None).await?;
            let song = song_on(&user, &album).await?;
            create!(Interaction::factory() { user: &user, song: &song }).await?;
        }
        assert_ok(&get(&app, "getAlbumList2", &user, "type=newest&size=50").await?);

        queries.store(0, Ordering::SeqCst);
        assert_ok(&get(&app, "getAlbumList2", &user, "type=newest&size=50").await?);
        counts.push(queries.load(Ordering::SeqCst));
    }

    assert_eq!(counts[0], counts[1], "the query count grew with more records");
    Ok(())
}
