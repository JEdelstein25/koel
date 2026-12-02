//! Image storage and encoding. Ports tests/Unit/Services/Image/*Test.php and
//! tests/Unit/Helpers/ImageStorageUrlTest.php (ImageStoragePathTest.php is in tests/helpers.rs),
//! checks that both backends share the repository's `public/storage/images`, and, where PHP is
//! present, that PHP and Rust encode the same sources to the same format and dimensions.

use std::io::Cursor;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use app::helpers::{self, TestableIdentifier, Ulid};
use app::media::image::{ImageChange, ImageStorage, ImageWriter, ImageWritingConfig, legacy_artwork, svg};
use app::models::Playlist;
use app::services::network::{Lookup, Network, Resolver};
use app::services::safe_http::SafeHttp;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::http::client;
use laravel::model::{create, update};
use laravel::storage;
use laravel::testing::prelude::*;

/// Like the PHP tests' `FakeNetwork`: every host resolves to a public address.
struct PublicNetwork;

impl Resolver for PublicNetwork {
    fn lookup<'a>(&'a self, _host: &'a str) -> Lookup<'a> {
        Box::pin(async { Ok(vec!["93.184.215.14".parse::<IpAddr>().unwrap()]) })
    }
}

fn writer() -> ImageWriter {
    ImageWriter::new(SafeHttp::new(Arc::new(Network::with_resolver(PublicNetwork))))
}

fn storage() -> ImageStorage {
    ImageStorage::new(writer())
}

/// PHP's tests/fixtures/cover.png: a 512×512 PNG.
fn cover_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/cover.png")
}

fn cover_data_uri() -> String {
    format!(
        "data:image/png;base64,{}",
        STANDARD.encode(std::fs::read(cover_path()).unwrap())
    )
}

/// The format and dimensions an encoded image decodes to.
fn decoded(bytes: &[u8]) -> (image::ImageFormat, u32, u32) {
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .unwrap();
    let format = reader.format().expect("a known image format");
    let image = reader.decode().unwrap();

    (format, image.width(), image.height())
}

// ImageStorageTest

#[laravel::test]
async fn store_a_raster_image(_app: Application) {
    let ulid = Ulid::freeze(None);
    let disk = storage::fake("images").unwrap();

    let file_name = storage()
        .store_image(cover_path().to_str().unwrap(), None, None)
        .await
        .unwrap();

    assert_eq!(file_name, format!("{ulid}.avif"));
    let stored = disk.get(&file_name).await.unwrap();
    assert_eq!(decoded(&stored), (image::ImageFormat::Avif, 512, 512));
}

