use laravel::model::{BelongsTo, Changes, Draft, Faker, Hooks, IntoCreate, create, factory, model};
use laravel::time::civil::DateTime;
use serde_json::{Map, Value};

use crate::helpers::{TestableIdentifier, Ulid};
use crate::models::{User, fake, now};

/// A row of `themes` (app/Models/Theme.php), a user's custom theme, keyed by a lowercase ULID.
/// `properties` is JSON; read and write it with [`ThemeProperties`].
#[model(hooks)]
pub struct Theme {
    pub id: String,
    pub user_id: i64,
    pub name: String,
    pub thumbnail: Option<String>,
    pub properties: String,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub user: BelongsTo<User>,
}

impl Theme {
    /// A new theme's ID.
    pub fn new_id() -> String {
        Ulid::generate()
    }

    /// The properties, as `ThemePropertiesCast` reads them.
    pub fn decoded_properties(&self) -> ThemeProperties {
        ThemeProperties::from_column(Some(&self.properties))
    }
}

/// database/factories/ThemeFactory.php.
#[factory(Theme)]
pub struct ThemeFactory;

impl ThemeFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Theme> {
        let properties = ThemeProperties {
            fg_color: fake::hex_color(fake),
            bg_color: fake::hex_color(fake),
            bg_image: String::new(),
            highlight_color: fake::hex_color(fake),
            font_family: fake.word(),
            font_size: f64::from(fake.number(13..=20)),
        };

        create!(Theme {
            id: Theme::new_id(),
            name: fake.words(3),
            properties: properties.to_column(),
            user: User::factory(),
            ..
        })
    }
}

impl Hooks for Theme {
    async fn creating(theme: &mut Draft<Self>) -> laravel::Result<()> {
        let now = now();
        theme.set(Theme::created, Some(now));
        theme.set(Theme::updated, Some(now));
        Ok(())
    }

    async fn updating(&mut self, _: &Changes<Self>) -> laravel::Result<()> {
        self.updated = Some(now());
        Ok(())
    }
}

/// A theme's CSS properties (app/Values/Theme/ThemeProperties.php). `bg_image` is the file name
/// in image storage.
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeProperties {
    pub fg_color: String,
    pub bg_color: String,
    pub bg_image: String,
    pub highlight_color: String,
    pub font_family: String,
    pub font_size: f64,
}

impl Default for ThemeProperties {
    /// `ThemeProperties::empty()`.
    fn default() -> Self {
        Self {
            fg_color: String::new(),
            bg_color: String::new(),
            bg_image: String::new(),
            highlight_color: String::new(),
            font_family: String::new(),
            font_size: 13.0,
        }
    }
}

impl ThemeProperties {
    /// `ThemePropertiesCast::get`: the empty properties for an empty column or one PHP couldn't
    /// read either.
    pub fn from_column(column: Option<&str>) -> Self {
        let Some(column) = column.filter(|column| !column.is_empty() && *column != "0") else {
            return Self::default();
        };
        let read = || -> Option<Self> {
            let json: Map<String, Value> = serde_json::from_str(column).ok()?;
            let text = |key: &str| match json.get(key) {
                None => Some(String::new()),
                Some(Value::String(text)) => Some(text.clone()),
                Some(Value::Number(number)) => Some(number.to_string()),
                Some(_) => None,
            };
            let font_size = match json.get("--font-size") {
                None => 13.0,
                Some(Value::Number(number)) => number.as_f64()?,
                Some(Value::String(text)) => text.trim().parse().ok()?,
                Some(_) => return None,
            };
            Some(Self {
                fg_color: text("--color-fg")?,
                bg_color: text("--color-bg")?,
                bg_image: text("--bg-image")?,
                highlight_color: text("--color-highlight")?,
                font_family: text("--font-family")?,
                font_size,
            })
        };

        read().unwrap_or_else(|| {
            tracing::error!(value = column, "Failed to cast-get theme properties");
            Self::default()
        })
    }

    /// `ThemePropertiesCast::set`.
    pub fn to_column(&self) -> String {
        let mut json = Map::new();
        json.insert("--color-fg".into(), self.fg_color.clone().into());
        json.insert("--color-bg".into(), self.bg_color.clone().into());
        json.insert("--bg-image".into(), self.bg_image.clone().into());
        json.insert("--color-highlight".into(), self.highlight_color.clone().into());
        json.insert("--font-family".into(), self.font_family.clone().into());
        json.insert("--font-size".into(), self.font_size.into());

        crate::helpers::json_encode(&Value::Object(json))
    }
}
