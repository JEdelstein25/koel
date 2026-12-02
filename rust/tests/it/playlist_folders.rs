//! Port of tests/Feature/PlaylistFolderTest.php, tests/Feature/KoelPlus/PlaylistFolderTest.php and
//! tests/Unit/Services/Playlist/PlaylistFolderServiceTest.php, plus the form requests' PHP-shaped
//! 422s.

use std::sync::Arc;

use app::enums::Edition;
use app::models::{Playlist, PlaylistFolder, PlaylistRole, PlaylistUser, User, UuidKey};
use app::services::license::LicenseStatus;
use app::services::playlist_folder_service::{self as service, FolderChanges};
use app::services::token_manager;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const JSON_STRUCTURE: [&str; 6] = ["type", "id", "name", "parent_id", "user_id", "created_at"];

async fn send(app: &Application, method: &str, path: &str, body: Value, user: &User) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    let request = match method {
        "GET" => app.get(path),
        "POST" => app.post(path),
        "PATCH" => app.patch(path),
        "DELETE" => app.delete(path),
        _ => unreachable!(),
    };
    Ok(request.token(token).json(body).await)
}

async fn folder_of(user: &User) -> laravel::Result<PlaylistFolder> {
    create!(PlaylistFolder::factory() { user_id: user.id }).await
}

async fn subfolder_of(parent: &PlaylistFolder) -> laravel::Result<PlaylistFolder> {
    create!(PlaylistFolder::factory() { user_id: parent.user_id, parent: parent }).await
}

async fn fresh(folder: &PlaylistFolder) -> laravel::Result<Option<PlaylistFolder>> {
    PlaylistFolder::find(folder.id.clone()).await
}

async fn owner_of(playlist: &Playlist) -> laravel::Result<User> {
    let row = PlaylistUser::query()
        .filter(PlaylistUser::playlist_id.eq(playlist.id.clone()))
        .filter(PlaylistUser::role.eq(PlaylistRole::Owner))
        .first()
        .await?
        .expect("an owner");
    Ok(User::find(row.user_id).await?.expect("the owner"))
}

async fn folder_for(playlist: &Playlist, user: Option<&User>) -> laravel::Result<Option<UuidKey>> {
    Ok(service::get_folder_for_playlist(playlist, user)
        .await?
        .map(|folder| folder.id))
}

async fn names_owned_by(user: &User) -> laravel::Result<Vec<String>> {
    Ok(app::repositories::playlist_folders::get_all_owned_by(user.id)
        .await?
        .into_iter()
        .map(|folder| folder.name)
        .collect())
}

// tests/Feature/PlaylistFolderTest.php

#[laravel::test]
async fn listing(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    folder_of(&user).await?;
    folder_of(&user).await?;
    folder_of(&User::factory().create().await?).await?;

    send(&app, "GET", "/api/playlist-folders", json!({}), &user)
        .await?
        .assert_ok()
        .assert_json_structure(json!({ "*": JSON_STRUCTURE }))
        .assert_json_count(2);

    Ok(())
}

#[laravel::test]
async fn create(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    send(&app, "POST", "/api/playlist-folders", json!({ "name": "Classical" }), &user)
        .await?
        .assert_status(201)
        .assert_json_structure(json!(JSON_STRUCTURE))
        .assert_json_path("type", "playlist-folders")
        .assert_json_path("name", "Classical")
        .assert_json_path("parent_id", Value::Null)
        .assert_json_path("user_id", user.id);

    let [folder] = app::repositories::playlist_folders::get_all_owned_by(user.id)
        .await?
        .try_into()
        .unwrap();
    assert_eq!((folder.name.as_str(), folder.parent_id), ("Classical", None));

    Ok(())
}

