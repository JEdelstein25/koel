use laravel::model::{BelongsTo, Changes, Draft, Hooks, model};
use laravel::time::civil::DateTime;

use super::{UlidKey, User};

/// An internet radio station a user added, public or for themselves.
#[model(hooks)]
pub struct RadioStation {
    pub id: UlidKey,
    pub user_id: i64,
    pub name: String,
    /// The stream's URL.
    pub url: String,
    pub logo: Option<String>,
    pub description: Option<String>,
    #[default]
    pub is_public: bool,
    pub homepage_url: Option<String>,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub user: BelongsTo<User>,
}

impl Hooks for RadioStation {
    async fn creating(station: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(station, Self::created, Self::updated);
        super::writing::<Self>();

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(super::now());
        }
        super::writing::<Self>();

        Ok(())
    }
}
