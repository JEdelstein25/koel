//! Port of tests/Feature/RateSongTest.php, RateAlbumTest.php, RateArtistTest.php and
//! tests/Unit/Services/RatingServiceTest.php, plus the Plus access check and `RateRequest`'s
//! PHP-shaped 422s.

use std::sync::Arc;

use app::enums::Edition;
use app::models::{Album, Artist, Rateable, RateableType, Rating, Song, User};
use app::services::license::LicenseStatus;
use app::services::{rating_service, token_manager};
use laravel::db::col;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn rate(app: &Application, path: String, body: Value, user: &User) -> laravel::Result<TestResponse> {
    Ok(app.put(path).token(token(user).await?).json(body).await)
}

/// `$rateable->getRatingFor($user)`: 0 without a rating.
async fn rating_for(rateable: &impl Rateable, user: &User) -> laravel::Result<i64> {
    Ok(ratings_of(rateable, Some(user))
        .await?
        .first()
        .map_or(0, |rating| rating.rating))
}

async fn ratings_of(rateable: &impl Rateable, user: Option<&User>) -> laravel::Result<Vec<Rating>> {
    Rating::query()
        .filter(col("rateable_id").eq(rateable.rateable_id()))
        .filter(col("rateable_type").eq(rateable.rateable_type()))
        .filter(user.map(|user| col("user_id").eq(user.id)))
        .get()
        .await
}

async fn rated_by(user: &User, rateable: &impl Rateable, rating: i64) -> laravel::Result<Rating> {
    create!(Rating::factory() {
        user: user,
        rateable_id: rateable.rateable_id().to_owned(),
        rateable_type: rateable.rateable_type(),
        rating: rating,
    })
    .await
}

/// Each route's PHP test cases, on the song, album or artist `path` points at.
async fn rates(app: &Application, rateable: &impl Rateable, path: &str) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    rate(app, path.to_owned(), json!({ "rating": 4 }), &user)
        .await?
        .assert_ok()
        .assert_json_path("id", rateable.rateable_id())
        .assert_json_path("rating", 4);
    let [stored] = ratings_of(rateable, Some(&user)).await?.try_into().unwrap();
    assert_eq!((stored.user_id, stored.rating), (user.id, 4));
    assert!(stored.created.is_some() && stored.updated.is_some());

    // Updates the existing rating.
    rate(app, path.to_owned(), json!({ "rating": 5 }), &user)
        .await?
        .assert_ok()
        .assert_json_path("rating", 5);
    assert_eq!(ratings_of(rateable, Some(&user)).await?.len(), 1);

    // Rating 0 clears it.
    rate(app, path.to_owned(), json!({ "rating": 0 }), &user)
        .await?
        .assert_ok()
        .assert_json_path("rating", 0);
    assert!(ratings_of(rateable, Some(&user)).await?.is_empty());

    // Scoped to the user.
    let bob = User::factory().create().await?;
    rated_by(&bob, rateable, 1).await?;
    rate(app, path.to_owned(), json!({ "rating": 5 }), &user)
        .await?
        .assert_ok()
        .assert_json_path("rating", 5);
    assert_eq!(rating_for(rateable, &user).await?, 5);
    assert_eq!(rating_for(rateable, &bob).await?, 1);

    Ok(())
}

#[laravel::test]
async fn rates_a_song(app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    rates(&app, &song, &format!("/api/songs/{}/rating", song.id)).await
}

#[laravel::test]
async fn rates_an_album(app: Application) -> laravel::Result<()> {
    let album = Album::factory().create().await?;
    rates(&app, &album, &format!("/api/albums/{}/rating", album.id)).await
}

#[laravel::test]
async fn rates_an_artist(app: Application) -> laravel::Result<()> {
    let artist = Artist::factory().create().await?;
    rates(&app, &artist, &format!("/api/artists/{}/rating", artist.id)).await
}

