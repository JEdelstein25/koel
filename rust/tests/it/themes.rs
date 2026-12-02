//! Custom themes: tests/Feature/KoelPlus/ThemeTest.php and
//! tests/Integration/Services/ThemeServiceTest.php, plus the stored images, HTMLPurifier on the
//! colors, validation and the Plus gate.

use std::io::Cursor;
use std::sync::Arc;

use app::enums::Edition;
use app::models::{Theme, ThemeProperties, User};
use app::services::license::LicenseStatus;
use app::services::theme_service::{self, ThemeCreateData};
use app::services::token_manager;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::model::create;
use laravel::storage;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// tests/Helpers.php's `minimal_base64_encoded_image()`: an 8×8 PNG.
const MINIMAL_IMAGE: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAgAAAAIAQMAAAD+wSzIAAAABlBMVEX///+/v7+jQ3Y5AAAADklEQVQI12P4AIX8EAgALgAD/aNpbtEAAAAASUVORK5CYII";

fn as_edition(app: &Application, edition: Edition) {
    app.swap_as(Arc::new(edition) as Arc<dyn LicenseStatus>);
}

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

/// A PNG data URI of the given size.
fn png(width: u32, height: u32) -> String {
    let mut bytes = Vec::new();
    image::RgbImage::new(width, height)
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
    format!("data:image/png;base64,{}", STANDARD.encode(bytes))
}

fn width(bytes: &[u8]) -> u32 {
    image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .unwrap()
        .decode()
        .unwrap()
        .width()
}

fn data(bg_image: &str) -> ThemeCreateData {
    ThemeCreateData {
        name: "One Theme to Rule Them All".into(),
        fg_color: "#ffffff".into(),
        bg_color: "#000000".into(),
        bg_image: bg_image.into(),
        highlight_color: "#ff0000".into(),
        font_family: "system-ui".into(),
        font_size: 14.0,
    }
}

#[laravel::test]
async fn the_service_creates_a_theme_with_its_images(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images")?;
    let user = User::factory().create().await?;

    let theme = theme_service::create_theme(&user, data(&png(1000, 10))).await?;
    let properties = theme.decoded_properties();

    assert_eq!(theme.name, "One Theme to Rule Them All");
    assert_eq!(theme.user_id, user.id);
    assert_eq!(
        (properties.fg_color.as_str(), properties.bg_color.as_str()),
        ("#ffffff", "#000000")
    );
    assert_eq!(properties.highlight_color, "#ff0000");
    assert_eq!(properties.font_family, "system-ui");
    assert_eq!(properties.font_size, 14.0);

    // The background keeps its width (under 2560), the thumbnail is scaled to 640.
    let thumbnail = theme.thumbnail.clone().expect("a thumbnail");
    assert_ne!(properties.bg_image, thumbnail);
    assert_eq!(width(&disk.get(&properties.bg_image).await?), 1000);
    assert_eq!(width(&disk.get(&thumbnail).await?), 640);

    Ok(())
}

#[laravel::test]
async fn the_service_creates_a_theme_without_a_background_image(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let theme = theme_service::create_theme(&user, data("")).await?;

    assert_eq!(theme.decoded_properties().bg_image, "");
    assert_eq!(theme.thumbnail, None);
    assert_eq!(theme.decoded_properties().font_size, 14.0);

    Ok(())
}

#[laravel::test]
async fn listing_themes(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let user = User::factory().create().await?;
    let properties = ThemeProperties {
        bg_color: "#123456".into(),
        bg_image: "bg.webp".into(),
        font_size: 16.0,
        ..ThemeProperties::default()
    };
    let theme = create!(Theme::factory() {
        user_id: user.id,
        name: "Mine",
        thumbnail: "thumb.webp",
        properties: properties.to_column(),
    })
    .await?;
    Theme::factory().create().await?;

    let response = app.get("/api/themes").token(token(&user).await?).await;
    response.assert_ok();

    let url = |file: &str| app::helpers::image_storage_url(Some(file)).unwrap();
    assert_eq!(
        response.json(),
        json!([{
            "type": "themes",
            "id": theme.id,
            "name": "Mine",
            "thumbnail_color": "#123456",
            "thumbnail_image": url("thumb.webp"),
            "properties": {
                "--color-fg": "",
                "--color-bg": "#123456",
                "--bg-image": format!("url(\"{}\")", url("bg.webp")),
                "--color-highlight": "",
                "--font-family": "",
                "--font-size": "16px",
            },
            "is_custom": true,
        }])
    );

    Ok(())
}

