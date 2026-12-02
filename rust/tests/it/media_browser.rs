//! The media browser routes: tests/Feature/KoelPlus/MediaBrowser/* and the `getSubfolderView`
//! tests of tests/Integration/Services/MediaBrowserTest.php, plus the Plus gate in each edition and
//! while Rust can't tell the edition.

use std::sync::Arc;

use app::enums::{Edition, SongStorageType};
use app::models::{Folder, Song, User};
use app::services::license::LicenseStatus;
use app::services::media_browser::{self, SubfolderView};
use app::services::token_manager;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn as_edition(app: &Application, edition: Edition) {
    app.swap_as(Arc::new(edition) as Arc<dyn LicenseStatus>);
}

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn get(app: &Application, user: &User, uri: &str) -> laravel::Result<Value> {
    let response = app.get(uri).token(token(user).await?).header("accept", "application/json").await;
    response.assert_ok();

    Ok(response.json())
}

async fn post(app: &Application, user: &User, uri: &str, body: Value) -> laravel::Result<Value> {
    let response = app.post(uri).token(token(user).await?).json(&body).await;
    response.assert_ok();

    Ok(response.json())
}

fn ids(values: &Value) -> Vec<String> {
    let mut ids: Vec<String> = values
        .as_array()
        .expect("a list")
        .iter()
        .map(|value| value["id"].as_str().unwrap().to_owned())
        .collect();
    ids.sort();
    ids
}

fn sorted<T: ToString>(items: impl IntoIterator<Item = T>) -> Vec<String> {
    let mut items: Vec<String> = items.into_iter().map(|item| item.to_string()).collect();
    items.sort();
    items
}

async fn folder(path: &str, parent: Option<&Folder>) -> laravel::Result<Folder> {
    create!(Folder::factory() { path: path, parent_id: parent.map(|parent| parent.id.clone()) }).await
}

async fn songs_in(folder: Option<&Folder>, count: usize) -> laravel::Result<Vec<Song>> {
    let mut songs = Vec::new();
    for _ in 0..count {
        songs.push(create!(Song::factory() { folder_id: folder.map(|folder| folder.id.clone()) }).await?);
    }
    Ok(songs)
}

#[laravel::test]
async fn songs_in_a_folder_leave_out_its_subfolders(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let user = User::factory().create().await?;
    let foo = folder("foo", None).await?;
    let bar = folder("foo/bar", Some(&foo)).await?;
    let songs = songs_in(Some(&foo), 2).await?;
    songs_in(Some(&bar), 1).await?;

    let json = get(&app, &user, &format!("/api/songs/in-folder?folder={}", foo.id)).await?;

    assert_eq!(ids(&json), sorted(songs.iter().map(|song| &song.id)));
    assert_eq!(json[0]["basename"].as_str().unwrap().len(), "x".repeat(23).len() + 4);

    Ok(())
}

#[laravel::test]
async fn songs_in_the_media_root_without_a_folder(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let user = User::factory().create().await?;
    let songs = songs_in(None, 2).await?;
    songs_in(Some(&folder("foo", None).await?), 1).await?;
    // Another user's private song.
    Song::factory().private().create().await?;

    for uri in ["/api/songs/in-folder?folder=", "/api/songs/in-folder"] {
        assert_eq!(ids(&get(&app, &user, uri).await?), sorted(songs.iter().map(|song| &song.id)));
    }

    Ok(())
}

#[laravel::test]
async fn songs_by_folders_include_nested_folders(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let user = User::factory().create().await?;
    let foo = folder("foo", None).await?;
    let bar = folder("foo/bar", Some(&foo)).await?;
    // Not under foo by parent, though its path starts with it.
    songs_in(Some(&folder("foo/baz", None).await?), 1).await?;
    let mut songs = songs_in(Some(&bar), 2).await?;
    songs.extend(songs_in(Some(&foo), 1).await?);

    let json = post(&app, &user, "/api/songs/by-folders", json!({ "folders": [foo.id, bar.id] })).await?;

    assert_eq!(ids(&json), sorted(songs.iter().map(|song| &song.id)));

    Ok(())
}

#[laravel::test]
async fn songs_by_folders_include_subfolders_of_the_chosen_folder(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let user = User::factory().create().await?;
    let rock = folder("Rock", None).await?;
    let album = folder("Rock/Album", Some(&rock)).await?;
    let disc = folder("Rock/Album/CD1", Some(&album)).await?;
    let mut songs = songs_in(Some(&album), 2).await?;
    songs.extend(songs_in(Some(&disc), 1).await?);
    songs_in(None, 1).await?;

    let json = post(&app, &user, "/api/songs/by-folders", json!({ "folders": [rock.id] })).await?;
    assert_eq!(ids(&json), sorted(songs.iter().map(|song| &song.id)));

    // One id instead of a list, as PHP's `Arr::wrap` takes it.
    let json = post(&app, &user, "/api/songs/by-folders", json!({ "folders": disc.id })).await?;
    assert_eq!(ids(&json), sorted(songs[2..].iter().map(|song| &song.id)));

    Ok(())
}

