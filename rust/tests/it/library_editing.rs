//! Port of the update and merge cases of tests/Feature/AlbumTest.php and ArtistTest.php, their
//! KoelPlus variants, and tests/Integration/Services/AlbumServiceTest.php and
//! ArtistServiceTest.php: `PUT api/albums/{album}` and `PUT api/artists/{artist}` (#220).

use std::sync::Arc;

use app::enums::Edition;
use app::models::{Album, Artist, Favorite, FavoriteableType, RateableType, Rating, Role, Song, User};
use app::services::album_service::{self, AlbumUpdateData, NameConflict};
use app::services::artist_service::{self, ArtistUpdateData};
use app::services::license::LicenseStatus;
use app::services::token_manager;
use laravel::model::create;
use laravel::storage;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// PHP's `minimal_base64_encoded_image()`: a 1×1 PNG.
const MINIMAL_IMAGE: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

async fn user(role: Role) -> laravel::Result<User> {
    let user = User::factory().create().await?;
    user.sync_role(role).await?;
    Ok(user)
}

async fn owner_of(user_id: Option<i64>) -> laravel::Result<User> {
    let user = User::find_or_fail(user_id.expect("an owner")).await?;
    user.sync_role(Role::User).await?;
    Ok(user)
}

async fn put(app: &Application, uri: &str, user: &User, body: Value) -> laravel::Result<TestResponse> {
    Ok(app
        .put(uri)
        .token(token_manager::create_token(user, &["*"]).await?.plain_text_token)
        .header("accept", "application/json")
        .json(body)
        .await)
}

async fn album_named(name: &str, artist: Option<&Artist>) -> laravel::Result<Album> {
    match artist {
        Some(artist) => create!(Album::factory() { raw_name: name, artist: artist }).await,
        None => create!(Album::factory() { raw_name: name }).await,
    }
}

async fn artist_of(album: &Album) -> laravel::Result<Artist> {
    Artist::find_or_fail(album.artist_id.clone().expect("an artist")).await
}

async fn reloaded(album: &Album) -> laravel::Result<Album> {
    Album::find_or_fail(album.id.clone()).await
}

async fn favorite(user: &User, kind: FavoriteableType, id: &str) -> laravel::Result<Favorite> {
    create!(Favorite::factory() { user_id: user.id, favoriteable_type: kind, favoriteable_id: id.to_owned() }).await
}

async fn rating(user: &User, kind: RateableType, id: &str, value: i64) -> laravel::Result<Rating> {
    create!(Rating::factory() { user_id: user.id, rateable_type: kind, rateable_id: id.to_owned(), rating: value })
        .await
}

fn data(name: &str) -> AlbumUpdateData {
    AlbumUpdateData {
        name: name.to_owned(),
        year: Some(2023),
        ..AlbumUpdateData::default()
    }
}

// ---- AlbumTest

#[laravel::test]
async fn update_an_album_with_a_cover(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images")?;
    let album = Album::factory().create().await?;
    let uri = format!("/api/albums/{}", album.id);

    let response = put(&app, &uri, &user(Role::Admin).await?, json!({
        "name": "Updated Album Name",
        "year": 2023,
        "cover": MINIMAL_IMAGE,
    }))
    .await?;

    response.assert_ok();
    let album = reloaded(&album).await?;
    assert_eq!((album.name(), album.year), ("Updated Album Name".to_owned(), Some(2023)));
    let cover = album.cover.clone().unwrap();
    assert!(cover.ends_with(".avif") && disk.exists(&cover).await?, "{cover}");
    // The answer is the album as stored, outside the user's context.
    let body = response.json();
    assert_eq!((&body["favorite"], &body["length"], &body["rating"]), (&json!(null), &json!(0), &json!(0)));
    assert!(body["cover"].as_str().unwrap().ends_with(&cover));
    Ok(())
}

