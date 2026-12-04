//! Subsonic starring and ratings: ports of tests/Feature/Subsonic/StarTest, SetRatingTest,
//! UserRatingTest (the getArtists case; getRandomSongs, getAlbumList2 and createPlaylist aren't
//! served yet), GetStarredTest, GetStarred2Test, tests/Feature/KoelPlus/Subsonic/StarTest and
//! tests/Feature/KoelPlus/Subsonic/SetRatingTest.

use std::sync::Arc;

use app::enums::Edition;
use app::models::{Album, Artist, Favorite, FavoriteableType, Podcast, PodcastUser, PodcastState, Rating, Rateable, Song, User, UserPreferences, JsonText};
use app::services::license::LicenseStatus;
use laravel::db::col;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

async fn get(app: &Application, endpoint: &str, user: &User, query: &str) -> laravel::Result<Value> {
    let key = user.subsonic_api_key.as_deref().expect("new users get a key");
    let response = app
        .get(format!("/rest/{endpoint}.view?apiKey={key}&f=json&{query}"))
        .await;
    response.assert_ok();

    let body: Value = response.json();
    Ok(body["subsonic-response"].clone())
}

/// A POST with a JSON body: the odd inputs the API may see.
async fn post_json(app: &Application, endpoint: &str, user: &User, body: Value) -> laravel::Result<Value> {
    let key = user.subsonic_api_key.as_deref().expect("new users get a key");
    let response = app
        .post(format!("/rest/{endpoint}.view?apiKey={key}&f=json"))
        .json(body)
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

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

/// `$user->getRatingFor($rateable)`: 0 without a rating.
async fn rating_for(rateable: &impl Rateable, user: &User) -> laravel::Result<i64> {
    let rating = Rating::query()
        .filter(col("rateable_id").eq(rateable.rateable_id()))
        .filter(col("rateable_type").eq(rateable.rateable_type()))
        .filter(col("user_id").eq(user.id))
        .first()
        .await?;

    Ok(rating.map_or(0, |rating| rating.rating))
}

async fn favorites_of(user: &User) -> laravel::Result<Vec<Favorite>> {
    Favorite::query().filter(col("user_id").eq(user.id)).order_by("position").get().await
}

/// A user with `includePublicMedia = false`, who sees only their own media.
async fn hiding_public_media() -> laravel::Result<User> {
    let preferences = UserPreferences::default().set("include_public_media", json!(false))?;
    create!(User::factory() { preferences: preferences.to_column()? }).await
}

// StarTest

#[laravel::test]
async fn favorites_song_album_and_artist_in_one_call(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user }).await?;
    let album = create!(Album::factory() { user: &user }).await?;
    let artist = create!(Artist::factory() { user: &user }).await?;

    let response = get(
        &app,
        "star",
        &user,
        &format!("id={}&albumId={}&artistId={}", song.id, album.id, artist.id),
    )
    .await?;
    assert_ok(&response);

    let favorites = favorites_of(&user).await?;
    assert_eq!(favorites.len(), 3);
    assert!(favorites
        .iter()
        .any(|favorite| favorite.favoriteable_type == FavoriteableType::Playable
            && favorite.favoriteable_id == song.id.to_string()));
    assert!(favorites
        .iter()
        .any(|favorite| favorite.favoriteable_type == FavoriteableType::Album
            && favorite.favoriteable_id == album.id.to_string()));
    assert!(favorites
        .iter()
        .any(|favorite| favorite.favoriteable_type == FavoriteableType::Artist
            && favorite.favoriteable_id == artist.id.to_string()));
    Ok(())
}

#[laravel::test]
async fn unstar_removes_favorites(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let album = create!(Album::factory() { user: &user }).await?;
    create!(Favorite::factory() {
        user_id: user.id,
        favoriteable_type: FavoriteableType::Album,
        favoriteable_id: album.id.to_string(),
    })
    .await?;

    let response = get(&app, "unstar", &user, &format!("albumId={}", album.id)).await?;
    assert_ok(&response);

    assert!(favorites_of(&user).await?.is_empty());
    Ok(())
}

#[laravel::test]
async fn preserves_request_order_in_favorites_position(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = Song::factory().count(3).create().await?;
    // Request order: songs[2], songs[0], songs[1].
    let ordered = [songs[2].id.to_string(), songs[0].id.to_string(), songs[1].id.to_string()];
    let query = ordered.iter().map(|id| format!("id={id}")).collect::<Vec<_>>().join("&");

    let response = get(&app, "star", &user, &query).await?;
    assert_ok(&response);

    let ids: Vec<String> = favorites_of(&user).await?.into_iter().map(|f| f.favoriteable_id).collect();
    assert_eq!(ids, ordered);
    Ok(())
}

