use laravel::model::{BelongsTo, Changes, Draft, Faker, Hooks, IntoCreate, create, factory, model};
use laravel::time::ToSpan;
use laravel::time::civil::DateTime;

use super::{Playlist, UuidKey};
use crate::helpers::{TestableIdentifier, Uuid};

/// A token that lets whoever has it join a playlist as a collaborator, for a week.
#[model(hooks)]
pub struct PlaylistCollaborationToken {
    pub id: i64,
    pub playlist_id: UuidKey,
    pub token: String,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub playlist: BelongsTo<Playlist>,
}

impl PlaylistCollaborationToken {
    /// Whether the week since it was created has passed.
    pub fn expired(&self) -> bool {
        self.created
            .and_then(|created| created.checked_add(7.days()).ok())
            .is_none_or(|expires_at| expires_at < super::now())
    }
}

/// database/factories/PlaylistCollaborationTokenFactory.php.
#[factory(PlaylistCollaborationToken)]
pub struct PlaylistCollaborationTokenFactory;

impl PlaylistCollaborationTokenFactory {
    fn definition(_: &mut Faker) -> impl IntoCreate<PlaylistCollaborationToken> {
        create!(PlaylistCollaborationToken {
            playlist: Playlist::factory(),
            ..
        })
    }
}

impl Hooks for PlaylistCollaborationToken {
    /// PlaylistCollaborationTokenObserver: a new token is a UUID unless one is set.
    async fn creating(row: &mut Draft<Self>) -> laravel::Result<()> {
        if row.get(Self::token).is_none() {
            row.set(Self::token, Uuid::generate());
        }
        super::stamp_new(row, Self::created, Self::updated);

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(super::now());
        }

        Ok(())
    }
}