#[laravel::test]
async fn update_an_album_description_sanitized_kept_or_removed(app: Application) -> laravel::Result<()> {
    let admin = user(Role::Admin).await?;
    let album = Album::factory().create().await?;
    let uri = format!("/api/albums/{}", album.id);

    put(&app, &uri, &admin, json!({
        "name": album.name(),
        "description": "<h2>Recording</h2><p onclick=\"x()\">Done in a week.</p>",
    }))
    .await?
    .assert_json_path("description", "<h2>Recording</h2><p>Done in a week.</p>");

    put(&app, &uri, &admin, json!({ "name": "Updated Album Name" })).await?.assert_ok();
    assert_eq!(
        reloaded(&album).await?.description.as_deref(),
        Some("<h2>Recording</h2><p>Done in a week.</p>")
    );

    put(&app, &uri, &admin, json!({ "name": "Updated Album Name", "description": "" })).await?.assert_ok();
    assert_eq!(reloaded(&album).await?.description, None);
    Ok(())
}

#[laravel::test]
async fn update_an_album_keeping_or_removing_its_cover(app: Application) -> laravel::Result<()> {
    let admin = user(Role::Admin).await?;
    let album = create!(Album::factory() { cover: "neat-cover.webp" }).await?;
    let uri = format!("/api/albums/{}", album.id);

    put(&app, &uri, &admin, json!({ "name": "Updated Album Name", "year": 2023 })).await?.assert_ok();
    assert_eq!(reloaded(&album).await?.cover.as_deref(), Some("neat-cover.webp"));

    put(&app, &uri, &admin, json!({ "name": "Updated Album Name", "year": 2023, "cover": "" })).await?.assert_ok();
    assert_eq!(reloaded(&album).await?.cover.as_deref(), Some(""));
    Ok(())
}

#[laravel::test]
async fn updating_an_album_to_an_existing_name_conflicts(app: Application) -> laravel::Result<()> {
    let existing = album_named("Black Album", None).await?;
    let album = album_named("Other", Some(&artist_of(&existing).await?)).await?;

    put(&app, &format!("/api/albums/{}", album.id), &user(Role::Admin).await?, json!({
        "name": "Black Album",
        "year": 2023,
    }))
    .await?
    .assert_status(409)
    .assert_exact_json(json!({ "message": album_service::NAME_CONFLICT }));

    assert!(Album::find(album.id.clone()).await?.is_some());
    Ok(())
}

#[laravel::test]
async fn updating_an_album_to_an_existing_name_with_merge_merges_it(app: Application) -> laravel::Result<()> {
    let existing = album_named("Black Album", None).await?;
    let album = album_named("Other", Some(&artist_of(&existing).await?)).await?;
    let admin = user(Role::Admin).await?;
    favorite(&admin, FavoriteableType::Album, album.id.as_str()).await?;

    put(&app, &format!("/api/albums/{}", album.id), &admin, json!({ "name": "Black Album", "merge": true }))
        .await?
        .assert_ok()
        .assert_json_path("id", existing.id.as_str())
        .assert_json_path("favorite", true);

    assert!(Album::find(album.id.clone()).await?.is_none());
    Ok(())
}

#[laravel::test]
async fn a_non_admin_cannot_update_an_album(app: Application) -> laravel::Result<()> {
    let album = Album::factory().create().await?;
    let uri = format!("/api/albums/{}", album.id);
    let regular = user(Role::User).await?;

    put(&app, &uri, &regular, json!({ "name": "Updated Album Name", "year": 2023 })).await?.assert_status(403);
    // Validation comes first, as for PHP's form request.
    put(&app, &uri, &regular, json!({ "year": 2023 })).await?.assert_status(422);
    Ok(())
}

#[laravel::test]
async fn album_update_validation_matches_php(app: Application) -> laravel::Result<()> {
    let admin = user(Role::Admin).await?;
    let album = Album::factory().create().await?;
    let uri = format!("/api/albums/{}", album.id);
    let errors = |response: &TestResponse| response.json()["errors"].clone();

    let response = put(&app, &uri, &admin, json!({ "name": "  ", "year": "soon", "merge": "yes" })).await?;
    response.assert_status(422);
    assert_eq!(errors(&response), json!({
        "name": ["The name must be a string.", "The name field is required."],
        "year": ["The year must be a number.", "The year must be an integer."],
        "merge": ["The merge field must be true or false."],
    }));

    // Numbers and booleans as PHP takes them: a year as text, `0` for no year, and merge as "0".
    put(&app, &uri, &admin, json!({ "name": "Renamed", "year": " 1981 ", "merge": "0" })).await?.assert_ok();
    assert_eq!(reloaded(&album).await?.year, Some(1981));
    put(&app, &uri, &admin, json!({ "name": "Renamed", "year": 0 })).await?.assert_ok();
    assert_eq!(reloaded(&album).await?.year, None);
    Ok(())
}

