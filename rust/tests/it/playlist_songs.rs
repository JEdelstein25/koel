//! Port of tests/Feature/PlaylistSongTest.php, tests/Feature/KoelPlus/PlaylistSongTest.php,
//! tests/Integration/Services/Playlist/PlaylistPlayableMoverTest.php and the add, remove and move
//! parts of tests/Integration/Services/Playlist/PlaylistServiceTest.php, plus the form requests'
//! PHP-shaped answers.

use std::sync::Arc;

use app::enums::{Edition, Placement};
use app::models::{Album, JsonText, Playlist, PlaylistRole, PlaylistUser, SmartPlaylistRuleGroup, Song, User};
use app::repositories::playlists::get_playable_positions_in_playlist;
use app::services::library_summary_service;
use app::services::license::LicenseStatus;
use app::services::playlist_service as service;
use app::services::token_manager;
use laravel::db::{self, col};
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// `SongResource::JSON_STRUCTURE`.
const SONG_STRUCTURE: [&str; 25] = [
    "type",
    "id",
    "title",
    "title_sort",
    "lyrics",
    "album_id",
    "album_name",
    "artist_id",
    "artist_name",
    "album_artist_id",
    "album_artist_name",
    "album_cover",
    "album_small_cover",
    "length",
    "liked",
    "rating",
    "play_count",
    "track",
    "track_label",
    "genre",
    "year",
    "disc",
    "is_public",
    "created_at",
    "mbid",
];

fn as_plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

async fn send(app: &Application, method: &str, path: &str, body: Value, user: &User) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    let request = match method {
        "GET" => app.get(path),
        "POST" => app.post(path),
        "DELETE" => app.delete(path),
        _ => unreachable!(),
    };
    Ok(request.token(token).json(body).await)
}

fn songs_path(playlist: &Playlist) -> String {
    format!("/api/playlists/{}/songs", playlist.id)
}

fn song_structure() -> Value {
    json!(SONG_STRUCTURE)
}

/// `CollaborativeSongResource::JSON_STRUCTURE`.
fn collaborative_song_structure() -> Value {
    let mut fields: Vec<Value> = SONG_STRUCTURE.iter().map(|field| json!(field)).collect();
    fields.push(json!({ "collaboration": [{ "user": ["type", "id", "name", "avatar"] }, "added_at", "fmt_added_at"] }));
    Value::Array(fields)
}

/// tests/Helpers.php's `create_playlist()`, with its owner.
async fn create_playlist() -> laravel::Result<(Playlist, User)> {
    let owner = User::factory().create().await?;
    let playlist = Playlist::factory().owned_by(&owner).create().await?;
    Ok((playlist, owner))
}

/// A smart playlist of the songs whose title contains "foo".
async fn create_smart_playlist() -> laravel::Result<(Playlist, User)> {
    let owner = User::factory().create().await?;
    let rules = SmartPlaylistRuleGroup::many_from_payload(&json!([{
        "id": "45368b8f-fec8-4b72-b826-6b295af0da65",
        "rules": [{
            "id": "2a4548cd-c67f-44d4-8fec-34ff75c8a026",
            "model": "title",
            "operator": "contains",
            "value": ["foo"],
        }],
    }]))
    .unwrap();
    let playlist = create!(Playlist::factory().owned_by(&owner) { rules: JsonText(Some(rules)) }).await?;
    Ok((playlist, owner))
}

async fn create_songs(count: usize) -> laravel::Result<Vec<Song>> {
    let mut songs = Vec::with_capacity(count);
    for _ in 0..count {
        songs.push(Song::factory().create().await?);
    }
    Ok(songs)
}

fn ids(songs: &[Song]) -> Vec<String> {
    songs.iter().map(|song| song.id.to_string()).collect()
}