#[laravel::test]
async fn store_an_svg_sanitized(_app: Application) {
    let ulid = Ulid::freeze(None);
    let disk = storage::fake("images").unwrap();
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"><script>alert(2)</script><rect width="10" height="10"/></svg>"#;

    let file_name = storage()
        .store_image(
            format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg)),
            None,
            None,
        )
        .await
        .unwrap();

    assert_eq!(file_name, format!("{ulid}.svg"));
    let stored = String::from_utf8(disk.get(&file_name).await.unwrap().to_vec()).unwrap();
    assert!(stored.contains(r#"<rect width="10" height="10"/>"#), "{stored}");
    assert!(!stored.contains("alert"), "{stored}");
}

#[laravel::test]
async fn refuse_an_svg_that_is_not_xml(_app: Application) {
    let disk = storage::fake("images").unwrap();
    Ulid::freeze(Some("01kbroken0000000000000000"));

    let result = storage()
        .store_image(
            format!("data:image/svg+xml;base64,{}", STANDARD.encode("<svg><g></svg>")),
            None,
            None,
        )
        .await;

    assert_eq!(result.unwrap_err().to_string(), "Invalid SVG file.");
    disk.assert_missing("01kbroken0000000000000000.svg").await;
}

#[laravel::test]
async fn complain_when_an_image_cannot_be_deleted() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = tempfile::tempdir().unwrap();
    let app = app_based_in(root.path());
    let images = root.path().join("public/storage/images");
    std::fs::create_dir_all(&images).unwrap();
    std::fs::write(images.join("cover.webp"), "dummy").unwrap();
    std::fs::set_permissions(&images, std::fs::Permissions::from_mode(0o555)).unwrap();

    let result = app.scope(async || storage().delete(&[Some("cover.webp")]).await).await;

    std::fs::set_permissions(&images, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(result.unwrap_err().to_string(), "Failed to delete cover.webp");
}

#[laravel::test]
async fn delete_only_the_images_the_disk_has(_app: Application) {
    let disk = storage::fake("images").unwrap();
    disk.put("a.avif", "a").await.unwrap();
    disk.put("b.avif", "b").await.unwrap();

    storage()
        .delete(&[Some("a.avif"), None, Some(""), Some("missing.avif")])
        .await
        .unwrap();

    disk.assert_missing("a.avif").await;
    disk.assert_exists("b.avif").await;
}

#[laravel::test]
async fn keep_the_current_image_when_none_is_given(_app: Application) {
    assert_eq!(storage().store_optional_image(None).await, ImageChange::Keep);
    assert_eq!(ImageChange::Keep.attribute(), None);
}

#[laravel::test]
async fn remove_the_current_image_when_an_empty_one_is_given(_app: Application) {
    let change = storage().store_optional_image(Some("")).await;

    assert_eq!(change, ImageChange::Remove);
    assert_eq!((change.file_name(), change.attribute()), (None, Some("")));
}

#[laravel::test]
async fn replace_the_current_image_with_a_stored_one(_app: Application) {
    let ulid = Ulid::freeze(None);
    let disk = storage::fake("images").unwrap();

    let change = storage().store_optional_image(Some(&cover_data_uri())).await;

    assert_eq!(change, ImageChange::Replace(format!("{ulid}.avif")));
    disk.assert_exists(&format!("{ulid}.avif")).await;
}

#[laravel::test]
async fn keep_the_current_image_when_the_new_one_cannot_be_stored(_app: Application) {
    let ulid = Ulid::freeze(None);
    let disk = storage::fake("images").unwrap();

    assert_eq!(
        storage().store_optional_image(Some("broken-src")).await,
        ImageChange::Keep
    );
    disk.assert_missing(&format!("{ulid}.avif")).await;
}

#[laravel::test]
async fn read_an_image_only_when_it_exists(_app: Application) {
    let disk = storage::fake("images").unwrap();
    disk.put("cover.avif", "bytes").await.unwrap();

    assert_eq!(
        storage().get(Some("cover.avif")).await.unwrap().as_deref(),
        Some(&b"bytes"[..])
    );
    assert_eq!(storage().get(Some("missing.avif")).await.unwrap(), None);
    assert!(!storage().exists(Some("0")).await);
    assert!(!storage().exists(Some("../escape.avif")).await);
}

// The shared image directory

/// An app based in `<root>/rust`, as the real one is in the repository, so its public directory
/// is `<root>/public`. It needs no database.
fn app_based_in(root: &Path) -> Application {
    let base = root.join("rust");
    std::fs::create_dir_all(&base).unwrap();

    app::configure().for_testing(&base).create()
}

#[laravel::test]
async fn images_land_in_the_public_directory_php_serves(_app: Application) {
    // The real repository layout: what PHP's public_path('storage/images') is.
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    // A fresh checkout has no image directory yet; storing creates it...
    let php_images = repository.canonicalize().unwrap().join("public/storage/images");

    let file_name = storage()
        .store_image(cover_path().to_str().unwrap(), None, None)
        .await
        .unwrap();

    let stored = php_images.join(&file_name);
    let path = helpers::image_storage_path(Some(&file_name), false).unwrap().unwrap();
    assert!(stored.is_file(), "{} is missing", stored.display());
    assert_eq!(path.canonicalize().unwrap(), stored);

    storage().delete(&[Some(&file_name)]).await.unwrap();
    assert!(!stored.exists());
}

#[laravel::test]
async fn image_storage_dir_is_relative_to_the_public_directory() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("rust");
    std::fs::create_dir_all(&base).unwrap();
    let app = app::configure()
        .for_testing(&base)
        .with_env("IMAGE_STORAGE_DIR", "/elsewhere/images")
        .create();

    let file_name = app
        .scope(async || storage().store_image(cover_data_uri(), None, None).await)
        .await
        .unwrap();

    assert!(root.path().join("public/elsewhere/images").join(file_name).is_file());
}

