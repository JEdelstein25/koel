//! Port of tests/Feature/KoelPlus/PlaylistCollaborationTest.php and
//! tests/Integration/KoelPlus/Services/Playlist/PlaylistCollaborationServiceTest.php, plus the
//! answers PHP gives around them.

use std::sync::Arc;

use app::enums::Edition;
use app::events::NewPlaylistCollaboratorJoined;
use app::models::{Playlist, PlaylistCollaborationToken, PlaylistFolder, Song, User};
use app::services::license::LicenseStatus;
use app::services::playlist_collaboration_service as service;
use app::services::playlist_service::{self, OperationNotApplicableForSmartPlaylist};
use app::services::token_manager;
use laravel::db::{self, col};
use laravel::event;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::{Value, json};

/// `PlaylistResource::JSON_STRUCTURE`.
fn playlist_structure() -> Value {
    json!([
        "type",
        "id",
        "name",
        "description",
        "folder_id",
        "user_id",
        "is_smart",
        "rules",
        "created_at",
        { "permissions": ["edit", "delete"] },
    ])
}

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

/// tests/Helpers.php's `create_playlist()`, with its owner.
async fn create_playlist() -> laravel::Result<(Playlist, User)> {
    let owner = User::factory().create().await?;
    let playlist = Playlist::factory().owned_by(&owner).create().await?;
    Ok((playlist, owner))
}

async fn token_for(playlist: &Playlist) -> laravel::Result<PlaylistCollaborationToken> {
    create!(PlaylistCollaborationToken { playlist_id: playlist.id.clone() }).await
}

async fn is_public(song: &Song) -> laravel::Result<bool> {
    Ok(Song::find(song.id.clone()).await?.expect("the song").is_public)
}

async fn playlist_song_ids(playlist: &Playlist) -> laravel::Result<Vec<String>> {
    db::table("playlist_song")
        .filter(col("playlist_id").eq(playlist.id.to_string()))
        .order_by("position")
        .pluck("song_id")
        .await
}

// tests/Feature/KoelPlus/PlaylistCollaborationTest.php

#[laravel::test]
async fn create_playlist_collaboration_token(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, owner) = create_playlist().await?;

    let response = send(
        &app,
        "POST",
        &format!("/api/playlists/{}/collaborators/invite", playlist.id),
        json!({}),
        &owner,
    )
    .await?;
    response
        .assert_created()
        .assert_json_path("type", "playlist_collaboration_tokens");

    let token = response.json()["token"].as_str().unwrap_or_default().to_owned();
    let stored = PlaylistCollaborationToken::query()
        .filter(PlaylistCollaborationToken::token.eq(token.as_str()))
        .first()
        .await?
        .expect("the token row");
    assert_eq!(stored.playlist_id, playlist.id);
    assert_eq!(token.len(), 36, "a UUID");

    Ok(())
}

#[laravel::test]
async fn accept_playlist_collaboration_via_token(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let token = PlaylistCollaborationToken::factory().create().await?;
    let playlist = Playlist::find(token.playlist_id.clone()).await?.expect("the playlist");
    let user = User::factory().create().await?;

    send(
        &app,
        "POST",
        "/api/playlists/collaborators/accept",
        json!({ "token": token.token }),
        &user,
    )
    .await?
    .assert_ok()
    .assert_json_structure(playlist_structure())
    .assert_json_path("id", playlist.id.as_str())
    // PHP reads the collaborators loaded before the user joined.
    .assert_json_path("is_collaborative", false);

    assert!(playlist.has_collaborator(&user).await?);

    // A second collaborator sees the first.
    let other = User::factory().create().await?;
    send(
        &app,
        "POST",
        "/api/playlists/collaborators/accept",
        json!({ "token": format!("  {}  ", token.token) }),
        &other,
    )
    .await?
    .assert_ok()
    .assert_json_path("is_collaborative", true);

    Ok(())
}

#[laravel::test]
async fn accepting_expired_token_responds_not_found(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let token = PlaylistCollaborationToken::factory().create().await?;
    let playlist = Playlist::find(token.playlist_id.clone()).await?.expect("the playlist");
    let user = User::factory().create().await?;

    app.travel(8.days());

    send(
        &app,
        "POST",
        "/api/playlists/collaborators/accept",
        json!({ "token": token.token }),
        &user,
    )
    .await?
    .assert_not_found()
    .assert_exact_json(json!({ "message": "The collaboration invite has expired." }));

    assert!(!playlist.has_collaborator(&user).await?);

    Ok(())
}

