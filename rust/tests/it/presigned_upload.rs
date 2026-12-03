//! Port of tests/Feature/KoelPlus/PresignedUploadTest.php and
//! tests/Unit/Jobs/HandlePresignedSongUploadJobTest.php: `POST api/upload/presign`,
//! `POST api/upload/complete` and `HandlePresignedSongUploadJob`.
//!
//! PHP's route tests fake the `s3` disk and mock `S3UploadUrlSigner` and the storage's
//! `getLocalPath`; here the signer signs offline (it contacts nothing), the faked disk holds the
//! objects, and a fake storage hands out a local copy. The job tests run against a fake storage
//! whose local path fails or whose deletes are recorded, as PHP's mocks do.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use app::enums::{Edition, SongStorageType};
use app::jobs::HandlePresignedSongUpload;
use app::media::scanning::tags;
use app::media::storage::{SongStorage, UploadReference};
use app::media::upload::{self, SongUploadFailed};
use app::models::{DuplicateUpload, Song, User};
use app::services::license::LicenseStatus;
use app::services::{token_manager, user_service};
use async_trait::async_trait;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::{broadcast, storage};
use serde_json::{Value, json};

const S3_ENV: [(&str, &str); 6] = [
    ("AWS_ACCESS_KEY_ID", "koel"),
    ("AWS_SECRET_ACCESS_KEY", "koel-secret"),
    ("AWS_REGION", "us-east-1"),
    ("AWS_BUCKET", "koel"),
    ("AWS_ENDPOINT", "http://127.0.0.1:9000"),
    ("AWS_USE_PATH_STYLE_ENDPOINT", "true"),
];

/// An application with the S3 storage configured, as PHP's test's
/// `config(['koel.storage_driver' => 's3'])` does. The tests fake the `s3` disk themselves, once,
/// since a second fake replaces the disk and orphans earlier handles.
fn s3_app() -> Application {
    app::testing::configure()
        .with_env("STORAGE_DRIVER", "s3")
        .with_envs(S3_ENV)
        .create()
}

/// [`s3_app`] with a presigned limit of 1 MB, as PHP's test sets `presigned_max_size` to 1024.
fn s3_app_1mb() -> Application {
    app::testing::configure()
        .with_env("STORAGE_DRIVER", "s3")
        .with_envs(S3_ENV)
        .with_env("PRESIGNED_UPLOAD_MAX_SIZE", "1")
        .create()
}

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

fn song_file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/songs").join(name)
}

async fn post_json(app: &Application, path: &str, user: &User, body: Value) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;

    Ok(app
        .post(path)
        .token(token)
        .header("accept", "application/json")
        .json(body)
        .await)
}

fn public_id(user: &User) -> String {
    user.public_id.clone().unwrap_or_default()
}

// ---------------------------------------------------------------- PresignedUploadTest

#[laravel::test(app = s3_app)]
async fn presign_an_upload(app: Application) -> laravel::Result<()> {
    plus(&app);
    let user = User::factory().create().await?;

    let response = post_json(
        &app,
        "/api/upload/presign",
        &user,
        json!({ "file_name": "song.mp3", "file_size": 1234 }),
    )
    .await?;
    response.assert_ok();
    let body: Value = response.json();
    for key in ["key", "url", "headers", "expires_at"] {
        assert!(body.get(key).is_some(), "{body}");
    }
    assert!(
        body["key"]
            .as_str()
            .is_some_and(|key| key.starts_with(&format!("pending/{}__", public_id(&user)))),
        "{body}"
    );
    assert_eq!(body["headers"], json!({ "If-None-Match": "*" }), "{body}");
    assert!(
        body["expires_at"]
            .as_str()
            .is_some_and(|expires| expires.len() == 25 && expires.ends_with("+00:00")),
        "{body}"
    );

    Ok(())
}

