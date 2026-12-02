//! The shared rules of `app/Rules` that don't make requests: `ValidImageData` and `MediaPath`
//! (`HasAudioContentType` is with the network tests). The rule-level part of
//! tests/Feature/MediaPathSettingTest.php; its route belongs to the settings task.

use std::os::unix::fs::PermissionsExt;

use app::rules::{MediaPath, ValidImageData};
use laravel::testing::prelude::*;
use laravel::validation::{Validate, ValidationError};
use serde_json::{Value, json};

#[derive(Validate)]
struct Image {
    #[validate(ValidImageData)]
    cover: Value,
}

#[derive(Validate)]
struct Settings {
    #[validate(MediaPath)]
    path: String,
}

fn message(result: Result<(), ValidationError>, field: &str) -> Option<String> {
    match result {
        Ok(()) => None,
        Err(ValidationError::Invalid(errors)) => Some(errors.errors()[field][0].to_string()),
        Err(ValidationError::Failed(error)) => panic!("validation failed: {error}"),
    }
}

async fn image_error(cover: Value) -> Option<String> {
    message(Image { cover }.validate().await, "cover")
}

async fn media_path_error(path: &str) -> Option<String> {
    message(Settings { path: path.to_owned() }.validate().await, "path")
}

/// What PHP's rule answered for each value (true: passes), from running `App\Rules\ValidImageData`
/// in the legacy app. Laravel's `Image::fromBase64(..)->toBytes()` only base64-decodes strictly,
/// without reading an image, so "hello" in base64 passes.
const PHP_VERDICTS: &[(&str, bool)] = &[
    ("data:image/png;base64,aGVsbG8=", true),
    ("aGVsbG8=", true),
    ("data:image/png;base64,MA==", false),
    ("MA", false),
    ("MDA=", true),
    ("data:image/png;base64,!!!", false),
    ("data:image/png;base64,", false),
    ("aGVsbG8", true),
    ("aGVs bG8=", true),
    ("aGVs\tbG8=\r\n", true),
    ("base64,base64,aGVsbG8=", false),
    ("QQ", true),
    ("QQ=", false),
    ("QQ==", true),
    ("QQ===", false),
    ("Q", false),
    ("QUJD", true),
    ("QUJD=", false),
    ("QQ==QQ", false),
    ("QQ== ", true),
    ("QU-D", false),
    ("QU_D", false),
    ("AA==", true),
    ("a", false),
    ("ab", true),
    ("abc", true),
    ("=", false),
    ("QUJ=D", false),
    ("QUJD\u{b}", false),
    ("prefix base64,QUJD", true),
    ("data:,QUJD", false),
    ("QUJDRA", true),
    ("QUJDRA=", false),
    ("//8=", true),
    ("+/+/", true),
];

#[laravel::test]
async fn valid_image_data_accepts_what_php_accepts(_app: Application) {
    for (value, passes) in PHP_VERDICTS {
        let expected = (!passes).then(|| "Invalid image for cover".to_owned());
        assert_eq!(image_error(json!(value)).await, expected, "{value:?}");
    }
}

#[laravel::test]
async fn valid_image_data_accepts_a_real_image(_app: Application) {
    let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

    assert_eq!(image_error(json!(png)).await, None);
}

#[laravel::test]
async fn valid_image_data_reads_scalars_as_php_strings(_app: Application) {
    // PHP: 123 passes ("123" is base64), 0, 1.0 ("1"), 1.5, booleans and lists fail.
    assert_eq!(image_error(json!(123)).await, None);
    for value in [json!(0), json!(1.0), json!(1.5), json!(true), json!(false), json!([1])] {
        assert_eq!(
            image_error(value.clone()).await.as_deref(),
            Some("Invalid image for cover"),
            "{value}"
        );
    }
}

#[laravel::test]
async fn media_path_accepts_a_readable_directory_with_local_storage(_app: Application) {
    assert_eq!(media_path_error(env!("CARGO_MANIFEST_DIR")).await, None);
}

#[laravel::test]
async fn media_path_rejects_what_is_not_a_readable_directory(_app: Application) {
    const REQUIRED: &str = "Media path is required for local storage.";
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");

    for path in ["/no/such/directory", file, "0"] {
        assert_eq!(media_path_error(path).await.as_deref(), Some(REQUIRED), "{path}");
    }

    let unreadable = std::env::temp_dir().join(format!("koel-media-path-{}", std::process::id()));
    std::fs::create_dir_all(&unreadable).unwrap();
    std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
    // root reads every directory, and so does PHP's `is_readable` as root.
    let root = std::fs::read_dir(&unreadable).is_ok();
    let error = media_path_error(unreadable.to_str().unwrap()).await;
    std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::remove_dir(&unreadable).unwrap();

    if !root {
        assert_eq!(error.as_deref(), Some(REQUIRED));
    }
}

fn s3_storage() -> Application {
    app::testing::configure().with_env("STORAGE_DRIVER", "s3").create()
}

#[laravel::test(app = s3_storage)]
async fn media_path_cannot_be_set_for_cloud_storage(_app: Application) {
    assert_eq!(
        media_path_error(env!("CARGO_MANIFEST_DIR")).await.as_deref(),
        Some("Media path is not required for non-local storage.")
    );
}
