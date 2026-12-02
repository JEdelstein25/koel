//! The song list and lookup routes: the read cases of tests/Feature/SongTest.php and
//! tests/Feature/KoelPlus/SongTest.php, tests/Feature/AlbumSongTest.php,
//! tests/Feature/ArtistSongTest.php and the fetch case of tests/Feature/QueueTest.php, plus the
//! validation PHP's Form Requests do and section #3's approved sort differences.

use std::collections::HashSet;
use std::sync::Arc;

use app::enums::Edition;
use app::models::{Album, Artist, Favorite, Genre, Rating, Song, User};
use app::services::license::LicenseStatus;
use app::services::token_manager;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use laravel::db;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

async fn get(app: &Application, path: &str, user: &User) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    Ok(app.get(path).token(token).header("accept", "application/json").await)
}

async fn get_json(app: &Application, path: &str, user: &User) -> laravel::Result<Value> {
    let response = get(app, path, user).await?;
    response.assert_ok();
    Ok(response.json())
}

fn ids(list: &Value) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|song| song["id"].as_str().unwrap().to_owned())
        .collect()
}

fn keys(value: &Value) -> Vec<&str> {
    value.as_object().unwrap().keys().map(String::as_str).collect()
}

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

/// The JSON a cursor encodes.
fn cursor_values(cursor: &str) -> Value {
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(cursor).unwrap()).unwrap()
}

#[laravel::test]
async fn index_pages_by_offset(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    Song::factory().count(51).create().await?;

    let first = get_json(&app, "/api/songs?sort=title&order=desc", &user).await?;
    assert_eq!(keys(&first), ["data", "links", "meta"]);
    assert_eq!(first["data"].as_array().unwrap().len(), 50);
    let path = first["meta"]["path"].as_str().unwrap().to_owned();
    assert!(path.ends_with("/api/songs"));
    assert_eq!(
        first["links"],
        json!({ "first": format!("{path}?page=1"), "last": null, "prev": null, "next": format!("{path}?page=2") })
    );
    assert_eq!(
        first["meta"],
        json!({
            "current_page": 1, "current_page_url": format!("{path}?page=1"), "from": 1, "path": path,
            "per_page": 50, "to": 50,
        })
    );

    let second = get_json(&app, "/api/songs?page=2", &user).await?;
    assert_eq!(second["data"].as_array().unwrap().len(), 1);
    assert_eq!(second["links"]["prev"], json!(format!("{path}?page=1")));
    assert_eq!(second["links"]["next"], Value::Null);
    assert_eq!((second["meta"]["from"].clone(), second["meta"]["to"].clone()), (json!(51), json!(51)));

    Ok(())
}

#[laravel::test]
async fn index_with_cursor_returns_cursor_pagination(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    Song::factory().count(51).create().await?;

    let first = get_json(&app, "/api/songs?sort=title&order=asc&cursor=", &user).await?;
    assert_eq!(keys(&first["meta"]), ["path", "per_page", "next_cursor", "prev_cursor"]);
    assert_eq!(first["data"].as_array().unwrap().len(), 50);
    assert_eq!(first["meta"]["prev_cursor"], Value::Null);
    let next = first["meta"]["next_cursor"].as_str().unwrap();
    assert_eq!(
        first["links"]["next"],
        json!(format!("{}?cursor={next}", first["meta"]["path"].as_str().unwrap()))
    );

    let second = get_json(&app, &format!("/api/songs?sort=title&order=asc&cursor={next}"), &user).await?;
    assert_eq!(second["data"].as_array().unwrap().len(), 1);
    assert_eq!(second["meta"]["next_cursor"], Value::Null);
    assert!(second["meta"]["prev_cursor"].is_string());

    Ok(())
}