#[laravel::test(app = s3_app)]
async fn presigning_requires_a_file_name(app: Application) -> laravel::Result<()> {
    plus(&app);

    post_json(&app, "/api/upload/presign", &User::factory().create().await?, json!({ "file_size": 1234 }))
        .await?
        .assert_unprocessable();

    Ok(())
}

#[laravel::test(app = s3_app)]
async fn presigning_requires_a_file_size(app: Application) -> laravel::Result<()> {
    plus(&app);

    post_json(&app, "/api/upload/presign", &User::factory().create().await?, json!({ "file_name": "song.mp3" }))
        .await?
        .assert_unprocessable();

    Ok(())
}

#[laravel::test(app = s3_app)]
async fn presigning_refuses_a_file_larger_than_the_upload_limit(app: Application) -> laravel::Result<()> {
    plus(&app);

    // `koel.upload.presigned_max_size` is 2048 MB unless `PRESIGNED_UPLOAD_MAX_SIZE` says
    // otherwise; a byte over its own limit is the test's point either way.
    post_json(
        &app,
        "/api/upload/presign",
        &User::factory().create().await?,
        json!({ "file_name": "song.mp3", "file_size": 2147483649u64 }),
    )
    .await?
    .assert_unprocessable();

    Ok(())
}

#[laravel::test(app = s3_app)]
async fn presigning_allows_a_file_larger_than_php_upload_limit(app: Application) -> laravel::Result<()> {
    plus(&app);

    // PHP's upload limit is about 2 GB and this is at the presigned limit, one byte over it.
    post_json(
        &app,
        "/api/upload/presign",
        &User::factory().create().await?,
        json!({ "file_name": "song.flac", "file_size": 2147483648u64 }),
    )
    .await?
    .assert_ok();

    Ok(())
}

#[laravel::test(app = s3_app)]
async fn presigning_refuses_something_that_is_not_audio(app: Application) -> laravel::Result<()> {
    plus(&app);

    post_json(
        &app,
        "/api/upload/presign",
        &User::factory().create().await?,
        json!({ "file_name": "invoice.pdf", "file_size": 1234 }),
    )
    .await?
    .assert_unprocessable();

    Ok(())
}

/// PHP's `Str::lower(pathinfo(...))` takes an upper-case extension, and `TrimStrings` strips the
/// name's whitespace before the rules see it.
#[laravel::test(app = s3_app)]
async fn presigning_takes_an_upper_case_and_a_padded_name(app: Application) -> laravel::Result<()> {
    plus(&app);

    for file_name in ["SONG.MP3", " a.MP3 "] {
        post_json(
            &app,
            "/api/upload/presign",
            &User::factory().create().await?,
            json!({ "file_name": file_name, "file_size": 1234 }),
        )
        .await?
        .assert_ok();
    }

    Ok(())
}