// ---- KoelPlus/AlbumTest

#[laravel::test]
async fn plus_only_the_owner_updates_an_album(app: Application) -> laravel::Result<()> {
    plus(&app);
    let album = Album::factory().create().await?;
    let uri = format!("/api/albums/{}", album.id);
    let body = json!({ "name": "Updated Album Name", "year": 2023 });

    put(&app, &uri, &user(Role::Admin).await?, body.clone()).await?.assert_status(403);
    put(&app, &uri, &user(Role::User).await?, body.clone()).await?.assert_status(403);

    put(&app, &uri, &owner_of(album.user_id).await?, body).await?.assert_ok();
    let album = reloaded(&album).await?;
    assert_eq!((album.name(), album.year), ("Updated Album Name".to_owned(), Some(2023)));
    Ok(())
}

#[laravel::test]
async fn plus_updating_to_the_name_of_an_album_owned_by_someone_else_fails(app: Application) -> laravel::Result<()> {
    plus(&app);
    let existing = album_named("Black Album", None).await?;
    let album = album_named("Other", Some(&artist_of(&existing).await?)).await?;

    put(&app, &format!("/api/albums/{}", album.id), &owner_of(album.user_id).await?, json!({
        "name": "Black Album",
        "merge": true,
    }))
    .await?
    .assert_status(422)
    .assert_json_path("errors.name", [album_service::NAME_CONFLICT]);

    assert!(Album::find(album.id.clone()).await?.is_some());
    Ok(())
}

// ---- ArtistTest

#[laravel::test]
async fn update_an_artist_with_an_image(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images")?;
    let artist = Artist::factory().create().await?;

    let response = put(&app, &format!("/api/artists/{}", artist.id), &user(Role::Admin).await?, json!({
        "name": "Updated Artist Name",
        "image": MINIMAL_IMAGE,
    }))
    .await?;

    response.assert_ok();
    let artist = Artist::find_or_fail(artist.id.clone()).await?;
    assert_eq!(artist.name(), "Updated Artist Name");
    let image = artist.image.clone().unwrap();
    assert!(image.ends_with(".avif") && disk.exists(&image).await?, "{image}");
    assert_eq!(response.json()["album_cover"], json!(null));
    Ok(())
}

#[laravel::test]
async fn update_an_artist_description_and_image(app: Application) -> laravel::Result<()> {
    let admin = user(Role::Admin).await?;
    let artist = create!(Artist::factory() { image: "neat-pose.webp", description: "<p>Mine</p>" }).await?;
    let uri = format!("/api/artists/{}", artist.id);
    let reloaded = || Artist::find_or_fail(artist.id.clone());

    put(&app, &uri, &admin, json!({ "name": "Updated Artist Name" })).await?.assert_ok();
    let kept = reloaded().await?;
    assert_eq!((kept.image.as_deref(), kept.description.as_deref()), (Some("neat-pose.webp"), Some("<p>Mine</p>")));

    put(&app, &uri, &admin, json!({
        "name": "Updated Artist Name",
        "image": "",
        "description": "<p>Formed in <strong>1981</strong>.</p><script>alert(1)</script>",
    }))
    .await?
    .assert_json_path("description", "<p>Formed in <strong>1981</strong>.</p>");
    assert_eq!(reloaded().await?.image.as_deref(), Some(""));
    Ok(())
}

#[laravel::test]
async fn updating_an_artist_to_an_existing_name_conflicts_or_merges(app: Application) -> laravel::Result<()> {
    let existing = create!(Artist::factory() { raw_name: "Maydup Nem" }).await?;
    let artist = create!(Artist::factory() { user_id: existing.user_id }).await?;
    let admin = user(Role::Admin).await?;
    favorite(&admin, FavoriteableType::Artist, artist.id.as_str()).await?;
    let uri = format!("/api/artists/{}", artist.id);

    put(&app, &uri, &admin, json!({ "name": "Maydup Nem" }))
        .await?
        .assert_status(409)
        .assert_exact_json(json!({ "message": artist_service::NAME_CONFLICT }));
    assert!(Artist::find(artist.id.clone()).await?.is_some());

    put(&app, &uri, &admin, json!({ "name": "Maydup Nem", "merge": true }))
        .await?
        .assert_ok()
        .assert_json_path("id", existing.id.as_str())
        .assert_json_path("favorite", true);
    assert!(Artist::find(artist.id.clone()).await?.is_none());
    Ok(())
}

