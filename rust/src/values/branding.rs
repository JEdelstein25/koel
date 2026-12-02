use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::helpers::image_storage_url;

/// App\Values\Branding: the name, logo and cover an organization shows. A logo or cover that
/// isn't a URL is an image file name, given as its storage URL.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branding {
    pub name: String,
    pub logo: Option<String>,
    pub cover: Option<String>,
}

impl Branding {
    /// `Branding::make`: the app name when `name` is empty.
    pub fn make(name: Option<&str>, logo: Option<&str>, cover: Option<&str>) -> Self {
        Self::new(
            name.filter(|name| crate::helpers::php::truthy(name))
                .map_or_else(app_name, str::to_owned),
            logo,
            cover,
        )
    }

    /// `Branding::fromArray`: the `branding` setting's `name`, `logo` and `cover`, the app name
    /// for a missing or null name.
    pub fn from_array(settings: &Value) -> Self {
        let text = |key: &str| settings.get(key).and_then(Value::as_str);

        Self::new(
            text("name").map_or_else(app_name, str::to_owned),
            text("logo"),
            text("cover"),
        )
    }

    /// The constructor: a logo or cover that isn't a URL becomes its storage URL.
    pub fn new(name: String, logo: Option<&str>, cover: Option<&str>) -> Self {
        let url = |image: Option<&str>| match image {
            Some(image) if crate::helpers::php::truthy(image) && !is_valid_url(image) => image_storage_url(Some(image)),
            image => image.map(str::to_owned),
        };

        Self {
            name,
            logo: url(logo),
            cover: url(cover),
        }
    }
}

fn app_name() -> String {
    laravel::config().app.name.clone()
}

/// Laravel's `URL::isValidUrl`: a fragment, a scheme-relative, HTTP(S), mailto, tel or sms URL,
/// or what `FILTER_VALIDATE_URL` accepts (a scheme and something after it, roughly).
fn is_valid_url(path: &str) -> bool {
    ["#", "//", "http://", "https://", "mailto:", "tel:", "sms:"]
        .iter()
        .any(|prefix| path.starts_with(prefix))
        || url::Url::parse(path).is_ok_and(|url| url.has_host())
}
