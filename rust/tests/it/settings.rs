//! Port of tests/Feature/MediaPathSettingTest.php, tests/Feature/BrandingSettingTest.php,
//! tests/Feature/KoelPlus/BrandingSettingTest.php and the media-path cases of
//! tests/Integration/Services/SettingServiceTest.php: `PUT api/settings/media-path` and
//! `PUT api/settings/branding`.
//!
//! PHP's MediaPathSettingTest mocks the scanner; here the route scans a folder with one song.

use std::sync::Arc;

use app::enums::Edition;
use app::media::scanning::completion::MediaScanCompleted;
use app::models::{Audit, Organization, Setting, Song, User};
use app::services::license::LicenseStatus;
use app::services::{setting_service, token_manager};
use laravel::db;
use laravel::event;
use laravel::storage;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// tests/Helpers.php's `minimal_base64_encoded_image()`: an 8×8 PNG.
const MINIMAL_IMAGE: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAgAAAAIAQMAAAD+wSzIAAAABlBMVEX///+/v7+jQ3Y5AAAADklEQVQI12P4AIX8EAgALgAD/aNpbtEAAAAASUVORK5CYII";

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

async fn put(app: &Application, path: &str, user: &User, body: Value) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    Ok(app
        .put(path)
        .token(token)
        .header("accept", "application/json")
        .json(body)
        .await)
}

async fn media_path_setting() -> laravel::Result<Option<Value>> {
    Setting::get("media_path", None).await
}

async fn branding_setting(organization: &Organization) -> laravel::Result<Value> {
    Ok(Setting::get("branding", Some(organization)).await?.unwrap_or(Value::Null))
}

async fn set_old_branding() -> laravel::Result<Organization> {
    let organization = Organization::default_organization().await?;
    Setting::set(
        "branding",
        json!({ "name": "Koel", "logo": "old-logo.png", "cover": "old-cover.png" }),
        Some(&organization),
    )
    .await?;

    Ok(organization)
}

fn image_url(file_name: &str) -> String {
    app::helpers::image_storage_url(Some(file_name)).expect("a URL")
}

fn is_url(value: &Value) -> bool {
    value.as_str().is_some_and(|value| url::Url::parse(value).is_ok())
}

// ---------------------------------------------------------------- media path

#[laravel::test]
async fn save_the_media_path_and_scan_it(app: Application) -> laravel::Result<()> {
    let events = event::fake().only::<MediaScanCompleted>();
    let media = tempfile::tempdir()?;
    let path = std::fs::canonicalize(media.path())?.to_string_lossy().into_owned();
    let admin = User::factory().admin().create().await?;

    let _images = storage::fake("images")?;
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/songs/full.mp3"),
        media.path().join("full.mp3"),
    )?;

    // Repeated and trailing separators go. New songs are public and owned by the admin.
    put(&app, "/api/settings/media-path", &admin, json!({ "path": format!("{path}//") }))
        .await?
        .assert_status(204);

    assert_eq!(media_path_setting().await?, Some(json!(path)));
    events.assert_dispatched::<MediaScanCompleted>();
    let song = Song::query().first_or_fail().await?;
    assert_eq!((song.owner_id, song.is_public), (Some(admin.id), true));

    Ok(())
}