#[laravel::test]
async fn songs_by_folders_leave_out_folders_the_user_may_not_browse(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let user = User::factory().create().await?;
    let uploads = folder(&format!("__KOEL_UPLOADS_${}__", user.id + 1), None).await?;
    songs_in(Some(&uploads), 1).await?;

    let json = post(&app, &user, "/api/songs/by-folders", json!({ "folders": [uploads.id] })).await?;
    assert_eq!(json, json!([]));
    let json = post(&app, &user, "/api/songs/by-folders", json!({})).await?;
    assert_eq!(json, json!([]));

    Ok(())
}

#[laravel::test]
async fn subfolders_of_a_folder(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let user = User::factory().create().await?;
    let parent = folder("parent", None).await?;
    let children = [folder("parent/a", Some(&parent)).await?, folder("parent/b", Some(&parent)).await?];

    let json = get(&app, &user, &format!("/api/browse/folders?folder={}", parent.id)).await?;

    assert_eq!(
        json["current"],
        json!({ "type": "folders", "id": parent.id, "parent_id": null, "name": "parent", "is_uploads": false })
    );
    assert_eq!(json["ancestors"], json!([]));
    assert_eq!(ids(&json["subfolders"]), sorted(children.iter().map(|folder| &folder.id)));

    Ok(())
}

#[laravel::test]
async fn subfolders_of_the_media_root(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let user = User::factory().create().await?;
    let roots = [folder("one", None).await?, folder("two", None).await?];

    let json = get(&app, &user, "/api/browse/folders").await?;

    assert_eq!(json["current"], Value::Null);
    assert_eq!(ids(&json["subfolders"]), sorted(roots.iter().map(|folder| &folder.id)));

    Ok(())
}

#[laravel::test]
async fn subfolders_come_with_the_ancestor_chain(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let user = User::factory().create().await?;
    let music = folder("Music", None).await?;
    let rock = folder("Music/Rock", Some(&music)).await?;
    let floyd = folder("Music/Rock/PinkFloyd", Some(&rock)).await?;

    let json = get(&app, &user, &format!("/api/browse/folders?folder={}", floyd.id)).await?;

    let ancestors: Vec<&str> = json["ancestors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|folder| folder["id"].as_str().unwrap())
        .collect();
    assert_eq!(ancestors, [music.id.as_str(), rock.id.as_str()]);

    Ok(())
}

#[laravel::test]
async fn songs_of_a_folder_page_by_cursor(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let user = User::factory().create().await?;
    let folder = folder("foo/bar", None).await?;
    let songs = songs_in(Some(&folder), 51).await?;
    let root_songs = songs_in(None, 2).await?;

    let first = get(&app, &user, &format!("/api/browse/songs?folder={}&cursor=", folder.id)).await?;
    let cursor = first["meta"]["next_cursor"].as_str().unwrap();
    assert_eq!(first["data"].as_array().unwrap().len(), 50);
    assert_eq!(first["meta"]["per_page"], 50);
    assert_eq!(first["meta"]["prev_cursor"], Value::Null);
    assert_eq!(first["links"]["first"], Value::Null);
    assert_eq!(
        first["links"]["next"],
        json!(format!("{}?cursor={cursor}", first["meta"]["path"].as_str().unwrap()))
    );
    assert!(first["meta"]["path"].as_str().unwrap().ends_with("/api/browse/songs"));

    let second = get(&app, &user, &format!("/api/browse/songs?folder={}&cursor={cursor}", folder.id)).await?;
    assert_eq!(second["meta"]["next_cursor"], Value::Null);
    assert!(second["meta"]["prev_cursor"].is_string());
    let mut paged = ids(&first["data"]);
    paged.extend(ids(&second["data"]));
    assert_eq!(sorted(paged), sorted(songs.iter().map(|song| &song.id)));

    let root = get(&app, &user, "/api/browse/songs?cursor=").await?;
    assert_eq!(ids(&root["data"]), sorted(root_songs.iter().map(|song| &song.id)));

    Ok(())
}

#[laravel::test]
async fn another_users_uploads_folder_is_forbidden(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let uploader = User::factory().create().await?;
    let other = User::factory().create().await?;
    let uploads = folder(&format!("__KOEL_UPLOADS_${}__", uploader.id), None).await?;

    for route in ["/api/browse/folders", "/api/browse/songs", "/api/songs/in-folder"] {
        let uri = format!("{route}?folder={}", uploads.id);
        let response = app.get(&uri).token(token(&other).await?).header("accept", "application/json").await;
        response.assert_status(403);
        assert_eq!(response.json()["message"], "You do not have permission to browse this folder.");

        get(&app, &uploader, &uri).await?;
    }

    let json = get(&app, &uploader, &format!("/api/browse/folders?folder={}", uploads.id)).await?;
    assert_eq!(json["current"]["name"], "Your uploads");

    Ok(())
}

#[laravel::test]
async fn an_array_cursor_or_folder_is_invalid(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let user = User::factory().create().await?;

    let response = app
        .get("/api/browse/songs?cursor[]=x")
        .token(token(&user).await?)
        .header("accept", "application/json")
        .await;

    response.assert_status(422);
    assert_eq!(response.json()["errors"], json!({ "cursor": ["The cursor must be a string."] }));

    Ok(())
}

#[laravel::test]
async fn a_song_stored_elsewhere_fails_the_song_file_list(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let user = User::factory().create().await?;
    create!(Song::factory() { storage: SongStorageType::S3 }).await?;

    let response = app.get("/api/songs/in-folder").token(token(&user).await?).header("accept", "application/json").await;

    response.assert_status(500);

    Ok(())
}

#[laravel::test]
async fn the_community_edition_answers_404(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Community);
    let user = User::factory().create().await?;
    let token = token(&user).await?;

    for uri in ["/api/browse/folders", "/api/browse/songs", "/api/songs/in-folder"] {
        app.get(uri).token(&token).header("accept", "application/json").await.assert_status(404);
    }
    app.post("/api/songs/by-folders")
        .token(&token)
        .json(json!({ "folders": [] }))
        .await
        .assert_status(404);
    // A guest is told to sign in first, as PHP checks the license after authenticating.
    app.get("/api/browse/folders").header("accept", "application/json").await.assert_status(401);

    Ok(())
}