#[laravel::test]
async fn empty_call_is_no_op(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = get(&app, "star", &user, "").await?;
    assert_ok(&response);

    assert!(favorites_of(&user).await?.is_empty());
    Ok(())
}

/// The odd inputs of `FavoriteRequest` around `Arr::wrap` and Laravel's rules: an empty string
/// item passes (the repeated-key values keep PHP's raw strings), a null item, a number, a
/// boolean and a nested array fail with code 10, and an object's values are the items.
#[laravel::test]
async fn favorite_request_odd_items(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user }).await?;
    let other = create!(Song::factory() { owner: &user }).await?;

    // `id=X&id=`: the raw repeated-key list keeps the empty string, which passes and is ignored.
    let response = get(&app, "star", &user, &format!("id={}&id=", song.id)).await?;
    assert_ok(&response);
    let ids: Vec<String> = favorites_of(&user).await?.into_iter().map(|f| f.favoriteable_id).collect();
    assert_eq!(ids, [song.id.to_string()]);

    // `id[]=`: the bracket item is trimmed and empty-to-null'ed, so it fails with code 10.
    let response = get(&app, "star", &user, &format!("id[]={}&id[]=", song.id)).await?;
    assert_error(&response, 10);

    // A JSON number, boolean and nested array all fail.
    for id in [json!(123), json!(true), json!([["nested"]])] {
        let response = post_json(&app, "star", &user, json!({ "id": id })).await?;
        assert_error(&response, 10);
    }

    // An object's values are the items: this stars the song.
    let response = post_json(&app, "star", &user, json!({ "id": { "a": song.id.to_string() } })).await?;
    assert_ok(&response);
    let ids: Vec<String> = favorites_of(&user).await?.into_iter().map(|f| f.favoriteable_id).collect();
    assert_eq!(ids, [song.id.to_string()]);

    // A repeated plain key is a list; `id` can't be read as one, so setRating fails with code 10.
    let response = get(&app, "setRating", &user, &format!("id={}&id={}&rating=4", song.id, other.id)).await?;
    assert_error(&response, 10);
    Ok(())
}

// SetRatingTest

#[laravel::test]
async fn positive_rating_persists_for_the_user(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user }).await?;

    let response = get(&app, "setRating", &user, &format!("id={}&rating=4", song.id)).await?;
    assert_ok(&response);

    assert_eq!(rating_for(&song, &user).await?, 4);
    Ok(())
}

#[laravel::test]
async fn zero_rating_removes_existing_rating(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user }).await?;
    create!(Rating::factory() {
        user: &user,
        rateable_id: song.id.to_string(),
        rateable_type: song.rateable_type(),
        rating: 3,
    })
    .await?;

    let response = get(&app, "setRating", &user, &format!("id={}&rating=0", song.id)).await?;
    assert_ok(&response);

    assert_eq!(rating_for(&song, &user).await?, 0);
    Ok(())
}

#[laravel::test]
async fn non_numeric_rating_is_rejected(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user }).await?;

    let response = get(&app, "setRating", &user, &format!("id={}&rating=foo", song.id)).await?;
    assert_error(&response, 10);

    assert_eq!(rating_for(&song, &user).await?, 0);
    Ok(())
}

/// `rating`'s rules: Laravel's `integer` takes `+4` but not `04` or `5.0`; a JSON number must be
/// whole (`4.0` passes, `4.5` doesn't); a boolean, list or missing value fails.
#[laravel::test]
async fn rating_value_forms(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user }).await?;

    for (query, code) in [
        ("rating=%2B4", 0),   // +4
        ("rating=04", 10),    // FILTER_VALIDATE_INT refuses the leading zero
        ("rating=1e2", 10),   // and scientific notation
        ("rating=5.0", 10),   // and a decimal text
        ("rating=-1", 10),    // below the range
        ("rating=true", 10),  // not a number
        ("rating[]=4", 10),   // a list
    ] {
        let response = get(&app, "setRating", &user, &format!("id={}&{query}", song.id)).await?;
        if code == 0 {
            assert_ok(&response);
        } else {
            assert_error(&response, code);
        }
    }
    assert_eq!(rating_for(&song, &user).await?, 4, "+4 rated the song");

    for rating in [json!(4.0), json!(4.5), json!(true), json!([4])] {
        let response = post_json(&app, "setRating", &user, json!({ "id": song.id.to_string(), "rating": rating })).await?;
        if rating == json!(4.0) {
            assert_ok(&response);
        } else {
            assert_error(&response, 10);
        }
    }
    assert_eq!(rating_for(&song, &user).await?, 4, "4.5 left the rating");

    // A missing rating is code 10 too.
    let response = get(&app, "setRating", &user, &format!("id={}", song.id)).await?;
    assert_error(&response, 10);
    Ok(())
}