#[laravel::test]
async fn the_scan_audits_songs_with_their_full_length_as_php_does(app: Application) -> laravel::Result<()> {
    // getID3 reads 10.083265306122449 s; PDO stores 14 digits. PHP's audits list the value it set,
    // and a rescan of the modified file lists the length again although the stored digits stay
    // the same, because Eloquent counts the difference as a change (#244). The scan runs on its
    // own thread (#245) and still writes the request's audits.
    let media = tempfile::tempdir()?;
    let path = std::fs::canonicalize(media.path())?.to_string_lossy().into_owned();
    let admin = User::factory().admin().create().await?;
    let _images = storage::fake("images")?;
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/songs/full-vorbis-comments.flac"),
        media.path().join("song.flac"),
    )?;
    let song_audits = || Audit::query().filter(Audit::auditable_type.eq("playable")).order_by(Audit::id.asc()).get();

    put(&app, "/api/settings/media-path", &admin, json!({ "path": path })).await?.assert_status(204);
    let song = Song::query().first_or_fail().await?;
    assert_eq!(song.length, 10.083_265_306_122);
    let created = song_audits().await?;
    assert_eq!(created.len(), 1);
    assert!(created[0].new_values.as_deref().unwrap().contains(r#""length":10.083265306122449,"#));

    db::table("songs").update(db::values! { mtime: song.mtime - 1 }).await?;
    put(&app, "/api/settings/media-path", &admin, json!({ "path": path })).await?.assert_status(204);

    let audits = song_audits().await?;
    assert_eq!(audits.len(), 2);
    assert_eq!(audits[1].event, "updated");
    assert_eq!(audits[1].old_values.as_deref(), Some(format!(r#"{{"length":10.083265306122,"mtime":{}}}"#, song.mtime - 1).as_str()));
    assert_eq!(audits[1].new_values.as_deref(), Some(format!(r#"{{"length":10.083265306122449,"mtime":{}}}"#, song.mtime).as_str()));
    assert_eq!(Song::query().first_or_fail().await?.length, 10.083_265_306_122);

    Ok(())
}

#[laravel::test]
async fn non_admin_cannot_save_the_media_path(app: Application) -> laravel::Result<()> {
    let media = tempfile::tempdir()?;
    let path = media.path().to_string_lossy();

    for user in [User::factory().create().await?, User::factory().manager().create().await?] {
        put(&app, "/api/settings/media-path", &user, json!({ "path": path }))
            .await?
            .assert_forbidden();
    }
    // The seed's empty setting stays.
    assert_eq!(media_path_setting().await?, Some(json!("")));

    Ok(())
}

fn on_s3() -> Application {
    app::testing::configure().with_env("STORAGE_DRIVER", "s3").create()
}

#[laravel::test(app = on_s3)]
async fn media_path_cannot_be_set_for_cloud_storage(app: Application) -> laravel::Result<()> {
    let media = tempfile::tempdir()?;
    let admin = User::factory().admin().create().await?;

    put(&app, "/api/settings/media-path", &admin, json!({ "path": media.path().to_string_lossy() }))
        .await?
        .assert_status(422)
        .assert_invalid_messages(&[("path", "Media path is not required for non-local storage.")]);

    Ok(())
}

#[laravel::test]
async fn media_path_validation_answers_as_php(app: Application) -> laravel::Result<()> {
    let admin = User::factory().admin().create().await?;

    // Blank text is null after ConvertEmptyStringsToNull, which both rules refuse.
    for path in [json!("   "), json!(null), json!(42)] {
        put(&app, "/api/settings/media-path", &admin, json!({ "path": path }))
            .await?
            .assert_status(422)
            .assert_invalid_messages(&[
                ("path", "The path must be a string."),
                ("path", "Media path is required for local storage."),
            ]);
    }
    put(&app, "/api/settings/media-path", &admin, json!({ "path": "/nonexistent/koel" }))
        .await?
        .assert_status(422)
        .assert_invalid_messages(&[("path", "Media path is required for local storage.")]);

    // Validation skips a missing path, which `updateMediaPath(string)` then refuses: PHP's 500,
    // after the permission check.
    put(&app, "/api/settings/media-path", &admin, json!({}))
        .await?
        .assert_status(500);
    put(&app, "/api/settings/media-path", &User::factory().create().await?, json!({}))
        .await?
        .assert_forbidden();
    // The seed's empty setting stays.
    assert_eq!(media_path_setting().await?, Some(json!("")));

    Ok(())
}

// SettingServiceTest's updateMediaPath cases

#[laravel::test]
async fn update_media_path_strips_the_trailing_separator(_app: Application) -> laravel::Result<()> {
    setting_service::update_media_path("/foo/bar/").await?;
    assert_eq!(media_path_setting().await?, Some(json!("/foo/bar")));

    Ok(())
}

#[laravel::test]
async fn update_media_path_collapses_repeated_separators(_app: Application) -> laravel::Result<()> {
    setting_service::update_media_path("//foo///bar//").await?;
    assert_eq!(media_path_setting().await?, Some(json!("/foo/bar")));

    Ok(())
}

#[laravel::test]
async fn update_media_path_preserves_the_root(_app: Application) -> laravel::Result<()> {
    setting_service::update_media_path("///").await?;
    assert_eq!(media_path_setting().await?, Some(json!("/")));

    Ok(())
}

// ---------------------------------------------------------------- branding

#[laravel::test]
async fn branding_is_not_accessible_in_community(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Community) as Arc<dyn LicenseStatus>);
    let admin = User::factory().admin().create().await?;

    put(
        &app,
        "/api/settings/branding",
        &admin,
        json!({ "name": "Little Bird", "logo": MINIMAL_IMAGE, "cover": MINIMAL_IMAGE }),
    )
    .await?
    .assert_not_found();

    Ok(())
}

#[laravel::test]
async fn update_branding_from_default(app: Application) -> laravel::Result<()> {
    plus(&app);
    let disk = storage::fake("images")?;
    let admin = User::factory().admin().create().await?;

    put(
        &app,
        "/api/settings/branding",
        &admin,
        json!({ "name": "Little Bird", "logo": MINIMAL_IMAGE, "cover": MINIMAL_IMAGE }),
    )
    .await?
    .assert_status(204);

    let branding = branding_setting(&Organization::default_organization().await?).await?;
    assert_eq!(branding["name"], "Little Bird");
    for image in ["logo", "cover"] {
        assert!(is_url(&branding[image]), "{image}: {}", branding[image]);
        let file_name = branding[image].as_str().unwrap().rsplit('/').next().unwrap();
        assert!(disk.exists(file_name).await?, "{image} is stored");
    }

    Ok(())
}

#[laravel::test]
async fn update_branding_with_no_logo_or_cover_changes(app: Application) -> laravel::Result<()> {
    plus(&app);
    let organization = set_old_branding().await?;
    let admin = User::factory().admin().create().await?;

    put(
        &app,
        "/api/settings/branding",
        &admin,
        json!({ "name": "Little Bird", "logo": image_url("old-logo.png"), "cover": image_url("old-cover.png") }),
    )
    .await?
    .assert_status(204);

    let branding = branding_setting(&organization).await?;
    assert_eq!(branding["name"], "Little Bird");
    assert_eq!(branding["logo"], image_url("old-logo.png"));
    assert_eq!(branding["cover"], image_url("old-cover.png"));

    Ok(())
}

#[laravel::test]
async fn update_branding_replacing_logo_and_cover(app: Application) -> laravel::Result<()> {
    plus(&app);
    let _disk = storage::fake("images")?;
    let organization = set_old_branding().await?;
    let admin = User::factory().admin().create().await?;

    put(
        &app,
        "/api/settings/branding",
        &admin,
        json!({ "name": "Little Bird", "logo": MINIMAL_IMAGE, "cover": MINIMAL_IMAGE }),
    )
    .await?
    .assert_status(204);

    let branding = branding_setting(&organization).await?;
    assert_eq!(branding["name"], "Little Bird");
    assert!(is_url(&branding["logo"]) && is_url(&branding["cover"]));
    assert_ne!(branding["logo"], image_url("old-logo.png"));
    assert_ne!(branding["cover"], image_url("old-cover.png"));

    Ok(())
}

#[laravel::test]
async fn update_branding_removes_empty_images(app: Application) -> laravel::Result<()> {
    plus(&app);
    let organization = set_old_branding().await?;
    let admin = User::factory().admin().create().await?;

    put(&app, "/api/settings/branding", &admin, json!({ "name": "Little Bird", "logo": "" }))
        .await?
        .assert_status(204);

    assert_eq!(
        branding_setting(&organization).await?,
        json!({ "name": "Little Bird", "logo": null, "cover": null })
    );

    Ok(())
}

#[laravel::test]
async fn rejects_logo_and_cover_urls_other_than_the_current_ones(app: Application) -> laravel::Result<()> {
    plus(&app);
    let organization = set_old_branding().await?;
    let admin = User::factory().admin().create().await?;

    put(
        &app,
        "/api/settings/branding",
        &admin,
        json!({
            "name": "Little Bird",
            "logo": "http://169.254.169.254/latest/meta-data/",
            "cover": "https://example.com/cover.png",
        }),
    )
    .await?
    .assert_status(422)
    .assert_invalid_messages(&[("logo", "Invalid image for logo"), ("cover", "Invalid image for cover")]);

    assert_eq!(branding_setting(&organization).await?["name"], "Koel");

    Ok(())
}

#[laravel::test]
async fn branding_validation_answers_as_php(app: Application) -> laravel::Result<()> {
    plus(&app);
    let admin = User::factory().admin().create().await?;

    put(&app, "/api/settings/branding", &admin, json!({ "name": " ", "logo": 42, "cover": ["x"] }))
        .await?
        .assert_status(422)
        .assert_invalid_messages(&[
            ("name", "The name field is required."),
            // PHP's base64_decode reads "42" as one byte, so ValidImageData passes.
            ("logo", "The logo must be a string."),
            ("cover", "The cover must be a string."),
            ("cover", "Invalid image for cover"),
        ]);

    put(&app, "/api/settings/branding", &admin, json!({ "name": 7 }))
        .await?
        .assert_status(422)
        .assert_invalid_messages(&[("name", "The name must be a string.")]);

    // Validation comes before the permission check.
    put(&app, "/api/settings/branding", &User::factory().create().await?, json!({}))
        .await?
        .assert_status(422)
        .assert_invalid_messages(&[("name", "The name field is required.")]);

    Ok(())
}

#[laravel::test]
async fn non_admin_cannot_set_branding(app: Application) -> laravel::Result<()> {
    plus(&app);
    let user = User::factory().create().await?;

    put(
        &app,
        "/api/settings/branding",
        &user,
        json!({ "name": "Little Bird", "logo": MINIMAL_IMAGE, "cover": MINIMAL_IMAGE }),
    )
    .await?
    .assert_forbidden();

    Ok(())
}

#[laravel::test]
async fn keep_each_organizations_branding_to_itself(app: Application) -> laravel::Result<()> {
    plus(&app);
    let default = Organization::default_organization().await?;
    Setting::set("branding", json!({ "name": "Koel" }), Some(&default)).await?;
    let organization = Organization::factory().create().await?;
    let other_admin = User::factory()
        .admin()
        .for_(User::organization, &organization)
        .create()
        .await?;

    put(&app, "/api/settings/branding", &other_admin, json!({ "name": "Little Bird" }))
        .await?
        .assert_status(204);

    assert_eq!(branding_setting(&organization).await?["name"], "Little Bird");
    assert_eq!(branding_setting(&default).await?["name"], "Koel");

    Ok(())
}