#[laravel::test]
async fn a_non_admin_cannot_update_an_artist(app: Application) -> laravel::Result<()> {
    let artist = Artist::factory().create().await?;

    put(&app, &format!("/api/artists/{}", artist.id), &user(Role::User).await?, json!({ "name": "Updated Name" }))
        .await?
        .assert_status(403);
    Ok(())
}

// ---- KoelPlus/ArtistTest

#[laravel::test]
async fn plus_only_the_owner_updates_an_artist(app: Application) -> laravel::Result<()> {
    plus(&app);
    let artist = Artist::factory().create().await?;
    let uri = format!("/api/artists/{}", artist.id);
    let body = json!({ "name": "Updated Artist Name" });

    put(&app, &uri, &user(Role::Admin).await?, body.clone()).await?.assert_status(403);
    put(&app, &uri, &user(Role::User).await?, body.clone()).await?.assert_status(403);

    put(&app, &uri, &owner_of(artist.user_id).await?, body).await?.assert_ok();
    assert_eq!(Artist::find_or_fail(artist.id.clone()).await?.name(), "Updated Artist Name");
    Ok(())
}

#[laravel::test]
async fn plus_update_to_the_name_of_another_users_artist(app: Application) -> laravel::Result<()> {
    plus(&app);
    create!(Artist::factory() { raw_name: "Maydup Nem" }).await?;
    let artist = Artist::factory().create().await?;

    put(&app, &format!("/api/artists/{}", artist.id), &owner_of(artist.user_id).await?, json!({ "name": "Maydup Nem" }))
        .await?
        .assert_ok()
        .assert_json_path("id", artist.id.as_str());
    Ok(())
}

#[laravel::test]
async fn plus_merging_needs_every_album_to_be_the_users(app: Application) -> laravel::Result<()> {
    plus(&app);
    let try_merge = async |namesake_owned_by_other: bool| -> laravel::Result<()> {
        let existing = create!(Artist::factory() { raw_name: "Maydup Nem" }).await?;
        let artist = create!(Artist::factory() { user_id: existing.user_id }).await?;
        let owner = owner_of(artist.user_id).await?;
        if namesake_owned_by_other {
            // mergingFailsIfANamesakeAlbumIsOwnedBySomeoneElse
            create!(Album::factory() { artist: &existing, raw_name: "Greatest Hits" }).await?;
            create!(Album::factory() { artist: &artist, user_id: owner.id, raw_name: "greatest hits" }).await?;
        } else {
            // mergingFailsIfAnAlbumToMoveIsOwnedBySomeoneElse
            create!(Album::factory() { artist: &artist, raw_name: "Live" }).await?;
        }

        put(&app, &format!("/api/artists/{}", artist.id), &owner, json!({ "name": "Maydup Nem", "merge": true }))
            .await?
            .assert_status(422)
            .assert_json_path("errors.name", [artist_service::NAME_CONFLICT]);
        assert!(Artist::find(artist.id.clone()).await?.is_some());
        Ok(())
    };
    try_merge(true).await?;
    try_merge(false).await?;

    // mergeOwnArtists
    let existing = create!(Artist::factory() { raw_name: "Maydup Nem" }).await?;
    let artist = create!(Artist::factory() { user_id: existing.user_id }).await?;
    let owner = owner_of(artist.user_id).await?;
    create!(Album::factory() { artist: &existing, user_id: owner.id, raw_name: "Greatest Hits" }).await?;
    create!(Album::factory() { artist: &artist, user_id: owner.id, raw_name: "Greatest Hits" }).await?;

    put(&app, &format!("/api/artists/{}", artist.id), &owner, json!({ "name": "Maydup Nem", "merge": true }))
        .await?
        .assert_ok()
        .assert_json_path("id", existing.id.as_str());
    assert!(Artist::find(artist.id.clone()).await?.is_none());
    Ok(())
}

// ---- AlbumServiceTest