// ImageStorageUrlTest

#[laravel::test]
async fn build_the_url_from_the_application_when_the_disk_has_no_url() {
    let app = app::testing::configure()
        .with_env("ASSET_URL", "https://koel.test")
        .create();

    app.scope(async || {
        assert_eq!(
            helpers::image_storage_url(Some("cover.webp")).as_deref(),
            Some("https://koel.test/storage/images/cover.webp")
        );
    })
    .await;
}

#[laravel::test]
async fn build_the_url_from_the_disk_when_it_has_one() {
    let app = app::testing::configure()
        .with_env("IMAGE_STORAGE_URL", "https://img.example.com/")
        .create();

    app.scope(async || {
        assert_eq!(
            helpers::image_storage_url(Some("cover.webp")).as_deref(),
            Some("https://img.example.com/cover.webp")
        );
    })
    .await;
}

#[laravel::test]
async fn include_the_disk_prefix_when_images_live_in_a_bucket() {
    let app = app::testing::configure()
        .with_envs([
            ("IMAGE_STORAGE_DRIVER", "s3"),
            ("IMAGE_STORAGE_DIR", "artwork"),
            ("IMAGE_STORAGE_BUCKET", "dummy-bucket"),
            ("AWS_REGION", "eu-central-1"),
            ("IMAGE_STORAGE_URL", "https://img.example.com"),
        ])
        .create();

    app.scope(async || {
        assert_eq!(
            helpers::image_storage_url(Some("cover.webp")).as_deref(),
            Some("https://img.example.com/artwork/cover.webp")
        );
    })
    .await;
}

#[laravel::test]
async fn fall_back_when_there_is_no_file_name() {
    assert_eq!(helpers::image_storage_url(None), None);
    assert_eq!(helpers::image_storage_url(Some("")), None);
}

/// A bucket keeps images under `IMAGE_STORAGE_DIR`, as PHP's disk `root` does, on the S3 test
/// server (versitygw on port 9000) when it runs; Rust CI has none, so this returns early there.
#[laravel::test]
async fn store_images_in_a_bucket_under_the_image_directory() {
    if std::net::TcpStream::connect("127.0.0.1:9000").is_err() {
        return;
    }

    let app = app::testing::configure()
        .with_envs([
            ("IMAGE_STORAGE_DRIVER", "s3"),
            ("IMAGE_STORAGE_DIR", "/rust-image-test/"),
            ("AWS_ACCESS_KEY_ID", "koel"),
            ("AWS_SECRET_ACCESS_KEY", "koel-secret"),
            ("AWS_REGION", "us-east-1"),
            ("AWS_BUCKET", "koel"),
            ("AWS_ENDPOINT", "http://127.0.0.1:9000"),
            ("AWS_USE_PATH_STYLE_ENDPOINT", "true"),
        ])
        .create();

    app.scope(async || {
        let file_name = storage().store_image(cover_data_uri(), None, None).await.unwrap();
        let key = format!("rust-image-test/{file_name}");
        let disk = ImageStorage::disk().unwrap();

        assert!(disk.exists(&key).await.unwrap());
        assert!(storage().exists(Some(&file_name)).await);
        assert_eq!(decoded(&storage().get(Some(&file_name)).await.unwrap().unwrap()).1, 512);

        storage().delete(&[Some(&file_name)]).await.unwrap();
        assert!(!disk.exists(&key).await.unwrap());
    })
    .await;
}

// ImageWriterTest

#[laravel::test]
async fn does_not_upscale_images_narrower_than_the_max_width(_app: Application) {
    let destination = tempfile::NamedTempFile::new().unwrap();
    let config = ImageWritingConfig {
        max_width: 1024,
        ..ImageWritingConfig::default()
    };

    writer()
        .write(destination.path(), cover_path().to_str().unwrap(), Some(config))
        .await
        .unwrap();

    assert_eq!(decoded(&std::fs::read(destination.path()).unwrap()).1, 512);
}

