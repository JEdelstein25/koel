//! Port of tests/Feature/FavoriteTest.php, FetchFavoriteSongsTest.php, MoveFavoriteSongsTest.php,
//! tests/Feature/KoelPlus/FavoriteTest.php and tests/Integration/Services/FavoriteServiceTest.php.

use std::sync::Arc;

use app::enums::Edition;
use app::events::{MultipleSongsLiked, MultipleSongsUnliked, SongFavoriteToggled};
use app::models::{Album, Artist, Favorite, Favoriteable, FavoriteableType, Song, User};
use app::services::license::LicenseStatus;
use app::services::{favorite_service, token_manager};
use laravel::db::col;
use laravel::event;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

async fn post(app: &Application, path: &str, body: Value, user: &User) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    Ok(app.post(path).token(token).json(body).await)
}

async fn delete(app: &Application, path: &str, body: Value, user: &User) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    Ok(app.delete(path).token(token).json(body).await)
}

async fn get(app: &Application, path: &str, user: &User) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    Ok(app.get(path).token(token).await)
}

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

async fn favorites_of(user: &User) -> laravel::Result<Vec<Favorite>> {
    Favorite::query()
        .filter(col("user_id").eq(user.id))
        .order_by("position")
        .get()
        .await
}

/// The ids of the user's favorites in position order.
async fn favorite_ids(user: &User) -> laravel::Result<Vec<String>> {
    Ok(favorites_of(user)
        .await?
        .into_iter()
        .map(|favorite| favorite.favoriteable_id)
        .collect())
}

async fn favorite(user: &User, entity: &dyn Favoriteable, position: i64) -> laravel::Result<Favorite> {
    create!(Favorite {
        user_id: user.id,
        favoriteable_type: entity.favoriteable_type(),
        favoriteable_id: entity.favoriteable_id().to_owned(),
        position: position,
    })
    .await
}

fn ids(songs: &[Song]) -> Vec<String> {
    songs.iter().map(|song| song.id.to_string()).collect()
}

// tests/Feature/FavoriteTest.php

#[laravel::test]
async fn favorite_and_undo(app: Application) -> laravel::Result<()> {
    let events = event::fake().only::<SongFavoriteToggled>();
    let song = Song::factory().create().await?;
    let user = User::factory().create().await?;
    let body = json!({ "type": "playable", "id": song.id.to_string() });

    post(&app, "/api/favorites/toggle", body.clone(), &user)
        .await?
        .assert_created()
        .assert_json_path("type", "favorites")
        .assert_json_path("favoriteable_type", "playable")
        .assert_json_path("favoriteable_id", song.id.to_string())
        .assert_json_path("user_id", user.id);
    assert_eq!(favorite_ids(&user).await?, [song.id.to_string()]);
    events.assert_dispatched_where::<SongFavoriteToggled>(|event| event.favorite && event.user.id == user.id);

    post(&app, "/api/favorites/toggle", body, &user)
        .await?
        .assert_no_content();
    assert!(favorites_of(&user).await?.is_empty());
    events.assert_dispatched_where::<SongFavoriteToggled>(|event| !event.favorite);

    Ok(())
}

#[laravel::test]
async fn deprecated_like_toggles_too(app: Application) -> laravel::Result<()> {
    let events = event::fake().only::<SongFavoriteToggled>();
    let song = Song::factory().create().await?;
    let user = User::factory().create().await?;

    post(&app, "/api/interaction/like", json!({ "song": song.id.to_string() }), &user)
        .await?
        .assert_created()
        .assert_json_path("favoriteable_id", song.id.to_string());
    post(&app, "/api/interaction/like", json!({ "song": song.id.to_string() }), &user)
        .await?
        .assert_no_content();
    events.assert_dispatched_times::<SongFavoriteToggled>(2);

    post(&app, "/api/interaction/like", json!({ "song": "nope" }), &user)
        .await?
        .assert_unprocessable()
        .assert_json_path("errors.song", json!(["The selected song is invalid."]));

    Ok(())
}

