//! Port of tests/Feature/DuplicateUploadActionTest.php, tests/Feature/FetchDuplicateUploadsTest.php,
//! tests/Unit/Services/Upload/DuplicateUploadServiceTest.php, tests/Unit/Models/DuplicateUploadTest.php
//! and tests/Feature/Commands/CleanUpDuplicateUploadsCommandTest.php: the duplicate upload routes,
//! `media::upload::{detect_duplicate, keep, discard}` and `koel:clean-up-duplicate-uploads`.
//!
//! PHP's service tests mock the scanner and the hash lookups; here the real scanner reads real
//! files and a song's hash is set to the file's actual xxh128.

use std::path::{Path, PathBuf};

use app::enums::{Edition, SongStorageType};
use app::http::resources::duplicate_upload::JSON_STRUCTURE;
use app::jobs::DeleteSongFiles;
use app::media::scanning::tags;
use app::media::storage::{SongFileInfo, SongStorage, UploadReference};
use app::media::upload::{self, DuplicateSongUpload};
use app::models::user_preferences::php_int;
use app::models::{DuplicateUpload, Setting, Song, UuidKey, User, now};
use app::queries::Viewer;
use app::services::library_summary_service;
use app::services::token_manager;
use app::services::user_service;
use async_trait::async_trait;
use laravel::cache;
use laravel::db::col;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::{SignedDuration, ToSpan};
use serde_json::{Value, json};

fn song_file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/songs").join(name)
}

/// A media path of its own, set as the `media_path` setting.
async fn media_path() -> laravel::Result<tempfile::TempDir> {
    let media = tempfile::tempdir()?;
    let path = std::fs::canonicalize(media.path())?.to_string_lossy().into_owned();
    Setting::set("media_path", json!(path), None).await?;

    Ok(media)
}

/// A copy of a fixture song under `directory`, as the PHP tests make of the sandbox media path.
fn copy_of(name: &str, directory: &Path) -> PathBuf {
    let path = directory.join(name);
    std::fs::copy(song_file(name), &path).unwrap();
    path
}