/// `$playlist->addPlayables($songs)`, as its owner.
async fn add(playlist: &Playlist, songs: &[Song]) -> laravel::Result<()> {
    let owner = service::owner_of(playlist).await?;
    service::add_playables(playlist, &ids(songs), &owner).await
}

async fn add_collaborator(playlist: &Playlist, user: &User) -> laravel::Result<()> {
    create!(PlaylistUser {
        user_id: user.id,
        playlist: playlist,
        role: PlaylistRole::Collaborator,
    })
    .await?;
    Ok(())
}

/// `$playlist->playables->modelKeys()`: the ids in the playlist's order.
async fn playable_ids(playlist: &Playlist) -> laravel::Result<Vec<String>> {
    db::table("playlist_song")
        .filter(col("playlist_id").eq(playlist.id.to_string()))
        .order_by("position")
        .pluck("song_id")
        .await
}

async fn positions(playlist: &Playlist) -> laravel::Result<Vec<i64>> {
    db::table("playlist_song")
        .filter(col("playlist_id").eq(playlist.id.to_string()))
        .order_by("position")
        .pluck("position")
        .await
}

async fn is_public(song: &Song) -> laravel::Result<bool> {
    Ok(Song::find(song.id.clone()).await?.expect("the song").is_public)
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

// tests/Feature/PlaylistSongTest.php

#[laravel::test]
async fn get_normal_playlist(app: Application) -> laravel::Result<()> {
    let (playlist, owner) = create_playlist().await?;
    add(&playlist, &create_songs(5).await?).await?;

    send(&app, "GET", &songs_path(&playlist), json!({}), &owner)
        .await?
        .assert_ok()
        .assert_json_structure(json!({ "*": song_structure() }))
        .assert_json_count(5);

    Ok(())
}

#[laravel::test]
async fn get_smart_playlist(app: Application) -> laravel::Result<()> {
    create!(Song::factory() { raw_title: "A foo song" }).await?;
    let (playlist, owner) = create_smart_playlist().await?;

    send(&app, "GET", &songs_path(&playlist), json!({}), &owner)
        .await?
        .assert_ok()
        .assert_json_structure(json!({ "*": song_structure() }))
        .assert_json_path("0.title", "A foo song");

    Ok(())
}

#[laravel::test]
async fn non_owner_cannot_access_playlist(app: Application) -> laravel::Result<()> {
    let (playlist, _) = create_playlist().await?;
    add(&playlist, &create_songs(5).await?).await?;
    let stranger = User::factory().create().await?;

    send(&app, "GET", &songs_path(&playlist), json!({}), &stranger)
        .await?
        .assert_forbidden();

    Ok(())
}

#[laravel::test]
async fn add_songs_to_playlist(app: Application) -> laravel::Result<()> {
    let (playlist, owner) = create_playlist().await?;
    let songs = create_songs(2).await?;

    send(&app, "POST", &songs_path(&playlist), json!({ "songs": ids(&songs) }), &owner)
        .await?
        .assert_ok()
        .assert_json_count(2);

    assert_eq!(sorted(playable_ids(&playlist).await?), sorted(ids(&songs)));

    Ok(())
}

#[laravel::test]
async fn remove_songs_from_playlist(app: Application) -> laravel::Result<()> {
    let (playlist, owner) = create_playlist().await?;
    let remaining = create_songs(5).await?;
    let removed = create_songs(2).await?;
    add(&playlist, &[remaining.clone(), removed.clone()].concat()).await?;
    assert_eq!(playable_ids(&playlist).await?.len(), 7);

    send(&app, "DELETE", &songs_path(&playlist), json!({ "songs": ids(&removed) }), &owner)
        .await?
        .assert_no_content();

    assert_eq!(sorted(playable_ids(&playlist).await?), sorted(ids(&remaining)));

    Ok(())
}

#[laravel::test]
async fn non_owner_cannot_modify_playlist(app: Application) -> laravel::Result<()> {
    let (playlist, _) = create_playlist().await?;
    let song = Song::factory().create().await?;
    let stranger = User::factory().create().await?;

    send(&app, "POST", &songs_path(&playlist), json!({ "songs": [song.id] }), &stranger)
        .await?
        .assert_forbidden();
    send(&app, "DELETE", &songs_path(&playlist), json!({ "songs": [song.id] }), &stranger)
        .await?
        .assert_forbidden();

    Ok(())
}

#[laravel::test]
async fn smart_playlist_content_cannot_be_modified(app: Application) -> laravel::Result<()> {
    let (playlist, owner) = create_smart_playlist().await?;
    let songs = ids(&create_songs(2).await?);

    send(&app, "POST", &songs_path(&playlist), json!({ "songs": songs }), &owner)
        .await?
        .assert_forbidden()
        .assert_json_path("message", "Smart playlist content is automatically generated");
    send(&app, "DELETE", &songs_path(&playlist), json!({ "songs": songs }), &owner)
        .await?
        .assert_forbidden()
        .assert_json_path("message", "Smart playlist content is automatically generated");
    // PHP's `OperationNotApplicableForSmartPlaylistException`, which the API doesn't handle. The
    // target only has to be in some playlist.
    let (regular, _) = create_playlist().await?;
    service::add_playables(&regular, &songs, &owner).await?;
    send(
        &app,
        "POST",
        &format!("{}/move", songs_path(&playlist)),
        json!({ "songs": [songs[0]], "target": songs[1], "placement": "before" }),
        &owner,
    )
    .await?
    .assert_status(500);

    Ok(())
}

#[laravel::test]
async fn unknown_playlist_is_not_found(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    send(
        &app,
        "GET",
        "/api/playlists/9b1e2c3d-0000-4000-8000-0000000000ff/songs",
        json!({}),
        &user,
    )
    .await?
    .assert_not_found();

    Ok(())
}

#[laravel::test]
async fn adding_reports_php_shaped_errors(app: Application) -> laravel::Result<()> {
    let (playlist, owner) = create_playlist().await?;
    let path = songs_path(&playlist);

    send(&app, "POST", &path, json!({}), &owner)
        .await?
        .assert_unprocessable()
        .assert_json_path("errors.songs", json!(["The songs field is required."]));
    send(&app, "POST", &path, json!({ "songs": "nope" }), &owner)
        .await?
        .assert_unprocessable()
        .assert_json_path(
            "errors.songs",
            json!([
                "The songs must be an array.",
                "Not all songs or episodes exist in the database or are accessible by the user.",
            ]),
        );
    // Private songs are a Plus feature: in Community every song is accessible.
    as_plus(&app);
    let private = Song::factory().private().create().await?;
    send(&app, "POST", &path, json!({ "songs": [private.id] }), &owner)
        .await?
        .assert_unprocessable()
        .assert_json_path(
            "errors.songs",
            json!(["Not all songs or episodes exist in the database or are accessible by the user."]),
        );
    // Validation runs before authorization.
    let stranger = User::factory().create().await?;
    send(&app, "POST", &path, json!({ "songs": [] }), &stranger)
        .await?
        .assert_unprocessable();
    assert!(playable_ids(&playlist).await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn moving_reports_php_shaped_errors(app: Application) -> laravel::Result<()> {
    let (playlist, owner) = create_playlist().await?;
    let songs = create_songs(2).await?;
    add(&playlist, &songs).await?;
    let path = format!("{}/move", songs_path(&playlist));

    send(&app, "POST", &path, json!({}), &owner)
        .await?
        .assert_unprocessable()
        .assert_json_path("errors.songs", json!(["The songs field is required."]))
        .assert_json_path("errors.target", json!(["The target field is required."]))
        .assert_json_path("errors.placement", json!(["The placement field is required."]));
    let not_in_any_playlist = Song::factory().create().await?;
    send(
        &app,
        "POST",
        &path,
        json!({ "songs": [songs[0].id], "target": not_in_any_playlist.id, "placement": "AFTER" }),
        &owner,
    )
    .await?
    .assert_unprocessable()
    .assert_json_path("errors.target", json!(["The selected target is invalid."]))
    .assert_json_path("errors.placement", json!(["The selected placement is invalid."]));

    // A valid move answers 204.
    send(
        &app,
        "POST",
        &path,
        json!({ "songs": [songs[1].id], "target": songs[0].id, "placement": "before" }),
        &owner,
    )
    .await?
    .assert_no_content();
    assert_eq!(playable_ids(&playlist).await?, vec![songs[1].id.to_string(), songs[0].id.to_string()]);

    Ok(())
}

// tests/Feature/KoelPlus/PlaylistSongTest.php

#[laravel::test]
async fn get_songs_in_collaborative_playlist(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, _) = create_playlist().await?;
    add(&playlist, &[Song::factory().public().create().await?, Song::factory().public().create().await?]).await?;
    let collaborator = User::factory().create().await?;
    add_collaborator(&playlist, &collaborator).await?;

    send(&app, "GET", &songs_path(&playlist), json!({}), &collaborator)
        .await?
        .assert_ok()
        .assert_json_structure(json!({ "*": collaborative_song_structure() }))
        .assert_json_count(2);

    Ok(())
}

#[laravel::test]
async fn private_songs_do_not_show_up_in_collaborative_playlist(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, _) = create_playlist().await?;
    add(&playlist, &[Song::factory().public().create().await?, Song::factory().public().create().await?]).await?;
    let private = Song::factory().private().create().await?;
    add(&playlist, std::slice::from_ref(&private)).await?;
    let collaborator = User::factory().create().await?;
    add_collaborator(&playlist, &collaborator).await?;

    let response = send(&app, "GET", &songs_path(&playlist), json!({}), &collaborator).await?;
    response
        .assert_ok()
        .assert_json_structure(json!({ "*": collaborative_song_structure() }))
        .assert_json_count(2);
    let body: Value = response.json();
    assert!(
        body.as_array()
            .unwrap()
            .iter()
            .all(|song| song["id"] != private.id.to_string())
    );

    Ok(())
}

#[laravel::test]
async fn collaborator_can_add_songs(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, _) = create_playlist().await?;
    let collaborator = User::factory().create().await?;
    add_collaborator(&playlist, &collaborator).await?;
    let songs = vec![
        create!(Song::factory() { owner_id: collaborator.id }).await?,
        create!(Song::factory() { owner_id: collaborator.id }).await?,
    ];

    send(&app, "POST", &songs_path(&playlist), json!({ "songs": ids(&songs) }), &collaborator)
        .await?
        .assert_ok();

    assert_eq!(sorted(playable_ids(&playlist).await?), sorted(ids(&songs)));

    Ok(())
}