#[laravel::test]
async fn rating_out_of_range_returns_code_10(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user }).await?;

    let response = get(&app, "setRating", &user, &format!("id={}&rating=9", song.id)).await?;
    assert_error(&response, 10);
    Ok(())
}

#[laravel::test]
async fn unknown_id_returns_code_70(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = get(&app, "setRating", &user, "id=does-not-exist&rating=3").await?;
    assert_error(&response, 70);
    Ok(())
}

/// An album and an artist rate the same way as a song.
#[laravel::test]
async fn rates_albums_and_artists(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let album = create!(Album::factory() { user: &user }).await?;
    let artist = create!(Artist::factory() { user: &user }).await?;

    get(&app, "setRating", &user, &format!("id={}&rating=2", album.id)).await?;
    get(&app, "setRating", &user, &format!("id={}&rating=5", artist.id)).await?;

    assert_eq!(rating_for(&album, &user).await?, 2);
    assert_eq!(rating_for(&artist, &user).await?, 5);
    Ok(())
}

// UserRatingTest

/// The responses carry the user's rating without a per-item lookup. The getRandomSongs,
/// getAlbumList2 and createPlaylist cases stay in PHP until those endpoints move.
#[laravel::test]
async fn artist_index_carries_the_users_rating(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let loved = create!(Artist::factory() { user: &user, raw_name: "Loved" }).await?;
    let meh = create!(Artist::factory() { user: &user, raw_name: "Meh" }).await?;
    let rated_by_others = create!(Artist::factory() { user: &user, raw_name: "Others" }).await?;
    for artist in [&loved, &meh, &rated_by_others] {
        create!(Album::factory() { user: &user, artist: artist, raw_name: artist.name() }).await?;
    }

    for (artist, rating) in [(&loved, 5), (&meh, 2)] {
        create!(Rating::factory() {
            user: &user,
            rateable_id: artist.id.to_string(),
            rateable_type: artist.rateable_type(),
            rating: rating,
        })
        .await?;
    }
    let someone = User::factory().create().await?;
    create!(Rating::factory() {
        user: &someone,
        rateable_id: rated_by_others.id.to_string(),
        rateable_type: rated_by_others.rateable_type(),
        rating: 4,
    })
    .await?;

    let indexes = get(&app, "getArtists", &user, "").await?;
    let listed: Vec<Value> = indexes["artists"]["index"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|index| index["artist"].as_array().cloned().unwrap_or_default())
        .collect();

    let rating_of = |artist: &Artist| {
        listed
            .iter()
            .find(|listed| listed["id"] == artist.id.to_string())
            .map(|listed| listed["userRating"].as_i64().unwrap_or(0))
            .expect("the artist is listed")
    };
    assert_eq!((rating_of(&loved), rating_of(&meh), rating_of(&rated_by_others)), (5, 2, 0));
    Ok(())
}

// GetStarredTest

/// `GetStarredTest` and `GetStarred2Test`'s returnsFavoritedEntities: the favorited song, album
/// and artist are there, the artist's albumCount counts every album (the two the factory made
/// are the artist's own; the starred wrapper key differs).
async fn starred_entities(app: &Application, endpoint: &str, key: &str) -> laravel::Result<Value> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user }).await?;
    let album = create!(Album::factory() { user: &user }).await?;
    let artist = create!(Artist::factory() { user: &user, raw_name: "Sigur" }).await?;
    for name in ["First", "Second"] {
        create!(Album::factory() { user: &user, artist: &artist, raw_name: name }).await?;
    }

    for (kind, id) in [
        (FavoriteableType::Playable, song.id.to_string()),
        (FavoriteableType::Album, album.id.to_string()),
        (FavoriteableType::Artist, artist.id.to_string()),
    ] {
        create!(Favorite::factory() { user_id: user.id, favoriteable_type: kind, favoriteable_id: id }).await?;
    }

    let response = get(app, endpoint, &user, "").await?;
    let starred = &response[key];
    assert!(starred["song"].as_array().is_some_and(|songs| songs.iter().any(|s| s["id"] == song.id.to_string())));
    assert!(starred["album"].as_array().is_some_and(|albums| albums.iter().any(|a| a["id"] == album.id.to_string())));
    assert!(starred["artist"].as_array().is_some_and(|artists| artists.iter().any(|a| a["id"] == artist.id.to_string())));

    let listed = starred["artist"]
        .as_array()
        .unwrap()
        .iter()
        .find(|listed| listed["id"] == artist.id.to_string())
        .unwrap();
    assert_eq!(listed["albumCount"], 2, "the artist's own albums, unscoped");

    Ok(json!({ "user": user.id, "song": song.id, "album": album.id, "artist": artist.id }))
}