#[laravel::test]
async fn encodes_avif_at_the_configured_width(_app: Application) {
    let config = ImageWritingConfig {
        max_width: 32,
        ..ImageWritingConfig::default()
    };

    let bytes = writer()
        .encode(cover_path().to_str().unwrap(), Some(config))
        .await
        .unwrap();

    assert_eq!(writer().format(), "avif");
    assert_eq!(decoded(&bytes), (image::ImageFormat::Avif, 32, 32));
}

#[laravel::test]
async fn reads_data_uris_paths_and_raw_bytes(_app: Application) {
    let raw = std::fs::read(cover_path()).unwrap();
    let config = Some(ImageWritingConfig {
        max_width: 16,
        ..ImageWritingConfig::default()
    });

    for source in [
        cover_data_uri().into_bytes(),
        cover_path().to_string_lossy().into_owned().into_bytes(),
        raw.clone(),
    ] {
        let bytes = writer().encode(&source, config).await.unwrap();
        assert_eq!(decoded(&bytes).1, 16);
    }
}

#[laravel::test]
async fn retries_as_koel_when_a_host_refuses_the_browser_user_agent(_app: Application) {
    let image = std::fs::read(cover_path()).unwrap();
    let koel = helpers::koel_user_agent();
    let http = client::fake()
        .with("*", move |request: &client::Request| {
            if request.header("user-agent") == Some(koel.as_str()) {
                client::FakeHandler::from(
                    client::response()
                        .body(image.clone())
                        .header("content-type", "image/png"),
                )
            } else {
                client::FakeHandler::from(client::response().status(429).body("Too Many Requests"))
            }
        })
        .prevent_stray_requests();
    let destination = tempfile::NamedTempFile::new().unwrap();

    writer()
        .write(
            destination.path(),
            "https://commons.wikimedia.org/wiki/Special:FilePath/Cover.png",
            None,
        )
        .await
        .unwrap();

    assert!(std::fs::metadata(destination.path()).unwrap().len() > 0);
    http.assert_sent_count(2);
    http.assert_sent(|request| request.header("user-agent") == Some(helpers::HTTP_USER_AGENT));
}

#[laravel::test]
async fn asks_only_once_when_the_browser_user_agent_is_served(_app: Application) {
    let http = client::fake()
        .with(
            "*",
            client::response()
                .body(std::fs::read(cover_path()).unwrap())
                .header("content-type", "image/png"),
        )
        .prevent_stray_requests();

    writer().encode("https://example.com/cover.png", None).await.unwrap();

    http.assert_sent_count(1);
}

#[laravel::test]
async fn refuses_to_fetch_from_a_private_address(_app: Application) {
    let http = client::fake();

    assert!(
        writer()
            .encode("http://169.254.169.254/latest/meta-data/", None)
            .await
            .is_err()
    );
    http.assert_nothing_sent();
}

#[laravel::test]
async fn a_failed_fetch_names_its_cause(_app: Application) {
    let _http = client::fake().with("https://example.com/cover.jpg", client::response().status(429));

    let error = writer()
        .encode("https://example.com/cover.jpg", None)
        .await
        .unwrap_err();

    assert!(
        regex::Regex::new(r"example\.com/cover\.jpg.*429")
            .unwrap()
            .is_match(&error.to_string()),
        "{error}"
    );
}

// SvgSanitizerTest: enshrined/svg-sanitize's behavior, which PHP's test mocks.