/// The legacy app's answers for the odd inputs, captured against it: `required` alone for an empty
/// value, both rules' errors for a non-string scalar, a length rule over the string rule's
/// failure, and `numeric`'s, `integer`'s and `min`'s on the sizes PHP's `getSize` takes.
#[laravel::test(app = s3_app)]
async fn presigning_answers_like_php_on_odd_input(app: Application) -> laravel::Result<()> {
    plus(&app);
    let user = User::factory().create().await?;

    let cases: [(&str, Value, Value); 9] = [
        (
            "missing file name",
            json!({ "file_size": 1234 }),
            json!({ "message": "The file name field is required.", "errors": { "file_name": ["The file name field is required."] } }),
        ),
        (
            "empty file name",
            json!({ "file_name": "", "file_size": 1234 }),
            json!({ "message": "The file name field is required.", "errors": { "file_name": ["The file name field is required."] } }),
        ),
        (
            "number for a file name",
            json!({ "file_name": 123, "file_size": 1234 }),
            json!({ "message": "The file name must be a string. (and 1 more error)", "errors": { "file_name": ["The file name must be a string.", "Unsupported audio file"] } }),
        ),
        (
            "long file name",
            json!({ "file_name": "x".repeat(256), "file_size": 1234 }),
            json!({ "message": "The file name may not be greater than 255 characters. (and 1 more error)", "errors": { "file_name": ["The file name may not be greater than 255 characters.", "Unsupported audio file"] } }),
        ),
        (
            "no file size",
            json!({ "file_name": "song.mp3" }),
            json!({ "message": "The file size field is required.", "errors": { "file_size": ["The file size field is required."] } }),
        ),
        (
            "text for a file size",
            json!({ "file_name": "song.mp3", "file_size": "abc" }),
            json!({ "message": "The file size must be a number. (and 1 more error)", "errors": { "file_size": ["The file size must be a number.", "The file size must be an integer."] } }),
        ),
        (
            "float for a file size",
            json!({ "file_name": "song.mp3", "file_size": 1234.5 }),
            json!({ "message": "The file size must be an integer.", "errors": { "file_size": ["The file size must be an integer."] } }),
        ),
        (
            "true for a file size",
            json!({ "file_name": "song.mp3", "file_size": true }),
            json!({ "message": "The file size must be a number.", "errors": { "file_size": ["The file size must be a number."] } }),
        ),
        (
            "false for a file size",
            json!({ "file_name": "song.mp3", "file_size": false }),
            json!({ "message": "The file size must be a number. (and 2 more errors)", "errors": { "file_size": ["The file size must be a number.", "The file size must be an integer.", "The file size must be at least 1."] } }),
        ),
    ];

    for (name, body, expected) in cases {
        let response = post_json(&app, "/api/upload/presign", &user, body).await?;
        response.assert_unprocessable();
        assert_eq!(response.json(), expected, "{name}");
    }

    // Zero and a negative number are below `min:1`; a huge number is over the limit, in the
    // message with the configured limit itself.
    for (size, expected) in [
        (
            json!(0),
            json!({ "message": "The file size must be at least 1.", "errors": { "file_size": ["The file size must be at least 1."] } }),
        ),
        (
            json!(-5),
            json!({ "message": "The file size must be at least 1.", "errors": { "file_size": ["The file size must be at least 1."] } }),
        ),
        (
            json!(1e20),
            json!({ "message": "The file size must be an integer. (and 1 more error)", "errors": { "file_size": ["The file size must be an integer.", "The file size may not be greater than 2147483648."] } }),
        ),
    ] {
        let response = post_json(
            &app,
            "/api/upload/presign",
            &user,
            json!({ "file_name": "song.mp3", "file_size": size }),
        )
        .await?;
        response.assert_unprocessable();
        assert_eq!(response.json(), expected, "{size}");
    }

    // A non-empty list or object reaches PHP's `(string)` cast in the custom rule, a fatal error.
    for file_name in [json!(["x"]), json!({ "a": 1 })] {
        let response = post_json(
            &app,
            "/api/upload/presign",
            &user,
            json!({ "file_name": file_name, "file_size": 1234 }),
        )
        .await?;
        response.assert_status(500);
        assert_eq!(response.json()["message"], json!("Array to string conversion"));
    }

    Ok(())
}

#[laravel::test(app = s3_app)]
async fn complete_validation_answers_like_php(app: Application) -> laravel::Result<()> {
    plus(&app);
    let user = User::factory().create().await?;

    for (key, expected) in [
        (
            Value::Null,
            json!({ "message": "The key field is required.", "errors": { "key": ["The key field is required."] } }),
        ),
        (
            json!(123),
            json!({ "message": "The key must be a string.", "errors": { "key": ["The key must be a string."] } }),
        ),
    ] {
        let response = post_json(&app, "/api/upload/complete", &user, json!({ "key": key })).await?;
        response.assert_unprocessable();
        assert_eq!(response.json(), expected, "{key}");
    }

    Ok(())
}