#[laravel::test]
async fn update_album_renames_its_songs_album(_app: Application) -> laravel::Result<()> {
    let mut album = create!(Album::factory() { raw_name: "Old Album Name", year: 2020 }).await?;
    let songs = [
        create!(Song::factory() { album: &album }).await?,
        create!(Song::factory() { album: &album }).await?,
    ];

    album_service::update_album(&mut album, data("New Album Name")).await?.unwrap();

    assert_eq!((album.name(), album.year), ("New Album Name".to_owned(), Some(2023)));
    for song in songs {
        assert_eq!(Song::find_or_fail(song.id).await?.album_name.as_deref(), Some("New Album Name"));
    }
    Ok(())
}

#[laravel::test]
async fn update_album_rejects_the_name_of_another_album_of_the_artist(_app: Application) -> laravel::Result<()> {
    for (existing, requested) in [
        ("Existing Album Name", "existing album name"),
        ("Über Album", "Über Album"),
        ("Black Album", "Black Album"),
    ] {
        let existing = album_named(existing, None).await?;
        let mut album = album_named("Old Album Name", Some(&artist_of(&existing).await?)).await?;

        let result = album_service::update_album(&mut album, data(requested)).await?;

        assert!(matches!(result, Err(NameConflict(found)) if found.id == existing.id), "{requested}");
        assert_eq!(reloaded(&album).await?.name(), "Old Album Name");
    }

    // Changing only the case of its own name isn't a conflict.
    let mut album = album_named("black album", None).await?;
    album_service::update_album(&mut album, data("Black Album")).await?.unwrap();
    assert_eq!(album.name(), "Black Album");
    Ok(())
}

#[laravel::test]
async fn merge_albums(_app: Application) -> laravel::Result<()> {
    let target = create!(Album::factory() { raw_name: "Black Album", cover: "target-cover.webp" }).await?;
    let source = album_named("black album", Some(&artist_of(&target).await?)).await?;
    let songs = [
        create!(Song::factory() { album: &source }).await?,
        create!(Song::factory() { album: &source }).await?,
    ];
    let (alice, bob) = (user(Role::User).await?, user(Role::User).await?);
    let moved_favorite = favorite(&alice, FavoriteableType::Album, source.id.as_str()).await?;
    let moved_rating = rating(&alice, RateableType::Album, source.id.as_str(), 2).await?;
    // bob favorited and rated both: the target keeps his own.
    let dropped_favorite = favorite(&bob, FavoriteableType::Album, source.id.as_str()).await?;
    favorite(&bob, FavoriteableType::Album, target.id.as_str()).await?;
    rating(&bob, RateableType::Album, source.id.as_str(), 1).await?;
    rating(&bob, RateableType::Album, target.id.as_str(), 5).await?;
    let source_id = source.id.clone();

    let merged = album_service::merge_albums(source, &target).await?;

    assert_eq!((merged.id.clone(), merged.cover.as_deref()), (target.id.clone(), Some("target-cover.webp")));
    assert!(Album::find(source_id.clone()).await?.is_none());
    for song in songs {
        let song = Song::find_or_fail(song.id).await?;
        assert_eq!((song.album_id, song.album_name.as_deref()), (Some(target.id.clone()), Some("Black Album")));
    }
    let favorites = Favorite::query()
        .filter(Favorite::favoriteable_type.eq(FavoriteableType::Album))
        .filter(Favorite::favoriteable_id.is_in([source_id.to_string(), target.id.to_string()]))
        .get()
        .await?;
    assert_eq!(favorites.len(), 2);
    assert!(favorites.iter().all(|favorite| favorite.favoriteable_id == target.id.to_string()));
    assert!(favorites.iter().any(|favorite| favorite.id == moved_favorite.id));
    assert!(favorites.iter().all(|favorite| favorite.id != dropped_favorite.id));
    let ratings = Rating::query()
        .filter(Rating::rateable_type.eq(RateableType::Album))
        .filter(Rating::rateable_id.eq(target.id.to_string()))
        .get()
        .await?;
    let mut ratings: Vec<(i64, i64)> = ratings.iter().map(|rating| (rating.user_id, rating.rating)).collect();
    ratings.sort_unstable();
    assert_eq!(ratings, vec![(alice.id, 2), (bob.id, 5)]);
    assert!(Rating::find(moved_rating.id).await?.is_some());
    Ok(())
}

// ---- ArtistServiceTest

