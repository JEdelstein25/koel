//! Port of tests/Feature/QueueTest.php (its `queue/fetch` case is #3's), tests/Feature/KoelPlus/QueueTest.php
//! and tests/Integration/Services/QueueServiceTest.php, plus the order and access rules of the state
//! and the request rules' PHP-shaped 422s.

use std::sync::Arc;

use app::enums::Edition;
use app::models::{JsonText, PodcastUser, QueueState, Song, User};
use app::queries::Viewer;
use app::services::license::LicenseStatus;
use app::services::{podcast_service, queue_service, token_manager};
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn get_state(app: &Application, user: &User) -> laravel::Result<TestResponse> {
    Ok(app.get("/api/queue/state").token(token(user).await?).await)
}

async fn put(app: &Application, path: &str, body: Value, user: &User) -> laravel::Result<TestResponse> {
    Ok(app.put(path).token(token(user).await?).json(body).await)
}

async fn state_of(user: &User) -> laravel::Result<Option<QueueState>> {
    QueueState::query().filter(QueueState::user_id.eq(user.id)).first().await
}

fn ids(songs: &[Song]) -> Vec<String> {
    songs.iter().map(|song| song.id.to_string()).collect()
}

fn ids_in(response: &Value) -> Vec<String> {
    response["songs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|song| song["id"].as_str().unwrap().to_owned())
        .collect()
}

// tests/Feature/QueueTest.php

#[laravel::test]
async fn get_empty_state(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let body: Value = get_state(&app, &user).await?.assert_ok().json();
    assert_eq!(
        body,
        json!({ "type": "queue-states", "songs": [], "current_song": null, "playback_position": 0 })
    );

    // GET creates the row it answers from.
    let state = state_of(&user).await?.expect("a queue state");
    assert_eq!(*state.song_ids, json!([]));

    Ok(())
}

#[laravel::test]
async fn get_existing_state_in_stored_order(app: Application) -> laravel::Result<()> {
    let songs = Song::factory().count(3).create().await?;
    let current = Song::factory().create().await?;
    let user = User::factory().create().await?;
    // Stored order, not insertion or id order, and a duplicate shows once.
    let stored = vec![songs[2].id.to_string(), songs[0].id.to_string(), songs[1].id.to_string(), songs[2].id.to_string()];
    create!(QueueState::factory() {
        user: &user,
        song_ids: JsonText(json!(stored)),
        current_song_id: Some(current.id.clone()),
        playback_position: 123,
    })
    .await?;

    let body: Value = get_state(&app, &user).await?.assert_ok().json();
    assert_eq!(ids_in(&body), ids(&[songs[2].clone(), songs[0].clone(), songs[1].clone()]));
    assert_eq!(body["current_song"]["id"], json!(current.id.to_string()));
    assert_eq!(body["current_song"]["type"], json!("songs"));
    assert_eq!(body["playback_position"], json!(123));

    Ok(())
}

#[laravel::test]
async fn plus_state_leaves_out_songs_the_user_cannot_access(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let user = User::factory().create().await?;
    let public = Song::factory().public().create().await?;
    let private = Song::factory().private().create().await?;
    create!(QueueState::factory() {
        user: &user,
        song_ids: JsonText(json!(ids(&[private.clone(), public.clone()]))),
        current_song_id: Some(private.id.clone()),
    })
    .await?;

    let body: Value = get_state(&app, &user).await?.assert_ok().json();
    assert_eq!(ids_in(&body), ids(&[public]));
    assert_eq!(body["current_song"], Value::Null);

    Ok(())
}

#[laravel::test]
async fn update_state_without_existing_state(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    assert!(state_of(&user).await?.is_none());
    let songs = Song::factory().count(2).create().await?;

    put(&app, "/api/queue/state", json!({ "songs": ids(&songs) }), &user)
        .await?
        .assert_no_content();

    let state = state_of(&user).await?.expect("a queue state");
    assert_eq!(*state.song_ids, json!(ids(&songs)));
    assert_eq!((state.current_song_id, state.playback_position), (None, 0));

    Ok(())
}

#[laravel::test]
async fn update_state_with_empty_song_list(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    put(&app, "/api/queue/state", json!({ "songs": [] }), &user)
        .await?
        .assert_no_content();

    assert_eq!(*state_of(&user).await?.expect("a queue state").song_ids, json!([]));

    Ok(())
}

#[laravel::test]
async fn update_state_rejects_what_php_rejects(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let user = User::factory().create().await?;
    let mine = Song::factory().create().await?;
    let private = Song::factory().private().create().await?;
    let not_all = "Not all songs or episodes exist in the database or are accessible by the user.";

    for (body, messages) in [
        (json!({}), vec!["The songs field must be present."]),
        (json!({ "songs": null }), vec!["The songs must be an array."]),
        // `Arr::wrap` makes text a list of one for the access rule.
        (json!({ "songs": mine.id.to_string() }), vec!["The songs must be an array."]),
        (json!({ "songs": private.id.to_string() }), vec!["The songs must be an array.", not_all]),
        (json!({ "songs": [mine.id.to_string(), private.id.to_string()] }), vec![not_all]),
        (json!({ "songs": [mine.id.to_string(), 1] }), vec![not_all]),
    ] {
        put(&app, "/api/queue/state", body.clone(), &user)
            .await?
            .assert_unprocessable()
            .assert_json_path("errors", json!({ "songs": messages }));
    }
    assert!(state_of(&user).await?.is_none(), "nothing is stored");

    // A duplicate counts once and is kept.
    let twice = vec![mine.id.to_string(), mine.id.to_string()];
    put(&app, "/api/queue/state", json!({ "songs": twice.clone() }), &user)
        .await?
        .assert_no_content();
    assert_eq!(*state_of(&user).await?.unwrap().song_ids, json!(twice));

    Ok(())
}

#[laravel::test]
async fn update_state_stores_the_array_php_decoded(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let [a, b]: [Song; 2] = Song::factory().count(2).create().await?.try_into().unwrap();
    let (a, b) = (a.id.to_string(), b.id.to_string());

    // An object keeps its keys, and its values are what the rule checks and GET lists.
    put(&app, "/api/queue/state", json!({ "songs": { "x": b, "y": a } }), &user)
        .await?
        .assert_no_content();
    assert_eq!(*state_of(&user).await?.unwrap().song_ids, json!({ "x": b, "y": a }));
    let body: Value = get_state(&app, &user).await?.assert_ok().json();
    assert_eq!(ids_in(&body), vec![b.clone(), a.clone()]);

    // An object keyed 0, 1… is a list to PHP.
    put(&app, "/api/queue/state", json!({ "songs": { "0": a, "1": b } }), &user)
        .await?
        .assert_no_content();
    assert_eq!(*state_of(&user).await?.unwrap().song_ids, json!([a, b]));

    Ok(())
}

#[laravel::test]
async fn get_state_fails_on_a_queue_php_cannot_read(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = Song::factory().create().await?;
    // What MariaDB stores for a row inserted without `song_ids`, and an item `array_flip` refuses.
    for stored in [json!(""), json!([song.id.to_string(), true])] {
        laravel::db::table("queue_states")
            .filter(laravel::db::col("user_id").eq(user.id))
            .delete()
            .await?;
        let text = match &stored {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        laravel::db::table("queue_states")
            .insert(laravel::db::values! { user_id: user.id, song_ids: text, playback_position: 0 })
            .await?;

        get_state(&app, &user).await?.assert_server_error();
    }

    Ok(())
}

#[laravel::test]
async fn update_playback_status(app: Application) -> laravel::Result<()> {
    let state = QueueState::factory().create().await?;
    let user = User::find_or_fail(state.user_id).await?;
    let song = Song::factory().create().await?;

    put(&app, "/api/queue/playback-status", json!({ "song": song.id.to_string(), "position": 123 }), &user)
        .await?
        .assert_no_content();
    let stored = state_of(&user).await?.unwrap();
    assert_eq!((stored.current_song_id, stored.playback_position), (Some(song.id.clone()), 123));
    assert_eq!(stored.song_ids, state.song_ids, "the queue stays");

    let another = Song::factory().create().await?;
    // Text and whole floats are integers to PHP too.
    put(&app, "/api/queue/playback-status", json!({ "song": another.id.to_string(), "position": "456" }), &user)
        .await?
        .assert_no_content();
    let stored = state_of(&user).await?.unwrap();
    assert_eq!((stored.current_song_id, stored.playback_position), (Some(another.id.clone()), 456));

    Ok(())
}

#[laravel::test]
async fn update_playback_status_rejects_what_php_rejects(app: Application) -> laravel::Result<()> {
    let state = QueueState::factory().create().await?;
    let user = User::find_or_fail(state.user_id).await?;
    let song = Song::factory().create().await?.id.to_string();

    for (body, errors) in [
        (
            json!({}),
            json!({ "song": ["The song field is required."], "position": ["The position field is required."] }),
        ),
        (
            json!({ "song": 5, "position": 1.5 }),
            json!({ "song": ["The song must be a string."], "position": ["The position must be an integer."] }),
        ),
        (
            json!({ "song": "00000000-0000-0000-0000-000000000000", "position": "soon" }),
            json!({
                "song": ["The selected song is invalid."],
                "position": ["The position must be a number.", "The position must be an integer."],
            }),
        ),
        (json!({ "song": song, "position": " " }), json!({ "position": ["The position field is required."] })),
    ] {
        put(&app, "/api/queue/playback-status", body.clone(), &user)
            .await?
            .assert_unprocessable()
            .assert_json_path("errors", errors);
    }
    assert_eq!(state_of(&user).await?.unwrap().current_song_id, None);

    Ok(())
}

#[laravel::test]
async fn update_playback_status_of_episode_updates_podcast_progress(app: Application) -> laravel::Result<()> {
    let episode = Song::factory().as_episode().create().await?;
    let state = QueueState::factory().create().await?;
    let user = User::find_or_fail(state.user_id).await?;
    let podcast = episode.podcast().first_or_fail().await?;
    podcast_service::subscribe_user_to_podcast(&user, &podcast).await?;

    put(&app, "/api/queue/playback-status", json!({ "song": episode.id.to_string(), "position": 123 }), &user)
        .await?
        .assert_no_content();

    let subscription = PodcastUser::query()
        .filter(PodcastUser::user_id.eq(user.id))
        .first()
        .await?
        .expect("a subscription");
    let id = episode.id.to_string();
    assert_eq!(subscription.state.current_episode.as_deref(), Some(id.as_str()));
    assert_eq!(subscription.state.progresses[&id].as_i64(), Some(123));
    assert_eq!(state_of(&user).await?.unwrap().current_song_id, Some(episode.id.clone()));

    Ok(())
}

// tests/Feature/KoelPlus/QueueTest.php

#[laravel::test]
async fn plus_cannot_update_playback_status_with_inaccessible_song(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let state = QueueState::factory().create().await?;
    let user = User::find_or_fail(state.user_id).await?;
    let song = Song::factory().private().create().await?;

    put(&app, "/api/queue/playback-status", json!({ "song": song.id.to_string(), "position": 123 }), &user)
        .await?
        .assert_not_found()
        .assert_json_path("message", format!("No query results for model [App\\Models\\Song] {}", song.id));

    assert_ne!(state_of(&user).await?.unwrap().current_song_id, Some(song.id.clone()));

    Ok(())
}

// tests/Integration/Services/QueueServiceTest.php

#[laravel::test]
async fn service_gets_queue_state(_app: Application) -> laravel::Result<()> {
    let current = Song::factory().create().await?;
    let state = create!(QueueState::factory() {
        current_song_id: Some(current.id.clone()),
        playback_position: 123,
    })
    .await?;
    let user = User::find_or_fail(state.user_id).await?;

    let view = queue_service::get_queue_state(&user, &Viewer::new(&user, Edition::Community).await?).await?;

    let got: Vec<String> = view.songs.iter().map(|row| row.model.id.to_string()).collect();
    assert_eq!(json!(got), *state.song_ids);
    assert_eq!(view.current_song.map(|row| row.model.id.clone()), Some(current.id.clone()));
    assert_eq!(view.playback_position, 123);

    Ok(())
}

#[laravel::test]
async fn service_creates_queue_state(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = Song::factory().count(2).create().await?;

    queue_service::update_queue_state(&user, json!(ids(&songs))).await?;

    let state = state_of(&user).await?.expect("a queue state");
    assert_eq!(*state.song_ids, json!(ids(&songs)));
    assert_eq!((state.current_song_id, state.playback_position), (None, 0));

    Ok(())
}

#[laravel::test]
async fn service_updates_queue_state(_app: Application) -> laravel::Result<()> {
    let state = QueueState::factory().create().await?;
    let user = User::find_or_fail(state.user_id).await?;
    let songs = Song::factory().count(2).create().await?;

    queue_service::update_queue_state(&user, json!(ids(&songs))).await?;

    let stored = state_of(&user).await?.unwrap();
    assert_eq!(*stored.song_ids, json!(ids(&songs)));
    assert_eq!((stored.current_song_id, stored.playback_position), (None, 0));

    Ok(())
}

#[laravel::test]
async fn service_updates_playback_status(_app: Application) -> laravel::Result<()> {
    let state = QueueState::factory().create().await?;
    let user = User::find_or_fail(state.user_id).await?;
    let song = Song::factory().create().await?;

    queue_service::update_playback_status(&user, &song, 123).await?;

    let stored = state_of(&user).await?.unwrap();
    assert_eq!((stored.current_song_id, stored.playback_position), (Some(song.id.clone()), 123));

    Ok(())
}

#[laravel::test]
async fn service_saves_play_queue(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = Song::factory().count(2).create().await?;

    queue_service::save_play_queue(&user, json!(ids(&songs)), Some(&songs[1]), 42, Some("Feishin".to_owned())).await?;
    let stored = state_of(&user).await?.unwrap();
    assert_eq!(*stored.song_ids, json!(ids(&songs)));
    assert_eq!(stored.current_song_id, Some(songs[1].id.clone()));
    assert_eq!((stored.playback_position, stored.changed_by.as_deref()), (42, Some("Feishin")));

    queue_service::save_play_queue(&user, json!([]), None, 0, None).await?;
    let stored = state_of(&user).await?.unwrap();
    assert_eq!(*stored.song_ids, json!([]));
    assert_eq!((stored.current_song_id, stored.changed_by), (None, None));

    Ok(())
}