#[laravel::test]
async fn remove_collaborator(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, owner) = create_playlist().await?;
    let user = User::factory().create().await?;
    service::add_collaborator(&playlist, &user).await?;
    assert!(playlist.has_collaborator(&user).await?);

    send(
        &app,
        "DELETE",
        &format!("/api/playlists/{}/collaborators", playlist.id),
        json!({ "collaborator": user.public_id }),
        &owner,
    )
    .await?
    .assert_no_content();

    assert!(!playlist.has_collaborator(&user).await?);

    Ok(())
}

#[laravel::test]
async fn collaborators_can_access_shared_playlist_at_root_level(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, _) = create_playlist().await?;
    let collaborator = User::factory().create().await?;
    service::add_collaborator(&playlist, &collaborator).await?;

    send(&app, "GET", "/api/data", json!({}), &collaborator)
        .await?
        .assert_json_path("playlists.0.id", playlist.id.as_str());

    Ok(())
}

#[laravel::test]
async fn collaborators_can_access_shared_playlist_in_folder(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, _) = create_playlist().await?;
    let folder = PlaylistFolder::factory().create().await?;
    playlist.folders().attach(folder.id.clone()).await?;
    let collaborator = User::factory().create().await?;
    service::add_collaborator(&playlist, &collaborator).await?;

    send(&app, "GET", "/api/data", json!({}), &collaborator)
        .await?
        .assert_json_path("playlists.0.id", playlist.id.as_str());

    Ok(())
}

// The routes' other answers.

#[laravel::test]
async fn joining_makes_only_the_owners_private_songs_public(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, owner) = create_playlist().await?;
    let owners_song = create!(Song::factory() { owner_id: owner.id, is_public: false }).await?;
    let elsewhere = create!(Song::factory() { owner_id: owner.id, is_public: false }).await?;
    let collaborator = User::factory().create().await?;
    let others_song = create!(Song::factory() { owner_id: collaborator.id, is_public: false }).await?;
    playlist_service::add_playables(
        &playlist,
        &[owners_song.id.to_string(), others_song.id.to_string()],
        &owner,
    )
    .await?;
    let token = token_for(&playlist).await?;

    send(
        &app,
        "POST",
        "/api/playlists/collaborators/accept",
        json!({ "token": token.token }),
        &collaborator,
    )
    .await?
    .assert_ok();

    assert!(is_public(&owners_song).await?);
    assert!(!is_public(&elsewhere).await?, "not in the playlist");
    assert!(!is_public(&others_song).await?, "not the owner's");

    Ok(())
}

#[laravel::test]
async fn the_owner_accepting_changes_nothing(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let events = event::fake().only::<NewPlaylistCollaboratorJoined>();
    let (playlist, owner) = create_playlist().await?;
    let token = token_for(&playlist).await?;

    send(
        &app,
        "POST",
        "/api/playlists/collaborators/accept",
        json!({ "token": token.token }),
        &owner,
    )
    .await?
    .assert_ok()
    .assert_json_path("id", playlist.id.as_str());

    assert!(!playlist.has_collaborator(&owner).await?);
    events.assert_not_dispatched::<NewPlaylistCollaboratorJoined>();

    Ok(())
}

#[laravel::test]
async fn accept_answers_as_php_for_odd_tokens(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let user = User::factory().create().await?;
    let accept = async |body: Value| send(&app, "POST", "/api/playlists/collaborators/accept", body, &user).await;

    accept(json!({ "token": "nope" }))
        .await?
        .assert_not_found()
        .assert_json_path(
            "message",
            "No query results for model [App\\Models\\PlaylistCollaborationToken].",
        );
    // A number is passed to the `string` parameter as text.
    accept(json!({ "token": 42 })).await?.assert_not_found();
    // Missing, blank and array tokens don't fit it: PHP's TypeError.
    accept(json!({})).await?.assert_status(500);
    accept(json!({ "token": "   " })).await?.assert_status(500);
    accept(json!({ "token": ["nope"] })).await?.assert_status(500);

    // The query string is read when the body has no token.
    let (playlist, _) = create_playlist().await?;
    let token = token_for(&playlist).await?;
    let api_token = token_manager::create_token(&user, &["*"]).await?.plain_text_token;
    app.post(format!("/api/playlists/collaborators/accept?token={}", token.token))
        .token(api_token)
        .json(json!({}))
        .await
        .assert_ok();
    assert!(playlist.has_collaborator(&user).await?);

    Ok(())
}

