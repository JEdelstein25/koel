use laravel::db::col;
use laravel::model::{BelongsToMany, Changes, Draft, Faker, HasMany, Hooks, IntoCreate, create, factory, model};
use laravel::time::civil::DateTime;

use super::{
    JsonText, PlaylistCollaborationToken, PlaylistFolder, PlaylistRole, PlaylistSong, PlaylistUser, SmartPlaylistModel,
    SmartPlaylistOperator, SmartPlaylistRule, SmartPlaylistRuleGroup, User, UuidKey,
};
use crate::helpers::{TestableIdentifier, Ulid};

/// A playlist, or a smart playlist when it has rules. Its owner and collaborators are its
/// [`PlaylistUser`] rows, and its songs its [`PlaylistSong`] rows.
#[model(hooks, morph = "playlist", searchable)]
pub struct Playlist {
    pub id: UuidKey,
    #[search]
    pub name: String,
    #[default]
    #[search]
    pub description: String,
    /// The smart playlist's rule groups: `None` for a regular playlist, and also when PHP's cast
    /// would read `null`, such as for rules it can't validate.
    pub rules: JsonText<Option<Vec<SmartPlaylistRuleGroup>>>,
    /// The cover's file name.
    pub cover: Option<String>,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[has_many]
    pub users: HasMany<PlaylistUser>,
    #[has_many]
    pub songs: HasMany<PlaylistSong>,
    #[has_many]
    pub collaboration_tokens: HasMany<PlaylistCollaborationToken>,
    #[belongs_to_many(
        table = "playlist_playlist_folder",
        foreign_join_key = "playlist_id",
        related_join_key = "folder_id"
    )]
    pub folders: BelongsToMany<PlaylistFolder>,
}

impl Playlist {
    /// Whether it's a smart playlist: it has at least one rule group.
    pub fn is_smart(&self) -> bool {
        self.rules.as_ref().is_some_and(|groups| !groups.is_empty())
    }

    /// `ownedBy()`: whether the user is the playlist's owner.
    pub async fn owned_by(&self, user: &User) -> laravel::Result<bool> {
        self.has_user_as(user, PlaylistRole::Owner).await
    }

    /// `hasCollaborator()`: whether the user collaborates on the playlist (its owner doesn't).
    pub async fn has_collaborator(&self, user: &User) -> laravel::Result<bool> {
        self.has_user_as(user, PlaylistRole::Collaborator).await
    }

    async fn has_user_as(&self, user: &User, role: PlaylistRole) -> laravel::Result<bool> {
        PlaylistUser::query()
            .filter(col("playlist_id").eq(self.id.to_string()))
            .filter(col("user_id").eq(user.id))
            .filter(col("role").eq(role))
            .exists()
            .await
    }
}

/// database/factories/PlaylistFactory.php: each playlist gets a new user as its owner, or the user
/// [`owned_by`](Self::owned_by) names.
#[factory(Playlist)]
pub struct PlaylistFactory;

impl PlaylistFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Playlist> {
        create!(Playlist {
            name: fake.name(),
            rules: JsonText(None),
            description: fake.paragraph(),
            cover: format!("{}.webp", Ulid::generate()),
            ..
        })
        .has(Playlist::users, PlaylistUser::factory())
    }

    /// A smart playlist of the songs by the artist "foo".
    pub fn smart(self) -> Self {
        self.state(|playlist, fake| {
            playlist.rules(JsonText(Some(vec![SmartPlaylistRuleGroup {
                id: fake.uuid().to_string(),
                rules: vec![SmartPlaylistRule {
                    id: fake.uuid().to_string(),
                    model: SmartPlaylistModel::ArtistName,
                    operator: SmartPlaylistOperator::Is,
                    value: vec!["foo".into()],
                }],
            }])))
        })
    }

    /// Owned by `owner` instead of a new user, as the tests' `$playlist->users()->attach($owner,
    /// ['role' => 'owner'])` does.
    pub fn owned_by(self, owner: &User) -> Self {
        self.recycle(owner)
    }
}

impl Hooks for Playlist {
    async fn creating(playlist: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(playlist, Self::created, Self::updated);

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(super::now());
        }

        Ok(())
    }
}