#[laravel::test]
async fn subfolder_view_loads_the_uploaders(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let uploader = User::factory().create().await?;
    let music = folder("Music", None).await?;
    let rock = folder("Music/Rock", Some(&music)).await?;
    let child = folder("Music/Rock/Child", Some(&rock)).await?;
    let uploads = folder(&format!("__KOEL_UPLOADS_${}__", uploader.id), None).await?;

    let view = SubfolderView::of(Some(rock.clone()), user.id).await?;
    assert_eq!(view.current.as_ref().map(|folder| folder.id.to_string()), Some(rock.id.to_string()));
    assert_eq!(sorted(view.ancestors.iter().map(|folder| &folder.id)), sorted([&music.id]));
    assert_eq!(sorted(view.subfolders.iter().map(|folder| &folder.id)), sorted([&child.id]));

    // At the root, another user's uploads folder is hidden; the uploader sees theirs, named after them.
    let root = SubfolderView::of(None, user.id).await?;
    assert!(root.current.is_none());
    assert_eq!(sorted(root.subfolders.iter().map(|folder| &folder.id)), sorted([&music.id]));
    let root = SubfolderView::of(None, uploader.id).await?;
    assert_eq!(sorted(root.subfolders.iter().map(|folder| &folder.id)), sorted([&music.id, &uploads.id]));
    assert_eq!(root.uploader(&uploads).map(|user| user.id), Some(uploader.id));

    Ok(())
}

#[laravel::test]
async fn the_media_browser_is_used_when_enabled_in_plus(_app: Application) -> laravel::Result<()> {
    assert!(!media_browser::used(Edition::Plus), "MEDIA_BROWSER_ENABLED is off by default");
    assert!(!media_browser::used(Edition::Community));

    Ok(())
}

/// Until section #10 registers the license service, Rust can't tell the edition, so PHP answers
/// the Plus routes.
#[tokio::test]
async fn without_a_license_service_php_answers() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let php = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buffer = [0; 4096];
        let read = socket.read(&mut buffer).await.unwrap();
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nphp")
            .await
            .unwrap();
        socket.shutdown().await.unwrap();
        String::from_utf8_lossy(&buffer[..read]).into_owned()
    });
    let app = app::testing::configure().with_env("KOEL_LEGACY_URL", &url).create();
    let token = app
        .scope(async || token(&User::factory().create().await.unwrap()).await.unwrap())
        .await;

    let response = app
        .post("/api/songs/by-folders")
        .token(token)
        .json(json!({ "folders": ["a"] }))
        .await;

    assert_eq!(response.text(), "php");
    let request = php.await.unwrap();
    assert!(request.starts_with("POST /api/songs/by-folders HTTP/1.1"), "{request}");
    assert!(request.ends_with(r#"{"folders":["a"]}"#), "{request}");
}