#[laravel::test]
async fn creating_under_a_missing_parent_is_not_allowed(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let body = json!({ "name": "Classical", "parent_id": laravel::str::uuid().to_string() });

    send(&app, "POST", "/api/playlist-folders", body, &user)
        .await?
        .assert_unprocessable()
        .assert_json_path("errors.parent_id", json!(["The selected parent id is invalid."]));
    assert!(names_owned_by(&user).await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn create_nested_folder(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let parent = folder_of(&user).await?;

    let body = json!({ "name": "Live Sets", "parent_id": parent.id.as_str() });
    send(&app, "POST", "/api/playlist-folders", body, &user)
        .await?
        .assert_status(201)
        .assert_json_path("name", "Live Sets")
        .assert_json_path("parent_id", parent.id.as_str());

    let created = app::repositories::playlist_folders::get_all_owned_by(user.id)
        .await?
        .into_iter()
        .find(|folder| folder.name == "Live Sets")
        .expect("the new folder");
    assert_eq!(created.parent_id, Some(parent.id));

    Ok(())
}

#[laravel::test]
async fn creating_under_another_users_folder_is_not_allowed(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let parent = folder_of(&User::factory().create().await?).await?;

    let body = json!({ "name": "Live Sets", "parent_id": parent.id.as_str() });
    send(&app, "POST", "/api/playlist-folders", body, &user)
        .await?
        .assert_unprocessable()
        .assert_json_path("errors.parent_id", json!(["The selected parent id is invalid."]));
    assert!(names_owned_by(&user).await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn update(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let parent = folder_of(&user).await?;
    let folder = create!(PlaylistFolder::factory() { user_id: user.id, parent: &parent, name: "Metal" }).await?;

    send(&app, "PATCH", &format!("/api/playlist-folders/{}", folder.id), json!({ "name": "Classical" }), &user)
        .await?
        .assert_ok()
        .assert_json_structure(json!(JSON_STRUCTURE))
        .assert_json_path("name", "Classical")
        .assert_json_path("parent_id", parent.id.as_str());

    let updated = fresh(&folder).await?.unwrap();
    assert_eq!((updated.name.as_str(), updated.parent_id), ("Classical", Some(parent.id)));

    Ok(())
}

#[laravel::test]
async fn move_between_parents(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let parent = folder_of(&user).await?;
    let new_parent = folder_of(&user).await?;
    let folder = subfolder_of(&parent).await?;

    let body = json!({ "parent_id": new_parent.id.as_str() });
    send(&app, "PATCH", &format!("/api/playlist-folders/{}", folder.id), body, &user)
        .await?
        .assert_ok()
        .assert_json_path("parent_id", new_parent.id.as_str());

    let moved = fresh(&folder).await?.unwrap();
    assert_eq!((moved.parent_id, moved.name), (Some(new_parent.id), folder.name));

    Ok(())
}

#[laravel::test]
async fn move_to_root(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let parent = folder_of(&user).await?;
    let folder = subfolder_of(&parent).await?;

    send(&app, "PATCH", &format!("/api/playlist-folders/{}", folder.id), json!({ "parent_id": null }), &user)
        .await?
        .assert_ok()
        .assert_json_path("parent_id", Value::Null);
    assert_eq!(fresh(&folder).await?.unwrap().parent_id, None);

    Ok(())
}

#[laravel::test]
async fn moving_under_another_users_folder_is_not_allowed(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let folder = folder_of(&user).await?;
    let parent = folder_of(&User::factory().create().await?).await?;

    let body = json!({ "parent_id": parent.id.as_str() });
    send(&app, "PATCH", &format!("/api/playlist-folders/{}", folder.id), body, &user)
        .await?
        .assert_unprocessable()
        .assert_json_path("errors.parent_id", json!(["The selected parent id is invalid."]));
    assert_eq!(fresh(&folder).await?.unwrap().parent_id, None);

    Ok(())
}

#[laravel::test]
async fn moving_under_itself_or_a_descendant_is_not_allowed(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let folder = folder_of(&user).await?;
    let child = subfolder_of(&folder).await?;
    let grandchild = subfolder_of(&child).await?;

    for target in [&folder, &grandchild] {
        let body = json!({ "name": "Renamed", "parent_id": target.id.as_str() });
        send(&app, "PATCH", &format!("/api/playlist-folders/{}", folder.id), body, &user)
            .await?
            .assert_unprocessable()
            .assert_json_path(
                "errors.parent_id",
                json!(["A playlist folder cannot be moved into itself or one of its descendants."]),
            );
    }
    let unchanged = fresh(&folder).await?.unwrap();
    assert_eq!((unchanged.parent_id, unchanged.name), (None, folder.name));

    Ok(())
}

#[laravel::test]
async fn unauthorized_update(app: Application) -> laravel::Result<()> {
    let folder = create!(PlaylistFolder::factory() { name: "Metal" }).await?;
    let other = User::factory().admin().create().await?;

    send(&app, "PATCH", &format!("/api/playlist-folders/{}", folder.id), json!({ "name": "Classical" }), &other)
        .await?
        .assert_forbidden();
    assert_eq!(fresh(&folder).await?.unwrap().name, "Metal");

    // PHP validates before it authorizes.
    send(&app, "PATCH", &format!("/api/playlist-folders/{}", folder.id), json!({ "name": null }), &other)
        .await?
        .assert_unprocessable();

    Ok(())
}

#[laravel::test]
async fn destroy(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let folder = folder_of(&user).await?;
    let child = subfolder_of(&folder).await?;
    let grandchild = subfolder_of(&child).await?;
    let direct_playlist = Playlist::factory().owned_by(&user).create().await?;
    folder.playlists().attach(&direct_playlist).await?;
    let child_playlist = Playlist::factory().owned_by(&user).create().await?;
    child.playlists().attach(&child_playlist).await?;

    send(&app, "DELETE", &format!("/api/playlist-folders/{}", folder.id), json!({ "name": "Classical" }), &user)
        .await?
        .assert_no_content();

    assert!(fresh(&folder).await?.is_none());
    assert!(Playlist::find(direct_playlist.id.clone()).await?.is_some());
    assert!(Playlist::find(child_playlist.id.clone()).await?.is_some());
    assert_eq!(folder_for(&direct_playlist, None).await?, None);
    assert_eq!(folder_for(&child_playlist, None).await?, Some(child.id.clone()));
    assert_eq!(fresh(&child).await?.unwrap().parent_id, None);
    assert_eq!(fresh(&grandchild).await?.unwrap().parent_id, Some(child.id));

    Ok(())
}

#[laravel::test]
async fn non_authorized_delete(app: Application) -> laravel::Result<()> {
    let folder = PlaylistFolder::factory().create().await?;
    let other = User::factory().create().await?;

    send(&app, "DELETE", &format!("/api/playlist-folders/{}", folder.id), json!({}), &other)
        .await?
        .assert_forbidden();
    assert!(fresh(&folder).await?.is_some());

    Ok(())
}

#[laravel::test]
async fn unknown_folders_are_not_found(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    for (method, path) in [
        ("PATCH", "/api/playlist-folders/nope"),
        ("DELETE", "/api/playlist-folders/nope"),
        ("POST", "/api/playlist-folders/nope/playlists"),
        ("DELETE", "/api/playlist-folders/nope/playlists"),
    ] {
        send(&app, method, path, json!({ "name": "" }), &user)
            .await?
            .assert_not_found()
            .assert_json_path("message", "No query results for model [App\\Models\\PlaylistFolder] nope");
    }

    Ok(())
}

#[laravel::test]
async fn move_playlist_to_folder(app: Application) -> laravel::Result<()> {
    let playlist = Playlist::factory().create().await?;
    let owner = owner_of(&playlist).await?;
    let folder = folder_of(&owner).await?;
    assert_eq!(folder_for(&playlist, None).await?, None);

    let path = format!("/api/playlist-folders/{}/playlists", folder.id);
    send(&app, "POST", &path, json!({ "playlists": [playlist.id.as_str()] }), &owner)
        .await?
        .assert_no_content();
    assert_eq!(folder_for(&playlist, None).await?, Some(folder.id));

    Ok(())
}

#[laravel::test]
async fn unauthorized_moving_playlist_to_folder_is_not_allowed(app: Application) -> laravel::Result<()> {
    let playlist = Playlist::factory().create().await?;
    let folder = folder_of(&owner_of(&playlist).await?).await?;
    let other = User::factory().create().await?;

    let path = format!("/api/playlist-folders/{}/playlists", folder.id);
    send(&app, "POST", &path, json!({ "playlists": [playlist.id.as_str()] }), &other)
        .await?
        .assert_unprocessable()
        .assert_json_path("errors.playlists", json!(["Not all playlists belong to the user"]));
    assert_eq!(folder_for(&playlist, None).await?, None);

    Ok(())
}

#[laravel::test]
async fn move_playlist_to_root_level(app: Application) -> laravel::Result<()> {
    let playlist = Playlist::factory().create().await?;
    let owner = owner_of(&playlist).await?;
    let folder = folder_of(&owner).await?;
    folder.playlists().attach(&playlist).await?;
    assert_eq!(folder_for(&playlist, None).await?, Some(folder.id.clone()));

    let path = format!("/api/playlist-folders/{}/playlists", folder.id);
    send(&app, "DELETE", &path, json!({ "playlists": [playlist.id.as_str()] }), &owner)
        .await?
        .assert_no_content();
    assert_eq!(folder_for(&playlist, None).await?, None);

    Ok(())
}

#[laravel::test]
async fn unauthorized_moving_playlist_to_root_level_is_not_allowed(app: Application) -> laravel::Result<()> {
    let playlist = Playlist::factory().create().await?;
    let folder = folder_of(&owner_of(&playlist).await?).await?;
    folder.playlists().attach(&playlist).await?;
    let other = User::factory().create().await?;

    let path = format!("/api/playlist-folders/{}/playlists", folder.id);
    send(&app, "DELETE", &path, json!({ "playlists": [playlist.id.as_str()] }), &other)
        .await?
        .assert_unprocessable();
    assert_eq!(folder_for(&playlist, None).await?, Some(folder.id));

    Ok(())
}

#[laravel::test]
async fn a_non_owner_with_their_own_playlist_is_forbidden(app: Application) -> laravel::Result<()> {
    let folder = PlaylistFolder::factory().create().await?;
    let other = User::factory().admin().create().await?;
    let theirs = Playlist::factory().owned_by(&other).create().await?;

    let path = format!("/api/playlist-folders/{}/playlists", folder.id);
    send(&app, "POST", &path, json!({ "playlists": [theirs.id.as_str()] }), &other)
        .await?
        .assert_forbidden();
    assert_eq!(folder_for(&theirs, Some(&other)).await?, None);

    Ok(())
}

#[laravel::test]
async fn rejects_invalid_input_with_every_message_php_gives(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let folder = folder_of(&user).await?;
    let mine = Playlist::factory().owned_by(&user).create().await?;

    for (body, errors) in [
        (json!({}), json!({ "name": ["The name field is required."] })),
        (json!({ "name": "  " }), json!({ "name": ["The name field is required."] })),
        (
            json!({ "name": 123, "parent_id": "abc" }),
            json!({
                "name": ["The name must be a string."],
                "parent_id": ["The parent id field must be a valid UUID."],
            }),
        ),
        (
            json!({ "name": "x".repeat(192), "parent_id": 5 }),
            json!({
                "name": ["The name may not be greater than 191 characters."],
                "parent_id": ["The parent id field must be a valid UUID."],
            }),
        ),
    ] {
        send(&app, "POST", "/api/playlist-folders", body, &user)
            .await?
            .assert_unprocessable()
            .assert_exact_json(json!({ "message": first_message(&errors), "errors": errors }));
    }

    let path = format!("/api/playlist-folders/{}/playlists", folder.id);
    for (body, messages) in [
        (json!({}), json!(["The playlists field is required."])),
        (json!({ "playlists": [] }), json!(["The playlists field is required."])),
        (
            json!({ "playlists": "abc" }),
            json!(["The playlists must be an array.", "Not all playlists belong to the user"]),
        ),
        (json!({ "playlists": mine.id.as_str() }), json!(["The playlists must be an array."])),
        (json!({ "playlists": [mine.id.as_str(), 1] }), json!(["Not all playlists belong to the user"])),
    ] {
        send(&app, "POST", &path, body, &user)
            .await?
            .assert_unprocessable()
            .assert_json_path("errors.playlists", messages);
    }

    Ok(())
}

/// Laravel's summary message: the first error, with "(and N more errors)".
fn first_message(errors: &Value) -> String {
    let messages: Vec<&str> = errors
        .as_object()
        .unwrap()
        .values()
        .flat_map(|messages| messages.as_array().unwrap())
        .map(|message| message.as_str().unwrap())
        .collect();
    match messages.len() {
        1 => messages[0].to_owned(),
        2 => format!("{} (and 1 more error)", messages[0]),
        count => format!("{} (and {} more errors)", messages[0], count - 1),
    }
}

// tests/Feature/KoelPlus/PlaylistFolderTest.php

async fn shared_playlist() -> laravel::Result<(Playlist, User, User)> {
    let owner = User::factory().create().await?;
    let collaborator = User::factory().create().await?;
    let playlist = Playlist::factory().owned_by(&owner).create().await?;
    create!(PlaylistUser {
        user_id: collaborator.id,
        playlist: &playlist,
        role: PlaylistRole::Collaborator,
    })
    .await?;
    Ok((playlist, owner, collaborator))
}

#[laravel::test]
async fn collaborator_putting_playlist_into_their_folder(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let (playlist, owner, collaborator) = shared_playlist().await?;
    let owner_folder = folder_of(&owner).await?;
    owner_folder.playlists().attach(&playlist).await?;
    let collaborator_folder = folder_of(&collaborator).await?;
    assert_eq!(folder_for(&playlist, Some(&collaborator)).await?, None);

    let path = format!("/api/playlist-folders/{}/playlists", collaborator_folder.id);
    send(&app, "POST", &path, json!({ "playlists": [playlist.id.as_str()] }), &collaborator)
        .await?
        .assert_no_content();

    assert_eq!(folder_for(&playlist, Some(&collaborator)).await?, Some(collaborator_folder.id));
    assert_eq!(folder_for(&playlist, None).await?, Some(owner_folder.id));

    Ok(())
}

#[laravel::test]
async fn collaborator_moving_playlist_to_root_level(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let (playlist, owner, collaborator) = shared_playlist().await?;
    let owner_folder = folder_of(&owner).await?;
    owner_folder.playlists().attach(&playlist).await?;
    let collaborator_folder = folder_of(&collaborator).await?;
    collaborator_folder.playlists().attach(&playlist).await?;

    let path = format!("/api/playlist-folders/{}/playlists", collaborator_folder.id);
    send(&app, "DELETE", &path, json!({ "playlists": [playlist.id.as_str()] }), &collaborator)
        .await?
        .assert_no_content();

    assert_eq!(folder_for(&playlist, Some(&collaborator)).await?, None);
    assert_eq!(folder_for(&playlist, None).await?, Some(owner_folder.id));

    Ok(())
}

#[laravel::test]
async fn plus_words_the_inaccessible_playlists_error_differently(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let user = User::factory().create().await?;
    let folder = folder_of(&user).await?;

    let path = format!("/api/playlist-folders/{}/playlists", folder.id);
    send(&app, "POST", &path, json!({ "playlists": ["nope"] }), &user)
        .await?
        .assert_unprocessable()
        .assert_json_path("errors.playlists", json!(["Not all playlists are accessible by the user"]));

    Ok(())
}

// tests/Unit/Services/Playlist/PlaylistFolderServiceTest.php

#[laravel::test]
async fn service_create_and_rename(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    assert!(names_owned_by(&user).await?.is_empty());

    let mut folder = service::create_folder(&user, "Classical", None).await?;
    assert_eq!(names_owned_by(&user).await?, ["Classical"]);

    service::rename_folder(&mut folder, "Metal").await?;
    assert_eq!(fresh(&folder).await?.unwrap().name, "Metal");

    Ok(())
}

#[laravel::test]
async fn service_rejects_a_parent_from_another_user(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let parent = PlaylistFolder::factory().create().await?;

    let error = service::create_folder(&user, "Classical", Some(parent.id.as_str()))
        .await
        .unwrap_err();
    assert_eq!(error.status(), 422);
    assert!(names_owned_by(&user).await?.is_empty());

    let mut folder = PlaylistFolder::factory().create().await?;
    let changes = FolderChanges {
        parent_id: Some(Some(parent.id.to_string())),
        ..FolderChanges::default()
    };
    let error = service::update_folder(&mut folder, changes).await.unwrap_err();
    assert_eq!(error.status(), 422);
    assert_eq!(fresh(&folder).await?.unwrap().parent_id, None);

    Ok(())
}

#[laravel::test]
async fn service_add_playlists_to_folder(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let folder = folder_of(&user).await?;
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(Playlist::factory().owned_by(&user).create().await?.id.to_string());
    }

    service::add_playlists_to_folder(&folder, &ids).await?;

    assert_eq!(folder.playlists().count().await?, 3);

    Ok(())
}

#[laravel::test]
async fn a_playlist_cannot_belong_to_multiple_folders_by_one_user(_app: Application) -> laravel::Result<()> {
    let playlist = Playlist::factory().create().await?;
    let owner = owner_of(&playlist).await?;
    let existing = folder_of(&owner).await?;
    existing.playlists().attach(&playlist).await?;
    let new_folder = folder_of(&owner).await?;

    service::add_playlists_to_folder(&new_folder, &[playlist.id.to_string()]).await?;

    assert_eq!(playlist.folders().count().await?, 1);
    assert_eq!(folder_for(&playlist, None).await?, Some(new_folder.id));

    Ok(())
}

#[laravel::test]
async fn a_playlist_can_belong_to_multiple_folders_from_different_users(_app: Application) -> laravel::Result<()> {
    let existing_from_another_user = PlaylistFolder::factory().create().await?;
    let playlist = Playlist::factory().create().await?;
    existing_from_another_user.playlists().attach(&playlist).await?;
    let new_folder = folder_of(&owner_of(&playlist).await?).await?;

    service::add_playlists_to_folder(&new_folder, &[playlist.id.to_string()]).await?;

    assert_eq!(playlist.folders().count().await?, 2);

    Ok(())
}

#[laravel::test]
async fn service_move_playlists_to_root_level(_app: Application) -> laravel::Result<()> {
    let folder = PlaylistFolder::factory().create().await?;
    let mut playlists = Vec::new();
    for _ in 0..3 {
        let playlist = Playlist::factory().create().await?;
        folder.playlists().attach(&playlist).await?;
        playlists.push(playlist);
    }
    let ids: Vec<String> = playlists.iter().map(|playlist| playlist.id.to_string()).collect();

    service::move_playlists_to_root_level(&folder, &ids).await?;

    assert_eq!(folder.playlists().count().await?, 0);
    for playlist in &playlists {
        assert_eq!(folder_for(playlist, None).await?, None);
    }

    Ok(())
}
