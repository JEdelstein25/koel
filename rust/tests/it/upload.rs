//! Port of tests/Feature/UploadTest.php, tests/Feature/KoelPlus/UploadTest.php,
//! tests/Unit/Services/Upload/UploadServiceTest.php and
//! tests/Unit/Exceptions/SongUploadFailedExceptionTest.php: `POST api/upload`.
//!
//! PHP's UploadServiceTest mocks the scanner and song service; here the service scans real files,
//! with a fake storage that hands out a given reference. Its duplicate case comes with #116.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use app::enums::{Edition, SongStorageType};
use app::jobs::AnalyzeSongAudio;
use app::media::scanning::tags::UnreadableMediaFile;
use app::media::storage::{SongStorage, UploadReference};
use app::media::upload::{self, SongUploadFailed};
use app::models::{Audit, DuplicateUpload, Setting, Song, Transcode, User};
use app::rules::is_supported_audio_file_name;
use app::services::license::LicenseStatus;
use app::services::{library_summary_service, token_manager, user_service};
use async_trait::async_trait;
use laravel::db::{self, col};
use laravel::http::client::Attachment;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::{broadcast, process, queue, storage};
use serde_json::{Value, json};

fn song_file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/songs").join(name)
}

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

/// A media path of its own, set as the `media_path` setting.
async fn media_path() -> laravel::Result<tempfile::TempDir> {
    let media = tempfile::tempdir()?;
    let path = std::fs::canonicalize(media.path())?.to_string_lossy().into_owned();
    Setting::set("media_path", json!(path), None).await?;

    Ok(media)
}

async fn upload(app: &Application, user: &User, source: &str, name: &str) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    Ok(app
        .post("/api/upload")
        .token(token)
        .header("accept", "application/json")
        .attach("file", Attachment::from_data(std::fs::read(song_file(source))?, name))
        .await)
}

async fn post_json(app: &Application, user: &User, body: Value) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    Ok(app
        .post("/api/upload")
        .token(token)
        .header("accept", "application/json")
        .json(body)
        .await)
}

// ---------------------------------------------------------------- UploadTest

#[laravel::test]
async fn unauthorized_post(app: Application) -> laravel::Result<()> {
    let _media = media_path().await?;

    upload(&app, &User::factory().create().await?, "full.mp3", "song.mp3")
        .await?
        .assert_forbidden();

    Ok(())
}

#[laravel::test]
async fn upload_fails_if_media_path_is_not_set(app: Application) -> laravel::Result<()> {
    Setting::set("media_path", json!(""), None).await?;

    let response = upload(&app, &User::factory().admin().create().await?, "full.mp3", "song.mp3").await?;
    response.assert_forbidden();
    // `MediaPathNotSetException` has no message.
    assert_eq!(response.json(), json!({ "message": "" }));

    Ok(())
}