#[laravel::test(app = s3_app)]
async fn complete_an_upload(app: Application) -> laravel::Result<()> {
    plus(&app);
    let user = User::factory().create().await?;
    let key = format!("pending/{}__random__song.mp3", public_id(&user));
    let disk = storage::fake("s3")?;
    disk.put(&key, std::fs::read(song_file("full.mp3"))?).await?;

    let response = post_json(&app, "/api/upload/complete", &user, json!({ "key": key })).await?;
    response.assert_ok();
    let body: Value = response.json();
    assert!(body.get("song").is_some() && body.get("album").is_some(), "{body}");

    let song = Song::query().first_or_fail().await?;
    let location = format!("s3://koel/{}__random__song.mp3", public_id(&user));
    assert_eq!(song.path, location);
    assert_eq!(song.owner_id, Some(user.id));
    disk.assert_missing(&key).await;
    disk.assert_exists(&location["s3://koel/".len()..]).await;

    Ok(())
}

#[laravel::test(app = s3_app)]
async fn an_untagged_upload_is_titled_after_the_uploaded_file(app: Application) -> laravel::Result<()> {
    plus(&app);
    let user = User::factory().create().await?;
    let key = format!("pending/{}__random__Untagged Song.mp3", public_id(&user));
    let disk = storage::fake("s3")?;
    disk.put(&key, std::fs::read(song_file("blank.mp3"))?).await?;

    let response = post_json(&app, "/api/upload/complete", &user, json!({ "key": key })).await?;
    response.assert_ok();
    assert_eq!(response.json()["song"]["title"], json!("Untagged Song"));

    Ok(())
}

#[laravel::test(app = s3_app)]
async fn does_not_broadcast_when_the_caller_already_gets_the_song(app: Application) -> laravel::Result<()> {
    plus(&app);
    let broadcasts = broadcast::fake();
    let user = User::factory().create().await?;
    let key = format!("pending/{}__random__song.mp3", public_id(&user));
    let disk = storage::fake("s3")?;
    disk.put(&key, std::fs::read(song_file("full.mp3"))?).await?;

    post_json(&app, "/api/upload/complete", &user, json!({ "key": key }))
        .await?
        .assert_ok();

    assert!(broadcasts.broadcast_named("song.uploaded").is_empty());

    Ok(())
}

#[laravel::test(app = s3_app)]
async fn refuses_to_complete_the_same_upload_twice(app: Application) -> laravel::Result<()> {
    plus(&app);
    let user = User::factory().create().await?;
    let key = format!("pending/{}__random__song.mp3", public_id(&user));
    let disk = storage::fake("s3")?;
    disk.put(&key, std::fs::read(song_file("full.mp3"))?).await?;
    let location = format!("s3://koel/{}__random__song.mp3", public_id(&user));

    post_json(&app, "/api/upload/complete", &user, json!({ "key": key.clone() }))
        .await?
        .assert_ok();
    let second = post_json(&app, "/api/upload/complete", &user, json!({ "key": key })).await?;
    second.assert_conflict();
    assert_eq!(
        second.json(),
        json!({ "message": "This upload has already been completed." })
    );

    assert_eq!(Song::query().filter(Song::path.eq(&location)).count().await?, 1);

    Ok(())
}

#[laravel::test(app = s3_app)]
async fn cannot_complete_someone_elses_upload(app: Application) -> laravel::Result<()> {
    plus(&app);
    let someone_else = User::factory().create().await?;
    let key = format!("pending/{}__random__song.mp3", public_id(&someone_else));
    let disk = storage::fake("s3")?;
    disk.put(&key, std::fs::read(song_file("full.mp3"))?).await?;

    let response = post_json(
        &app,
        "/api/upload/complete",
        &User::factory().create().await?,
        json!({ "key": key }),
    )
    .await?;
    response.assert_forbidden();
    assert_eq!(response.json(), json!({ "message": "" }));

    Ok(())
}

