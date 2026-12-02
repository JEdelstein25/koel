//! Port of the read cases of tests/Feature/AlbumTest.php, ArtistTest.php, ArtistAlbumTest.php and
//! GenreTest.php, and of their KoelPlus variants: the album, artist and genre browsing routes
//! (#215). Rendering details the resources own are in resources.rs, the queries in repositories.rs.

use std::sync::Arc;

use app::enums::Edition;
use app::models::{Album, Artist, Genre, Interaction, Role, Song, User, UserPreferences};
use app::services::license::LicenseStatus;
use app::services::token_manager;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use laravel::db;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::testing::TestResponse;
use serde_json::{Value, json};

const MBID: &str = "4d1f7b6e-1d6e-4b3f-9a0d-8c2f1a5b6c7d";

fn without_musicbrainz() -> Application {
    app::testing::configure().with_env("USE_MUSICBRAINZ", "false").create()
}

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

async fn user(role: Role) -> laravel::Result<User> {
    let user = User::factory().create().await?;
    user.sync_role(role).await?;
    Ok(user)
}

/// A user who sees other users' public songs (`includePublicMedia`).
async fn viewer_of_public_media() -> laravel::Result<User> {
    let preferences = UserPreferences::default().set("include_public_media", json!(true))?;
    let user = create!(User::factory() { preferences: preferences.to_column()? }).await?;
    user.sync_role(Role::User).await?;
    Ok(user)
}

async fn get(app: &Application, uri: &str, user: &User) -> laravel::Result<TestResponse> {
    Ok(app
        .get(uri)
        .token(token_manager::create_token(user, &["*"]).await?.plain_text_token)
        .header("accept", "application/json")
        .await)
}

async fn get_json(app: &Application, uri: &str, user: &User) -> laravel::Result<Value> {
    let response = get(app, uri, user).await?;
    response.assert_ok();
    Ok(response.json())
}

fn ids(page: &Value) -> Vec<String> {
    page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}

fn decode_cursor(cursor: &Value) -> Value {
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(cursor.as_str().unwrap()).unwrap()).unwrap()
}

async fn attach(genre: &Genre, song: &Song) -> laravel::Result<()> {
    db::table("genre_song")
        .insert(db::values! { genre_id: genre.id, song_id: song.id.to_string() })
        .await?;
    Ok(())
}

/// Every page of `uri` (which ends in `cursor=`), following `meta.next_cursor`.
async fn walk(app: &Application, uri: &str, user: &User) -> laravel::Result<Vec<String>> {
    let mut all = Vec::new();
    let mut cursor = String::new();
    for _ in 0..5 {
        let page = get_json(app, &format!("{uri}{cursor}"), user).await?;
        all.extend(ids(&page));
        match page["meta"]["next_cursor"].as_str() {
            Some(next) => cursor = next.to_owned(),
            None => break,
        }
    }
    Ok(all)
}

fn assert_unique(ids: &[String], count: usize, context: &str) {
    let mut unique = ids.to_vec();
    unique.sort();
    unique.dedup();
    assert_eq!((ids.len(), unique.len()), (count, count), "{context}");
}

// ---- AlbumTest