#[laravel::test]
async fn creating_a_theme(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let _disk = storage::fake("images")?;
    let user = User::factory().create().await?;

    let response = app
        .post("/api/themes")
        .token(token(&user).await?)
        .json(json!({
            "name": "Test <Theme>",
            "fg_color": "#ffffff",
            "bg_color": "#000000<script>alert(1)</script>",
            "highlight_color": " #ff0000 ",
            "bg_image": MINIMAL_IMAGE,
            "font_family": "\"Fira Sans\" & <b>serif</b>",
            "font_size": "16.5",
        }))
        .await;
    response.assert_status(201);

    let themes = Theme::query().filter(Theme::user_id.eq(user.id)).get().await?;
    assert_eq!(themes.len(), 1);
    let properties = themes[0].decoded_properties();

    // The name is kept as sent; the colors and font family are purified (and trimmed).
    assert_eq!(themes[0].name, "Test <Theme>");
    assert_eq!(properties.fg_color, "#ffffff");
    assert_eq!(properties.bg_color, "#000000");
    assert_eq!(properties.highlight_color, "#ff0000");
    assert_eq!(properties.font_family, "\"Fira Sans\" &amp; <b>serif</b>");
    assert_eq!(properties.font_size, 16.5);
    assert!(!properties.bg_image.is_empty());

    let json: Value = response.json();
    assert_eq!(json["id"], themes[0].id);
    assert_eq!(json["properties"]["--font-size"], "16.5px");
    assert_eq!(json["thumbnail_color"], "#000000");

    Ok(())
}

#[laravel::test]
async fn creating_a_theme_with_only_a_name(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let user = User::factory().create().await?;

    let response = app
        .post("/api/themes")
        .token(token(&user).await?)
        .json(json!({ "name": "Bare", "fg_color": null }))
        .await;
    response.assert_status(201);

    let json: Value = response.json();
    assert_eq!(json["thumbnail_image"], "");
    assert_eq!(json["properties"]["--bg-image"], "");
    // `$this->float('font_size')` is 0, which the resource shows as the default size.
    assert_eq!(json["properties"]["--font-size"], "13.0px");

    let theme = Theme::query().filter(Theme::user_id.eq(user.id)).first().await?.unwrap();
    assert_eq!(theme.decoded_properties().font_size, 0.0);
    assert_eq!(theme.thumbnail, None);

    Ok(())
}

#[laravel::test]
async fn creating_a_theme_validates_the_input(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let user = User::factory().create().await?;

    app.post("/api/themes")
        .token(token(&user).await?)
        .json(json!({ "name": " ", "font_size": "big", "bg_image": "not an image!" }))
        .await
        .assert_status(422)
        .assert_invalid_messages(&[
            ("name", "The name field is required."),
            ("font_size", "The font size must be a number."),
            ("bg_image", "Invalid image for bg_image"),
        ]);

    app.post("/api/themes")
        .token(token(&user).await?)
        .json(json!({ "name": "x".repeat(192) }))
        .await
        .assert_status(422)
        .assert_invalid(&["name"]);

    assert_eq!(Theme::query().filter(Theme::user_id.eq(user.id)).count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn deleting_a_theme_deletes_its_images(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let disk = storage::fake("images")?;
    let user = User::factory().create().await?;
    let theme = theme_service::create_theme(&user, data(MINIMAL_IMAGE)).await?;
    let bg_image = theme.decoded_properties().bg_image;
    let thumbnail = theme.thumbnail.clone().unwrap();
    assert!(disk.exists(&bg_image).await? && disk.exists(&thumbnail).await?);

    app.delete(format!("/api/themes/{}", theme.id))
        .token(token(&user).await?)
        .await
        .assert_status(204);

    assert!(Theme::query().filter(Theme::id.eq(theme.id.as_str())).first().await?.is_none());
    assert!(!disk.exists(&bg_image).await?);
    assert!(!disk.exists(&thumbnail).await?);

    Ok(())
}

#[laravel::test]
async fn only_the_owner_deletes_a_theme(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Plus);
    let theme = Theme::factory().create().await?;
    let other = User::factory().create().await?;

    app.delete(format!("/api/themes/{}", theme.id))
        .token(token(&other).await?)
        .await
        .assert_status(403);

    assert!(Theme::query().filter(Theme::id.eq(theme.id.as_str())).first().await?.is_some());

    Ok(())
}

#[laravel::test]
async fn themes_need_plus(app: Application) -> laravel::Result<()> {
    as_edition(&app, Edition::Community);
    let theme = Theme::factory().create().await?;
    let user = User::find_or_fail(theme.user_id).await?;
    let token = token(&user).await?;

    app.get("/api/themes").token(&token).await.assert_status(404);
    app.post("/api/themes")
        .token(&token)
        .json(json!({ "name": "x" }))
        .await
        .assert_status(404);
    let response = app
        .delete(format!("/api/themes/{}", theme.id))
        .token(&token)
        .header("accept", "application/json")
        .await;
    response.assert_status(404);
    assert!(!response.json()["message"].as_str().unwrap().contains("No query results"));

    // PHP binds the route's theme before its Plus check.
    let response = app
        .delete("/api/themes/01jfakefakefakefakefakefak")
        .token(&token)
        .header("accept", "application/json")
        .await;
    response.assert_status(404);
    assert_eq!(
        response.json()["message"],
        "No query results for model [App\\Models\\Theme] 01jfakefakefakefakefakefak"
    );

    assert!(Theme::query().filter(Theme::id.eq(theme.id.as_str())).first().await?.is_some());

    Ok(())
}
