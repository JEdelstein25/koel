//! Port of tests/Feature/PlaylistTest.php, tests/Feature/KoelPlus/PlaylistTest.php and the create,
//! update and delete parts of tests/Integration/Services/Playlist/PlaylistServiceTest.php, plus
//! the form requests' PHP-shaped 422s.

use std::sync::Arc;

use app::enums::Edition;
use app::models::{JsonText, Playlist, PlaylistFolder, PlaylistRole, PlaylistUser, SmartPlaylistRuleGroup, Song, User};
use app::services::license::LicenseStatus;
use app::services::playlist_folder_service::get_folder_for_playlist;
use app::services::playlist_service::{
    self as service, PlaylistCreateData, PlaylistDetails, PlaylistUpdateData,
};
use app::services::token_manager;
use laravel::db::{self, col};
use laravel::model::create;
use laravel::storage;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// `PlaylistResource::JSON_STRUCTURE`.
const JSON_STRUCTURE: [&str; 9] = [
    "type",
    "id",
    "name",
    "description",
    "folder_id",
    "user_id",
    "is_smart",
    "rules",
    "created_at",
];

/// tests/Helpers.php's `minimal_base64_encoded_image()`: an 8×8 PNG.
const MINIMAL_IMAGE: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAgAAAAIAQMAAAD+wSzIAAAABlBMVEX///+/v7+jQ3Y5AAAADklEQVQI12P4AIX8EAgALgAD/aNpbtEAAAAASUVORK5CYII";

async fn send(app: &Application, method: &str, path: &str, body: Value, user: &User) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    let request = match method {
        "GET" => app.get(path),
        "POST" => app.post(path),
        "PUT" => app.put(path),
        "DELETE" => app.delete(path),
        _ => unreachable!(),
    };
    Ok(request.token(token).json(body).await)
}

fn structure() -> Value {
    let mut fields: Vec<Value> = JSON_STRUCTURE.iter().map(|field| json!(field)).collect();
    fields.push(json!({ "permissions": ["edit", "delete"] }));
    Value::Array(fields)
}

fn rules(value: &str) -> Vec<SmartPlaylistRuleGroup> {
    SmartPlaylistRuleGroup::many_from_payload(&json!([{
        "id": "45368b8f-fec8-4b72-b826-6b295af0da65",
        "rules": [{
            "id": "8cfa8700-fbc0-4078-b175-af31c20a3582",
            "model": "title",
            "operator": "is",
            "value": [value],
        }],
    }]))
    .unwrap()
}

async fn owner_of(playlist: &Playlist) -> laravel::Result<User> {
    service::owner_of(playlist).await
}

/// The latest playlist the user owns.
async fn latest_owned_by(user: &User) -> laravel::Result<Playlist> {
    let id: String = db::table("playlist_user")
        .filter(col("user_id").eq(user.id))
        .filter(col("role").eq("owner"))
        .order_by(col("id").desc())
        .value("playlist_id")
        .await?
        .expect("a playlist");
    Ok(Playlist::find(app::models::UuidKey::new(id)).await?.expect("the playlist"))
}

async fn song_ids_in(playlist: &Playlist) -> laravel::Result<Vec<(String, i64)>> {
    db::table("playlist_song")
        .select(["song_id", "position"])
        .filter(col("playlist_id").eq(playlist.id.to_string()))
        .order_by("position")
        .get()
        .await
}

async fn folder_of(user: &User, name: &str) -> laravel::Result<PlaylistFolder> {
    create!(PlaylistFolder::factory() { user_id: user.id, name: name }).await
}

