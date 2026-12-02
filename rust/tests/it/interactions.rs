//! Port of the play registration and recently played tests: tests/Feature/RecentlyPlayedSongTest.php,
//! the play case of tests/Feature/KoelPlus/InteractionTest.php and
//! tests/Integration/Services/InteractionServiceTest.php, plus the route's answers.
//! (tests/Feature/InteractionTest.php covers only the deprecated likes, #154's routes.)

use std::sync::Arc;

use app::enums::Edition;
use app::events::PlaybackStarted;
use app::models::{Interaction, Play, Song, User, UuidKey};
use app::services::license::LicenseStatus;
use app::services::{interaction_service, listening_statistics_service, token_manager};
use laravel::db::{self, Driver};
use laravel::event;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

async fn play(app: &Application, body: Value, user: &User) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    Ok(app.post("/api/interaction/play").token(token).json(body).await)
}

async fn plays_of(song: &Song, user: &User) -> laravel::Result<u64> {
    Play::query()
        .filter(Play::user_id.eq(user.id))
        .filter(Play::song_id.eq(song.id.clone()))
        .count()
        .await
}

async fn interaction_of(song: &Song, user: &User) -> laravel::Result<Option<Interaction>> {
    Interaction::query()
        .filter(Interaction::user_id.eq(user.id))
        .filter(Interaction::song_id.eq(song.id.clone()))
        .first()
        .await
}

#[laravel::test]
async fn registers_a_play(app: Application) -> laravel::Result<()> {
    let events = event::fake().only::<PlaybackStarted>();
    let user = User::factory().create().await?;
    let song = Song::factory().create().await?;
    let marker = listening_statistics_service::plays_changed_at_key(user.id);
    assert_eq!(laravel::cache::get::<i64>(&marker).await?, None);

    // The first play creates the interaction, which PHP's resource answers with 201.
    let response = play(&app, json!({ "song": song.id.as_str() }), &user).await?;
    response
        .assert_created()
        .assert_json_path("type", "interactions")
        .assert_json_path("song_id", song.id.as_str())
        .assert_json_path("songId", song.id.as_str())
        .assert_json_path("play_count", 1)
        .assert_json_path("playCount", 1);
    let interaction = interaction_of(&song, &user).await?.expect("an interaction");
    response.assert_json_path("id", interaction.id);
    assert_eq!(interaction.play_count, 1);
    assert!(interaction.last_played_at.is_some());
    assert_eq!(plays_of(&song, &user).await?, 1);
    assert!(laravel::cache::get::<i64>(&marker).await?.is_some());

    play(&app, json!({ "song": song.id.as_str() }), &user)
        .await?
        .assert_ok()
        .assert_json_path("id", interaction.id)
        .assert_json_path("play_count", 2);
    assert_eq!(plays_of(&song, &user).await?, 2);

    events.assert_dispatched_where::<PlaybackStarted>(|event| {
        event.song.id == song.id && event.user.id == user.id
    });

    Ok(())
}

#[laravel::test]
async fn refuses_a_missing_or_unknown_song(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    for body in [json!({}), json!({ "song": "" }), json!({ "song": null })] {
        play(&app, body, &user)
            .await?
            .assert_unprocessable()
            .assert_json_path("errors.song.0", "The song field is required.");
    }
    for body in [
        json!({ "song": "00000000-0000-0000-0000-000000000000" }),
        json!({ "song": 42 }),
        json!({ "song": { "id": 1 } }),
    ] {
        play(&app, body, &user)
            .await?
            .assert_unprocessable()
            .assert_json_path("errors.song.0", "The selected song is invalid.");
    }
    assert_eq!(Interaction::query().count().await?, 0);

    app.post("/api/interaction/play").json(json!({})).await.assert_unauthorized();

    Ok(())
}

/// #240: what PHP's `exists` and `findOrFail` make of values that aren't one song id.
#[laravel::test]
async fn answers_odd_song_values_as_php_does(app: Application) -> laravel::Result<()> {
    let admin = User::factory().admin().create().await?;
    let user = User::factory().create().await?;
    // Ids MariaDB reads as the number 1.
    let first = create!(Song::factory().public() { id: UuidKey::new("1b000000-0000-4000-8000-000000000001") }).await?;
    create!(Song::factory().public() { id: UuidKey::new("01c00000-0000-4000-8000-000000000002") }).await?;

    play(&app, json!({ "song": {} }), &admin)
        .await?
        .assert_unprocessable()
        .assert_json_path("errors.song.0", "The song field is required.");

    // A list (or an object) passes both, and `findOrFail` gives a collection, which no policy
    // takes: only admins may `access` it, and then PHP fails on its type.
    for song in [json!([first.id.as_str()]), json!({ "a": first.id.as_str() })] {
        play(&app, json!({ "song": song }), &admin).await?.assert_status(500);
        play(&app, json!({ "song": song }), &user).await?.assert_forbidden();
    }

    // MySQL and MariaDB compare an integer (or a boolean) with the ids as numbers, so both songs
    // pass `exists`; `findOrFail` then looks up "1" (or, for a list, finds two songs, not one).
    let numeric = matches!(db::default_connection()?.driver(), Driver::MySql | Driver::MariaDb);
    for song in [json!(1), json!(true), json!([1])] {
        let response = play(&app, json!({ "song": song }), &admin).await?;
        if numeric {
            response
                .assert_not_found()
                .assert_json_path("message", "No query results for model [App\\Models\\Song] 1");
        } else {
            response
                .assert_unprocessable()
                .assert_json_path("errors.song.0", "The selected song is invalid.");
        }
    }
    assert_eq!(Interaction::query().count().await?, 0);

    Ok(())
}