#[laravel::test]
fn sanitizing_strips_scripts_handlers_and_unsafe_references() {
    let dirty = r##"<?xml version="1.0"?>
<!DOCTYPE svg [<!ENTITY xxe SYSTEM "file:///etc/passwd">]>
<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 10 10" onload="evil()">
  <!-- a comment -->
  <script>evil()</script>
  <foreignObject><div>html</div></foreignObject>
  <a href="javascript:evil()" xlink:href="https://koel.dev/"><rect width="1" height="1" onclick="evil()" data-x="1" aria-label="ok"/></a>
  <use xlink:href="#shape"/>
  <use href="https://evil.example/sprite.svg#icon"/>
  <image href="data:image/png;base64,AAAA" xlink:href="data:text/html;base64,AAAA"/>
  <text><![CDATA[1 < 2]]> &amp; more</text>
</svg>"##;

    let clean = svg::sanitize(dirty.as_bytes()).unwrap();

    for kept in [
        r#"viewBox="0 0 10 10""#,
        r#"<a xlink:href="https://koel.dev/">"#,
        r#"<rect width="1" height="1" data-x="1" aria-label="ok"/>"#,
        r##"<use xlink:href="#shape"/>"##,
        r#"<image href="data:image/png;base64,AAAA"/>"#,
        "1 &lt; 2 &amp; more",
    ] {
        assert!(clean.contains(kept), "{kept} is missing from {clean}");
    }
    for removed in [
        "evil",
        "script",
        "foreignObject",
        "html",
        "DOCTYPE",
        "xxe",
        "comment",
        "sprite",
    ] {
        assert!(!clean.contains(removed), "{removed} is still in {clean}");
    }
}

#[laravel::test]
fn sanitizing_refuses_what_is_not_xml_and_keeps_empty_input_empty() {
    assert_eq!(svg::sanitize(b"<svg><g></svg>"), None);
    assert_eq!(svg::sanitize(b"<svg/><svg/>"), None);
    assert_eq!(svg::sanitize(b"not xml"), None);
    assert_eq!(svg::sanitize(b"<svg>&undefined;</svg>"), None);
    assert_eq!(svg::sanitize(b"").as_deref(), Some(""));
}

// ModelImageObserverTest, through the model write hook

/// A user to own library rows, whose `user_id` is required on some engines.
async fn owner() -> i64 {
    let organization = app::models::Organization::query().first_or_fail().await.unwrap();
    create!(app::models::User {
        organization_id: &organization.id,
        name: "Owner",
        email: "owner@koel.test",
        password: "secret-password",
    })
    .await
    .unwrap()
    .id
}

async fn playlist_with_cover(cover: Option<&str>) -> Playlist {
    create!(Playlist {
        name: "Covered",
        rules: app::models::JsonText(None),
        cover: cover.map(str::to_owned),
    })
    .await
    .unwrap()
}

#[laravel::test]
async fn updating_an_image_deletes_the_original(_app: Application) {
    let disk = storage::fake("images").unwrap();
    disk.put("old.webp", "dummy").await.unwrap();
    disk.put("new.webp", "dummy").await.unwrap();
    let mut playlist = playlist_with_cover(Some("old.webp")).await;

    update!(playlist {
        cover: Some("new.webp".to_owned())
    })
    .await
    .unwrap();

    disk.assert_missing("old.webp").await;
    disk.assert_exists("new.webp").await;
}

#[laravel::test]
async fn an_update_that_leaves_the_image_alone_keeps_it(_app: Application) {
    let disk = storage::fake("images").unwrap();
    disk.put("cover.webp", "dummy").await.unwrap();
    let mut playlist = playlist_with_cover(Some("cover.webp")).await;

    update!(playlist { name: "Renamed" }).await.unwrap();

    disk.assert_exists("cover.webp").await;
}

#[laravel::test]
async fn deleting_the_model_deletes_its_image(_app: Application) {
    let disk = storage::fake("images").unwrap();
    disk.put("cover.webp", "dummy").await.unwrap();
    disk.put("cover_thumb.webp", "dummy").await.unwrap();

    playlist_with_cover(Some("cover.webp")).await.delete().await.unwrap();

    disk.assert_missing("cover.webp").await;
    // A playlist cover has no thumbnail...
    disk.assert_exists("cover_thumb.webp").await;
}