#[laravel::test]
async fn index_lists_the_owner_and_collaborators(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, owner) = create_playlist().await?;
    let collaborator = User::factory().create().await?;
    service::add_collaborator(&playlist, &collaborator).await?;
    let path = format!("/api/playlists/{}/collaborators", playlist.id);

    let response = send(&app, "GET", &path, json!({}), &collaborator).await?;
    response.assert_ok().assert_json_count(2);
    let mut ids: Vec<String> = response
        .json()
        .as_array()
        .expect("a list")
        .iter()
        .map(|item| {
            assert_eq!(item["type"], "playlist_collaborators");
            assert!(item["avatar"].as_str().is_some_and(|avatar| !avatar.is_empty()));
            item["id"].as_str().unwrap_or_default().to_owned()
        })
        .collect();
    ids.sort();
    let mut expected = vec![owner.public_id.clone().unwrap(), collaborator.public_id.clone().unwrap()];
    expected.sort();
    assert_eq!(ids, expected);

    let stranger = User::factory().create().await?;
    send(&app, "GET", &path, json!({}), &stranger).await?.assert_forbidden();

    Ok(())
}

#[laravel::test]
async fn community_answers_404_after_binding_the_playlist(app: Application) -> laravel::Result<()> {
    let (playlist, owner) = create_playlist().await?;

    send(
        &app,
        "GET",
        &format!("/api/playlists/{}/collaborators", playlist.id),
        json!({}),
        &owner,
    )
    .await?
    .assert_not_found()
    .assert_json_path("message", "");
    send(&app, "GET", "/api/playlists/nope/collaborators", json!({}), &owner)
        .await?
        .assert_not_found()
        .assert_json_path("message", "No query results for model [App\\Models\\Playlist] nope");
    send(
        &app,
        "POST",
        "/api/playlists/collaborators/accept",
        json!({ "token": "nope" }),
        &owner,
    )
    .await?
    .assert_not_found()
    .assert_json_path("message", "");

    Ok(())
}

#[laravel::test]
async fn only_the_owner_of_a_regular_playlist_invites(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, _) = create_playlist().await?;
    let collaborator = User::factory().create().await?;
    service::add_collaborator(&playlist, &collaborator).await?;
    let smart_owner = User::factory().create().await?;
    let smart = Playlist::factory().owned_by(&smart_owner).smart().create().await?;

    send(
        &app,
        "POST",
        &format!("/api/playlists/{}/collaborators/invite", playlist.id),
        json!({}),
        &collaborator,
    )
    .await?
    .assert_forbidden();
    send(
        &app,
        "POST",
        &format!("/api/playlists/{}/collaborators/invite", smart.id),
        json!({}),
        &smart_owner,
    )
    .await?
    .assert_forbidden();

    assert_eq!(PlaylistCollaborationToken::query().count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn destroy_answers_as_php(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, owner) = create_playlist().await?;
    let collaborator = User::factory().create().await?;
    service::add_collaborator(&playlist, &collaborator).await?;
    let stranger = User::factory().create().await?;
    let path = format!("/api/playlists/{}/collaborators", playlist.id);

    send(&app, "DELETE", &path, json!({ "collaborator": owner.public_id }), &owner)
        .await?
        .assert_forbidden()
        .assert_json_path("message", "You cannot remove yourself from your own playlist.");
    send(&app, "DELETE", &path, json!({ "collaborator": stranger.public_id }), &owner)
        .await?
        .assert_not_found()
        .assert_json_path("message", "This user is not a collaborator of this playlist.");
    // Validation runs before the policy.
    send(&app, "DELETE", &path, json!({}), &collaborator)
        .await?
        .assert_unprocessable()
        .assert_json_path("errors.collaborator.0", "The collaborator field is required.");
    send(&app, "DELETE", &path, json!({ "collaborator": "nope" }), &owner)
        .await?
        .assert_unprocessable()
        .assert_json_path("errors.collaborator.0", "The selected collaborator is invalid.");
    send(&app, "DELETE", &path, json!({ "collaborator": owner.public_id }), &collaborator)
        .await?
        .assert_forbidden()
        .assert_json_path("message", "This action is unauthorized.");
    // A list passes `exists` and then doesn't fit `getOneByPublicId(string)`.
    send(&app, "DELETE", &path, json!({ "collaborator": [collaborator.public_id] }), &owner)
        .await?
        .assert_status(500);

    assert!(playlist.has_collaborator(&collaborator).await?);

    Ok(())
}

#[laravel::test]
async fn removing_a_collaborator_detaches_the_songs_they_added(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, owner) = create_playlist().await?;
    let collaborator = User::factory().create().await?;
    service::add_collaborator(&playlist, &collaborator).await?;
    let owners = Song::factory().create().await?;
    let theirs = Song::factory().create().await?;
    playlist_service::add_playables(&playlist, &[owners.id.to_string()], &owner).await?;
    playlist_service::add_playables(&playlist, &[theirs.id.to_string()], &collaborator).await?;

    service::remove_collaborator(&playlist, &collaborator).await?;

    assert_eq!(playlist_song_ids(&playlist).await?, [owners.id.to_string()]);

    Ok(())
}