#[laravel::test]
async fn album_index_pages_by_offset_and_cursor(app: Application) -> laravel::Result<()> {
    let user = user(Role::User).await?;
    Album::factory().count(70).create().await?;

    for query in ["", "?sort=name&order=asc", "?sort=year&order=desc&page=2", "?sort=favorite&order=desc"] {
        let page = get_json(&app, &format!("/api/albums{query}"), &user).await?;
        assert!(page["data"][0]["permissions"].is_object(), "{query}");
    }
    let second = get_json(&app, "/api/albums?sort=created_at&order=desc&page=2", &user).await?;
    let url = |query: &str| format!("{}{query}", app::http::url("/api/albums"));
    assert_eq!(
        (&second["links"], &second["meta"]),
        (
            &json!({
                "first": url("?page=1"),
                "last": null,
                "prev": url("?page=1"),
                "next": null,
            }),
            &json!({
                "current_page": 2,
                "current_page_url": url("?page=2"),
                "from": 61,
                "path": url(""),
                "per_page": 60,
                "to": 70,
            })
        )
    );

    // indexWithCursorReturnsCursorPagination
    let first = get_json(&app, "/api/albums?cursor=", &user).await?;
    assert_eq!(first["data"].as_array().unwrap().len(), 60);
    assert!(first["meta"]["prev_cursor"].is_null() && first["links"]["first"].is_null());
    let next = first["meta"]["next_cursor"].as_str().unwrap().to_owned();
    assert_eq!(first["links"]["next"], url(&format!("?cursor={next}")));
    let second = get_json(&app, &format!("/api/albums?cursor={next}"), &user).await?;
    assert_eq!(second["data"].as_array().unwrap().len(), 10);
    assert!(second["meta"]["next_cursor"].is_null() && second["meta"]["prev_cursor"].is_string());

    // indexWithCursorTraversesAllSupportedSortsWithoutDuplicates
    for sort in ["name", "year", "created_at", "artist_name", "length", "rating", "favorite"] {
        let all = walk(&app, &format!("/api/albums?favorites_only=false&sort={sort}&order=desc&cursor="), &user).await?;
        assert_unique(&all, 70, sort);
    }

    Ok(())
}

#[laravel::test]
async fn album_index_validates_the_list_parameters(app: Application) -> laravel::Result<()> {
    let user = user(Role::User).await?;

    get(&app, "/api/albums?sort=&order=up&cursor[]=x", &user)
        .await?
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The sort must be a string. (and 2 more errors)",
            "errors": {
                "sort": ["The sort must be a string."],
                "order": ["The selected order is invalid."],
                "cursor": ["The cursor must be a string."],
            },
        }));

    Ok(())
}

