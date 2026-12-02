//! Third-party services from config/services.php that more than one section uses.

use laravel::config::Section;

#[derive(Clone, Debug, Section)]
pub struct Gravatar {
    #[env("GRAVATAR_URL", default = "https://www.gravatar.com/avatar")]
    pub url: String,
    /// The image Gravatar shows for an email without an avatar: a keyword or an image URL.
    #[env("GRAVATAR_DEFAULT", default = "robohash")]
    pub default: String,
}