#[laravel::test]
async fn update_artist_renames_its_songs_and_albums_artist(_app: Application) -> laravel::Result<()> {
    let mut artist = create!(Artist::factory() { raw_name: "Old Artist Name" }).await?;
    let song = create!(Song::factory() { artist: &artist }).await?;
    let album = create!(Album::factory() { artist: &artist }).await?;
    let data = ArtistUpdateData {
        name: "New Artist Name".to_owned(),
        ..ArtistUpdateData::default()
    };

    artist_service::update_artist(&mut artist, data, Edition::Community).await?.unwrap();

    assert_eq!(artist.name(), "New Artist Name");
    assert_eq!(Song::find_or_fail(song.id).await?.artist_name.as_deref(), Some("New Artist Name"));
    assert_eq!(reloaded(&album).await?.artist_name.as_deref(), Some("New Artist Name"));
    Ok(())
}

#[laravel::test]
async fn update_artist_rejects_the_name_of_another_artist(_app: Application) -> laravel::Result<()> {
    let update = async |existing: &str, requested: &str, same_owner: bool, edition: Edition| -> laravel::Result<bool> {
        let existing = create!(Artist::factory() { raw_name: existing }).await?;
        let mut artist = if same_owner {
            create!(Artist::factory() { user_id: existing.user_id, raw_name: "Old Artist Name" }).await?
        } else {
            create!(Artist::factory() { raw_name: "Old Artist Name" }).await?
        };
        let data = ArtistUpdateData {
            name: requested.to_owned(),
            ..ArtistUpdateData::default()
        };
        Ok(artist_service::update_artist(&mut artist, data, edition).await?.is_err())
    };

    assert!(update("Existing Artist Name", "existing artist name", true, Edition::Community).await?);
    assert!(update("Ünder Nem", "Ünder Nem", true, Edition::Community).await?);
    assert!(update("Maydup Nem", "Maydup Nem", true, Edition::Plus).await?);
    // Community shares artists; Plus keeps them per owner.
    assert!(update("Shared Name", "Shared Name", false, Edition::Community).await?);
    assert!(!update("Own Name", "Own Name", false, Edition::Plus).await?);
    Ok(())
}

#[laravel::test]
async fn merge_artists(_app: Application) -> laravel::Result<()> {
    let target = create!(Artist::factory() { raw_name: "Maydup Nem" }).await?;
    let source = create!(Artist::factory() { user_id: target.user_id, raw_name: "maydup nem" }).await?;
    let target_album = create!(Album::factory() { artist: &target, raw_name: "Greatest Hits" }).await?;
    let namesake_album = create!(Album::factory() { artist: &source, raw_name: "greatest hits" }).await?;
    let moving_album = create!(Album::factory() { artist: &source, raw_name: "Live" }).await?;
    let namesake_album_song = create!(Song::factory() { album: &namesake_album, artist: &source }).await?;
    let featured_song = create!(Song::factory() { artist: &source }).await?;
    let fan = user(Role::User).await?;
    let favorite = favorite(&fan, FavoriteableType::Artist, source.id.as_str()).await?;
    let rating = rating(&fan, RateableType::Artist, source.id.as_str(), 4).await?;
    let source_id = source.id.clone();

    let merged = artist_service::merge_artists(source, &target).await?;

    assert_eq!(merged.id, target.id);
    assert!(Artist::find(source_id).await?.is_none());
    assert!(Album::find(namesake_album.id.clone()).await?.is_none());
    let moving_album = reloaded(&moving_album).await?;
    assert_eq!(
        (moving_album.artist_id, moving_album.artist_name.as_deref()),
        (Some(target.id.clone()), Some("Maydup Nem"))
    );
    let song = Song::find_or_fail(namesake_album_song.id).await?;
    assert_eq!((song.album_id, song.artist_id), (Some(target_album.id.clone()), Some(target.id.clone())));
    let song = Song::find_or_fail(featured_song.id).await?;
    assert_eq!((song.artist_id, song.artist_name.as_deref()), (Some(target.id.clone()), Some("Maydup Nem")));
    assert_eq!(Favorite::find_or_fail(favorite.id).await?.favoriteable_id, target.id.to_string());
    assert_eq!(Rating::find_or_fail(rating.id).await?.rateable_id, target.id.to_string());
    Ok(())
}