#[laravel::test]
async fn album_show(app: Application) -> laravel::Result<()> {
    let (admin, regular) = (user(Role::Admin).await?, user(Role::User).await?);
    let album = create!(Album::factory() { cover: "cover.webp", small_cover: "small.webp", mbid: MBID }).await?;
    let without_small_cover = create!(Album::factory() { cover: "cover.webp" }).await?;
    let unknown = create!(Album::factory() { raw_name: Album::UNKNOWN_NAME }).await?;

    let shown = get_json(&app, &format!("/api/albums/{}", album.id), &admin).await?;
    assert_eq!(shown["id"], album.id.as_str());
    assert_eq!(shown["small_cover"], app::helpers::image_storage_url(Some("small.webp")).unwrap());
    assert_eq!(shown["mbid"], MBID);
    assert_eq!(shown["permissions"]["edit"], true);
    get(&app, &format!("/api/albums/{}", without_small_cover.id), &admin)
        .await?
        .assert_json_path("small_cover", app::helpers::image_storage_url(Some("cover.webp")));
    get(&app, &format!("/api/albums/{}", album.id), &regular)
        .await?
        .assert_json_path("permissions.edit", false);
    get(&app, &format!("/api/albums/{}", unknown.id), &admin)
        .await?
        .assert_json_path("permissions.edit", false);
    get(&app, "/api/albums/01m8v50y4v0xhgav3xv29eg7zz", &admin)
        .await?
        .assert_status(404)
        .assert_json_path(
            "message",
            "No query results for model [App\\Models\\Album] 01m8v50y4v0xhgav3xv29eg7zz",
        );

    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn album_and_artist_show_leave_out_the_mbid_without_musicbrainz(app: Application) -> laravel::Result<()> {
    let user = user(Role::User).await?;
    let artist = create!(Artist::factory() { mbid: MBID }).await?;
    let album = create!(Album::factory() { mbid: MBID }).await?;

    get(&app, &format!("/api/albums/{}", album.id), &user).await?.assert_json_missing_path("mbid");
    get(&app, &format!("/api/artists/{}", artist.id), &user).await?.assert_json_missing_path("mbid");

    Ok(())
}

#[laravel::test]
async fn random_albums_and_artists(app: Application) -> laravel::Result<()> {
    let user = user(Role::User).await?;
    Song::factory().count(20).create().await?;

    let albums = get_json(&app, "/api/albums/random", &user).await?;
    let artists = get_json(&app, "/api/artists/random", &user).await?;

    assert_eq!(albums.as_array().unwrap().len(), 15);
    assert_eq!(albums[0]["type"], "albums");
    assert_eq!(artists.as_array().unwrap().len(), 15);
    assert_eq!(artists[0]["type"], "artists");

    Ok(())
}

// ---- ArtistTest

#[laravel::test]
async fn artist_index_pages_by_offset_and_cursor(app: Application) -> laravel::Result<()> {
    let user = user(Role::User).await?;
    for _ in 0..70 {
        let artist = Artist::factory().create().await?;
        create!(Album::factory() { artist: &artist }).await?;
    }

    for query in ["", "?sort=name&order=asc", "?sort=created_at&order=desc&page=2", "?sort=rating&order=desc"] {
        get(&app, &format!("/api/artists{query}"), &user)
            .await?
            .assert_ok()
            .assert_json_path("meta.per_page", 60);
    }

    let first = get_json(&app, "/api/artists?cursor=", &user).await?;
    assert_eq!(first["data"].as_array().unwrap().len(), 60);
    for sort in ["name", "created_at", "rating", "favorite"] {
        let all = walk(&app, &format!("/api/artists?favorites_only=false&sort={sort}&order=desc&cursor="), &user).await?;
        assert_unique(&all, 70, sort);
    }

    Ok(())
}

#[laravel::test]
async fn artist_index_lists_only_album_artists(app: Application) -> laravel::Result<()> {
    let user = user(Role::User).await?;
    // indexExcludesArtistsWithoutAlbums
    let album_artist = Artist::factory().create().await?;
    create!(Album::factory() { artist: &album_artist }).await?;
    let per_track_only = Artist::factory().create().await?;
    // indexExcludesFeaturedArtistsOnSomeoneElsesAlbum and indexIncludesCompilationCuratorEvenWithoutOwnTracks
    let curator = Artist::factory().create().await?;
    let compilation = create!(Album::factory() { artist: &curator }).await?;
    let featured = Artist::factory().create().await?;
    create!(Song::factory() { album: &compilation, artist: &featured }).await?;

    let listed = ids(&get_json(&app, "/api/artists", &user).await?);

    assert!(listed.contains(&album_artist.id.to_string()) && listed.contains(&curator.id.to_string()));
    assert!(!listed.contains(&per_track_only.id.to_string()) && !listed.contains(&featured.id.to_string()));

    Ok(())
}

#[laravel::test]
async fn artist_show(app: Application) -> laravel::Result<()> {
    let (admin, regular) = (user(Role::Admin).await?, user(Role::User).await?);
    let artist = create!(Artist::factory() { mbid: MBID }).await?;
    let unknown = create!(Artist::factory() { raw_name: Artist::UNKNOWN_NAME }).await?;
    let various = create!(Artist::factory() { raw_name: Artist::VARIOUS_NAME }).await?;

    let shown = get_json(&app, &format!("/api/artists/{}", artist.id), &admin).await?;
    assert_eq!((&shown["id"], &shown["mbid"]), (&json!(artist.id.as_str()), &json!(MBID)));
    assert_eq!(shown["permissions"]["edit"], true);
    for (artist, viewer) in [(&artist, &regular), (&unknown, &admin), (&various, &admin)] {
        get(&app, &format!("/api/artists/{}", artist.id), viewer)
            .await?
            .assert_json_path("permissions.edit", false);
    }
    get(&app, "/api/artists/nope", &admin)
        .await?
        .assert_status(404)
        .assert_json_path("message", "No query results for model [App\\Models\\Artist] nope");

    Ok(())
}

#[laravel::test]
async fn artist_show_picks_an_album_cover_for_an_artist_without_an_image(app: Application) -> laravel::Result<()> {
    let user = user(Role::User).await?;

    // showUsesTheCoverOfTheUsersMostPlayedAlbumForAnArtistWithoutAnImage
    let artist = create!(Artist::factory() { image: "" }).await?;
    let favorite = create!(Album::factory() { artist: &artist, cover: "favorite.webp" }).await?;
    let other = create!(Album::factory() { artist: &artist, cover: "other.webp" }).await?;
    let favorite_song = create!(Song::factory() { album: &favorite }).await?;
    let other_song = create!(Song::factory() { album: &other }).await?;
    create!(Interaction { user_id: user.id, song_id: &favorite_song.id, play_count: 5_i64 }).await?;
    let someone_else = User::factory().create().await?;
    create!(Interaction { user_id: someone_else.id, song_id: &other_song.id, play_count: 50_i64 }).await?;
    get(&app, &format!("/api/artists/{}", artist.id), &user)
        .await?
        .assert_json_path("album_cover", app::helpers::image_storage_url(Some("favorite.webp")));

    // showUsesTheNewestAlbumCoverForAnArtistWithoutAnImageOrPlays
    let artist = create!(Artist::factory() { image: "" }).await?;
    let now = laravel::now();
    for (cover, created) in [
        ("old.webp", now.checked_sub(laravel::time::SignedDuration::from_hours(24 * 365))?),
        ("new.webp", now.clone()),
        ("", now.checked_add(laravel::time::SignedDuration::from_hours(24))?),
    ] {
        create!(Album::factory() { artist: &artist, cover: cover, created: created.datetime() }).await?;
    }
    get(&app, &format!("/api/artists/{}", artist.id), &user)
        .await?
        .assert_json_path("album_cover", app::helpers::image_storage_url(Some("new.webp")));

    // showLeavesOutTheAlbumCoverForAnArtistWithAnImage
    let artist = Artist::factory().create().await?;
    create!(Album::factory() { artist: &artist, cover: "cover.webp" }).await?;
    get(&app, &format!("/api/artists/{}", artist.id), &user)
        .await?
        .assert_json_path("album_cover", Value::Null);

    Ok(())
}

// ---- ArtistAlbumTest

#[laravel::test]
async fn artist_albums_include_the_albums_the_artist_appears_on(app: Application) -> laravel::Result<()> {
    let user = user(Role::User).await?;
    let artist = Artist::factory().create().await?;
    let own = create!(Album::factory() { artist: &artist }).await?;
    let appeared_on = Album::factory().create().await?;
    create!(Song::factory() { album: &appeared_on, artist: &artist }).await?;
    Album::factory().create().await?;

    let albums = get_json(&app, &format!("/api/artists/{}/albums", artist.id), &user).await?;
    let mut listed: Vec<&str> = albums.as_array().unwrap().iter().map(|album| album["id"].as_str().unwrap()).collect();
    listed.sort_unstable();
    let mut expected = vec![own.id.as_str(), appeared_on.id.as_str()];
    expected.sort_unstable();

    assert_eq!(listed, expected);
    assert_eq!(albums[0]["type"], "albums");

    Ok(())
}

// ---- GenreTest

#[laravel::test]
async fn genres(app: Application) -> laravel::Result<()> {
    let user = user(Role::User).await?;
    let rock = create!(Genre::factory() { name: "Rock" }).await?;
    let pop = create!(Genre::factory() { name: "Pop" }).await?;
    for genre in [&rock, &rock, &pop] {
        attach(genre, &Song::factory().create().await?).await?;
    }
    Song::factory().count(2).create().await?;

    // getAllGenres
    let all = get_json(&app, "/api/genres", &user).await?;
    let summaries: Vec<(&str, i64)> = all
        .as_array()
        .unwrap()
        .iter()
        .map(|genre| (genre["name"].as_str().unwrap(), genre["song_count"].as_i64().unwrap()))
        .collect();
    assert_eq!(summaries, [("", 2), ("Pop", 1), ("Rock", 2)]);
    assert_eq!(all[0]["id"], "no-genre");

    // getOneGenre and the songs without one
    get(&app, &format!("/api/genres/{}", rock.public_id), &user)
        .await?
        .assert_json_fragment(json!({ "type": "genres", "name": "Rock", "song_count": 2 }));
    get(&app, "/api/genres/no-genre", &user)
        .await?
        .assert_json_fragment(json!({ "id": "no-genre", "name": "", "song_count": 2 }));

    // getNonExistingGenreThrowsNotFound
    get(&app, "/api/genres/NonExistingGenre", &user)
        .await?
        .assert_status(404)
        .assert_json_path("message", "No query results for model [App\\Models\\Genre].");

    // paginateSongsInGenre, getSongsInGenre, getRandomSongsInGenre
    get(&app, &format!("/api/genres/{}/songs", rock.public_id), &user)
        .await?
        .assert_json_count_at("data", 2)
        .assert_json_path("meta.per_page", 50);
    for random in ["false", "true"] {
        let songs = get_json(
            &app,
            &format!("/api/genres/{}/songs/queue?limit=500&random={random}", rock.public_id),
            &user,
        )
        .await?;
        assert_eq!(songs.as_array().unwrap().len(), 2);
        assert_eq!(songs[0]["type"], "songs");
    }
    get(&app, "/api/genres/no-genre/songs/queue?limit=1", &user)
        .await?
        .assert_json_count(1);

    Ok(())
}

/// Section #3's decision: what PHP's rule-less request lets through to SongBuilder and fails on
/// with a 500 is a 422; what PHP reads as the defaults (blank or `0`, through `?:`) or accepts
/// (`DESC`) still lists the songs.
#[laravel::test]
async fn genre_songs_validate_sort_and_order(app: Application) -> laravel::Result<()> {
    let user = user(Role::User).await?;
    let b = create!(Song::factory() { raw_title: "B", title_sort: "B" }).await?;
    let a = create!(Song::factory() { raw_title: "A", title_sort: "A" }).await?;

    for (query, field, message) in [
        ("sort=disc", "sort", "The selected sort is invalid."),
        ("sort=title,", "sort", "The selected sort is invalid."),
        ("sort[]=title", "sort", "The sort must be a string."),
        ("order=sideways", "order", "The selected order is invalid."),
        ("cursor[]=x", "cursor", "The cursor must be a string."),
    ] {
        get(&app, &format!("/api/genres/no-genre/songs?{query}"), &user)
            .await?
            .assert_status(422)
            .assert_exact_json(json!({ "message": message, "errors": { field: [message] } }));
    }

    let (ascending, descending) = (vec![a.id.to_string(), b.id.to_string()], vec![b.id.to_string(), a.id.to_string()]);
    for (query, expected) in [
        ("sort=title&order=desc", &descending),
        ("sort=title&order=DESC", &descending),
        ("sort=&order=", &ascending),
        ("sort=0&order=0", &ascending),
    ] {
        let page = get_json(&app, &format!("/api/genres/no-genre/songs?{query}"), &user).await?;
        assert_eq!(&ids(&page), expected, "{query}");
    }

    Ok(())
}

/// Laravel reads a cursor's values through the model's casts once the page holds resources, so
/// `year` (text in MySQL's YEAR column) goes out as a number, as in PHP's responses.
#[laravel::test]
async fn genre_song_cursors_hold_cast_values(app: Application) -> laravel::Result<()> {
    let user = user(Role::User).await?;
    for year in 1990..2041 {
        create!(Song::factory() { year: year }).await?;
    }

    let page = get_json(&app, "/api/genres/no-genre/songs?sort=year&order=asc&cursor=", &user).await?;
    let cursor = decode_cursor(&page["meta"]["next_cursor"]);

    assert_eq!(cursor["songs.year"], json!(2039));
    let second = get_json(
        &app,
        &format!("/api/genres/no-genre/songs?sort=year&order=asc&cursor={}", page["meta"]["next_cursor"].as_str().unwrap()),
        &user,
    )
    .await?;
    assert_eq!(second["data"][0]["year"], 2040);
    assert_eq!(decode_cursor(&second["meta"]["prev_cursor"])["songs.year"], json!(2040));

    Ok(())
}

// ---- KoelPlus

#[laravel::test]
async fn plus_owners_edit_their_albums_and_artists(app: Application) -> laravel::Result<()> {
    plus(&app);
    let owner = user(Role::User).await?;
    let artist = create!(Artist::factory() { user: &owner }).await?;
    let album = create!(Album::factory() { user: &owner, artist: &artist }).await?;

    get(&app, &format!("/api/albums/{}", album.id), &owner).await?.assert_json_path("permissions.edit", true);
    get(&app, &format!("/api/artists/{}", artist.id), &owner).await?.assert_json_path("permissions.edit", true);

    Ok(())
}

#[laravel::test]
async fn plus_artists_of_other_users_public_songs_are_accessible(app: Application) -> laravel::Result<()> {
    plus(&app);
    let owner = user(Role::User).await?;
    let viewer = viewer_of_public_media().await?;

    // albumArtistOfAnotherUsersPublicAlbumIsAccessible
    let curator = create!(Artist::factory() { user: &owner }).await?;
    let album = create!(Album::factory() { user: &owner, artist: &curator }).await?;
    let performer = create!(Artist::factory() { user: &owner }).await?;
    create!(Song::factory() { album: &album, artist: &performer, owner_id: owner.id, is_public: true }).await?;
    get(&app, &format!("/api/artists/{}", curator.id), &viewer).await?.assert_ok();

    // performerOfAnotherUsersPublicSongIsAccessible
    get(&app, &format!("/api/artists/{}", performer.id), &viewer).await?.assert_ok();

    // A private song's album and artist aren't.
    let hidden_artist = create!(Artist::factory() { user: &owner }).await?;
    let hidden_album = create!(Album::factory() { user: &owner, artist: &hidden_artist }).await?;
    create!(Song::factory() { album: &hidden_album, owner_id: owner.id, is_public: false }).await?;
    get(&app, &format!("/api/albums/{}", hidden_album.id), &viewer)
        .await?
        .assert_status(404);

    Ok(())
}

#[laravel::test]
async fn plus_artist_show_leaves_out_the_cover_of_another_users_private_album(app: Application) -> laravel::Result<()> {
    plus(&app);
    let owner = user(Role::User).await?;
    let artist = create!(Artist::factory() { user: &owner, image: "" }).await?;
    let a_year_ago = laravel::now().checked_sub(laravel::time::SignedDuration::from_hours(24 * 365))?;
    let shared = create!(Album::factory() {
        user: &owner,
        artist: &artist,
        cover: "shared.webp",
        created: a_year_ago.datetime(),
    })
    .await?;
    let private = create!(Album::factory() { user: &owner, artist: &artist, cover: "private.webp" }).await?;
    create!(Song::factory() { album: &shared, artist: &artist, owner_id: owner.id, is_public: true }).await?;
    create!(Song::factory() { album: &private, artist: &artist, owner_id: owner.id, is_public: false }).await?;

    get(&app, &format!("/api/artists/{}", artist.id), &viewer_of_public_media().await?)
        .await?
        .assert_json_path("album_cover", app::helpers::image_storage_url(Some("shared.webp")));

    Ok(())
}

#[laravel::test]
async fn plus_genres_count_only_songs_the_user_can_see(app: Application) -> laravel::Result<()> {
    plus(&app);
    let owner = user(Role::User).await?;
    let viewer = viewer_of_public_media().await?;
    let excluding = user(Role::User).await?;
    let rock = create!(Genre::factory() { name: "Rock" }).await?;
    for (song_owner, public, length) in [(&viewer, true, 10.0), (&owner, true, 20.0), (&owner, false, 40.0)] {
        let song = create!(Song::factory() { owner_id: song_owner.id, is_public: public, length: length }).await?;
        attach(&rock, &song).await?;
    }

    // genreListCountsOnlySongsTheUserCanSee
    get(&app, "/api/genres", &viewer)
        .await?
        .assert_json_fragment(json!({ "name": "Rock", "song_count": 2, "length": 30 }));
    // genreListLeavesOutPublicSongsOfOthersWhenPublicMediaIsExcluded
    let own = create!(Song::factory() { owner_id: excluding.id, length: 10.0 }).await?;
    attach(&rock, &own).await?;
    let preferences = UserPreferences::default().set("include_public_media", json!(false))?;
    db::table("users")
        .filter(db::col("id").eq(excluding.id))
        .update(db::values! { preferences: preferences.to_column()? })
        .await?;
    get(&app, "/api/genres", &excluding)
        .await?
        .assert_json_fragment(json!({ "name": "Rock", "song_count": 1, "length": 10 }));
    // showGenreWhoseSongsTheUserCannotSee
    let jazz = create!(Genre::factory() { name: "Jazz" }).await?;
    attach(&jazz, &create!(Song::factory() { owner_id: owner.id, is_public: false }).await?).await?;
    get(&app, &format!("/api/genres/{}", jazz.public_id), &user(Role::User).await?)
        .await?
        .assert_json_fragment(json!({ "name": "Jazz", "song_count": 0, "length": 0 }));

    Ok(())
}