// tests/Feature/KoelPlus/InteractionTest.php

#[laravel::test]
async fn policy_for_register_play(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let owner = User::factory().create().await?;

    // Can't increase play count of a private song that doesn't belong to the user
    let external_private = Song::factory().private().create().await?;
    play(&app, json!({ "song": external_private.id.as_str() }), &owner)
        .await?
        .assert_forbidden();
    assert!(interaction_of(&external_private, &owner).await?.is_none());
    assert_eq!(plays_of(&external_private, &owner).await?, 0);

    // Can increase play count of a public song that doesn't belong to the user
    let external_public = Song::factory().public().create().await?;
    play(&app, json!({ "song": external_public.id.as_str() }), &owner)
        .await?
        .assert_successful();

    // Can increase play count of a private song that belongs to the user
    let own_private = create!(Song::factory().private() { owner_id: owner.id }).await?;
    play(&app, json!({ "song": own_private.id.as_str() }), &owner)
        .await?
        .assert_successful();

    Ok(())
}

// tests/Feature/RecentlyPlayedSongTest.php

#[laravel::test]
async fn recently_played(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let token = token_manager::create_token(&user, &["*"]).await?.plain_text_token;
    let now = app::models::now();
    let mut songs = Vec::new();
    for hours in [3, 1, 2] {
        let song = Song::factory().create().await?;
        create!(Interaction::factory() {
            user_id: user.id,
            song_id: song.id.clone(),
            play_count: 1,
            last_played_at: now.checked_sub(laravel::time::SignedDuration::from_hours(hours)).ok(),
        })
        .await?;
        songs.push(song);
    }
    // Never played, and another user's play, are left out.
    create!(Interaction::factory() { user_id: user.id, play_count: 0 }).await?;
    Interaction::factory().create().await?;

    let response = app.get("/api/songs/recently-played").token(token).await;
    response.assert_ok();
    let ids: Vec<String> = response
        .json()
        .as_array()
        .expect("an array")
        .iter()
        .map(|song| {
            assert_eq!(song["type"], "songs");
            assert!(song.get("play_count").is_some() && song.get("album_name").is_some());
            song["id"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(
        ids,
        [&songs[1], &songs[2], &songs[0]].map(|song| song.id.as_str().to_owned())
    );

    app.get("/api/songs/recently-played")
        .header("accept", "application/json")
        .await
        .assert_unauthorized();

    Ok(())
}

// tests/Integration/Services/InteractionServiceTest.php

#[laravel::test]
async fn increase_play_count(_app: Application) -> laravel::Result<()> {
    let interaction = Interaction::factory().create().await?;
    let song = Song::find(interaction.song_id.clone()).await?.unwrap();
    let user = User::find(interaction.user_id).await?.unwrap();

    interaction_service::increase_play_count(&song, &user).await?;

    let refreshed = Interaction::find(interaction.id).await?.unwrap();
    assert_eq!(refreshed.play_count, interaction.play_count + 1);

    Ok(())
}

#[laravel::test]
async fn log_each_song_play(_app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let user = User::factory().create().await?;

    interaction_service::increase_play_count(&song, &user).await?;
    interaction_service::increase_play_count(&song, &user).await?;

    assert_eq!(plays_of(&song, &user).await?, 2);

    Ok(())
}

#[laravel::test]
async fn do_not_log_episode_plays(_app: Application) -> laravel::Result<()> {
    let episode = Song::factory().as_episode().create().await?;
    let user = User::factory().create().await?;
    let marker = listening_statistics_service::plays_changed_at_key(user.id);

    interaction_service::increase_play_count(&episode, &user).await?;

    assert_eq!(Play::query().count().await?, 0);
    assert_eq!(laravel::cache::get::<i64>(&marker).await?, None);
    assert_eq!(interaction_of(&episode, &user).await?.unwrap().play_count, 1);

    Ok(())
}