async fn token_for(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn keep_one_request(app: &Application, upload: &DuplicateUpload, user: &User) -> laravel::Result<TestResponse> {
    let token = token_for(user).await?;

    Ok(app
        .post(format!("/api/duplicate-uploads/{}", upload.id))
        .token(&token)
        .header("accept", "application/json")
        .json(json!({}))
        .await)
}

fn days_ago(days: i64) -> laravel::time::civil::DateTime {
    now() - SignedDuration::from_hours(24 * days)
}

// ---------------------------------------------------------------- FetchDuplicateUploadsTest

#[laravel::test]
async fn unauthenticated_user_cannot_fetch_duplicate_uploads(app: Application) -> laravel::Result<()> {
    app.get("/api/duplicate-uploads")
        .header("accept", "application/json")
        .await
        .assert_unauthorized();

    Ok(())
}

#[laravel::test]
async fn fetch_duplicate_uploads_for_current_user(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let token = token_for(&user).await?;
    for _ in 0..3 {
        create!(DuplicateUpload::factory() { user_id: user.id }).await?;
    }

    app.get("/api/duplicate-uploads")
        .token(&token)
        .header("accept", "application/json")
        .await
        .assert_ok()
        .assert_json_count(3)
        .assert_json_structure(json!({ "*": JSON_STRUCTURE }));

    let body: Value = app
        .get("/api/duplicate-uploads")
        .token(&token)
        .header("accept", "application/json")
        .await
        .json();
    assert_eq!(body.as_array().unwrap().len(), 3);

    Ok(())
}

#[laravel::test]
async fn only_current_users_uploads_are_returned(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let other = User::factory().create().await?;
    let token = token_for(&user).await?;
    for _ in 0..2 {
        create!(DuplicateUpload::factory() { user_id: user.id }).await?;
    }
    for _ in 0..3 {
        create!(DuplicateUpload::factory() { user_id: other.id }).await?;
    }

    app.get("/api/duplicate-uploads")
        .token(&token)
        .header("accept", "application/json")
        .await
        .assert_ok()
        .assert_json_count(2);

    Ok(())
}

#[laravel::test]
async fn response_includes_song_title_and_filename(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let token = token_for(&user).await?;
    create!(DuplicateUpload::factory() {
        user_id: user.id,
        location: "/var/media/koel/my-song.mp3",
    })
    .await?;

    let response = app
        .get("/api/duplicate-uploads")
        .token(&token)
        .header("accept", "application/json")
        .await;
    response.assert_ok();
    response.assert_json_path("0.filename", "my-song.mp3");
    response.assert_json_structure(json!({ "*": ["song_title", "artist_name"] }));

    Ok(())
}

#[laravel::test]
async fn show_the_file_name_as_uploaded(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let token = token_for(&user).await?;
    create!(DuplicateUpload::factory() {
        user_id: user.id,
        location: "s3://bucket/01JX0000000000000000000000_ab12cd__my-song.mp3",
        file_name: "my-song.mp3",
    })
    .await?;

    app.get("/api/duplicate-uploads")
        .token(&token)
        .header("accept", "application/json")
        .await
        .assert_json_path("0.filename", "my-song.mp3");

    Ok(())
}

// ---------------------------------------------------------------- DuplicateUploadActionTest

#[laravel::test]
async fn unauthenticated_user_cannot_keep_a_duplicate(app: Application) -> laravel::Result<()> {
    let upload = DuplicateUpload::factory().create().await?;

    app.post(format!("/api/duplicate-uploads/{}", upload.id))
        .header("accept", "application/json")
        .json(json!({}))
        .await
        .assert_unauthorized();
    assert_eq!(DuplicateUpload::query().count().await?, 1);

    Ok(())
}

#[laravel::test]
async fn unauthenticated_user_cannot_keep_all_duplicates(app: Application) -> laravel::Result<()> {
    app.post("/api/duplicate-uploads")
        .header("accept", "application/json")
        .json(json!({}))
        .await
        .assert_unauthorized();

    Ok(())
}

#[laravel::test]
async fn unauthenticated_user_cannot_discard_a_duplicate(app: Application) -> laravel::Result<()> {
    let upload = DuplicateUpload::factory().create().await?;

    app.delete(format!("/api/duplicate-uploads/{}", upload.id))
        .header("accept", "application/json")
        .await
        .assert_unauthorized();

    Ok(())
}

#[laravel::test]
async fn unauthenticated_user_cannot_discard_all_duplicates(app: Application) -> laravel::Result<()> {
    app.delete("/api/duplicate-uploads")
        .header("accept", "application/json")
        .await
        .assert_unauthorized();

    Ok(())
}

#[laravel::test]
async fn cannot_keep_another_users_duplicate(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let other = User::factory().create().await?;
    let upload = create!(DuplicateUpload::factory() { user_id: owner.id }).await?;

    keep_one_request(&app, &upload, &other).await?.assert_forbidden();

    Ok(())
}

#[laravel::test]
async fn cannot_discard_another_users_duplicate(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let other = User::factory().create().await?;
    let upload = create!(DuplicateUpload::factory() { user_id: owner.id }).await?;
    let token = token_for(&other).await?;

    app.delete(format!("/api/duplicate-uploads/{}", upload.id))
        .token(&token)
        .header("accept", "application/json")
        .await
        .assert_forbidden();

    assert_eq!(DuplicateUpload::query().count().await?, 1);

    Ok(())
}

#[laravel::test]
async fn discard_a_single_duplicate(app: Application) -> laravel::Result<()> {
    let _queue = laravel::queue::fake();
    let user = User::factory().create().await?;
    let upload = create!(DuplicateUpload::factory() { user_id: user.id }).await?;
    let token = token_for(&user).await?;

    app.delete(format!("/api/duplicate-uploads/{}", upload.id))
        .token(&token)
        .header("accept", "application/json")
        .await
        .assert_no_content();

    assert_eq!(DuplicateUpload::query().count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn discard_all_does_not_affect_other_users(app: Application) -> laravel::Result<()> {
    let _queue = laravel::queue::fake();
    let user = User::factory().create().await?;
    let other = User::factory().create().await?;
    let token = token_for(&user).await?;
    for _ in 0..2 {
        create!(DuplicateUpload::factory() { user_id: user.id }).await?;
    }
    for _ in 0..3 {
        create!(DuplicateUpload::factory() { user_id: other.id }).await?;
    }

    app.delete("/api/duplicate-uploads")
        .token(&token)
        .header("accept", "application/json")
        .await
        .assert_no_content();

    assert_eq!(
        DuplicateUpload::query().filter(col("user_id").eq(user.id)).count().await?,
        0
    );
    assert_eq!(
        DuplicateUpload::query().filter(col("user_id").eq(other.id)).count().await?,
        3
    );

    Ok(())
}

#[laravel::test]
async fn keep_a_single_duplicate(app: Application) -> laravel::Result<()> {
    let _images = laravel::storage::fake("images")?;
    let media = media_path().await?;
    let song_path = copy_of("full.mp3", media.path());
    let user = User::factory().create().await?;
    let upload = create!(DuplicateUpload::factory() {
        user_id: user.id,
        location: song_path.to_string_lossy(),
    })
    .await?;

    let response = keep_one_request(&app, &upload, &user).await?;
    response.assert_ok();
    let body: Value = response.json();
    assert!(body.get("song").is_some() && body.get("album").is_some(), "{body}");
    assert_eq!(body["upload_key"], Value::Null);

    assert_eq!(DuplicateUpload::query().count().await?, 0);
    let song_id = body["song"]["id"].as_str().unwrap().to_owned();
    let song = Song::find(UuidKey::new(song_id)).await?.unwrap();
    assert_eq!(song.path, song_path.to_string_lossy());
    assert_eq!(song.owner_id, Some(user.id));

    Ok(())
}

#[laravel::test]
async fn an_kept_untagged_duplicate_is_titled_after_the_uploaded_file(app: Application) -> laravel::Result<()> {
    let _images = laravel::storage::fake("images")?;
    let media = media_path().await?;
    let song_path = copy_of("blank.mp3", media.path());
    // The untagged file is named the way the PHP test names it: the title comes from `file_name`.
    let named = media.path().join("abc123_Untagged Song.mp3");
    std::fs::rename(&song_path, &named)?;
    let user = User::factory().create().await?;
    let upload = create!(DuplicateUpload::factory() {
        user_id: user.id,
        location: named.to_string_lossy(),
        file_name: "Untagged Song.mp3",
    })
    .await?;

    keep_one_request(&app, &upload, &user)
        .await?
        .assert_json_path("song.title", "Untagged Song");

    Ok(())
}

#[laravel::test]
async fn keeping_a_duplicate_being_kept_elsewhere_keeps_nothing(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let upload = create!(DuplicateUpload::factory() { user_id: user.id }).await?;

    // Another keeper holds the upload's lock.
    let lock = cache::lock(&format!("keep-duplicate-upload.{}", upload.id), 600.seconds())?;
    assert!(lock.acquire().await?);

    keep_one_request(&app, &upload, &user).await?.assert_not_found();

    assert!(DuplicateUpload::find(upload.id).await?.is_some(), "still there");

    Ok(())
}

#[laravel::test]
async fn keeping_a_duplicate_refreshes_the_song_count(app: Application) -> laravel::Result<()> {
    let _images = laravel::storage::fake("images")?;
    let media = media_path().await?;
    let song_path = copy_of("full.mp3", media.path());
    let user = User::factory().create().await?;
    let upload = create!(DuplicateUpload::factory() {
        user_id: user.id,
        location: song_path.to_string_lossy(),
    })
    .await?;
    let viewer = Viewer::new(&user, Edition::Community).await?;

    let before = library_summary_service::get_song_count(&viewer).await?;

    keep_one_request(&app, &upload, &user).await?.assert_ok();

    assert_eq!(library_summary_service::get_song_count(&viewer).await?, before + 1);

    Ok(())
}

#[laravel::test]
async fn keep_all_duplicates(app: Application) -> laravel::Result<()> {
    let _images = laravel::storage::fake("images")?;
    let media = media_path().await?;
    let user = User::factory().create().await?;
    let token = token_for(&user).await?;
    for i in 1..=2 {
        let song_path = copy_of("full.mp3", media.path());
        let named = media.path().join(format!("keep-all-test-{i}.mp3"));
        std::fs::rename(&song_path, &named)?;
        create!(DuplicateUpload::factory() {
            user_id: user.id,
            location: named.to_string_lossy(),
        })
        .await?;
    }

    let response = app
        .post("/api/duplicate-uploads")
        .token(&token)
        .header("accept", "application/json")
        .json(json!({}))
        .await;
    response.assert_ok();
    response.assert_json_structure(json!({ "*": { "song": [], "album": [] } }));

    assert_eq!(
        DuplicateUpload::query().filter(col("user_id").eq(user.id)).count().await?,
        0
    );

    Ok(())
}

// ---------------------------------------------------------------- DuplicateUploadServiceTest

/// A storage that hands out a given reference, as upload.rs tests with.
struct FakeStorage {
    kind: SongStorageType,
    must_delete: bool,
}

impl FakeStorage {
    fn new(kind: SongStorageType, must_delete: bool) -> Self {
        Self { kind, must_delete }
    }
}

#[async_trait]
impl SongStorage for FakeStorage {
    fn storage_type(&self) -> SongStorageType {
        self.kind
    }

    async fn store_uploaded_file(&self, _: &Path, _: &User) -> laravel::Result<UploadReference> {
        unreachable!()
    }

    async fn undo_upload(&self, _: &UploadReference) -> laravel::Result<()> {
        unreachable!()
    }

    async fn delete(&self, _: &str, _: bool) -> laravel::Result<()> {
        unreachable!()
    }

    async fn test_setup(&self) -> laravel::Result<()> {
        unreachable!()
    }

    async fn local_path(&self, location: &str) -> laravel::Result<PathBuf> {
        Ok(location.into())
    }

    async fn file_size(&self, _: &str) -> laravel::Result<Option<u64>> {
        unreachable!()
    }

    fn must_delete_temporary_local_file_after_upload(&self) -> bool {
        self.must_delete
    }
}

fn reference(local_path: &Path, name: &str) -> UploadReference {
    UploadReference {
        location: local_path.to_string_lossy().into_owned(),
        local_path: local_path.to_owned(),
        original_file_name: name.to_owned(),
    }
}

#[laravel::test]
async fn detection_creates_the_duplicate_record(_app: Application) -> laravel::Result<()> {
    let _images = laravel::storage::fake("images")?;
    let media = media_path().await?;
    let file = media.path().join("song.mp3");
    std::fs::copy(song_file("full.mp3"), &file)?;
    let uploader = User::factory().create().await?;
    let existing_song = create!(Song::factory() {
        owner_id: uploader.id,
        hash: tags::file_hash(&file).unwrap(),
    })
    .await?;
    let storage = FakeStorage::new(SongStorageType::Local, false);
    let upload_reference = reference(&file, "song.mp3");

    let error = upload::detect_duplicate(&storage, &upload_reference, &uploader)
        .await
        .unwrap_err();
    let duplicate = error.downcast_ref::<DuplicateSongUpload>().expect("a duplicate error");
    assert_eq!(duplicate.to_string(), "\"song.mp3\" already exists in your library.");

    let row = DuplicateUpload::query().first_or_fail().await?;
    assert_eq!(
        (row.user_id, row.existing_song_id.clone(), row.file_name.clone(), row.location.clone()),
        (uploader.id, Some(existing_song.id.clone()), Some("song.mp3".to_owned()), file.to_string_lossy().into_owned())
    );

    // The 409 body is the duplicate upload resource, the existing song's title included.
    let response = duplicate.render();
    assert_eq!(response.status().as_u16(), 409);
    let _ = &duplicate.upload;
    let bytes = axum::body::to_bytes(response.into_http().into_body(), usize::MAX).await?;
    let body: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(
        body,
        json!({
            "type": "duplicate-uploads",
            "id": row.id.to_string(),
            "song_title": existing_song.title(),
            "artist_name": existing_song.artist_name,
            "filename": "song.mp3",
            "created_at": body["created_at"].clone(),
        })
    );

    Ok(())
}

#[laravel::test]
async fn detection_is_skipped_when_the_preference_is_disabled(_app: Application) -> laravel::Result<()> {
    let media = media_path().await?;
    let file = copy_of("full.mp3", media.path());
    let mut uploader = User::factory().create().await?;
    user_service::update_preferences(&mut uploader, |mut preferences| {
        preferences.detect_duplicate_uploads = false;

        Ok(preferences)
    })
    .await?;
    let storage = FakeStorage::new(SongStorageType::Local, false);
    let upload_reference = reference(&file, "song.mp3");

    upload::detect_duplicate(&storage, &upload_reference, &uploader).await?;

    assert_eq!(DuplicateUpload::query().count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn detection_does_nothing_when_no_song_matches_the_hashes(_app: Application) -> laravel::Result<()> {
    let media = media_path().await?;
    let file = copy_of("full.mp3", media.path());
    let uploader = User::factory().create().await?;
    let storage = FakeStorage::new(SongStorageType::Local, false);
    let upload_reference = reference(&file, "song.mp3");

    upload::detect_duplicate(&storage, &upload_reference, &uploader).await?;

    assert_eq!(DuplicateUpload::query().count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn keeping_a_deleted_duplicate_keeps_nothing(_app: Application) -> laravel::Result<()> {
    let _images = laravel::storage::fake("images")?;
    let media = media_path().await?;
    copy_of("full.mp3", media.path());
    let upload = DuplicateUpload::factory().create().await?;
    upload.clone().delete().await?;
    let storage = FakeStorage::new(SongStorageType::Local, false);

    let owner_id = upload.user_id;
    assert!(upload::keep(&storage, &[upload]).await?.is_empty());
    assert_eq!(
        Song::query().filter(col("owner_id").eq(owner_id)).count().await?,
        0
    );

    Ok(())
}

#[laravel::test]
async fn a_cloud_files_discard_uses_its_path_within_the_storage(_app: Application) -> laravel::Result<()> {
    // `SongFileInfo::fromLocation` reduces an `s3://` path to its key, which the delete job then
    // asks the S3 storage to delete (`tests/it/song_storage.rs` covers the job itself).
    let file = SongFileInfo::from_location("s3://koel-bucket/songs/duplicate.mp3", SongStorageType::S3);
    assert_eq!(file.location, "songs/duplicate.mp3");

    Ok(())
}

#[laravel::test]
async fn discard_deletes_the_records_and_the_files(_app: Application) -> laravel::Result<()> {
    let _queue = laravel::queue::fake();
    let media = media_path().await?;
    let first = copy_of("full.mp3", media.path());
    let second = copy_of("blank.mp3", media.path());
    let uploads = [
        create!(DuplicateUpload::factory() { location: first.to_string_lossy() }).await?,
        create!(DuplicateUpload::factory() { location: second.to_string_lossy() }).await?,
    ];

    let queue = laravel::queue::fake();
    upload::discard(uploads.to_vec()).await?;

    for upload in &uploads {
        assert!(
            DuplicateUpload::find(upload.id).await?.is_none(),
            "{} gone",
            upload.id
        );
    }

    // The queued job deletes both files once it runs.
    queue.assert_pushed_where::<DeleteSongFiles>(|job| job.files.len() == 2);

    Ok(())
}

// ---------------------------------------------------------------- DuplicateUploadTest

#[laravel::test]
async fn a_duplicate_upload_belongs_to_its_existing_song(_app: Application) -> laravel::Result<()> {
    let upload = DuplicateUpload::factory().create().await?;

    let mut uploads = DuplicateUpload::query().get().await?;
    uploads.load(DuplicateUpload::existing_song).await?;

    assert_eq!(uploads[0].id, upload.id);
    let song = uploads[0].existing_song.try_loaded().and_then(|song| song.as_ref());
    assert!(song.is_some(), "the existing song loads");

    Ok(())
}

// ---------------------------------------------------------------- CleanUpDuplicateUploadsCommandTest

#[laravel::test]
async fn the_command_removes_stale_entries(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    for days in [10, 8, 3] {
        create!(DuplicateUpload::factory() { user_id: user.id, created: days_ago(days) }).await?;
    }

    app.command("koel:clean-up-duplicate-uploads")
        .await
        .assert_successful()
        .assert_output_contains("2 stale duplicate upload(s) removed");

    assert_eq!(DuplicateUpload::query().count().await?, 1);

    Ok(())
}

#[laravel::test]
async fn the_command_reports_nothing_when_no_stale_entries(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    create!(DuplicateUpload::factory() { user_id: user.id, created: days_ago(2) }).await?;

    app.command("koel:clean-up-duplicate-uploads")
        .await
        .assert_successful()
        .assert_output_contains("No stale duplicate uploads found.");

    assert_eq!(DuplicateUpload::query().count().await?, 1);

    Ok(())
}

#[laravel::test]
async fn the_command_respects_the_days_option(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    create!(DuplicateUpload::factory() { user_id: user.id, created: days_ago(4) }).await?;
    create!(DuplicateUpload::factory() { user_id: user.id, created: days_ago(2) }).await?;

    app.command("koel:clean-up-duplicate-uploads --days=3")
        .await
        .assert_successful()
        .assert_output_contains("1 stale duplicate upload(s) removed");

    assert_eq!(DuplicateUpload::query().count().await?, 1);

    Ok(())
}

#[laravel::test]
async fn the_command_rejects_an_invalid_days_option(app: Application) -> laravel::Result<()> {
    app.command("koel:clean-up-duplicate-uploads --days=0")
        .await
        .assert_failed()
        .assert_output_contains("must be a positive integer");

    app.command("koel:clean-up-duplicate-uploads --days=abc")
        .await
        .assert_failed()
        .assert_output_contains("must be a positive integer");

    Ok(())
}

/// PHP's `(int)` on the option, as the command reads it.
#[test]
fn days_option_is_cast_like_php() {
    assert_eq!(php_int(&json!("0")), 0);
    assert_eq!(php_int(&json!("abc")), 0);
    assert_eq!(php_int(&json!("3")), 3);
    assert_eq!(php_int(&json!("7")), 7);
}