#[laravel::test]
async fn batch_favorite_and_undo(app: Application) -> laravel::Result<()> {
    let events = event::fake().only::<MultipleSongsLiked>().only::<MultipleSongsUnliked>();
    let songs = Song::factory().count(2).create().await?;
    let user = User::factory().create().await?;
    let body = json!({ "type": "playable", "ids": ids(&songs) });

    post(&app, "/api/favorites", body.clone(), &user)
        .await?
        .assert_no_content();
    let mut stored = favorite_ids(&user).await?;
    stored.sort();
    let mut expected = ids(&songs);
    expected.sort();
    assert_eq!(stored, expected);
    events.assert_dispatched_where::<MultipleSongsLiked>(|event| event.songs.len() == 2 && event.user.id == user.id);

    delete(&app, "/api/favorites", body, &user)
        .await?
        .assert_no_content();
    assert!(favorites_of(&user).await?.is_empty());
    events.assert_dispatched_where::<MultipleSongsUnliked>(|event| event.songs.len() == 2);

    // The deprecated routes.
    post(&app, "/api/interaction/batch/like", json!({ "songs": ids(&songs) }), &user)
        .await?
        .assert_no_content();
    assert_eq!(favorites_of(&user).await?.len(), 2);
    post(&app, "/api/interaction/batch/unlike", json!({ "songs": ids(&songs) }), &user)
        .await?
        .assert_no_content();
    assert!(favorites_of(&user).await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn validates_like_php(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = Song::factory().create().await?;

    for (path, body, errors) in [
        (
            "/api/favorites/toggle",
            json!({}),
            json!({ "type": ["The type field is required."], "id": ["The id field is required."] }),
        ),
        (
            "/api/favorites/toggle",
            json!({ "type": null, "id": 5 }),
            json!({
                "type": ["The type must be a string.", "The type field is required."],
                "id": ["The id must be a string."],
            }),
        ),
        (
            "/api/favorites/toggle",
            json!({ "type": "song", "id": song.id.to_string() }),
            json!({ "type": ["The selected type is invalid."] }),
        ),
        (
            "/api/favorites",
            json!({ "type": "playable", "ids": [] }),
            json!({ "ids": ["The ids field is required."] }),
        ),
        (
            "/api/favorites",
            json!({ "type": "playable", "ids": [1, song.id.to_string()] }),
            json!({ "ids.0": ["The ids.0 must be a string."] }),
        ),
        // `exists` doesn't run once `array` failed.
        (
            "/api/interaction/batch/like",
            json!({ "songs": "nope" }),
            json!({ "songs": ["The songs must be an array."] }),
        ),
        (
            "/api/interaction/batch/like",
            json!({ "songs": [song.id.to_string(), "nope"] }),
            json!({ "songs": ["The selected songs is invalid."] }),
        ),
    ] {
        post(&app, path, body, &user)
            .await?
            .assert_unprocessable()
            .assert_json_path("errors", errors);
    }
    assert!(favorites_of(&user).await?.is_empty());

    Ok(())
}

/// PHP's input quirks, kept as parity (Space decision, 2026-12-02).
#[laravel::test]
async fn keeps_php_input_quirks(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = favorited_songs(&user, 2).await?;
    let id = |index: usize| songs[index].id.to_string();

    // findOrFail of a list returns a collection, which toggleFavorite() refuses.
    post(&app, "/api/interaction/like", json!({ "song": [id(0)] }), &user)
        .await?
        .assert_status(500);
    // A list item in `songs` breaks `Rule::notIn` while the rules are parsed.
    post(
        &app,
        "/api/favorites/move",
        json!({ "songs": [[id(0)]], "target": id(1), "placement": "after" }),
        &user,
    )
    .await?
    .assert_status(500);
    assert_eq!(favorite_ids(&user).await?, ids(&songs));

    Ok(())
}

#[laravel::test]
async fn unknown_entity_is_404_and_inaccessible_is_403(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    post(&app, "/api/favorites/toggle", json!({ "type": "album", "id": "nope" }), &user)
        .await?
        .assert_not_found()
        .assert_json_path("message", "No query results for model [App\\Models\\Album] nope");

    // A podcast is accessible only to its subscribers, whatever the edition.
    let podcast = app::models::Podcast::factory().create().await?;
    post(&app, "/api/favorites/toggle", json!({ "type": "podcast", "id": podcast.id.to_string() }), &user)
        .await?
        .assert_forbidden();
    assert!(favorites_of(&user).await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn fetches_favorites_in_position_order(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = Song::factory().count(3).create().await?;
    for (index, song) in songs.iter().enumerate() {
        favorite(&user, song, 2 - index as i64).await?;
    }
    let album = Album::factory().create().await?;
    favorite(&user, &album, 9).await?;

    for path in ["/api/songs/favorites", "/api/songs/favorite"] {
        let body = get(&app, path, &user).await?.assert_ok().json();
        let returned: Vec<&str> = body.as_array().unwrap().iter().map(|song| song["id"].as_str().unwrap()).collect();
        assert_eq!(returned, [&*songs[2].id.to_string(), &*songs[1].id.to_string(), &*songs[0].id.to_string()]);
        assert_eq!(body[0]["type"], "songs");
    }

    Ok(())
}

// tests/Feature/MoveFavoriteSongsTest.php

async fn favorited_songs(user: &User, count: usize) -> laravel::Result<Vec<Song>> {
    let songs = Song::factory().count(count).create().await?;
    for (index, song) in songs.iter().enumerate() {
        favorite(user, song, index as i64).await?;
    }

    Ok(songs)
}

#[laravel::test]
async fn moves_favorites(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = favorited_songs(&user, 5).await?;
    let id = |index: usize| songs[index].id.to_string();
    let order = |indexes: &[usize]| indexes.iter().map(|&index| id(index)).collect::<Vec<_>>();

    // song 0 after song 2: [1, 2, 0, 3, 4]
    post(&app, "/api/favorites/move", json!({ "songs": [id(0)], "target": id(2), "placement": "after" }), &user)
        .await?
        .assert_no_content();
    assert_eq!(favorite_ids(&user).await?, order(&[1, 2, 0, 3, 4]));

    // song 3 before song 1: [3, 1, 2, 0, 4]
    post(&app, "/api/favorites/move", json!({ "songs": [id(3)], "target": id(1), "placement": "before" }), &user)
        .await?
        .assert_no_content();
    assert_eq!(favorite_ids(&user).await?, order(&[3, 1, 2, 0, 4]));

    // songs 3 and 1, in that order, after song 0: [2, 0, 3, 1, 4]
    post(
        &app,
        "/api/favorites/move",
        json!({ "songs": [id(3), id(1)], "target": id(0), "placement": "after" }),
        &user,
    )
    .await?
    .assert_no_content();
    assert_eq!(favorite_ids(&user).await?, order(&[2, 0, 3, 1, 4]));

    Ok(())
}

#[laravel::test]
async fn cannot_move_another_users_favorites_or_onto_a_moving_target(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let other = User::factory().create().await?;
    let theirs = favorited_songs(&other, 2).await?;
    let mine = favorited_songs(&user, 3).await?;

    post(
        &app,
        "/api/favorites/move",
        json!({ "songs": [theirs[0].id.to_string()], "target": theirs[1].id.to_string(), "placement": "after" }),
        &user,
    )
    .await?
    .assert_unprocessable()
    .assert_json_path(
        "errors",
        json!({ "songs.0": ["The selected songs.0 is invalid."], "target": ["The selected target is invalid."] }),
    );

    post(
        &app,
        "/api/favorites/move",
        json!({ "songs": ids(&mine[..2]), "target": mine[1].id.to_string(), "placement": "sideways" }),
        &user,
    )
    .await?
    .assert_unprocessable()
    .assert_json_path(
        "errors",
        json!({ "target": ["The selected target is invalid."], "placement": ["The selected placement is invalid."] }),
    );
    assert_eq!(favorite_ids(&user).await?, ids(&mine));

    Ok(())
}

// tests/Feature/KoelPlus/FavoriteTest.php

#[laravel::test]
async fn plus_refuses_what_the_user_cannot_access(app: Application) -> laravel::Result<()> {
    plus(&app);
    let user = User::factory().create().await?;
    let private = Song::factory().private().create().await?;
    let album = Album::factory().create().await?;
    let artist = Artist::factory().create().await?;

    for (kind, id) in [
        ("playable", private.id.to_string()),
        ("album", album.id.to_string()),
        ("artist", artist.id.to_string()),
    ] {
        post(&app, "/api/favorites/toggle", json!({ "type": kind, "id": id }), &user)
            .await?
            .assert_forbidden();
    }

    let public = Song::factory().public().create().await?;
    let body = json!({ "type": "playable", "ids": [public.id.to_string(), private.id.to_string()] });
    post(&app, "/api/favorites", body.clone(), &user)
        .await?
        .assert_forbidden();
    delete(&app, "/api/favorites", body, &user)
        .await?
        .assert_forbidden();
    post(&app, "/api/interaction/batch/like", json!({ "songs": [private.id.to_string()] }), &user)
        .await?
        .assert_forbidden();
    assert!(favorites_of(&user).await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn plus_favorites_an_album_and_artist_of_another_users_public_song(app: Application) -> laravel::Result<()> {
    plus(&app);
    let owner = User::factory().create().await?;
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner_id: owner.id, is_public: true }).await?;

    post(&app, "/api/favorites/toggle", json!({ "type": "album", "id": song.album_id.clone().unwrap().to_string() }), &user)
        .await?
        .assert_created();
    post(&app, "/api/favorites/toggle", json!({ "type": "artist", "id": song.artist_id.clone().unwrap().to_string() }), &user)
        .await?
        .assert_created();

    Ok(())
}

// tests/Integration/Services/FavoriteServiceTest.php

#[laravel::test]
async fn toggle_favorite_assigns_incrementing_positions(_app: Application) -> laravel::Result<()> {
    let events = event::fake().only::<SongFavoriteToggled>();
    let user = User::factory().create().await?;
    let songs = Song::factory().count(3).create().await?;
    let album = Album::factory().create().await?;

    for song in &songs {
        favorite_service::toggle_favorite(song, &user).await?;
    }
    let positions: Vec<i64> = favorites_of(&user).await?.iter().map(|favorite| favorite.position).collect();
    assert_eq!(positions, [0, 1, 2]);

    // An album gets the next position and fires no song event.
    let favorite = favorite_service::toggle_favorite(&album, &user).await?.unwrap();
    assert_eq!((favorite.favoriteable_type, favorite.position), (FavoriteableType::Album, 3));
    events.assert_dispatched_times::<SongFavoriteToggled>(3);

    Ok(())
}

#[laravel::test]
async fn batch_favorite_stores_all_items_across_chunks(_app: Application) -> laravel::Result<()> {
    let events = event::fake().only::<MultipleSongsLiked>();
    let user = User::factory().create().await?;
    let songs = Song::factory().count(3).create().await?;
    let album = Album::factory().create().await?;
    // Already a favorite: it moves to its new place, as PHP's upsert does.
    favorite(&user, &songs[1], 0).await?;

    let entities: Vec<&dyn Favoriteable> = vec![&songs[0], &songs[1], &album, &songs[2]];
    favorite_service::batch_favorite_in_chunks(&entities, &user, 2).await?;

    let stored: Vec<(String, i64)> = favorites_of(&user)
        .await?
        .into_iter()
        .map(|favorite| (favorite.favoriteable_id, favorite.position))
        .collect();
    assert_eq!(
        stored,
        [
            (songs[0].id.to_string(), 1),
            (songs[1].id.to_string(), 2),
            (album.id.to_string(), 3),
            (songs[2].id.to_string(), 4),
        ]
    );
    events.assert_dispatched_times::<MultipleSongsLiked>(1);
    events.assert_dispatched_where::<MultipleSongsLiked>(|event| event.songs.len() == 3);

    Ok(())
}

#[laravel::test]
async fn batch_undo_favorite_removes_only_the_given_types(_app: Application) -> laravel::Result<()> {
    let events = event::fake().only::<MultipleSongsUnliked>();
    let user = User::factory().create().await?;
    let other = User::factory().create().await?;
    let song = Song::factory().create().await?;
    let album = Album::factory().create().await?;
    favorite(&user, &song, 0).await?;
    favorite(&user, &album, 1).await?;
    favorite(&other, &song, 0).await?;

    favorite_service::batch_undo_favorite(&[&album], &user).await?;
    assert_eq!(favorite_ids(&user).await?, [song.id.to_string()]);
    events.assert_not_dispatched::<MultipleSongsUnliked>();

    favorite_service::batch_undo_favorite(&[&song], &user).await?;
    assert!(favorites_of(&user).await?.is_empty());
    assert_eq!(favorites_of(&other).await?.len(), 1);
    events.assert_dispatched_times::<MultipleSongsUnliked>(1);

    Ok(())
}

#[laravel::test]
async fn transfer_favorites_skips_users_who_already_favorite_the_target(_app: Application) -> laravel::Result<()> {
    let source = Album::factory().create().await?;
    let target = Album::factory().create().await?;
    let mover = User::factory().create().await?;
    let duplicate = User::factory().create().await?;
    let moving = favorite(&mover, &source, 0).await?;
    favorite(&duplicate, &source, 0).await?;
    let kept = favorite(&duplicate, &target, 1).await?;

    favorite_service::transfer_favorites(&source, &target).await?;

    let of = |album: &Album| {
        Favorite::query()
            .filter(col("favoriteable_type").eq(FavoriteableType::Album))
            .filter(col("favoriteable_id").eq(album.id.to_string()))
            .order_by("id")
            .pluck(Favorite::id)
    };
    assert!(of(&source).await?.is_empty());
    assert_eq!(of(&target).await?, [moving.id, kept.id]);

    Ok(())
}