#[laravel::test]
async fn added_song_in_another_playlist_is_returned_once_with_this_playlist_collaboration(
    app: Application,
) -> laravel::Result<()> {
    as_plus(&app);
    let song = Song::factory().public().create().await?;
    let (other, _) = create_playlist().await?;
    add(&other, std::slice::from_ref(&song)).await?;
    let (playlist, _) = create_playlist().await?;
    let collaborator = User::factory().create().await?;
    add_collaborator(&playlist, &collaborator).await?;

    send(&app, "POST", &songs_path(&playlist), json!({ "songs": [song.id] }), &collaborator)
        .await?
        .assert_ok()
        .assert_json_count(1)
        .assert_json_path("0.collaboration.user.id", collaborator.public_id.as_deref());

    Ok(())
}

#[laravel::test]
async fn collaborator_can_remove_songs(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, _) = create_playlist().await?;
    let collaborator = User::factory().create().await?;
    add_collaborator(&playlist, &collaborator).await?;
    let songs = vec![
        create!(Song::factory() { owner_id: collaborator.id }).await?,
        create!(Song::factory() { owner_id: collaborator.id }).await?,
    ];
    add(&playlist, &songs).await?;

    send(&app, "DELETE", &songs_path(&playlist), json!({ "songs": ids(&songs) }), &collaborator)
        .await?
        .assert_no_content();

    assert!(playable_ids(&playlist).await?.is_empty());

    Ok(())
}