#[laravel::test]
async fn index_with_cursor_traverses_all_supported_sorts_without_duplicates(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = Song::factory().count(60).create().await?;
    for (index, song) in songs.iter().take(20).enumerate() {
        create!(Rating::factory() { user_id: user.id, rateable_id: song.id.to_string(), rating: (index % 5 + 1) as i64 })
            .await?;
    }
    for song in songs.iter().skip(20).take(10) {
        create!(Favorite::factory() { user_id: user.id, favoriteable_id: song.id.to_string() }).await?;
    }
    let genres = [Genre::factory().create().await?, Genre::factory().create().await?];
    for song in songs.iter().skip(30).take(20) {
        for genre in &genres {
            db::table("genre_song")
                .insert(db::values! { genre_id: genre.id, song_id: song.id.to_string() })
                .await?;
        }
    }

    for sort in [
        "title",
        "track",
        "length",
        "year",
        "created_at",
        "artist_name",
        "album_name",
        "rating",
        "favorite",
        "genre",
    ] {
        let mut all = Vec::new();
        let mut cursor = String::new();
        for _ in 0..4 {
            let page = get_json(&app, &format!("/api/songs?cursor={cursor}&sort={sort}&order=desc"), &user).await?;
            all.extend(ids(&page["data"]));
            match page["meta"]["next_cursor"].as_str() {
                Some(next) => cursor = next.to_owned(),
                None => break,
            }
        }

        assert_eq!(all.len(), 60, "sort={sort} returned the wrong total");
        assert_eq!(all.iter().collect::<HashSet<_>>().len(), 60, "sort={sort} returned duplicates");
    }

    Ok(())
}

/// PHP's resource collection encodes cursors from `Song`'s cast attributes, so a year is a number
/// (MySQL's `YEAR` comes back as text) and a favorite a boolean, and Rust reads them back.
#[laravel::test]
async fn cursors_carry_the_values_as_songs_cast_them(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    for _ in 0..51 {
        create!(Song::factory() { year: 1994 }).await?;
    }

    for (sort, key, expected) in [("year", "songs.year", json!(1994)), ("favorite", "favorite", json!(false))] {
        let first = get_json(&app, &format!("/api/songs?sort={sort}&order=asc&cursor="), &user).await?;
        let next = first["meta"]["next_cursor"].as_str().unwrap();
        assert_eq!(cursor_values(next)[key], expected, "sort={sort}");

        let second = get_json(&app, &format!("/api/songs?sort={sort}&order=asc&cursor={next}"), &user).await?;
        assert_eq!(second["data"].as_array().unwrap().len(), 1, "sort={sort}");
    }

    Ok(())
}

#[laravel::test]
async fn sorting_by_genre_lists_a_song_with_multiple_genres_once(app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    for _ in 0..2 {
        let genre = Genre::factory().create().await?;
        db::table("genre_song")
            .insert(db::values! { genre_id: genre.id, song_id: song.id.to_string() })
            .await?;
    }
    let owner = User::find_or_fail(song.owner_id.unwrap()).await?;

    let page = get_json(&app, "/api/songs?sort=genre&order=asc", &owner).await?;
    assert_eq!(ids(&page["data"]), [song.id.to_string()]);

    Ok(())
}

#[laravel::test]
async fn sorting_by_title_ignores_the_leading_article(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let zebra = create!(Song::factory() { owner_id: user.id, raw_title: "The Zebra" }).await?;
    let xylophone = create!(Song::factory() { owner_id: user.id, raw_title: "Xylophone" }).await?;

    for sort in ["title", "songs.title"] {
        let page = get_json(&app, &format!("/api/songs?sort={sort}&order=asc"), &user).await?;
        assert_eq!(ids(&page["data"]), [xylophone.id.to_string(), zebra.id.to_string()], "sort={sort}");
    }

    Ok(())
}