#[laravel::test]
async fn get_starred_returns_favorited_entities(app: Application) -> laravel::Result<()> {
    starred_entities(&app, "getStarred", "starred").await?;
    Ok(())
}

#[laravel::test]
async fn get_starred2_returns_favorited_entities(app: Application) -> laravel::Result<()> {
    starred_entities(&app, "getStarred2", "starred2").await?;
    Ok(())
}

#[laravel::test]
async fn empty_when_nothing_starred(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    for (endpoint, key) in [("getStarred", "starred"), ("getStarred2", "starred2")] {
        let response = get(&app, endpoint, &user, "").await?;
        assert_ok(&response);
        let starred = &response[key];
        assert_eq!(starred["song"].as_array().map_or(0, Vec::len), 0, "{response}");
        assert_eq!(starred["album"].as_array().map_or(0, Vec::len), 0, "{response}");
        assert_eq!(starred["artist"].as_array().map_or(0, Vec::len), 0, "{response}");
    }
    Ok(())
}

#[laravel::test]
async fn populates_starred_date_for_each_type(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user }).await?;
    let album = create!(Album::factory() { user: &user }).await?;
    let artist = create!(Artist::factory() { user: &user }).await?;
    let favorited_at = laravel::now().checked_sub(laravel::time::SignedDuration::from_hours(72))?.datetime();

    for (kind, id) in [
        (FavoriteableType::Playable, song.id.to_string()),
        (FavoriteableType::Album, album.id.to_string()),
        (FavoriteableType::Artist, artist.id.to_string()),
    ] {
        create!(Favorite::factory() {
            user_id: user.id,
            favoriteable_type: kind,
            favoriteable_id: id,
            created: favorited_at,
        })
        .await?;
    }

    let response = get(&app, "getStarred2", &user, "").await?;
    let starred = &response["starred2"];
    for (list, id) in [("song", song.id.to_string()), ("album", album.id.to_string()), ("artist", artist.id.to_string())] {
        let listed = starred[list]
            .as_array()
            .unwrap()
            .iter()
            .find(|listed| listed["id"] == id)
            .unwrap_or_else(|| panic!("the favorited {list} is starred"));
        assert_eq!(listed["starred"], favorited_at.strftime("%Y-%m-%dT%H:%M:%S+00:00").to_string());
    }
    Ok(())
}

#[laravel::test]
async fn leaves_out_favorited_podcast_episodes(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let podcast = Podcast::factory().create().await?;
    create!(PodcastUser {
        user_id: user.id,
        podcast: &podcast,
        state: JsonText(PodcastState::default()),
    })
    .await?;
    let episode = create!(Song::factory().as_episode() { podcast: &podcast }).await?;
    create!(Favorite::factory() {
        user_id: user.id,
        favoriteable_type: FavoriteableType::Playable,
        favoriteable_id: episode.id.to_string(),
    })
    .await?;

    let response = get(&app, "getStarred2", &user, "").await?;
    assert_eq!(response["starred2"]["song"].as_array().map_or(0, Vec::len), 0);
    Ok(())
}

// tests/Feature/KoelPlus/Subsonic/StarTest and SetRatingTest

#[laravel::test]
async fn star_skips_unaccessible_albums_and_artists(app: Application) -> laravel::Result<()> {
    plus(&app);

    let owner = hiding_public_media().await?;
    let requester = hiding_public_media().await?;
    let foreign_album = create!(Album::factory() { user: &owner }).await?;
    let foreign_artist = create!(Artist::factory() { user: &owner }).await?;

    let response = get(
        &app,
        "star",
        &requester,
        &format!("albumId={}&artistId={}", foreign_album.id, foreign_artist.id),
    )
    .await?;
    assert_ok(&response);

    assert!(favorites_of(&requester).await?.is_empty());
    Ok(())
}

#[laravel::test]
async fn set_rating_rejects_another_users_entity(app: Application) -> laravel::Result<()> {
    plus(&app);

    let owner = hiding_public_media().await?;
    let requester = hiding_public_media().await?;
    let song = create!(Song::factory() { owner: &owner }).await?;

    let response = get(&app, "setRating", &requester, &format!("id={}&rating=5", song.id)).await?;
    assert_error(&response, 70);

    let ratings = Rating::query().filter(col("user_id").eq(requester.id)).count().await?;
    assert_eq!(ratings, 0);
    Ok(())
}