// tests/Integration/Services/Playlist/PlaylistPlayableMoverTest.php

async fn playlist_of(count: usize) -> laravel::Result<(Playlist, Vec<String>)> {
    let (playlist, _) = create_playlist().await?;
    let songs = create_songs(count).await?;
    add(&playlist, &songs).await?;
    Ok((playlist, ids(&songs)))
}

#[laravel::test]
async fn move_songs_from_both_sides_of_the_target(_app: Application) -> laravel::Result<()> {
    let (playlist, ids) = playlist_of(8).await?;

    service::move_playables_in_playlist(&playlist, &[ids[6].clone(), ids[1].clone()], &ids[4], Placement::Before)
        .await?;

    let expected: Vec<String> = [0, 2, 3, 6, 1, 4, 5, 7].iter().map(|&i| ids[i].clone()).collect();
    assert_eq!(playable_ids(&playlist).await?, expected);
    assert_eq!(positions(&playlist).await?, (1..=8).collect::<Vec<i64>>());

    Ok(())
}

#[laravel::test]
async fn move_songs_after_the_target(_app: Application) -> laravel::Result<()> {
    let (playlist, ids) = playlist_of(6).await?;

    service::move_playables_in_playlist(&playlist, &[ids[0].clone(), ids[5].clone()], &ids[2], Placement::After)
        .await?;

    let expected: Vec<String> = [1, 2, 0, 5, 3, 4].iter().map(|&i| ids[i].clone()).collect();
    assert_eq!(playable_ids(&playlist).await?, expected);
    assert_eq!(positions(&playlist).await?, (1..=6).collect::<Vec<i64>>());

    Ok(())
}