#[laravel::test]
async fn album_covers_go_with_their_thumbnail_and_small_cover(_app: Application) {
    use app::models::{Album, Artist};

    let disk = storage::fake("images").unwrap();
    for file in [
        "cover.with.dots.png",
        "cover.with.dots_thumb.png",
        "small.webp",
        "new.png",
    ] {
        disk.put(file, "dummy").await.unwrap();
    }
    let owner = owner().await;
    let artist = create!(Artist {
        user_id: owner,
        raw_name: "Covered"
    })
    .await
    .unwrap();
    let mut album = create!(Album {
        user_id: owner,
        artist: &artist,
        artist_name: artist.name(),
        raw_name: "Covered",
        cover: "cover.with.dots.png",
        small_cover: "small.webp",
    })
    .await
    .unwrap();

    // A new cover drops the small cover made from the old one, and its file...
    update!(album { cover: "new.png" }).await.unwrap();
    disk.assert_missing("cover.with.dots.png").await;
    disk.assert_missing("cover.with.dots_thumb.png").await;
    disk.assert_missing("small.webp").await;
    assert_eq!(album.small_cover, None);

    update!(album {
        small_cover: "small2.webp"
    })
    .await
    .unwrap();
    disk.put("small2.webp", "dummy").await.unwrap();
    album.delete().await.unwrap();
    disk.assert_missing("new.png").await;
    disk.assert_missing("small2.webp").await;
}

#[laravel::test]
async fn artist_images_go_when_replaced_or_deleted(_app: Application) {
    use app::models::Artist;

    let disk = storage::fake("images").unwrap();
    for file in ["old.webp", "new.webp", "old_thumb.webp"] {
        disk.put(file, "dummy").await.unwrap();
    }
    let mut artist = create!(Artist {
        user_id: owner().await,
        raw_name: "Pictured",
        image: "old.webp",
    })
    .await
    .unwrap();

    update!(artist { image: "new.webp" }).await.unwrap();
    disk.assert_missing("old.webp").await;
    disk.assert_exists("old_thumb.webp").await;
    disk.assert_exists("new.webp").await;

    artist.delete().await.unwrap();
    disk.assert_missing("new.webp").await;
}

#[laravel::test]
async fn nothing_is_deleted_for_an_empty_image(_app: Application) {
    let disk = storage::fake("images").unwrap();
    disk.put("cover.webp", "dummy").await.unwrap();

    playlist_with_cover(None).await.delete().await.unwrap();
    playlist_with_cover(Some("")).await.delete().await.unwrap();

    disk.assert_exists("cover.webp").await;
}

#[laravel::test]
fn thumbnail_names_keep_the_extension() {
    use app::media::image::thumbnail_file_name;

    assert_eq!(thumbnail_file_name("cover.with.dots.png"), "cover.with.dots_thumb.png");
    assert_eq!(thumbnail_file_name("cover"), "cover_thumb.cover");
}

// LegacyArtworkMigratorTest