#[laravel::test(app = s3_app_1mb)]
async fn refuses_to_complete_an_object_larger_than_the_upload_limit(app: Application) -> laravel::Result<()> {
    plus(&app);
    let user = User::factory().create().await?;
    let key = format!("pending/{}__random__song.mp3", public_id(&user));
    let disk = storage::fake("s3")?;
    disk.put(&key, vec![0u8; 1024 * 1024 + 1]).await?;

    let response = post_json(&app, "/api/upload/complete", &user, json!({ "key": key })).await?;
    response.assert_status(413);
    assert_eq!(response.json(), json!({ "message": "The uploaded file is too large." }));

    Ok(())
}

// ---------------------------------------------------------------- HandlePresignedSongUploadJobTest

/// A storage like PHP's mocks: a local path it fails or hands out, and deletes it records.
struct FakeStorage {
    local_path: laravel::Result<PathBuf>,
    original_file_name: String,
    must_delete: bool,
    deleted: Mutex<Vec<String>>,
    delete_fails: bool,
}

impl FakeStorage {
    fn new(local_path: laravel::Result<PathBuf>) -> Self {
        Self {
            local_path,
            original_file_name: "song.mp3".to_owned(),
            must_delete: true,
            deleted: Mutex::new(Vec::new()),
            delete_fails: false,
        }
    }
}

#[async_trait]
impl SongStorage for FakeStorage {
    fn storage_type(&self) -> SongStorageType {
        SongStorageType::S3
    }

    async fn store_uploaded_file(&self, _: &Path, _: &User) -> laravel::Result<UploadReference> {
        unreachable!()
    }

    async fn undo_upload(&self, _: &UploadReference) -> laravel::Result<()> {
        Ok(())
    }

    async fn delete(&self, location: &str, _backup: bool) -> laravel::Result<()> {
        self.deleted.lock().unwrap().push(location.to_owned());

        if self.delete_fails {
            return Err(laravel::Error::msg("Not found"));
        }

        Ok(())
    }

    async fn test_setup(&self) -> laravel::Result<()> {
        unreachable!()
    }

    async fn local_path(&self, _location: &str) -> laravel::Result<PathBuf> {
        self.local_path.clone()
    }

    async fn file_size(&self, _: &str) -> laravel::Result<Option<u64>> {
        unreachable!()
    }

    fn original_file_name(&self, _location: &str) -> String {
        self.original_file_name.clone()
    }

    fn must_delete_temporary_local_file_after_upload(&self) -> bool {
        self.must_delete
    }
}

/// A song of the uploader's whose hash is the local file's, so the upload is a duplicate.
async fn song_with_the_files_hash(user: &User, file: &Path, location: &str) -> laravel::Result<()> {
    let mut uploader = user.clone();
    user_service::update_preferences(&mut uploader, |mut preferences| {
        preferences.detect_duplicate_uploads = true;

        Ok(preferences)
    })
    .await?;

    create!(Song::factory() {
        owner_id: user.id,
        path: location.to_owned(),
        storage: SongStorageType::S3,
        hash: tags::file_hash(file).unwrap(),
    })
    .await?;

    Ok(())
}

#[laravel::test]
async fn broadcast_a_queued_duplicate_instead_of_failing() -> laravel::Result<()> {
    s3_app().scope(async || -> laravel::Result<()> {
        let broadcasts = broadcast::fake();
        let directory = tempfile::tempdir()?;
        let file = directory.path().join("song.mp3");
        std::fs::copy(song_file("full.mp3"), &file)?;
        let storage = FakeStorage::new(Ok(file.clone()));
        let uploader = User::factory().create().await?;
        song_with_the_files_hash(&uploader, &file, "s3://koel/song.mp3").await?;

        let result =
            HandlePresignedSongUpload::run(&storage, "s3://koel/song.mp3", "pending/song.mp3", &uploader, true).await?;

        assert!(result.is_none());
        let records = broadcasts.broadcast_named("song.upload_duplicated");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].channels, ["private-user.".to_owned() + public_id(&uploader).as_str()]);
        let payload: Value = records[0].payload.clone();
        assert_eq!(payload["upload_key"], json!("pending/song.mp3"));
        assert!(payload["duplicate"].get("id").is_some(), "{payload}");
        // The duplicate upload is recorded, as PHP's exception carries its row.
        assert_eq!(DuplicateUpload::query().count().await?, 1);

        Ok(())
    })
    .await
}