#[laravel::test]
async fn ignore_songs_not_in_the_playlist(_app: Application) -> laravel::Result<()> {
    let (playlist, ids) = playlist_of(3).await?;
    let outsider = Song::factory().create().await?.id.to_string();

    service::move_playables_in_playlist(&playlist, &[outsider, ids[2].clone()], &ids[0], Placement::Before).await?;

    assert_eq!(
        playable_ids(&playlist).await?,
        vec![ids[2].clone(), ids[0].clone(), ids[1].clone()]
    );

    Ok(())
}

#[laravel::test]
async fn move_duplicated_song_ids_once(_app: Application) -> laravel::Result<()> {
    let (playlist, ids) = playlist_of(4).await?;

    service::move_playables_in_playlist(&playlist, &[ids[0].clone(), ids[0].clone()], &ids[3], Placement::Before)
        .await?;

    let expected: Vec<String> = [1, 2, 0, 3].iter().map(|&i| ids[i].clone()).collect();
    assert_eq!(playable_ids(&playlist).await?, expected);
    assert_eq!(positions(&playlist).await?, (1..=4).collect::<Vec<i64>>());

    Ok(())
}

// tests/Integration/Services/Playlist/PlaylistServiceTest.php

#[laravel::test]
async fn service_adds_songs_to_playlist(_app: Application) -> laravel::Result<()> {
    let (playlist, owner) = create_playlist().await?;
    add(&playlist, &create_songs(2).await?).await?;
    let songs = create_songs(2).await?;

    let added = service::add_playables_to_playlist(&playlist, &ids(&songs), &owner).await?;

    assert_eq!(
        sorted(added.iter().map(|row| row.song.id.to_string()).collect()),
        sorted(ids(&songs))
    );
    let held = playable_ids(&playlist).await?;
    assert_eq!(held.len(), 4);
    assert!(ids(&songs).iter().all(|id| held.contains(id)));

    Ok(())
}