#[laravel::test]
async fn sorting_by_favorite_and_rating_is_scoped_to_the_current_user(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let other = User::factory().create().await?;
    create!(Song::factory() { raw_title: "Unfavorited" }).await?;
    let mine = create!(Song::factory() { raw_title: "Mine" }).await?;
    let theirs = create!(Song::factory() { raw_title: "Theirs" }).await?;
    create!(Favorite::factory() { user_id: user.id, favoriteable_id: mine.id.to_string() }).await?;
    create!(Favorite::factory() { user_id: other.id, favoriteable_id: theirs.id.to_string() }).await?;

    let page = get_json(&app, "/api/songs?sort=favorite&order=desc", &user).await?;
    assert_eq!(ids(&page["data"])[0], mine.id.to_string());

    // Ratings: high, low, then unrated (rated by someone else only).
    let high = mine;
    let low = theirs;
    create!(Rating::factory() { user_id: user.id, rateable_id: high.id.to_string(), rating: 5 }).await?;
    create!(Rating::factory() { user_id: user.id, rateable_id: low.id.to_string(), rating: 1 }).await?;
    let unrated = create!(Song::factory() { raw_title: "AAA Unrated" }).await?;
    create!(Rating::factory() { user_id: other.id, rateable_id: unrated.id.to_string(), rating: 5 }).await?;

    let desc = ids(&get_json(&app, "/api/songs?sort=rating&order=desc", &user).await?["data"]);
    assert_eq!(&desc[..2], [high.id.to_string(), low.id.to_string()]);
    let asc = ids(&get_json(&app, "/api/songs?sort=rating&order=asc", &user).await?["data"]);
    assert_eq!(asc[0], unrated.id.to_string());
    assert_eq!(&asc[2..], [low.id.to_string(), high.id.to_string()]);

    Ok(())
}

#[laravel::test]
async fn index_validates_like_cursor_paginated_list_request(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    for (query, expected) in [
        (
            "order=sideways",
            json!({ "message": "The selected order is invalid.", "errors": { "order": ["The selected order is invalid."] } }),
        ),
        (
            "sort=&order=",
            json!({
                "message": "The sort must be a string. (and 1 more error)",
                "errors": { "sort": ["The sort must be a string."], "order": ["The selected order is invalid."] },
            }),
        ),
        (
            "cursor[]=x",
            json!({ "message": "The cursor must be a string.", "errors": { "cursor": ["The cursor must be a string."] } }),
        ),
    ] {
        let response = get(&app, &format!("/api/songs?{query}"), &user).await?;
        response.assert_status(422);
        assert_eq!(response.json(), expected, "{query}");
    }

    Ok(())
}

/// Section #3's decision: a sort outside `SongBuilder::VALID_SORT_COLUMNS`, such as `disc` (which
/// PHP normalizes but then refuses with a 500), is a 422 on both list routes.
#[laravel::test]
async fn an_invalid_sort_column_is_a_validation_error(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let expected = json!({ "message": "The selected sort is invalid.", "errors": { "sort": ["The selected sort is invalid."] } });

    for path in [
        "/api/songs?sort=disc&order=asc",
        "/api/songs?sort=title,nope&order=asc",
        "/api/queue/fetch?sort=disc&order=asc&limit=10",
    ] {
        let response = get(&app, path, &user).await?;
        response.assert_status(422);
        assert_eq!(response.json(), expected, "{path}");
    }

    Ok(())
}

#[laravel::test]
async fn show(app: Application) -> laravel::Result<()> {
    let song = create!(Song::factory() { file_size: 12_345_678_i64 }).await?;
    let owner = User::find_or_fail(song.owner_id.unwrap()).await?;

    let json = get_json(&app, &format!("/api/songs/{}", song.id), &owner).await?;
    assert_eq!(json["id"], json!(song.id.to_string()));
    assert_eq!(json["type"], json!("songs"));
    assert_eq!(json["file_size"], json!(12_345_678));

    let unknown = "00000000-0000-0000-0000-000000000000";
    let response = get(&app, &format!("/api/songs/{unknown}"), &owner).await?;
    response.assert_status(404);
    assert_eq!(
        response.json()["message"],
        json!(format!("No query results for model [App\\Models\\Song] {unknown}"))
    );

    Ok(())
}