#[laravel::test]
async fn rejects_invalid_ratings_with_every_message_php_gives(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = Song::factory().create().await?;
    let path = format!("/api/songs/{}/rating", song.id);

    for (body, messages) in [
        (json!({ "rating": 6 }), json!(["The rating may not be greater than 5."])),
        (json!({ "rating": -1 }), json!(["The rating must be at least 0."])),
        (json!({}), json!(["The rating field is required."])),
        (json!({ "rating": 2.5 }), json!(["The rating must be an integer."])),
        (json!({ "rating": "03" }), json!(["The rating must be an integer."])),
        (
            json!({ "rating": "four" }),
            json!(["The rating must be a number.", "The rating must be an integer."]),
        ),
        (
            json!({ "rating": "sixsix" }),
            json!([
                "The rating must be a number.",
                "The rating must be an integer.",
                "The rating may not be greater than 5."
            ]),
        ),
        (json!({ "rating": true }), json!(["The rating must be a number."])),
    ] {
        rate(&app, path.clone(), body, &user)
            .await?
            .assert_unprocessable()
            .assert_json_path("errors.rating", messages);
    }
    assert!(ratings_of(&song, None).await?.is_empty());

    // What PHP's `integer` takes: numeric text, a whole float, a plus sign.
    for (body, rating) in [
        (json!({ "rating": "3" }), 3),
        (json!({ "rating": 5.0 }), 5),
        (json!({ "rating": "+2" }), 2),
    ] {
        rate(&app, path.clone(), body, &user)
            .await?
            .assert_ok()
            .assert_json_path("rating", rating);
    }

    Ok(())
}

#[laravel::test]
async fn answers_404_before_422_for_an_unknown_song(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    rate(
        &app,
        "/api/songs/00000000-0000-0000-0000-000000000000/rating".to_owned(),
        json!({ "rating": 9 }),
        &user,
    )
    .await?
    .assert_not_found();

    Ok(())
}

#[laravel::test]
async fn plus_users_cannot_rate_what_they_cannot_access(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let alice = User::factory().create().await?;
    let private = create!(Song::factory() { is_public: false }).await?;
    let public = create!(Song::factory() { is_public: true }).await?;

    rate(&app, format!("/api/songs/{}/rating", private.id), json!({ "rating": 3 }), &alice)
        .await?
        .assert_forbidden();
    assert!(ratings_of(&private, None).await?.is_empty());

    rate(&app, format!("/api/songs/{}/rating", public.id), json!({ "rating": 3 }), &alice)
        .await?
        .assert_ok()
        .assert_json_path("rating", 3);

    Ok(())
}

// tests/Unit/Services/RatingServiceTest.php

#[laravel::test]
async fn set_rating_creates_overwrites_and_deletes(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner_id: user.id }).await?;

    rating_service::set_rating(&song, &user, 3).await?;
    assert_eq!(rating_for(&song, &user).await?, 3);

    rating_service::set_rating(&song, &user, 2).await?;
    rating_service::set_rating(&song, &user, 5).await?;
    assert_eq!(rating_for(&song, &user).await?, 5);
    assert_eq!(ratings_of(&song, Some(&user)).await?.len(), 1);

    rating_service::set_rating(&song, &user, 0).await?;
    assert!(ratings_of(&song, Some(&user)).await?.is_empty());

    assert!(rating_service::set_rating(&song, &user, 6).await.is_err());

    Ok(())
}

#[laravel::test]
async fn ratings_are_scoped_per_user(_app: Application) -> laravel::Result<()> {
    let alice = User::factory().create().await?;
    let bob = User::factory().create().await?;
    let song = create!(Song::factory() { owner_id: alice.id }).await?;

    rating_service::set_rating(&song, &alice, 5).await?;
    rating_service::set_rating(&song, &bob, 2).await?;

    assert_eq!(rating_for(&song, &alice).await?, 5);
    assert_eq!(rating_for(&song, &bob).await?, 2);

    Ok(())
}

#[laravel::test]
async fn transfer_ratings_skips_users_who_already_rate_the_target(_app: Application) -> laravel::Result<()> {
    let source = Album::factory().create().await?;
    let target = Album::factory().create().await?;
    let alice = User::factory().create().await?;
    let bob = User::factory().create().await?;
    let carol = User::factory().create().await?;
    rated_by(&alice, &source, 4).await?;
    rated_by(&bob, &source, 1).await?;
    rated_by(&bob, &target, 5).await?;
    // A rating of another type with the same key stays where it is.
    let unrelated = rated_by(&carol, &source, 2).await?;
    laravel::db::table("ratings")
        .filter(col("id").eq(unrelated.id))
        .update(laravel::db::values! { rateable_type: RateableType::Artist })
        .await?;

    rating_service::transfer_ratings(&source, &target).await?;

    assert!(ratings_of(&source, None).await?.is_empty());
    assert_eq!(rating_for(&target, &alice).await?, 4);
    assert_eq!(rating_for(&target, &bob).await?, 5);
    assert_eq!(ratings_of(&target, None).await?.len(), 2);
    assert!(Rating::find(unrelated.id).await?.is_some());

    Ok(())
}
