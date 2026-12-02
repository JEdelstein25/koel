//! `ThemeService` and `ThemeObserver`: creating a user's custom theme, and deleting it with its
//! images.

use laravel::model::create;

use crate::media::image::{ImageStorage, ImageWritingConfig};
use crate::models::{Theme, ThemeProperties, User};

/// `ThemeCreateData`. An empty `bg_image` means no background image; anything else is an image
/// source [`ImageStorage::store_image`] reads, such as a data URI.
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeCreateData {
    pub name: String,
    pub fg_color: String,
    pub bg_color: String,
    pub bg_image: String,
    pub highlight_color: String,
    pub font_family: String,
    pub font_size: f64,
}

/// `ThemeService::createTheme`: stores the background image twice, at most 2560 pixels wide and as
/// a 640-wide thumbnail, then the theme.
pub async fn create_theme(user: &User, data: ThemeCreateData) -> laravel::Result<Theme> {
    let (bg_image, thumbnail) = if data.bg_image.is_empty() {
        (String::new(), None)
    } else {
        let storage = laravel::resolve::<ImageStorage>().await?;
        let store = |max_width| {
            let config = ImageWritingConfig {
                max_width,
                ..ImageWritingConfig::default()
            };
            storage.store_image(&data.bg_image, Some(config), None)
        };

        (store(2560).await?, Some(store(640).await?))
    };

    let properties = ThemeProperties {
        fg_color: data.fg_color,
        bg_color: data.bg_color,
        bg_image,
        highlight_color: data.highlight_color,
        font_family: data.font_family,
        font_size: data.font_size,
    };

    create!(Theme {
        id: Theme::new_id(),
        user_id: user.id,
        name: data.name,
        thumbnail: thumbnail,
        properties: properties.to_column(),
        ..
    })
    .await
}

/// `ThemeService::deleteTheme`, with `ThemeObserver::deleted`'s cleanup: once the row is gone, its
/// background image and thumbnail are deleted when it has a background image, failures ignored as
/// PHP's `rescue_if` does.
pub async fn delete_theme(theme: Theme) -> laravel::Result<()> {
    let bg_image = theme.decoded_properties().bg_image;
    let thumbnail = theme.thumbnail.clone();
    let id = theme.id.clone();

    theme.delete().await?;

    if !bg_image.is_empty() {
        let deleted = match laravel::resolve::<ImageStorage>().await {
            Ok(storage) => storage.delete(&[Some(&bg_image), thumbnail.as_deref()]).await,
            Err(error) => Err(error),
        };

        if let Err(error) = deleted {
            tracing::error!("couldn't delete the images of theme {id}: {error}");
        }
    }

    Ok(())
}