#[laravel::test]
async fn rethrow_a_duplicate_when_run_inline() -> laravel::Result<()> {
    s3_app().scope(async || -> laravel::Result<()> {
        let directory = tempfile::tempdir()?;
        let file = directory.path().join("song.mp3");
        std::fs::copy(song_file("full.mp3"), &file)?;
        let storage = FakeStorage::new(Ok(file.clone()));
        let uploader = User::factory().create().await?;
        song_with_the_files_hash(&uploader, &file, "s3://koel/song.mp3").await?;

        let error = HandlePresignedSongUpload::run(&storage, "s3://koel/song.mp3", "pending/song.mp3", &uploader, false)
            .await
            .unwrap_err();

        assert!(error.downcast_ref::<upload::DuplicateSongUpload>().is_some(), "{error:?}");

        Ok(())
    })
    .await
}

#[laravel::test]
async fn delete_the_stored_file_when_the_local_copy_fails_for_good() -> laravel::Result<()> {
    s3_app().scope(async || -> laravel::Result<()> {
        let broadcasts = broadcast::fake();
        let storage = FakeStorage::new(Err(laravel::Error::msg("Permission denied")));
        let uploader = User::factory().create().await?;

        let error = HandlePresignedSongUpload::run(&storage, "s3://koel/song.mp3", "pending/song.mp3", &uploader, true)
            .await
            .unwrap_err();
        HandlePresignedSongUpload::on_failed(
            true,
            &storage,
            "s3://koel/song.mp3",
            "pending/song.mp3",
            Some(&uploader),
            &error,
        )
        .await?;

        assert_eq!(*storage.deleted.lock().unwrap(), ["song.mp3".to_owned()]);
        let records = broadcasts.broadcast_named("song.upload_failed");
        assert_eq!(records.len(), 1);
        let payload: Value = records[0].payload.clone();
        assert_eq!(
            payload,
            json!({ "upload_key": "pending/song.mp3", "message": "The file could not be processed." })
        );

        Ok(())
    })
    .await
}

#[laravel::test]
async fn hide_an_internal_error_from_the_uploader() -> laravel::Result<()> {
    s3_app().scope(async || -> laravel::Result<()> {
        let broadcasts = broadcast::fake();
        let storage = FakeStorage::new(Err(laravel::Error::msg("Permission denied")));
        let uploader = User::factory().create().await?;

        HandlePresignedSongUpload::on_failed(
            true,
            &storage,
            "s3://koel/song.mp3",
            "pending/song.mp3",
            Some(&uploader),
            &laravel::Error::msg("copy(https://bucket.host/key): Failed"),
        )
        .await?;

        let records = broadcasts.broadcast_named("song.upload_failed");
        assert_eq!(records.len(), 1);
        let payload: Value = records[0].payload.clone();
        assert_eq!(payload["message"], json!("The file could not be processed."));

        Ok(())
    })
    .await
}

#[laravel::test]
async fn show_a_user_facing_error_to_the_uploader() -> laravel::Result<()> {
    s3_app().scope(async || -> laravel::Result<()> {
        let broadcasts = broadcast::fake();
        let storage = FakeStorage::new(Err(laravel::Error::msg("Permission denied")));
        let uploader = User::factory().create().await?;
        let error: laravel::Error = SongUploadFailed::from_message(Some("The uploaded file could not be stored.")).into();

        HandlePresignedSongUpload::on_failed(
            true,
            &storage,
            "s3://koel/song.mp3",
            "pending/song.mp3",
            Some(&uploader),
            &error,
        )
        .await?;

        let records = broadcasts.broadcast_named("song.upload_failed");
        assert_eq!(records.len(), 1);
        let payload: Value = records[0].payload.clone();
        assert_eq!(payload["message"], json!("The uploaded file could not be stored."));

        Ok(())
    })
    .await
}