#[laravel::test]
async fn upload_successful(app: Application) -> laravel::Result<()> {
    let _images = storage::fake("images")?;
    let media = media_path().await?;
    let admin = User::factory().admin().create().await?;

    let response = upload(&app, &admin, "full.mp3", "song.mp3").await?;
    response.assert_ok();
    let body: Value = response.json();
    let song = Song::query().first_or_fail().await?;
    assert_eq!(body["song"]["id"], json!(song.id.as_str()));
    assert_eq!(body["song"]["album_id"], body["album"]["id"]);
    assert_eq!(body["album"]["type"], json!("albums"));
    assert_eq!(body["upload_key"], Value::Null);

    // Community: the admin's upload folder, the song private.
    let expected = std::fs::canonicalize(media.path())?.join(format!("__KOEL_UPLOADS_${}__/song.mp3", admin.id));
    assert_eq!(song.path, expected.to_string_lossy());
    assert!(expected.is_file());
    assert_eq!((song.owner_id, song.is_public), (Some(admin.id), false));
    assert!(library_summary_service::get_library_changed_at().await?.is_some());

    // The request's writes are audited, though the scan runs on a thread of its own: the song's
    // creation, then its folder, as PHP's save lists them.
    let audits = Audit::query()
        .filter(Audit::auditable_id.eq(song.id.as_str()))
        .order_by(Audit::id)
        .get()
        .await?;
    let events: Vec<&str> = audits.iter().map(|audit| audit.event.as_str()).collect();
    assert_eq!(events, ["created", "updated"]);
    assert!(
        audits
            .iter()
            .all(|audit| audit.url.as_deref().is_some_and(|url| url.ends_with("/api/upload")))
    );
    assert_eq!(audits[1].old_values.as_deref(), Some(r#"{"folder_id":null,"storage":null}"#));
    assert_eq!(
        audits[1].new_values,
        Some(format!(r#"{{"folder_id":"{}","storage":""}}"#, song.folder_id.as_ref().unwrap().as_str()))
    );

    Ok(())
}

#[laravel::test]
async fn untagged_upload_stored_under_a_clashing_name_is_titled_after_the_uploaded_file(
    app: Application,
) -> laravel::Result<()> {
    let _media = media_path().await?;
    // Duplicate detection is on by default; the second upload would be a duplicate of the first.
    let mut admin = User::factory().admin().create().await?;
    user_service::update_preferences(&mut admin, |mut preferences| {
        preferences.detect_duplicate_uploads = false;

        Ok(preferences)
    })
    .await?;

    for _ in 0..2 {
        upload(&app, &admin, "blank.mp3", "Untagged Song.mp3").await?.assert_ok();
    }

    let titled = db::table("songs").filter(col("title").eq("Untagged Song")).count().await?;
    assert_eq!(titled, 2);
    // The second file is stored behind a hash, as PHP names it.
    let paths: Vec<String> = db::table("songs").pluck("path").await?;
    assert!(paths.iter().any(|path| path.ends_with("/Untagged Song.mp3")));
    assert!(paths.iter().any(|path| {
        let name = Path::new(path).file_name().unwrap().to_string_lossy();
        name.len() == "123456_Untagged Song.mp3".len() && name.ends_with("_Untagged Song.mp3")
    }));

    Ok(())
}

fn in_demo_mode() -> Application {
    app::testing::configure().with_env("KOEL_DEMO", "true").create()
}

#[laravel::test(app = in_demo_mode)]
async fn upload_disabled_in_demo_mode(app: Application) -> laravel::Result<()> {
    let _media = media_path().await?;

    let response = upload(&app, &User::factory().manager().create().await?, "full.mp3", "song.mp3").await?;
    response.assert_forbidden();
    assert_eq!(
        response.json(),
        json!({ "message": "This action is disabled in demo mode." })
    );
    assert_eq!(Song::query().count().await?, 0);

    Ok(())
}

// ---------------------------------------------------------------- KoelPlus/UploadTest

#[laravel::test]
async fn plus_upload(app: Application) -> laravel::Result<()> {
    plus(&app);
    let _images = storage::fake("images")?;
    let media = media_path().await?;
    let user = User::factory().create().await?;

    upload(&app, &user, "full.mp3", "song.mp3").await?.assert_ok();

    let directory = media.path().join(format!("__KOEL_UPLOADS_${}__", user.id));
    assert!(directory.is_dir());
    assert!(directory.join("song.mp3").is_file());
    let song = Song::query().first_or_fail().await?;
    assert_eq!((song.owner_id, song.is_public), (Some(user.id), false));

    Ok(())
}

#[laravel::test]
async fn guests_cannot_upload(app: Application) -> laravel::Result<()> {
    plus(&app);
    let _media = media_path().await?;
    let guest = User::factory().guest().create().await?;

    upload(&app, &guest, "full.mp3", "song.mp3").await?.assert_forbidden();
    assert_eq!(Song::query().filter(Song::owner_id.eq(guest.id)).count().await?, 0);

    Ok(())
}

// ---------------------------------------------------------------- validation and queueing

#[laravel::test]
async fn validation_comes_before_the_policy(app: Application) -> laravel::Result<()> {
    let _media = media_path().await?;
    let user = User::factory().create().await?;

    // Not an audio file, by its content whatever its name.
    let response = upload(&app, &user, "../../README.md", "song.mp3").await?;
    response.assert_unprocessable();
    assert_eq!(
        response.json(),
        json!({ "message": "Unsupported audio file", "errors": { "file": ["Unsupported audio file"] } })
    );

    // A missing or empty file: only `required` reports.
    for body in [json!({}), json!({ "file": null }), json!({ "file": "" }), json!({ "file": [] })] {
        let response = post_json(&app, &user, body.clone()).await?;
        response.assert_unprocessable();
        assert_eq!(
            response.json(),
            json!({ "message": "The file field is required.", "errors": { "file": ["The file field is required."] } }),
            "{body}"
        );
    }

    Ok(())
}

fn without_debug() -> Application {
    app::testing::configure().with_env("APP_DEBUG", "false").create()
}

/// PHP's rule calls `getRealPath()` on whatever `file` is, so anything present but not a file is
/// its `Error`.
#[laravel::test(app = without_debug)]
async fn a_file_field_that_is_not_a_file_is_a_server_error(app: Application) -> laravel::Result<()> {
    let _media = media_path().await?;
    let admin = User::factory().admin().create().await?;

    for body in [json!({ "file": "song.mp3" }), json!({ "file": 1 }), json!({ "file": false }), json!({ "file": ["a"] })] {
        post_json(&app, &admin, body.clone()).await?.assert_status(500);
    }

    Ok(())
}

#[laravel::test]
async fn an_unreadable_upload_is_undone_with_its_reason(app: Application) -> laravel::Result<()> {
    let media = media_path().await?;
    let admin = User::factory().admin().create().await?;

    // libmagic calls it FLAC, but there's no audio in it for the scanner.
    let token = token_manager::create_token(&admin, &["*"]).await?.plain_text_token;
    let response = app
        .post("/api/upload")
        .token(token)
        .header("accept", "application/json")
        .attach("file", Attachment::from_data([b"fLaC".as_slice(), &[0; 100]].concat(), "broken.flac"))
        .await;

    response.assert_status(400);
    assert_eq!(Song::query().count().await?, 0);
    let stored = media.path().join(format!("__KOEL_UPLOADS_${}__/broken.flac", admin.id));
    assert!(!stored.exists(), "the upload is undone");
    let body: Value = response.json();
    let message = body["message"].as_str().unwrap_or_default().to_owned();
    assert!(!message.is_empty() && message != SongUploadFailed::GENERIC_USER_FACING_MESSAGE, "{message}");

    Ok(())
}

fn queueing() -> Application {
    app::testing::configure()
        .with_envs([
            ("QUEUE_CONNECTION", "database"),
            ("BROADCAST_CONNECTION", "reverb"),
            ("REVERB_APP_ID", "koel"),
            ("REVERB_APP_KEY", "koel-reverb-key"),
            ("REVERB_APP_SECRET", "koel-reverb-secret"),
        ])
        .create()
}

#[laravel::test(app = queueing)]
async fn a_queued_upload_answers_202_and_broadcasts_the_song(app: Application) -> laravel::Result<()> {
    let broadcasts = broadcast::fake();
    let _images = storage::fake("images")?;
    let _media = media_path().await?;
    let admin = User::factory().admin().create().await?;

    let response = upload(&app, &admin, "full.mp3", "song.mp3").await?;
    response.assert_status(202);
    assert_eq!(response.text(), "");
    assert_eq!(Song::query().count().await?, 0);

    app.command("queue:work database --stop-when-empty").await;

    let song = Song::query().first_or_fail().await?;
    let records = broadcasts.broadcast_named("song.uploaded");
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].channels,
        [format!("private-user.{}", admin.public_id.as_deref().unwrap())]
    );
    assert_eq!(records[0].payload["song"]["id"], json!(song.id.as_str()));
    assert_eq!(records[0].payload["album"]["id"], records[0].payload["song"]["album_id"]);
    assert_eq!(records[0].payload["upload_key"], Value::Null);

    Ok(())
}

#[laravel::test(app = queueing)]
async fn a_queued_upload_is_pushed_with_its_file_and_uploader(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let _media = media_path().await?;
    let admin = User::factory().admin().create().await?;

    upload(&app, &admin, "full.mp3", "Song Name.mp3").await?.assert_status(202);

    queue.assert_pushed_where::<app::jobs::HandleSongUpload>(|job| {
        job.uploader_id == admin.id
            && job.file_path.file_name().is_some_and(|name| name == "Song Name.mp3")
            && job.file_path.is_file()
    });

    Ok(())
}

// ---------------------------------------------------------------- UploadServiceTest

/// A storage that hands out a given reference and records what it undoes and deletes.
struct FakeStorage {
    kind: SongStorageType,
    reference: UploadReference,
    must_delete: bool,
    undone: Mutex<Vec<UploadReference>>,
    deleted: Mutex<Vec<(String, bool)>>,
}

impl FakeStorage {
    fn new(kind: SongStorageType, location: &str, local_path: &Path, must_delete: bool) -> Self {
        Self {
            kind,
            reference: UploadReference {
                location: location.to_owned(),
                local_path: local_path.to_owned(),
                original_file_name: local_path.file_name().unwrap().to_string_lossy().into_owned(),
            },
            must_delete,
            undone: Mutex::new(Vec::new()),
            deleted: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl SongStorage for FakeStorage {
    fn storage_type(&self) -> SongStorageType {
        self.kind
    }

    async fn store_uploaded_file(&self, _: &Path, _: &User) -> laravel::Result<UploadReference> {
        Ok(self.reference.clone())
    }

    async fn undo_upload(&self, reference: &UploadReference) -> laravel::Result<()> {
        self.undone.lock().unwrap().push(reference.clone());
        Ok(())
    }

    async fn delete(&self, location: &str, backup: bool) -> laravel::Result<()> {
        self.deleted.lock().unwrap().push((location.to_owned(), backup));
        Ok(())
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

fn copy_of(name: &str, directory: &Path) -> PathBuf {
    let path = directory.join(name);
    std::fs::copy(song_file(name), &path).unwrap();
    path
}

#[laravel::test]
async fn handle_upload(_app: Application) -> laravel::Result<()> {
    let _images = storage::fake("images")?;
    // Local songs get folders under the media path.
    let directory = media_path().await?;
    let file = copy_of("full.mp3", &std::fs::canonicalize(directory.path())?);
    let storage = FakeStorage::new(SongStorageType::Local, &file.to_string_lossy(), &file, false);
    let uploader = User::factory().create().await?;

    let song = upload::handle_upload(&storage, Path::new("/tmp/ignored.mp3"), &uploader).await?;

    assert_eq!(song.path, file.to_string_lossy());
    assert_eq!(song.owner_id, Some(uploader.id));
    assert!(file.is_file(), "local storage keeps its file");
    assert!(library_summary_service::get_library_changed_at().await?.is_some());

    Ok(())
}

#[laravel::test]
async fn upload_updates_song_path_and_storage_and_deletes_the_temporary_copy(
    _app: Application,
) -> laravel::Result<()> {
    let _images = storage::fake("images")?;
    let directory = tempfile::tempdir()?;
    let file = copy_of("full.mp3", directory.path());
    let storage = FakeStorage::new(SongStorageType::S3, "s3://koel/some-file.mp3", &file, true);

    let song = upload::handle_upload(&storage, &file, &User::factory().create().await?).await?;

    let song = Song::find_or_fail(song.id).await?;
    assert_eq!((song.path.as_str(), song.storage), ("s3://koel/some-file.mp3", SongStorageType::S3));
    assert!(!file.exists(), "the temporary local copy is deleted");

    Ok(())
}

#[laravel::test]
async fn undo_upload_on_failure(_app: Application) -> laravel::Result<()> {
    let directory = tempfile::tempdir()?;
    let file = directory.path().join("some-file.mp3");
    std::fs::write(&file, b"not audio")?;
    let storage = FakeStorage::new(SongStorageType::S3, "s3://koel/some-file.mp3", &file, true);

    let error = upload::handle_upload(&storage, &file, &User::factory().create().await?)
        .await
        .unwrap_err();

    assert!(error.downcast_ref::<SongUploadFailed>().is_some(), "{error:?}");
    assert_eq!(*storage.undone.lock().unwrap(), std::slice::from_ref(&storage.reference));
    assert!(!file.exists(), "the temporary copy goes even when the upload fails");
    assert_eq!(Song::query().count().await?, 0);

    Ok(())
}

fn transcode_and_analyze_on_remote() -> Application {
    let artifacts = tempfile::tempdir().unwrap().keep();
    app::testing::configure()
        .with_envs([
            ("STORAGE_DRIVER", "sftp"),
            ("FFMPEG_PATH", "/bin/sh"),
            ("TRANSCODE_ON_SCAN", "true"),
            ("TRANSCODE_FLAC", "true"),
            ("ANALYZE_AUDIO_ON_SCAN", "true"),
            ("QUEUE_CONNECTION", "database"),
            ("BROADCAST_CONNECTION", "reverb"),
            ("REVERB_APP_ID", "koel"),
            ("REVERB_APP_KEY", "koel-reverb-key"),
            ("REVERB_APP_SECRET", "koel-reverb-secret"),
            ("ARTIFACTS_PATH", artifacts.to_string_lossy().as_ref()),
        ])
        .create()
}

/// Port of `UploadServiceTest::transcodeAndAnalyzeTheTemporaryCopyBeforeDeletingIt`: a remote
/// driver's transcode reads the temporary local copy on the spot (and analysis is dispatched)
/// before `handle_stored_upload` deletes that copy.
#[laravel::test(app = transcode_and_analyze_on_remote)]
async fn transcode_and_analyze_the_temporary_copy_before_deleting_it(app: Application) -> laravel::Result<()> {
    plus(&app);
    let queue = queue::fake();
    let _images = storage::fake("images")?;
    let directory = tempfile::tempdir()?;
    let file = copy_of("full-vorbis-comments.flac", directory.path());
    let expected_input = file.to_string_lossy().into_owned();
    let saw_file_present = Arc::new(Mutex::new(false));
    let saw_flag = Arc::clone(&saw_file_present);

    let _processes = process::fake()
        .with("*-encoders", "")
        .with("*", move |invocation: &process::Invocation| {
            let args: Vec<String> = invocation
                .arguments()
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            if args.windows(2).any(|pair| pair[0] == "-i" && pair[1] == expected_input) {
                *saw_flag.lock().unwrap() = Path::new(&expected_input).is_file();
            }
            let destination = args.last().expect("a destination");
            std::fs::write(destination, b"fake m4a").expect("write fake transcode");
            process::result()
        });

    let storage = FakeStorage::new(
        SongStorageType::Sftp,
        "sftp://uploader__ulid__song.flac",
        &file,
        true,
    );

    let song = upload::handle_upload(&storage, &file, &User::factory().create().await?).await?;

    assert!(*saw_file_present.lock().unwrap(), "temporary copy existed during transcode");
    assert!(!file.exists(), "the temporary copy is deleted after transcoding");
    assert_eq!(
        Transcode::query().filter(Transcode::song_id.eq(song.id.clone())).count().await?,
        1
    );
    queue.assert_pushed_where::<AnalyzeSongAudio>(|job| job.song.id == song.id);

    Ok(())
}

#[laravel::test]
async fn discard_failed_stored_upload_deletes_only_unreferenced_files(_app: Application) -> laravel::Result<()> {
    let directory = tempfile::tempdir()?;
    let dummy = directory.path().join("song.mp3");
    let storage = FakeStorage::new(SongStorageType::S3, "s3://koel/unused.mp3", &dummy, true);

    upload::discard_failed_stored_upload(&storage, "s3://koel/orphan.mp3").await?;
    assert_eq!(*storage.deleted.lock().unwrap(), [("orphan.mp3".to_owned(), false)]);

    let song = create!(Song::factory() {
        path: "s3://koel/kept-song.mp3",
        storage: SongStorageType::S3,
    })
    .await?;
    upload::discard_failed_stored_upload(&storage, &song.path).await?;
    assert_eq!(storage.deleted.lock().unwrap().len(), 1);

    let user = User::factory().create().await?;
    let duplicate = create!(DuplicateUpload::factory() {
        user_id: user.id,
        existing_song_id: Some(song.id.clone()),
        location: "s3://koel/kept-dup.mp3",
        storage: SongStorageType::S3,
    })
    .await?;
    upload::discard_failed_stored_upload(&storage, &duplicate.location).await?;
    assert_eq!(storage.deleted.lock().unwrap().len(), 1);

    Ok(())
}

#[laravel::test]
async fn supported_audio_file_name_matches_php_extensions(_app: Application) -> laravel::Result<()> {
    for accepted in ["song.mp3", "SONG.FLAC", ".mp3", "dir/sub/track.m4a", "a.b.ogg"] {
        assert!(is_supported_audio_file_name(accepted), "should accept {accepted}");
    }
    for rejected in ["", "song", "song.", "dir.mp3/bar", "readme.txt", "cover.png"] {
        assert!(!is_supported_audio_file_name(rejected), "should reject {rejected}");
    }

    Ok(())
}

// ---------------------------------------------------------------- SongUploadFailedExceptionTest

async fn rendered_message(failed: &SongUploadFailed) -> (u16, Value) {
    let response = failed.render();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_http().into_body(), usize::MAX).await.unwrap();

    (status, serde_json::from_slice::<Value>(&bytes).unwrap()["message"].clone())
}

#[laravel::test]
async fn render_a_generic_message_for_a_wrapped_error(_app: Application) -> laravel::Result<()> {
    let failed = SongUploadFailed::from_error(laravel::Error::msg("copy(https://bucket.host/key): Failed"));

    assert_eq!(rendered_message(&failed).await, (400, json!("The file could not be processed.")));

    Ok(())
}

#[laravel::test]
async fn render_a_user_facing_message(_app: Application) -> laravel::Result<()> {
    let failed = SongUploadFailed::from_message(Some("The uploaded file could not be stored."));
    assert_eq!(
        rendered_message(&failed).await,
        (400, json!("The uploaded file could not be stored."))
    );

    let unknown = SongUploadFailed::from_message(None);
    assert_eq!(
        unknown.user_facing_message(),
        "An unknown error occurred while uploading the song."
    );

    Ok(())
}

#[laravel::test]
async fn render_the_reason_of_an_unreadable_media_file(_app: Application) -> laravel::Result<()> {
    let failed = SongUploadFailed::from_error(UnreadableMediaFile("Empty file".into()).into());

    assert_eq!(rendered_message(&failed).await, (400, json!("Empty file")));

    Ok(())
}

/// What koel logs at `ERROR`.
#[derive(Clone, Default)]
struct Errors(Arc<Mutex<Vec<String>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Errors {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        struct Message(String);
        impl tracing::field::Visit for Message {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                }
            }
        }

        if *event.metadata().level() == tracing::Level::ERROR && event.metadata().target().starts_with("app") {
            let mut message = Message(String::new());
            event.record(&mut message);
            self.0.lock().unwrap().push(message.0);
        }
    }
}

#[laravel::test]
async fn report_a_wrapped_error(_app: Application) -> laravel::Result<()> {
    let errors = Errors::default();
    let _guard = app::testing::log_to(errors.clone());

    SongUploadFailed::from_error(laravel::Error::msg("copy(https://bucket.host/key): Failed"));
    SongUploadFailed::from_message(Some("not reported"));

    assert_eq!(*errors.0.lock().unwrap(), ["copy(https://bucket.host/key): Failed"]);

    Ok(())
}