#[laravel::test]
async fn plus_show_follows_the_song_policy(app: Application) -> laravel::Result<()> {
    plus(&app);
    let user = User::factory().create().await?;
    let public = Song::factory().public().create().await?;
    let own_private = create!(Song::factory().private() { owner_id: user.id }).await?;
    let others_private = Song::factory().private().create().await?;

    get(&app, &format!("/api/songs/{}", public.id), &user).await?.assert_ok();
    get(&app, &format!("/api/songs/{}", own_private.id), &user).await?.assert_ok();
    let response = get(&app, &format!("/api/songs/{}", others_private.id), &user).await?;
    response.assert_status(403);
    assert_eq!(response.json()["message"], json!("This action is unauthorized."));

    Ok(())
}

#[laravel::test]
async fn plus_lists_only_the_songs_the_user_may_see(app: Application) -> laravel::Result<()> {
    plus(&app);
    let user = User::factory().create().await?;
    let own_private = create!(Song::factory().private() { owner_id: user.id }).await?;
    let public = Song::factory().public().create().await?;
    let others_private = Song::factory().private().create().await?;
    let expected: HashSet<String> = [&own_private, &public].iter().map(|song| song.id.to_string()).collect();

    let listed: HashSet<String> = ids(&get_json(&app, "/api/songs", &user).await?["data"]).into_iter().collect();
    assert_eq!(listed, expected);

    let token = token_manager::create_token(&user, &["*"]).await?.plain_text_token;
    let response = app
        .post("/api/songs/by-ids")
        .token(token)
        .json(json!({ "ids": [own_private.id.to_string(), public.id.to_string(), others_private.id.to_string()] }))
        .await;
    response.assert_ok();
    assert_eq!(ids(&response.json()).into_iter().collect::<HashSet<_>>(), expected);

    let queued: HashSet<String> = ids(&get_json(&app, "/api/queue/fetch?order=rand&limit=10", &user).await?)
        .into_iter()
        .collect();
    assert_eq!(queued, expected);

    Ok(())
}

#[laravel::test]
async fn by_ids_reads_ids_and_lists_none_without_them(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = Song::factory().count(3).create().await?;
    let token = token_manager::create_token(&user, &["*"]).await?.plain_text_token;

    let response = app
        .post("/api/songs/by-ids")
        .token(token.clone())
        .json(json!({ "ids": [songs[2].id.to_string(), songs[0].id.to_string()] }))
        .await;
    response.assert_ok();
    let listed: HashSet<String> = ids(&response.json()).into_iter().collect();
    assert_eq!(listed, HashSet::from([songs[2].id.to_string(), songs[0].id.to_string()]));

    // `songs` isn't the key FetchSongsByIdsController reads.
    let response = app
        .post("/api/songs/by-ids")
        .token(token)
        .json(json!({ "songs": [songs[0].id.to_string()] }))
        .await;
    response.assert_ok();
    assert_eq!(response.json(), json!([]));

    Ok(())
}

#[laravel::test]
async fn album_songs(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let album = Album::factory().create().await?;
    let second = create!(Song::factory() { album_id: album.id.clone(), disc: 1, track: 2 }).await?;
    let first = create!(Song::factory() { album_id: album.id.clone(), disc: 1, track: 1 }).await?;
    let later_disc = create!(Song::factory() { album_id: album.id.clone(), disc: 2, track: 1 }).await?;
    Song::factory().create().await?;

    let json = get_json(&app, &format!("/api/albums/{}/songs", album.id), &user).await?;
    assert_eq!(
        ids(&json),
        [first.id.to_string(), second.id.to_string(), later_disc.id.to_string()]
    );

    let response = get(&app, "/api/albums/nope/songs", &user).await?;
    response.assert_status(404);
    assert_eq!(
        response.json()["message"],
        json!("No query results for model [App\\Models\\Album] nope")
    );

    Ok(())
}

