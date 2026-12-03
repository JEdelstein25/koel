//! Port of tests/Feature/Subsonic/GetPlaylistsTest.php, GetPlaylistTest.php, CreatePlaylistTest.php,
//! UpdatePlaylistTest.php, DeletePlaylistTest.php, tests/Feature/KoelPlus/Subsonic/
//! CreatePlaylistTest.php and KoelPlus/Subsonic/UpdatePlaylistTest.php.

use std::sync::Arc;

use app::enums::Edition;
use app::models::{Favorite, FavoriteableType, Playlist, PlaylistRole, PlaylistUser, Song, User};
use app::services::license::LicenseStatus;
use app::services::playlist_service::{self, PlaylistDetails};
use laravel::db::{self, col};
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::Value;

fn as_plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

async fn get(app: &Application, endpoint: &str, user: &User, query: &str) -> laravel::Result<Value> {
    let key = user.subsonic_api_key.as_deref().expect("new users get a key");
    let response = app
        .get(format!("/rest/{endpoint}.view?apiKey={key}&f=json&{query}"))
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

async fn playlist_owned_by(user: &User) -> laravel::Result<Playlist> {
    Playlist::factory().owned_by(user).create().await
}

async fn smart_playlist_owned_by(user: &User) -> laravel::Result<Playlist> {
    Playlist::factory().owned_by(user).smart().create().await
}

async fn add_collaborator(playlist: &Playlist, user: &User) -> laravel::Result<()> {
    create!(PlaylistUser {
        user_id: user.id,
        playlist_id: playlist.id.clone(),
        role: PlaylistRole::Collaborator,
    })
    .await?;

    Ok(())
}

/// Songs the user owns and can see: the factory's songs are public.
async fn songs_owned(user: &User, count: usize) -> laravel::Result<Vec<Song>> {
    let mut songs = Vec::with_capacity(count);
    for _ in 0..count {
        songs.push(create!(Song::factory() { owner_id: user.id }).await?);
    }

    Ok(songs)
}

fn ids(songs: &[Song]) -> Vec<String> {
    songs.iter().map(|song| song.id.to_string()).collect()
}

/// The playlist's song ids, in stored order.
async fn held_song_ids(playlist: &Playlist) -> laravel::Result<Vec<String>> {
    db::table("playlist_song")
        .filter(col("playlist_id").eq(playlist.id.to_string()))
        .order_by("position")
        .pluck("song_id")
        .await
}

/// The playlist's row on `playlist_user` whose `role` is owner.
async fn owned_playlist_rows(user: &User) -> laravel::Result<i64> {
    Ok(db::table("playlist_user")
        .filter(col("user_id").eq(user.id))
        .filter(col("role").eq("owner"))
        .count()
        .await? as i64)
}

// tests/Feature/Subsonic/GetPlaylistsTest.php

#[laravel::test]
async fn returns_users_playlists(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let a = playlist_owned_by(&user).await?;
    let b = playlist_owned_by(&user).await?;

    let payload = get(&app, "getPlaylists", &user, "").await?;
    assert_ok(&payload);

    let listed = payload["playlists"]["playlist"].as_array().expect("playlists");
    let ids: Vec<&str> = listed.iter().map(|listed| listed["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&a.id.as_str()), "{ids:?}");
    assert!(ids.contains(&b.id.as_str()), "{ids:?}");
    assert_eq!(listed[0]["owner"], user.email);
    Ok(())
}

#[laravel::test]
async fn count_the_songs_of_smart_playlists(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let playlist = smart_playlist_owned_by(&user).await?;
    create!(Song::factory() { owner_id: user.id, artist_name: "foo", length: 100.0 }).await?;
    create!(Song::factory() { owner_id: user.id, artist_name: "foo", length: 50.0 }).await?;

    let payload = get(&app, "getPlaylists", &user, "").await?;
    assert_ok(&payload);

    let listed = payload["playlists"]["playlist"]
        .as_array()
        .expect("playlists")
        .iter()
        .find(|listed| listed["id"] == playlist.id.to_string())
        .expect("the playlist is listed")
        .clone();
    assert_eq!(listed["songCount"], 2, "{listed}");
    assert_eq!(listed["duration"], 150, "{listed}");
    Ok(())
}

// tests/Feature/Subsonic/GetPlaylistTest.php

#[laravel::test]
async fn returns_playlist_with_songs(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let playlist = playlist_owned_by(&user).await?;
    let songs = songs_owned(&user, 3).await?;
    playlist_service::add_playables(&playlist, &ids(&songs), &user).await?;

    let payload = get(&app, "getPlaylist", &user, &format!("id={}", playlist.id)).await?;
    assert_ok(&payload);

    assert_eq!(payload["playlist"]["id"], playlist.id.to_string());
    assert_eq!(payload["playlist"]["songCount"], 3);

    let mut entry_ids: Vec<String> = payload["playlist"]["entry"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|entry| entry["id"].as_str().unwrap().to_owned())
        .collect();
    let mut expected = ids(&songs);
    entry_ids.sort();
    expected.sort();
    assert_eq!(entry_ids, expected);
    Ok(())
}

#[laravel::test]
async fn unknown_id_returns_code_70(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let payload = get(&app, "getPlaylist", &user, "id=does-not-exist").await?;
    assert_error(&payload, 70);
    Ok(())
}

// tests/Feature/Subsonic/CreatePlaylistTest.php

#[laravel::test]
async fn creates_new_playlist_with_songs(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = songs_owned(&user, 2).await?;
    let song_params = ids(&songs).iter().map(|id| format!("songId={id}")).collect::<Vec<_>>().join("&");

    let payload = get(&app, "createPlaylist", &user, &format!("name=Subsonic+Mix&{song_params}")).await?;
    assert_ok(&payload);

    assert_eq!(payload["playlist"]["name"], "Subsonic Mix");
    assert_eq!(payload["playlist"]["songCount"], 2);

    let owned = db::table("playlists")
        .join("playlist_user", col("playlist_user.playlist_id").eq(col("playlists.id")))
        .filter(col("playlist_user.user_id").eq(user.id))
        .filter(col("playlist_user.role").eq("owner"))
        .filter(col("playlists.name").eq("Subsonic Mix"))
        .count()
        .await?;
    assert_eq!(owned, 1);
    Ok(())
}

#[laravel::test]
async fn entries_carry_favorite_status(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = songs_owned(&user, 2).await?;
    create!(Favorite {
        user_id: user.id,
        favoriteable_type: FavoriteableType::Playable,
        favoriteable_id: songs[0].id.to_string(),
    })
    .await?;
    let song_params = ids(&songs).iter().map(|id| format!("songId={id}")).collect::<Vec<_>>().join("&");

    let payload = get(&app, "createPlaylist", &user, &format!("name=Starred+Mix&{song_params}")).await?;
    assert_ok(&payload);

    let entries = payload["playlist"]["entry"].as_array().expect("entries");
    assert_eq!(entries[0]["id"], songs[0].id.to_string());
    assert_eq!(entries[1]["id"], songs[1].id.to_string());
    assert!(entries[0].get("starred").is_some(), "{entries:?}");
    assert!(entries[1].get("starred").is_none(), "{entries:?}");
    Ok(())
}

#[laravel::test]
async fn replace_the_songs_of_an_existing_playlist(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let playlist = playlist_owned_by(&user).await?;
    let first = create!(Song::factory() { owner_id: user.id }).await?;
    let second = create!(Song::factory() { owner_id: user.id }).await?;
    playlist_service::add_playables(&playlist, &[first.id.to_string(), second.id.to_string()], &user).await?;
    let third = create!(Song::factory() { owner_id: user.id }).await?;
    let fourth = create!(Song::factory() { owner_id: user.id }).await?;

    let payload = get(
        &app,
        "createPlaylist",
        &user,
        &format!("playlistId={}&songId={}&songId={}", playlist.id, fourth.id, third.id),
    )
    .await?;
    assert_ok(&payload);

    let entries = payload["playlist"]["entry"].as_array().expect("entries");
    assert_eq!(entries[0]["id"], fourth.id.to_string());
    assert_eq!(entries[1]["id"], third.id.to_string());
    assert_eq!(payload["playlist"]["songCount"], 2);
    Ok(())
}

#[laravel::test]
async fn refuse_to_replace_the_songs_of_someone_elses_playlist(app: Application) -> laravel::Result<()> {
    let playlist = Playlist::factory().create().await?;
    let user = User::factory().create().await?;

    let payload = get(&app, "createPlaylist", &user, &format!("playlistId={}", playlist.id)).await?;
    assert_error(&payload, 50);
    Ok(())
}

#[laravel::test]
async fn missing_name_returns_code_10(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let payload = get(&app, "createPlaylist", &user, "").await?;
    assert_error(&payload, 10);
    Ok(())
}

// tests/Feature/Subsonic/UpdatePlaylistTest.php

#[laravel::test]
async fn updates_name_and_comment(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let playlist = playlist_owned_by(&user).await?;

    let payload = get(
        &app,
        "updatePlaylist",
        &user,
        &format!("playlistId={}&name=Renamed&comment=New+notes", playlist.id),
    )
    .await?;
    assert_ok(&payload);

    let playlist = Playlist::find(playlist.id.clone()).await?.expect("the playlist");
    assert_eq!(playlist.name, "Renamed");
    assert_eq!(playlist.description, "New notes");
    Ok(())
}

#[laravel::test]
async fn song_id_to_add_appends_songs(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let playlist = playlist_owned_by(&user).await?;
    let songs = songs_owned(&user, 2).await?;
    let song_params = ids(&songs).iter().map(|id| format!("songIdToAdd={id}")).collect::<Vec<_>>().join("&");

    let payload = get(
        &app,
        "updatePlaylist",
        &user,
        &format!("playlistId={}&{song_params}", playlist.id),
    )
    .await?;
    assert_ok(&payload);

    let mut expected = ids(&songs);
    let mut held = held_song_ids(&playlist).await?;
    expected.sort();
    held.sort();
    assert_eq!(held, expected);
    Ok(())
}

#[laravel::test]
async fn song_index_to_remove_drops_by_index(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let playlist = playlist_owned_by(&user).await?;
    let songs = songs_owned(&user, 3).await?;
    playlist_service::add_playables(&playlist, &ids(&songs), &user).await?;

    let payload = get(
        &app,
        "updatePlaylist",
        &user,
        &format!("playlistId={}&songIndexToRemove=1", playlist.id),
    )
    .await?;
    assert_ok(&payload);

    let remaining = held_song_ids(&playlist).await?;
    assert_eq!(remaining.len(), 2);
    assert!(!remaining.contains(&songs[1].id.to_string()));
    Ok(())
}

#[laravel::test]
async fn smart_playlist_rejects_content_mutation(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let playlist = smart_playlist_owned_by(&user).await?;
    let song = create!(Song::factory() { owner_id: user.id }).await?;

    let payload = get(
        &app,
        "updatePlaylist",
        &user,
        &format!("playlistId={}&songIdToAdd={}", playlist.id, song.id),
    )
    .await?;
    assert_eq!(payload["status"], "failed", "{payload}");
    Ok(())
}

#[laravel::test]
async fn non_numeric_song_index_is_rejected(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let playlist = playlist_owned_by(&user).await?;
    let songs = songs_owned(&user, 2).await?;
    playlist_service::add_playables(&playlist, &ids(&songs), &user).await?;

    let payload = get(
        &app,
        "updatePlaylist",
        &user,
        &format!("playlistId={}&songIndexToRemove=foo", playlist.id),
    )
    .await?;
    assert_error(&payload, 10);

    let playlist = Playlist::find(playlist.id.clone()).await?.expect("the playlist");
    assert_eq!(held_song_ids(&playlist).await?.len(), 2);
    Ok(())
}

#[laravel::test]
async fn missing_playlist_id_returns_code_10(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let payload = get(&app, "updatePlaylist", &user, "").await?;
    assert_error(&payload, 10);
    Ok(())
}

// tests/Feature/Subsonic/DeletePlaylistTest.php

#[laravel::test]
async fn deletes_playlist(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let playlist = playlist_owned_by(&user).await?;

    let payload = get(&app, "deletePlaylist", &user, &format!("id={}", playlist.id)).await?;
    assert_ok(&payload);

    assert!(Playlist::find(playlist.id.clone()).await?.is_none());
    Ok(())
}

#[laravel::test]
async fn delete_an_unknown_id_returns_code_70(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let payload = get(&app, "deletePlaylist", &user, "id=does-not-exist").await?;
    assert_error(&payload, 70);
    Ok(())
}

// tests/Feature/KoelPlus/Subsonic/CreatePlaylistTest.php

#[laravel::test]
async fn refuse_songs_the_user_cannot_access(app: Application) -> laravel::Result<()> {
    let app = &app;
    as_plus(app);
    let user = User::factory().create().await?;
    let owner = User::factory().create().await?;
    let private = create!(Song::factory().private() { owner_id: owner.id }).await?;

    let payload = get(app, "createPlaylist", &user, &format!("name=Mix&songId={}", private.id)).await?;
    assert_eq!(payload["status"], "failed", "{payload}");

    assert_eq!(owned_playlist_rows(&user).await?, 0);
    Ok(())
}

// tests/Feature/KoelPlus/Subsonic/UpdatePlaylistTest.php

#[laravel::test]
async fn collaborator_can_add_songs(app: Application) -> laravel::Result<()> {
    let app = &app;
    as_plus(app);
    let playlist = Playlist::factory().create().await?;
    let collaborator = User::factory().create().await?;
    add_collaborator(&playlist, &collaborator).await?;
    let songs = songs_owned(&collaborator, 2).await?;
    let song_params = ids(&songs).iter().map(|id| format!("songIdToAdd={id}")).collect::<Vec<_>>().join("&");

    let payload = get(
        app,
        "updatePlaylist",
        &collaborator,
        &format!("playlistId={}&{song_params}", playlist.id),
    )
    .await?;
    assert_ok(&payload);

    let mut expected = ids(&songs);
    let mut held = held_song_ids(&playlist).await?;
    expected.sort();
    held.sort();
    assert_eq!(held, expected);
    Ok(())
}

#[laravel::test]
async fn collaborator_can_remove_songs(app: Application) -> laravel::Result<()> {
    let app = &app;
    as_plus(app);
    let playlist = Playlist::factory().create().await?;
    let collaborator = User::factory().create().await?;
    add_collaborator(&playlist, &collaborator).await?;
    let songs = songs_owned(&collaborator, 3).await?;
    playlist_service::add_playables(&playlist, &ids(&songs), &collaborator).await?;

    let payload = get(
        app,
        "updatePlaylist",
        &collaborator,
        &format!("playlistId={}&songIndexToRemove=1", playlist.id),
    )
    .await?;
    assert_ok(&payload);

    let remaining = held_song_ids(&playlist).await?;
    assert_eq!(remaining.len(), 2);
    assert!(!remaining.contains(&songs[1].id.to_string()));
    Ok(())
}

#[laravel::test]
async fn remove_by_the_position_the_collaborator_sees(app: Application) -> laravel::Result<()> {
    let app = &app;
    as_plus(app);
    let playlist = Playlist::factory().create().await?;
    let owner = playlist_service::owner_of(&playlist).await?;
    let hidden_song = create!(Song::factory().private() { owner_id: owner.id }).await?;
    playlist_service::add_playables(&playlist, &[hidden_song.id.to_string()], &owner).await?;
    let collaborator = User::factory().create().await?;
    add_collaborator(&playlist, &collaborator).await?;
    let visible_song = create!(Song::factory() { owner_id: collaborator.id }).await?;
    playlist_service::add_playables(&playlist, &[visible_song.id.to_string()], &collaborator).await?;

    get(
        app,
        "updatePlaylist",
        &collaborator,
        &format!("playlistId={}&songIndexToRemove=0", playlist.id),
    )
    .await?;

    let remaining = held_song_ids(&playlist).await?;
    assert_eq!(remaining, [hidden_song.id.to_string()]);
    Ok(())
}

#[laravel::test]
async fn collaborator_cannot_rename_playlist(app: Application) -> laravel::Result<()> {
    let app = &app;
    as_plus(app);
    let playlist = Playlist::factory().create().await?;
    let mut owned = Playlist::find(playlist.id.clone()).await?.expect("the playlist");
    playlist_service::patch_details(
        &mut owned,
        PlaylistDetails {
            name: Some("Original".into()),
            description: None,
        },
    )
    .await?;
    let collaborator = User::factory().create().await?;
    add_collaborator(&playlist, &collaborator).await?;

    let payload = get(
        app,
        "updatePlaylist",
        &collaborator,
        &format!("playlistId={}&name=Hijacked", playlist.id),
    )
    .await?;
    assert_error(&payload, 50);

    let playlist = Playlist::find(playlist.id.clone()).await?.expect("the playlist");
    assert_eq!(playlist.name, "Original");
    Ok(())
}