#[laravel::test]
async fn keep_a_duplicate_upload_when_failing_for_good() -> laravel::Result<()> {
s3_app().scope(async || -> laravel::Result<()> {
    let broadcasts = broadcast::fake();
    let uploader = User::factory().create().await?;
    create!(DuplicateUpload::factory() {
        user_id: uploader.id,
        location: "s3://koel/song.mp3",
    })
    .await?;
    let storage = FakeStorage::new(Err(laravel::Error::msg("Permission denied")));

    // PHP's test calls failed() without setJob(), so wasQueued() is false.
    HandlePresignedSongUpload::on_failed(
        false,
        &storage,
        "s3://koel/song.mp3",
        "pending/song.mp3",
        Some(&uploader),
        &laravel::Error::msg("Broadcast failed"),
    )
    .await?;

        assert!(storage.deleted.lock().unwrap().is_empty());
        assert!(broadcasts.broadcast_named("song.upload_failed").is_empty());

        Ok(())
    })
    .await
}

#[laravel::test]
async fn keep_a_stored_song_file_when_failing_for_good() -> laravel::Result<()> {
    s3_app().scope(async || -> laravel::Result<()> {
        let broadcasts = broadcast::fake();
        let uploader = User::factory().create().await?;
        create!(Song::factory() {
            owner_id: uploader.id,
            path: "s3://koel/song.mp3",
            storage: SongStorageType::S3,
        })
        .await?;
        let storage = FakeStorage::new(Err(laravel::Error::msg("Permission denied")));

        // PHP's test calls failed() without setJob(), so wasQueued() is false.
        HandlePresignedSongUpload::on_failed(
            false,
            &storage,
            "s3://koel/song.mp3",
            "pending/song.mp3",
            Some(&uploader),
            &laravel::Error::msg("Broadcast failed"),
        )
        .await?;

        assert!(storage.deleted.lock().unwrap().is_empty());
        assert!(broadcasts.broadcast_named("song.upload_failed").is_empty());

        Ok(())
    })
    .await
}

#[laravel::test]
async fn still_report_the_failure_when_the_stored_file_cannot_be_deleted() -> laravel::Result<()> {
    s3_app().scope(async || -> laravel::Result<()> {
        let broadcasts = broadcast::fake();
        let storage = FakeStorage {
            delete_fails: true,
            ..FakeStorage::new(Err(laravel::Error::msg("Permission denied")))
        };
        let uploader = User::factory().create().await?;

        HandlePresignedSongUpload::on_failed(
            true,
            &storage,
            "s3://koel/song.mp3",
            "pending/song.mp3",
            Some(&uploader),
            &laravel::Error::msg("Permission denied"),
        )
        .await?;

        assert_eq!(*storage.deleted.lock().unwrap(), ["song.mp3".to_owned()]);
        assert_eq!(broadcasts.broadcast_named("song.upload_failed").len(), 1);

        Ok(())
    })
    .await
}

#[laravel::test]
async fn skip_the_failure_broadcast_when_run_inline() -> laravel::Result<()> {
    s3_app().scope(async || -> laravel::Result<()> {
        let broadcasts = broadcast::fake();
        let storage = FakeStorage::new(Err(laravel::Error::msg("Permission denied")));
        let uploader = User::factory().create().await?;

        HandlePresignedSongUpload::on_failed(
            false,
            &storage,
            "s3://koel/song.mp3",
            "pending/song.mp3",
            Some(&uploader),
            &laravel::Error::msg("Permission denied"),
        )
        .await?;

        assert_eq!(*storage.deleted.lock().unwrap(), ["song.mp3".to_owned()]);
        assert!(broadcasts.broadcast_named("song.upload_failed").is_empty());

        Ok(())
    })
    .await
}