#[laravel::test]
async fn artist_songs_include_songs_performed_by_others_on_the_artists_albums(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = Artist::factory().create().await?;
    let performed = create!(Song::factory() { artist_id: artist.id.clone() }).await?;
    let album = create!(Album::factory() { artist_id: artist.id.clone() }).await?;
    let on_album = create!(Song::factory() { album_id: album.id.clone(), artist_id: Artist::factory().create().await?.id })
        .await?;
    Song::factory().create().await?;

    let listed: HashSet<String> = ids(&get_json(&app, &format!("/api/artists/{}/songs", artist.id), &user).await?)
        .into_iter()
        .collect();
    assert_eq!(listed, HashSet::from([performed.id.to_string(), on_album.id.to_string()]));

    get(&app, "/api/artists/nope/songs", &user).await?.assert_status(404);

    Ok(())
}

#[laravel::test]
async fn fetch_songs_for_the_queue(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    Song::factory().count(10).create().await?;

    assert_eq!(ids(&get_json(&app, "/api/queue/fetch?order=rand&limit=5", &user).await?).len(), 5);

    let sorted = ids(&get_json(&app, "/api/queue/fetch?order=asc&sort=title&limit=5", &user).await?);
    let page = ids(&get_json(&app, "/api/songs?sort=title&order=asc", &user).await?["data"]);
    assert_eq!(sorted, page[..5]);

    Ok(())
}

/// Section #3's decision: queue/fetch takes every sort `GET api/songs` takes, where PHP's
/// `FetchSongsForQueueRequest` refuses `favorite` and comma-separated columns.
#[laravel::test]
async fn the_queue_takes_every_sort_the_song_list_takes(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = Song::factory().count(4).create().await?;
    create!(Favorite::factory() { user_id: user.id, favoriteable_id: songs[3].id.to_string() }).await?;

    let favorites_first = ids(&get_json(&app, "/api/queue/fetch?order=desc&sort=favorite&limit=10", &user).await?);
    assert_eq!(favorites_first.len(), 4);
    assert_eq!(favorites_first[0], songs[3].id.to_string());

    for sort in ["album_name,track", "favorite,title"] {
        let queued = ids(&get_json(&app, &format!("/api/queue/fetch?order=asc&sort={sort}&limit=10"), &user).await?);
        let listed = ids(&get_json(&app, &format!("/api/songs?order=asc&sort={sort}"), &user).await?["data"]);
        assert_eq!(queued, listed, "sort={sort}");
    }

    Ok(())
}

#[laravel::test]
async fn the_queue_validates_like_fetch_songs_for_queue_request(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    for (query, errors) in [
        (
            "",
            json!({
                "order": ["The order field is required."],
                "limit": ["The limit field is required."],
                "sort": ["The sort field is required unless order is in rand."],
            }),
        ),
        ("order=rand&limit=abc", json!({ "limit": ["The limit must be a number.", "The limit must be an integer."] })),
        ("order=rand&limit=0", json!({ "limit": ["The limit must be at least 1."] })),
        ("order=rand&limit=1.5", json!({ "limit": ["The limit must be an integer."] })),
        ("order=rand&limit=05", json!({ "limit": ["The limit must be an integer."] })),
        ("order=ASC&limit=2&sort=title", json!({ "order": ["The selected order is invalid."] })),
        ("order=rand&limit=2&sort=", json!({ "sort": ["The selected sort is invalid."] })),
        ("order=asc&limit=2&sort=", json!({ "sort": ["The sort field is required unless order is in rand."] })),
    ] {
        let response = get(&app, &format!("/api/queue/fetch?{query}"), &user).await?;
        response.assert_status(422);
        assert_eq!(response.json()["errors"], errors, "{query}");
    }

    get(&app, "/api/queue/fetch?order=rand&limit=%2B2", &user).await?.assert_ok();

    Ok(())
}

#[laravel::test]
async fn the_routes_need_a_signed_in_user(app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;

    for path in [
        "/api/songs".to_owned(),
        format!("/api/songs/{}", song.id),
        "/api/queue/fetch?order=rand&limit=1".to_owned(),
        format!("/api/albums/{}/songs", song.album_id.clone().unwrap()),
    ] {
        let response = app.get(&path).header("accept", "application/json").await;
        response.assert_status(401);
        assert_eq!(response.json(), json!({ "error": "Unauthenticated." }), "{path}");
    }

    Ok(())
}