#[laravel::test]
async fn service_adds_more_songs_than_one_batch(_app: Application) -> laravel::Result<()> {
    let (playlist, owner) = create_playlist().await?;
    let existing = create_songs(2).await?;
    add(&playlist, &existing).await?;
    let album = Album::factory().create().await?;
    let mut songs = Vec::with_capacity(1001);
    for _ in 0..1001 {
        songs.push(create!(Song::factory() { album_id: album.id.clone() }).await?);
    }

    service::add_playables_to_playlist(&playlist, &ids(&songs), &owner).await?;

    let all = [ids(&existing), ids(&songs)].concat();
    let positions = get_playable_positions_in_playlist(&playlist, &all).await?;
    let mut ordered: Vec<(&String, &i64)> = positions.iter().collect();
    ordered.sort_by_key(|(_, position)| **position);
    assert_eq!(
        ordered.iter().map(|(_, position)| **position).collect::<Vec<_>>(),
        (1..=1003).collect::<Vec<i64>>()
    );
    assert_eq!(ordered.into_iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(), all);

    Ok(())
}

#[laravel::test]
async fn service_skips_songs_already_in_the_playlist(_app: Application) -> laravel::Result<()> {
    let (playlist, owner) = create_playlist().await?;
    let songs = create_songs(3).await?;
    add(&playlist, &songs[..2]).await?;

    let added = service::add_playables_to_playlist(&playlist, &ids(&songs[1..]), &owner).await?;

    assert_eq!(added.len(), 2);
    assert_eq!(playable_ids(&playlist).await?, ids(&songs));
    assert_eq!(positions(&playlist).await?, vec![1, 2, 3]);

    Ok(())
}

#[laravel::test]
async fn service_adds_a_mix_of_songs_and_episodes(_app: Application) -> laravel::Result<()> {
    let (playlist, owner) = create_playlist().await?;
    add(&playlist, &create_songs(2).await?).await?;
    let playables = vec![
        Song::factory().as_episode().create().await?,
        Song::factory().as_episode().create().await?,
        Song::factory().create().await?,
        Song::factory().create().await?,
    ];

    service::add_playables_to_playlist(&playlist, &ids(&playables), &owner).await?;

    let held = playable_ids(&playlist).await?;
    assert_eq!(held.len(), 6);
    assert!(ids(&playables).iter().all(|id| held.contains(id)));

    Ok(())
}

#[laravel::test]
async fn private_songs_are_made_public_when_added_to_collaborative_playlist(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, _) = create_playlist().await?;
    let user = User::factory().create().await?;
    add_collaborator(&playlist, &user).await?;
    assert!(service::is_playlist_collaborative(&playlist).await?);
    let songs = vec![
        create!(Song::factory().private() { owner_id: user.id }).await?,
        create!(Song::factory().private() { owner_id: user.id }).await?,
    ];

    service::add_playables_to_playlist(&playlist, &ids(&songs), &user).await?;

    for song in &songs {
        assert!(is_public(song).await?);
    }

    Ok(())
}

#[laravel::test]
async fn adding_to_collaborative_playlist_keeps_other_users_private_songs_private(
    app: Application,
) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, _) = create_playlist().await?;
    let collaborator = User::factory().create().await?;
    add_collaborator(&playlist, &collaborator).await?;
    let others_private = Song::factory().private().create().await?;
    add(&playlist, std::slice::from_ref(&others_private)).await?;
    let own = create!(Song::factory() { owner_id: collaborator.id }).await?;

    service::add_playables_to_playlist(&playlist, &[own.id.to_string()], &collaborator).await?;

    assert!(!is_public(&others_private).await?);

    Ok(())
}