// tests/Integration/KoelPlus/Services/Playlist/PlaylistCollaborationServiceTest.php

#[laravel::test]
async fn create_token(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, _) = create_playlist().await?;

    let token = service::create_token(&playlist).await?;

    assert!(!token.token.is_empty());
    assert!(!token.expired());
    assert_eq!(token.playlist_id, playlist.id);

    // The observer leaves a token that is set alone.
    let set = create!(PlaylistCollaborationToken {
        playlist_id: playlist.id.clone(),
        token: "chosen",
    })
    .await?;
    assert_eq!(set.token, "chosen");

    Ok(())
}

#[laravel::test]
async fn create_token_fails_if_playlist_is_smart(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let playlist = Playlist::factory().smart().create().await?;

    let error = service::create_token(&playlist).await.expect_err("a smart playlist");
    assert!(error.downcast_ref::<OperationNotApplicableForSmartPlaylist>().is_some());

    Ok(())
}

#[laravel::test]
async fn accept_using_token(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let events = event::fake().only::<NewPlaylistCollaboratorJoined>();
    let token = PlaylistCollaborationToken::factory().create().await?;
    let playlist = Playlist::find(token.playlist_id.clone()).await?.expect("the playlist");
    let user = User::factory().create().await?;
    assert!(!playlist.has_collaborator(&user).await?);

    service::accept_using_token(&token.token, &user).await?;

    assert!(playlist.has_collaborator(&user).await?);
    events.assert_dispatched_where::<NewPlaylistCollaboratorJoined>(|event| {
        event.collaborator.id == user.id && event.token.id == token.id
    });

    Ok(())
}

#[laravel::test]
async fn fails_to_accept_expired_token(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let events = event::fake().only::<NewPlaylistCollaboratorJoined>();
    let token = PlaylistCollaborationToken::factory().create().await?;
    let playlist = Playlist::find(token.playlist_id.clone()).await?.expect("the playlist");
    let user = User::factory().create().await?;

    app.travel(8.days());

    let error = service::accept_using_token(&token.token, &user)
        .await
        .expect_err("an expired token");
    assert!(
        error
            .downcast_ref::<service::PlaylistCollaborationTokenExpired>()
            .is_some()
    );
    assert!(!playlist.has_collaborator(&user).await?);
    events.assert_not_dispatched::<NewPlaylistCollaboratorJoined>();

    Ok(())
}

#[laravel::test]
async fn get_collaborators_excluding_owner(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, _) = create_playlist().await?;
    let user = User::factory().create().await?;
    service::add_collaborator(&playlist, &user).await?;

    let collaborators = service::get_collaborators(&playlist, false).await?;

    let ids: Vec<_> = collaborators.iter().map(|user| user.public_id.clone()).collect();
    assert_eq!(ids, std::slice::from_ref(&user.public_id));

    Ok(())
}

#[laravel::test]
async fn get_collaborators_including_owner(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, owner) = create_playlist().await?;
    let user = User::factory().create().await?;
    service::add_collaborator(&playlist, &user).await?;

    let collaborators = service::get_collaborators(&playlist, true).await?;

    let mut ids: Vec<_> = collaborators.iter().map(|user| user.public_id.clone()).collect();
    ids.sort();
    let mut expected = vec![owner.public_id.clone(), user.public_id.clone()];
    expected.sort();
    assert_eq!(ids, expected);

    Ok(())
}

#[laravel::test]
async fn remove_collaborator_from_service(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, _) = create_playlist().await?;
    let user = User::factory().create().await?;
    service::add_collaborator(&playlist, &user).await?;
    assert!(playlist.has_collaborator(&user).await?);

    service::remove_collaborator(&playlist, &user).await?;

    assert!(!playlist.has_collaborator(&user).await?);

    Ok(())
}

#[laravel::test]
async fn cannot_remove_non_existing_collaborator(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, _) = create_playlist().await?;
    let user = User::factory().create().await?;

    let error = service::remove_collaborator(&playlist, &user)
        .await
        .expect_err("not a collaborator");
    assert!(error.downcast_ref::<service::NotAPlaylistCollaborator>().is_some());

    Ok(())
}

#[laravel::test]
async fn cannot_remove_owner(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let (playlist, owner) = create_playlist().await?;

    let error = service::remove_collaborator(&playlist, &owner)
        .await
        .expect_err("the owner");
    assert!(error.downcast_ref::<service::CannotRemoveOwnerFromPlaylist>().is_some());

    Ok(())
}
