//! `ThemeResource`.

use serde_json::Value;

use super::Fields;
use crate::helpers::{image_storage_url, php};
use crate::models::{Theme, ThemeProperties};

/// `ThemeResource`: a user's custom theme, as the Vue app applies it.
pub fn theme(theme: &Theme) -> Value {
    let properties = theme.decoded_properties();

    let mut data = Fields::default();
    data.put("type", "themes")
        .put("id", theme.id.as_str())
        .put("name", theme.name.as_str())
        .put("thumbnail_color", properties.bg_color.as_str())
        .put(
            "thumbnail_image",
            image_storage_url(theme.thumbnail.as_deref()).unwrap_or_default(),
        )
        .put("properties", css_properties(&properties))
        .put("is_custom", true);

    data.into_value()
}

/// `ThemeProperties::toArray()`: the CSS custom properties.
fn css_properties(properties: &ThemeProperties) -> Value {
    let bg_image = match image_storage_url(Some(&properties.bg_image)) {
        Some(url) => format!("url(\"{url}\")"),
        None => String::new(),
    };
    // `$this->fontSize ? "{$this->fontSize}px" : '13.0px'`.
    let font_size = if properties.font_size == 0.0 {
        "13.0px".to_owned()
    } else {
        format!("{}px", php::float_to_string(properties.font_size))
    };

    let mut data = Fields::default();
    data.put("--color-fg", properties.fg_color.as_str())
        .put("--color-bg", properties.bg_color.as_str())
        .put("--bg-image", bg_image)
        .put("--color-highlight", properties.highlight_color.as_str())
        .put("--font-family", properties.font_family.as_str())
        .put("--font-size", font_size);

    data.into_value()
}