fn create_legacy_image(root: &Path, file_name: &str, contents: &str) {
    let path = root.join("public").join(legacy_artwork::LEGACY_DIR).join(file_name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

#[laravel::test]
async fn move_legacy_images_onto_the_configured_disk_nested_ones_too() {
    let root = tempfile::tempdir().unwrap();
    let app = app_based_in(root.path());
    create_legacy_image(root.path(), "cover.webp", "legacy-bytes");
    create_legacy_image(root.path(), "nested/deeper/cover.webp", "nested-bytes");

    app.scope(async || {
        let disk = storage::fake("images").unwrap();

        assert_eq!(legacy_artwork::pending_count(), 2);
        assert!(legacy_artwork::migrate().await.unwrap());

        disk.assert_contents("cover.webp", "legacy-bytes").await;
        disk.assert_contents("nested/deeper/cover.webp", "nested-bytes").await;
        assert!(!legacy_artwork::has_legacy_directory());
    })
    .await;
}

#[laravel::test]
async fn keep_what_the_disk_already_has() {
    let root = tempfile::tempdir().unwrap();
    let app = app_based_in(root.path());
    create_legacy_image(root.path(), "cover.webp", "legacy-bytes");

    app.scope(async || {
        let disk = storage::fake("images").unwrap();
        disk.put("cover.webp", "current-bytes").await.unwrap();

        assert!(legacy_artwork::migrate().await.unwrap());

        disk.assert_contents("cover.webp", "current-bytes").await;
        assert!(!legacy_artwork::has_legacy_directory());
    })
    .await;
}

#[laravel::test]
async fn keep_the_legacy_files_when_the_disk_refuses_them() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = tempfile::tempdir().unwrap();
    let app = app_based_in(root.path());
    create_legacy_image(root.path(), "cover.webp", "legacy-bytes");
    let images = root.path().join("public/storage/images");
    std::fs::create_dir_all(&images).unwrap();
    std::fs::set_permissions(&images, std::fs::Permissions::from_mode(0o555)).unwrap();

    let migrated = app.scope(async || legacy_artwork::migrate().await.unwrap()).await;

    std::fs::set_permissions(&images, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!migrated);
    assert!(root.path().join("public/img/storage/cover.webp").is_file());
}

#[laravel::test]
async fn count_what_is_waiting() {
    let root = tempfile::tempdir().unwrap();
    let app = app_based_in(root.path());

    app.scope(async || {
        assert_eq!(legacy_artwork::pending_count(), 0);
        assert!(!legacy_artwork::has_legacy_directory());

        create_legacy_image(root.path(), "one.webp", "1");
        create_legacy_image(root.path(), "two.webp", "2");

        assert_eq!(legacy_artwork::pending_count(), 2);
        assert!(legacy_artwork::has_legacy_directory());
    })
    .await;
}

// PHP and Rust encode the same sources alike

/// Sources of several formats and shapes: wider and narrower than the max width, with and without
/// alpha, and aspect ratios whose scaled height rounds.
fn parity_sources(directory: &Path) -> Vec<PathBuf> {
    use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};

    let gradient = |width: u32, height: u32| {
        RgbImage::from_fn(width, height, |x, y| {
            #[allow(clippy::cast_possible_truncation, reason = "a byte's worth of gradient")]
            Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        })
    };
    let sources = [
        (
            "wide.jpg",
            DynamicImage::ImageRgb8(gradient(1000, 333)),
            ImageFormat::Jpeg,
        ),
        (
            "tall.png",
            DynamicImage::ImageRgb8(gradient(333, 1000)),
            ImageFormat::Png,
        ),
        (
            "alpha.png",
            DynamicImage::ImageRgba8(RgbaImage::from_pixel(801, 601, Rgba([200, 10, 10, 90]))),
            ImageFormat::Png,
        ),
        (
            "small.gif",
            DynamicImage::ImageRgb8(gradient(100, 40)),
            ImageFormat::Gif,
        ),
        (
            "odd.webp",
            DynamicImage::ImageRgb8(gradient(777, 555)),
            ImageFormat::WebP,
        ),
    ];

    let mut paths = vec![cover_path()];
    for (name, image, format) in sources {
        let path = directory.join(name);
        image.save_with_format(&path, format).unwrap();
        paths.push(path);
    }

    paths
}

#[laravel::test]
async fn php_and_rust_encode_the_same_sources_to_the_same_format_and_dimensions() {
    let Some(legacy) = app::testing::legacy_php() else {
        return;
    };

    let directory = tempfile::tempdir().unwrap();
    let configs = [(640, None), (144, None), (48, Some(10)), (32, None)];
    let mut jobs = Vec::new();

    for source in parity_sources(directory.path()) {
        for (index, (max_width, blur)) in configs.iter().enumerate() {
            let stem = source.file_stem().unwrap().to_string_lossy().into_owned();
            let php_out = directory.path().join(format!("{stem}-{index}.php.out"));
            jobs.push((source.clone(), *max_width, *blur, php_out));
        }
    }

    let request = serde_json::Value::from(
        jobs.iter()
            .map(|(source, max_width, blur, out)| {
                serde_json::json!({"source": source, "maxWidth": max_width, "blur": blur, "out": out})
            })
            .collect::<Vec<_>>(),
    );
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/php/images.php");
    let output = std::process::Command::new("php")
        .current_dir(&legacy)
        .arg(&script)
        .arg(&legacy)
        .arg(request.to_string())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), writer().format());

    let mut mismatches = Vec::new();
    for (source, max_width, blur, php_out) in &jobs {
        let config = ImageWritingConfig {
            max_width: *max_width,
            blur: *blur,
            ..ImageWritingConfig::default()
        };
        let rust = decoded(&writer().encode(source.to_str().unwrap(), Some(config)).await.unwrap());
        let php = decoded(&std::fs::read(php_out).unwrap());

        if rust != php {
            mismatches.push(format!(
                "{} at {max_width}: PHP {php:?}, Rust {rust:?}",
                source.display()
            ));
        }
    }

    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}
