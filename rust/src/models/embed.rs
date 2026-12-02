use laravel::model::{BelongsTo, Changes, Draft, Faker, Hooks, IntoCreate, create, factory, model};
use laravel::prelude::*;
use laravel::time::civil::DateTime;
use serde::{Deserialize, Serialize};

use super::{Album, Artist, Playlist, Song, UlidKey, User};

/// An embeddable widget a user made for a song, playlist, album, artist or their favorites.
#[model(hooks)]
pub struct Embed {
    pub id: UlidKey,
    pub user_id: i64,
    /// What it shows; none for the user's favorites.
    pub embeddable_id: Option<String>,
    pub embeddable_type: EmbeddableType,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub user: BelongsTo<User>,
}

/// database/factories/EmbedFactory.php. PHP picks a random type and creates something of that type
/// owned by the embed's user; this embeds the user's favorites, which need nothing else, unless
/// [`embedding`](Self::embedding) names what to embed.
#[factory(Embed)]
pub struct EmbedFactory;

impl EmbedFactory {
    fn definition(_: &mut Faker) -> impl IntoCreate<Embed> {
        create!(Embed {
            user: User::factory(),
            embeddable_type: EmbeddableType::Favorites,
            embeddable_id: None::<String>,
            ..
        })
    }

    pub fn embedding(self, embeddable: &impl Embeddable) -> Self {
        let (kind, id) = (embeddable.embeddable_type(), embeddable.embeddable_id());
        self.state(move |embed, _| embed.embeddable_type(kind).embeddable_id(Some(id.clone())))
    }

    pub fn embedding_favorites(self) -> Self {
        self.state(|embed, _| {
            embed
                .embeddable_type(EmbeddableType::Favorites)
                .embeddable_id(None::<String>)
        })
    }
}

/// A model an embed can show.
pub trait Embeddable {
    fn embeddable_type(&self) -> EmbeddableType;
    fn embeddable_id(&self) -> String;
}

macro_rules! embeddable {
    ($($model:ty => $kind:ident),*) => { $(
        impl Embeddable for $model {
            fn embeddable_type(&self) -> EmbeddableType {
                EmbeddableType::$kind
            }

            fn embeddable_id(&self) -> String {
                self.id.to_string()
            }
        }
    )* };
}

embeddable!(Song => Playable, Album => Album, Artist => Artist, Playlist => Playlist);

impl Hooks for Embed {
    async fn creating(embed: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(embed, Self::created, Self::updated);

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(super::now());
        }

        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum EmbeddableType {
    Playable,
    Playlist,
    Album,
    Artist,
    Favorites,
}