#[laravel::test]
async fn adding_in_community_keeps_private_songs_private(_app: Application) -> laravel::Result<()> {
    let (playlist, _) = create_playlist().await?;
    let collaborator = User::factory().create().await?;
    add_collaborator(&playlist, &collaborator).await?;
    let own = create!(Song::factory().private() { owner_id: collaborator.id }).await?;

    let added = service::add_playables_to_playlist(&playlist, &[own.id.to_string()], &collaborator).await?;

    assert!(!is_public(&own).await?);
    assert!(added[0].collaborator.is_none());

    Ok(())
}

#[laravel::test]
async fn make_playlist_songs_public(_app: Application) -> laravel::Result<()> {
    let (playlist, owner) = create_playlist().await?;
    let own = vec![
        create!(Song::factory().private() { owner_id: owner.id }).await?,
        create!(Song::factory().private() { owner_id: owner.id }).await?,
    ];
    let others_private = Song::factory().private().create().await?;
    add(&playlist, &[own.clone(), vec![others_private.clone()]].concat()).await?;
    let changed_at = library_summary_service::get_library_changed_at().await?;

    service::make_playlist_content_public(&playlist, &owner).await?;

    for song in &own {
        assert!(is_public(song).await?);
    }
    assert!(!is_public(&others_private).await?);
    // `makePlaylistSongsPublicInvalidatesLibrarySummaries`.
    assert_ne!(library_summary_service::get_library_changed_at().await?, changed_at);

    Ok(())
}

#[laravel::test]
async fn move_songs_in_playlist(_app: Application) -> laravel::Result<()> {
    let (playlist, ids) = playlist_of(4).await?;
    let order = |indices: [usize; 4]| indices.iter().map(|&i| ids[i].clone()).collect::<Vec<_>>();

    service::move_playables_in_playlist(&playlist, &[ids[2].clone(), ids[3].clone()], &ids[0], Placement::After)
        .await?;
    assert_eq!(playable_ids(&playlist).await?, order([0, 2, 3, 1]));

    service::move_playables_in_playlist(&playlist, &[ids[0].clone()], &ids[3], Placement::Before).await?;
    assert_eq!(playable_ids(&playlist).await?, order([2, 0, 3, 1]));

    // to the first position
    service::move_playables_in_playlist(&playlist, &[ids[0].clone(), ids[1].clone()], &ids[2], Placement::Before)
        .await?;
    assert_eq!(playable_ids(&playlist).await?, order([0, 1, 2, 3]));

    // to the last position
    service::move_playables_in_playlist(&playlist, &[ids[0].clone(), ids[1].clone()], &ids[3], Placement::After)
        .await?;
    assert_eq!(playable_ids(&playlist).await?, order([2, 3, 0, 1]));

    Ok(())
}

#[laravel::test]
async fn moving_in_a_smart_playlist_fails(_app: Application) -> laravel::Result<()> {
    let (playlist, _) = create_smart_playlist().await?;

    let error = service::move_playables_in_playlist(&playlist, &["a".to_owned()], "b", Placement::Before)
        .await
        .unwrap_err();
    assert!(
        error
            .downcast_ref::<service::OperationNotApplicableForSmartPlaylist>()
            .is_some()
    );

    Ok(())
}

#[laravel::test]
async fn replacing_playables_keeps_each_once_in_order(_app: Application) -> laravel::Result<()> {
    let (playlist, owner) = create_playlist().await?;
    add(&playlist, &create_songs(2).await?).await?;
    let songs = ids(&create_songs(3).await?);

    service::replace_playables_in_playlist(
        &playlist,
        &[songs[2].clone(), songs[0].clone(), songs[2].clone(), songs[1].clone()],
        &owner,
    )
    .await?;

    assert_eq!(
        playable_ids(&playlist).await?,
        vec![songs[2].clone(), songs[0].clone(), songs[1].clone()]
    );
    assert_eq!(positions(&playlist).await?, vec![1, 2, 3]);

    Ok(())
}