async fn fresh(playlist: &Playlist) -> laravel::Result<Option<Playlist>> {
    Playlist::find(playlist.id.clone()).await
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

fn as_plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

// tests/Feature/PlaylistTest.php

#[laravel::test]
async fn listing(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    for _ in 0..3 {
        Playlist::factory().owned_by(&user).create().await?;
    }
    Playlist::factory().create().await?;

    send(&app, "GET", "/api/playlists", json!({}), &user)
        .await?
        .assert_ok()
        .assert_json_structure(json!({ "*": structure() }))
        .assert_json_count(3)
        .assert_json_path("0.permissions.edit", true)
        .assert_json_path("0.permissions.delete", true)
        .assert_json_path("0.user_id", user.public_id.as_deref())
        .assert_json_path("0.is_collaborative", false);

    Ok(())
}

#[laravel::test]
async fn creating_playlist(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images")?;
    let user = User::factory().create().await?;
    let songs = Song::factory().count(2).create().await?;
    let ids: Vec<&str> = songs.iter().map(|song| song.id.as_str()).collect();

    let body = json!({
        "name": "Foo Bar",
        "description": "Foo Bar Description",
        "songs": ids,
        "rules": [],
        "cover": MINIMAL_IMAGE,
    });
    let response = send(&app, "POST", "/api/playlists", body, &user).await?;
    response
        .assert_status(201)
        .assert_json_structure(structure())
        .assert_json_path("is_smart", false)
        .assert_json_path("rules", Value::Null)
        .assert_json_path("folder_id", Value::Null);

    let playlist = latest_owned_by(&user).await?;
    assert_eq!(playlist.name, "Foo Bar");
    assert_eq!(playlist.description, "Foo Bar Description");
    assert!(playlist.owned_by(&user).await?);
    assert_eq!(get_folder_for_playlist(&playlist, None).await?.map(|folder| folder.id), None);
    let positions = song_ids_in(&playlist).await?;
    assert_eq!(
        positions,
        vec![(ids[0].to_owned(), 1), (ids[1].to_owned(), 2)]
    );
    let cover = playlist.cover.clone().expect("a cover");
    disk.assert_exists(&cover).await;
    let json: Value = response.json();
    assert!(json["cover"].as_str().unwrap().ends_with(&cover));

    Ok(())
}

#[laravel::test]
async fn creating_playlist_with_new_folder_name(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let body = json!({
        "name": "My Playlist",
        "description": "",
        "songs": [],
        "rules": [],
        "folder_name": "Brand New Folder",
    });

    let response = send(&app, "POST", "/api/playlists", body, &user).await?;
    response.assert_status(201).assert_json_structure(structure());

    let playlist = latest_owned_by(&user).await?;
    assert_eq!(playlist.name, "My Playlist");
    let folder = get_folder_for_playlist(&playlist, None).await?.expect("a folder");
    assert_eq!((folder.name.as_str(), folder.user_id), ("Brand New Folder", user.id));
    response.assert_json_path("folder_id", folder.id.as_str());

    Ok(())
}

#[laravel::test]
async fn updating_playlist_with_new_folder_name(app: Application) -> laravel::Result<()> {
    let playlist = Playlist::factory().create().await?;
    let owner = owner_of(&playlist).await?;
    let body = json!({ "name": "Updated", "description": "", "folder_name": "New Folder" });

    send(&app, "PUT", &format!("/api/playlists/{}", playlist.id), body, &owner)
        .await?
        .assert_ok()
        .assert_json_structure(structure());

    let folder = get_folder_for_playlist(&playlist, None).await?.expect("a folder");
    assert_eq!(folder.name, "New Folder");

    Ok(())
}

#[laravel::test]
async fn creating_playlist_with_both_folder_id_and_folder_name_fails(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let folder = folder_of(&user, "Existing").await?;
    let body = json!({
        "name": "My Playlist",
        "description": "",
        "songs": [],
        "rules": [],
        "folder_id": folder.id.as_str(),
        "folder_name": "New Folder",
    });

    send(&app, "POST", "/api/playlists", body, &user)
        .await?
        .assert_unprocessable()
        .assert_json_path(
            "errors",
            json!({
                "folder_id": ["The folder id field prohibits folder name from being present."],
                "folder_name": ["The folder name field prohibits folder id from being present."],
            }),
        );

    Ok(())
}

#[laravel::test]
async fn updating_playlist_with_both_folder_id_and_folder_name_fails(app: Application) -> laravel::Result<()> {
    let playlist = Playlist::factory().create().await?;
    let owner = owner_of(&playlist).await?;
    let folder = folder_of(&owner, "Existing").await?;
    let body = json!({
        "name": "Updated",
        "description": "",
        "folder_id": folder.id.as_str(),
        "folder_name": "New Folder",
    });

    send(&app, "PUT", &format!("/api/playlists/{}", playlist.id), body, &owner)
        .await?
        .assert_unprocessable();

    Ok(())
}

#[laravel::test]
async fn updating_playlist_moves_it_between_folders(app: Application) -> laravel::Result<()> {
    let playlist = Playlist::factory().create().await?;
    let owner = owner_of(&playlist).await?;
    let folder_a = folder_of(&owner, "A").await?;
    let folder_b = folder_of(&owner, "B").await?;
    playlist.folders().attach(&folder_a).await?;
    // Another user's folder holding it stays as it is.
    let other = User::factory().create().await?;
    let other_folder = folder_of(&other, "Theirs").await?;
    playlist.folders().attach(&other_folder).await?;

    let body = json!({ "name": playlist.name, "description": "", "folder_id": folder_b.id.as_str() });
    send(&app, "PUT", &format!("/api/playlists/{}", playlist.id), body, &owner)
        .await?
        .assert_ok()
        .assert_json_path("folder_id", folder_b.id.as_str());

    let folder = get_folder_for_playlist(&playlist, None).await?.expect("a folder");
    assert_eq!(folder.id, folder_b.id);
    let folder_ids: Vec<String> = db::table("playlist_playlist_folder")
        .filter(col("playlist_id").eq(playlist.id.to_string()))
        .order_by("folder_id")
        .pluck("folder_id")
        .await?;
    let mut expected = vec![folder_b.id.to_string(), other_folder.id.to_string()];
    expected.sort();
    assert_eq!(folder_ids, expected);

    Ok(())
}

#[laravel::test]
async fn updating_playlist_with_null_folder_id_removes_from_folder(app: Application) -> laravel::Result<()> {
    let playlist = Playlist::factory().create().await?;
    let owner = owner_of(&playlist).await?;
    let folder = folder_of(&owner, "A").await?;
    playlist.folders().attach(&folder).await?;

    let body = json!({ "name": playlist.name, "description": "", "folder_id": null });
    send(&app, "PUT", &format!("/api/playlists/{}", playlist.id), body, &owner)
        .await?
        .assert_ok()
        .assert_json_path("folder_id", Value::Null);

    assert!(get_folder_for_playlist(&playlist, None).await?.is_none());

    Ok(())
}

#[laravel::test]
async fn create_playlist_without_cover_or_description(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let body = json!({ "name": "Foo Bar", "description": "", "songs": [], "rules": [] });

    send(&app, "POST", "/api/playlists", body, &user)
        .await?
        .assert_status(201)
        .assert_json_path("cover", Value::Null);

    let playlist = latest_owned_by(&user).await?;
    assert_eq!((playlist.name.as_str(), playlist.description.as_str()), ("Foo Bar", ""));
    assert_eq!(playlist.cover, None);

    Ok(())
}

#[laravel::test]
async fn creating_smart_playlist(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images")?;
    let user = User::factory().create().await?;
    let rule = json!({
        "id": "8cfa8700-fbc0-4078-b175-af31c20a3582",
        "model": "artist.name",
        "operator": "is",
        "value": ["Bob Dylan"],
    });
    let body = json!({
        "name": "Smart Foo Bar",
        "description": "Smart Foo Bar Description",
        "rules": [{ "id": "2a4548cd-c67f-44d4-8fec-34ff75c8a026", "rules": [rule] }],
        "cover": MINIMAL_IMAGE,
    });

    send(&app, "POST", "/api/playlists", body, &user)
        .await?
        .assert_status(201)
        .assert_json_path("is_smart", true)
        .assert_json_path("rules.0.rules.0", rule.clone());

    let playlist = latest_owned_by(&user).await?;
    assert_eq!(playlist.name, "Smart Foo Bar");
    assert!(playlist.is_smart());
    let groups = playlist.rules.clone().into_inner().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(serde_json::to_value(&groups[0].rules[0])?, rule);
    assert!(playlist.cover.is_some());

    Ok(())
}

#[laravel::test]
async fn creating_smart_playlist_fails_if_songs_provided(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = Song::factory().count(2).create().await?;
    let body = json!({
        "name": "Smart Foo Bar",
        "rules": [{
            "id": "2a4548cd-c67f-44d4-8fec-34ff75c8a026",
            "rules": [{ "model": "artist.name", "operator": "is", "value": ["Bob Dylan"] }],
        }],
        "songs": songs.iter().map(|song| song.id.as_str()).collect::<Vec<_>>(),
    });

    send(&app, "POST", "/api/playlists", body, &user)
        .await?
        .assert_unprocessable()
        .assert_json_path("errors.songs", json!(["A playlist cannot have both songs and rules"]));
    assert_eq!(Playlist::query().count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn creating_playlist_with_non_existent_songs_fails(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let body = json!({ "name": "Foo Bar", "rules": [], "songs": ["foo"] });

    send(&app, "POST", "/api/playlists", body, &user)
        .await?
        .assert_unprocessable()
        .assert_json_path(
            "errors.songs",
            json!(["Not all songs or episodes exist in the database or are accessible by the user."]),
        );

    Ok(())
}

#[laravel::test]
async fn creating_playlist_reports_every_invalid_field(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let body = json!({
        "songs": "nope",
        "description": 5,
        "rules": "nope",
        "folder_id": "9b1e2c3d-0000-4000-8000-0000000000ff",
        "cover": "!",
    });

    send(&app, "POST", "/api/playlists", body, &user)
        .await?
        .assert_unprocessable()
        .assert_json_path(
            "errors",
            json!({
                "name": ["The name field is required."],
                "songs": [
                    "The songs must be an array.",
                    "Not all songs or episodes exist in the database or are accessible by the user.",
                ],
                "description": ["The description must be a string."],
                "rules": ["The rules must be an array.", "Invalid smart playlist rules"],
                "folder_id": ["The selected folder id is invalid."],
                "cover": ["Invalid image for cover"],
            }),
        );

    Ok(())
}

#[laravel::test]
async fn update_keeping_cover_intact(app: Application) -> laravel::Result<()> {
    let playlist = create!(Playlist::factory() { cover: Some("neat-cover.webp".to_owned()) }).await?;
    let owner = owner_of(&playlist).await?;

    let body = json!({ "name": "Bar", "description": "Bar Description" });
    send(&app, "PUT", &format!("/api/playlists/{}", playlist.id), body, &owner)
        .await?
        .assert_ok()
        .assert_json_structure(structure());

    let playlist = fresh(&playlist).await?.unwrap();
    assert_eq!(playlist.name, "Bar");
    assert_eq!(playlist.description, "Bar Description");
    assert_eq!(playlist.cover.as_deref(), Some("neat-cover.webp"));

    Ok(())
}

#[laravel::test]
async fn update_replacing_cover(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images")?;
    disk.put("neat-cover.webp", "dummy").await?;
    let playlist = create!(Playlist::factory() { cover: Some("neat-cover.webp".to_owned()) }).await?;
    let owner = owner_of(&playlist).await?;

    let body = json!({ "name": "Bar", "description": "Bar Description", "cover": MINIMAL_IMAGE });
    send(&app, "PUT", &format!("/api/playlists/{}", playlist.id), body, &owner)
        .await?
        .assert_ok();

    let cover = fresh(&playlist).await?.unwrap().cover.unwrap();
    assert_ne!(cover, "neat-cover.webp");
    disk.assert_exists(&cover).await;
    disk.assert_missing("neat-cover.webp").await;

    Ok(())
}

#[laravel::test]
async fn update_removing_cover(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images")?;
    disk.put("neat-cover.webp", "dummy").await?;
    let playlist = create!(Playlist::factory() { cover: Some("neat-cover.webp".to_owned()) }).await?;
    let owner = owner_of(&playlist).await?;

    let body = json!({ "name": "Bar", "description": "Bar Description", "cover": "" });
    send(&app, "PUT", &format!("/api/playlists/{}", playlist.id), body, &owner)
        .await?
        .assert_ok()
        .assert_json_path("cover", Value::Null);

    assert_eq!(fresh(&playlist).await?.unwrap().cover.as_deref(), Some(""));
    disk.assert_missing("neat-cover.webp").await;

    Ok(())
}

#[laravel::test]
async fn update_without_description(app: Application) -> laravel::Result<()> {
    let playlist = create!(Playlist::factory() { name: "Foo", description: "Bar Description" }).await?;
    let owner = owner_of(&playlist).await?;

    let body = json!({ "name": "Bar", "description": "" });
    send(&app, "PUT", &format!("/api/playlists/{}", playlist.id), body, &owner)
        .await?
        .assert_ok();

    let playlist = fresh(&playlist).await?.unwrap();
    assert_eq!((playlist.name.as_str(), playlist.description.as_str()), ("Bar", ""));

    Ok(())
}

#[laravel::test]
async fn non_owner_cannot_update_playlist(app: Application) -> laravel::Result<()> {
    let playlist = create!(Playlist::factory() { name: "Foo" }).await?;
    let stranger = User::factory().create().await?;

    let body = json!({ "name": "Qux", "description": "Qux Description" });
    send(&app, "PUT", &format!("/api/playlists/{}", playlist.id), body, &stranger)
        .await?
        .assert_forbidden();

    assert_eq!(fresh(&playlist).await?.unwrap().name, "Foo");

    Ok(())
}

#[laravel::test]
async fn updating_an_unknown_playlist_is_not_found(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    send(&app, "PUT", "/api/playlists/nope", json!({ "name": "x" }), &user)
        .await?
        .assert_not_found()
        .assert_json_path("message", "No query results for model [App\\Models\\Playlist] nope");

    Ok(())
}

#[laravel::test]
async fn delete_playlist(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images")?;
    disk.put("neat-cover.webp", "dummy").await?;
    let playlist = create!(Playlist::factory() { cover: Some("neat-cover.webp".to_owned()) }).await?;
    let owner = owner_of(&playlist).await?;

    send(&app, "DELETE", &format!("/api/playlists/{}", playlist.id), json!({}), &owner)
        .await?
        .assert_no_content();

    assert!(fresh(&playlist).await?.is_none());
    disk.assert_missing("neat-cover.webp").await;

    Ok(())
}

#[laravel::test]
async fn non_owner_cannot_delete_playlist(app: Application) -> laravel::Result<()> {
    let playlist = Playlist::factory().create().await?;
    let stranger = User::factory().create().await?;

    send(&app, "DELETE", &format!("/api/playlists/{}", playlist.id), json!({}), &stranger)
        .await?
        .assert_forbidden();

    assert!(fresh(&playlist).await?.is_some());

    Ok(())
}

// tests/Feature/KoelPlus/PlaylistTest.php

#[laravel::test]
async fn collaborator_cannot_update_playlist(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let playlist = Playlist::factory().create().await?;
    let collaborator = User::factory().create().await?;
    add_collaborator(&playlist, &collaborator).await?;

    let body = json!({ "name": "Nope", "description": "Nopey Nope" });
    send(&app, "PUT", &format!("/api/playlists/{}", playlist.id), body, &collaborator)
        .await?
        .assert_forbidden();

    Ok(())
}

#[laravel::test]
async fn listing_denies_edit_and_delete_permissions_for_collaborator(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let playlist = Playlist::factory().create().await?;
    let owner = owner_of(&playlist).await?;
    let collaborator = User::factory().create().await?;
    add_collaborator(&playlist, &collaborator).await?;

    send(&app, "GET", "/api/playlists", json!({}), &collaborator)
        .await?
        .assert_json_count(1)
        .assert_json_path("0.permissions.edit", false)
        .assert_json_path("0.permissions.delete", false)
        .assert_json_path("0.owner_id", owner.public_id.as_deref())
        .assert_json_path("0.is_collaborative", true);

    Ok(())
}

#[laravel::test]
async fn community_lists_only_owned_playlists(app: Application) -> laravel::Result<()> {
    let playlist = Playlist::factory().create().await?;
    let collaborator = User::factory().create().await?;
    add_collaborator(&playlist, &collaborator).await?;

    send(&app, "GET", "/api/playlists", json!({}), &collaborator)
        .await?
        .assert_json_count(0);
    send(&app, "GET", "/api/playlists", json!({}), &owner_of(&playlist).await?)
        .await?
        .assert_json_path("0.is_collaborative", false);

    Ok(())
}

#[laravel::test]
async fn listing_shared_playlist_once_with_collaborators_own_folder(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let playlist = Playlist::factory().create().await?;
    let owner = owner_of(&playlist).await?;
    let collaborator = User::factory().create().await?;
    add_collaborator(&playlist, &collaborator).await?;
    let owner_folder = folder_of(&owner, "Owner's").await?;
    owner_folder.playlists().attach(&playlist).await?;
    let collaborator_folder = folder_of(&collaborator, "Collaborator's").await?;
    collaborator_folder.playlists().attach(&playlist).await?;

    send(&app, "GET", "/api/playlists", json!({}), &collaborator)
        .await?
        .assert_json_count(1)
        .assert_json_path("0.folder_id", collaborator_folder.id.as_str());

    Ok(())
}

// tests/Integration/Services/Playlist/PlaylistServiceTest.php

#[laravel::test]
async fn service_creates_a_playlist(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images")?;
    let user = User::factory().create().await?;
    let data = PlaylistCreateData {
        name: "foo".into(),
        description: "bar".into(),
        cover: Some(MINIMAL_IMAGE.into()),
        ..PlaylistCreateData::default()
    };

    let playlist = service::create_playlist(data, &user).await?;

    assert_eq!((playlist.name.as_str(), playlist.description.as_str()), ("foo", "bar"));
    assert_eq!(owner_of(&playlist).await?.id, user.id);
    assert!(!playlist.is_smart());
    assert!(playlist.cover.is_some());

    Ok(())
}

#[laravel::test]
async fn service_creates_a_playlist_with_songs_without_cover(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = Song::factory().count(2).create().await?;
    let data = PlaylistCreateData {
        name: "foo".into(),
        playable_ids: songs.iter().map(|song| song.id.to_string()).collect(),
        ..PlaylistCreateData::default()
    };

    let playlist = service::create_playlist(data, &user).await?;

    assert_eq!(playlist.cover, None);
    let mut ids: Vec<String> = song_ids_in(&playlist).await?.into_iter().map(|(id, _)| id).collect();
    ids.sort();
    let mut expected: Vec<String> = songs.iter().map(|song| song.id.to_string()).collect();
    expected.sort();
    assert_eq!(ids, expected);

    Ok(())
}

#[laravel::test]
async fn service_adds_a_song_given_twice_once_at_its_last_position(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let [a, b] = <[Song; 2]>::try_from(Song::factory().count(2).create().await?).unwrap();
    let data = PlaylistCreateData {
        name: "foo".into(),
        playable_ids: vec![a.id.to_string(), b.id.to_string(), a.id.to_string()],
        ..PlaylistCreateData::default()
    };

    let playlist = service::create_playlist(data, &user).await?;

    assert_eq!(
        song_ids_in(&playlist).await?,
        vec![(b.id.to_string(), 2), (a.id.to_string(), 3)]
    );

    Ok(())
}

#[laravel::test]
async fn service_creates_a_smart_playlist(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let data = PlaylistCreateData {
        name: "foo".into(),
        rule_groups: Some(rules("foo")),
        ..PlaylistCreateData::default()
    };

    let playlist = service::create_playlist(data, &user).await?;

    assert!(playlist.is_smart());
    let stored: Option<String> = db::table("playlists")
        .filter(col("id").eq(playlist.id.to_string()))
        .value("rules")
        .await?;
    assert_eq!(
        stored.as_deref(),
        Some(
            r#"[{"id":"45368b8f-fec8-4b72-b826-6b295af0da65","rules":[{"id":"8cfa8700-fbc0-4078-b175-af31c20a3582","model":"title","operator":"is","value":["foo"]}]}]"#
        )
    );

    Ok(())
}

#[laravel::test]
async fn service_creates_a_playlist_in_a_folder(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let folder = folder_of(&user, "Folder").await?;
    let data = PlaylistCreateData {
        name: "foo".into(),
        folder_id: Some(folder.id.to_string()),
        ..PlaylistCreateData::default()
    };

    let playlist = service::create_playlist(data, &user).await?;

    assert_eq!(
        get_folder_for_playlist(&playlist, None).await?.map(|folder| folder.id),
        Some(folder.id)
    );

    Ok(())
}

#[laravel::test]
async fn service_updates_a_simple_playlist(_app: Application) -> laravel::Result<()> {
    let mut playlist = create!(Playlist::factory() { name: "foo" }).await?;

    let data = PlaylistUpdateData {
        name: "bar".into(),
        description: "baz".into(),
        ..PlaylistUpdateData::default()
    };
    service::update_playlist(&mut playlist, data).await?;

    let playlist = fresh(&playlist).await?.unwrap();
    assert_eq!((playlist.name.as_str(), playlist.description.as_str()), ("bar", "baz"));

    Ok(())
}

#[laravel::test]
async fn service_updates_a_smart_playlist(_app: Application) -> laravel::Result<()> {
    let mut playlist = create!(Playlist::factory() { name: "foo", rules: JsonText(Some(rules("foo"))) }).await?;

    let data = PlaylistUpdateData {
        name: "bar".into(),
        description: "baz".into(),
        rule_groups: Some(rules("bar")),
        ..PlaylistUpdateData::default()
    };
    service::update_playlist(&mut playlist, data).await?;

    let playlist = fresh(&playlist).await?.unwrap();
    assert_eq!((playlist.name.as_str(), playlist.description.as_str()), ("bar", "baz"));
    assert!(playlist.is_smart());
    let groups = playlist.rules.clone().into_inner().unwrap();
    assert_eq!(groups[0].rules[0].value, vec![json!("bar")]);

    Ok(())
}

#[laravel::test]
async fn service_patches_only_the_given_details(_app: Application) -> laravel::Result<()> {
    let mut playlist = create!(Playlist::factory() { name: "Original", description: "Keep me" }).await?;

    service::patch_details(
        &mut playlist,
        PlaylistDetails {
            name: Some("Renamed".into()),
            ..PlaylistDetails::default()
        },
    )
    .await?;

    let playlist = fresh(&playlist).await?.unwrap();
    assert_eq!((playlist.name.as_str(), playlist.description.as_str()), ("Renamed", "Keep me"));

    Ok(())
}

#[laravel::test]
async fn service_deletes_the_playlists_a_user_owns(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let owned = Playlist::factory().owned_by(&user).create().await?;
    let collaborated = Playlist::factory().create().await?;
    add_collaborator(&collaborated, &user).await?;

    service::delete_playlists_by_user(&user).await?;

    assert!(fresh(&owned).await?.is_none());
    assert!(fresh(&collaborated).await?.is_some());

    Ok(())
}
