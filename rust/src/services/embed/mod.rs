//! Port of `app/Services/Embed`: `EmbedService` and its resolvers, which find what an embed shows,
//! give each user one embed per embeddable, and list the songs an embed plays for its owner.

use laravel::model::create;
use laravel::prelude::*;

use crate::enums::Edition;
use crate::models::{Album, Artist, Embed, EmbeddableType, Playlist, Song, UlidKey, User, UuidKey};
use crate::policies::{AlbumPolicy, ArtistPolicy, PlaylistPolicy, SongPolicy, UserPolicy};
use crate::queries::Viewer;
use crate::repositories::songs::{self, SongRow};

/// What an embed shows: the model its resolver found.
pub enum Embeddable {
    Playable(Box<Song>),
    Album(Album),
    Artist(Artist),
    Playlist(Playlist),
    /// The owner, whose favorites the embed plays.
    Favorites(Box<User>),
}

impl Embeddable {
    /// The resolver's `getEmbeddableId`: none for favorites.
    pub fn id(&self) -> Option<String> {
        match self {
            Self::Playable(song) => Some(song.id.to_string()),
            Self::Album(album) => Some(album.id.to_string()),
            Self::Artist(artist) => Some(artist.id.to_string()),
            Self::Playlist(playlist) => Some(playlist.id.to_string()),
            Self::Favorites(_) => None,
        }
    }

    /// The `embed` ability: each embeddable's policy method.
    pub async fn can_be_embedded_by(&self, user: &User) -> laravel::Result<bool> {
        match self {
            Self::Playable(song) => SongPolicy::embed(user, song).await,
            Self::Album(album) => AlbumPolicy::embed(user, album).await,
            Self::Artist(artist) => ArtistPolicy::embed(user, artist).await,
            Self::Playlist(playlist) => PlaylistPolicy::embed(user, playlist).await,
            Self::Favorites(owner) => UserPolicy::embed(user, owner).await,
        }
    }

    /// `$this->authorize('embed', $embeddable)`: PHP's `403` when the user may not embed it.
    pub async fn authorize_embedding(&self, user: &User) -> laravel::Result<()> {
        match self {
            Self::Playable(song) => user.authorize(SongPolicy::embed, song).await,
            Self::Album(album) => user.authorize(AlbumPolicy::embed, album).await,
            Self::Artist(artist) => user.authorize(ArtistPolicy::embed, artist).await,
            Self::Playlist(playlist) => user.authorize(PlaylistPolicy::embed, playlist).await,
            Self::Favorites(owner) => user.authorize(UserPolicy::embed, owner).await,
        }
    }
}

/// `findEmbeddable`: the resolver's `findOneBy(['id' => ..])`, or the owner for favorites. `None`
/// is PHP's `EmbeddableNotFoundException`.
pub async fn find_embeddable(
    kind: EmbeddableType,
    id: Option<&str>,
    owner: &User,
) -> laravel::Result<Option<Embeddable>> {
    let Some(id) = id else {
        // `where id = null` finds nothing.
        return Ok(match kind {
            EmbeddableType::Favorites => Some(Embeddable::Favorites(Box::new(owner.clone()))),
            _ => None,
        });
    };
    let id = id.to_owned();

    Ok(match kind {
        EmbeddableType::Playable => Song::find(UuidKey::new(id))
            .await?
            .map(|song| Embeddable::Playable(Box::new(song))),
        EmbeddableType::Album => Album::find(UlidKey::new(id)).await?.map(Embeddable::Album),
        EmbeddableType::Artist => Artist::find(UlidKey::new(id)).await?.map(Embeddable::Artist),
        EmbeddableType::Playlist => Playlist::find(UuidKey::new(id)).await?.map(Embeddable::Playlist),
        EmbeddableType::Favorites => Some(Embeddable::Favorites(Box::new(owner.clone()))),
    })
}

/// `resolveEmbed`: the user's embed of the embeddable, created when they have none
/// (`firstOrCreate`), with whether it was just created.
pub async fn resolve_embed(
    kind: EmbeddableType,
    embeddable: &Embeddable,
    user: &User,
) -> laravel::Result<(Embed, bool)> {
    let owned = Embed::embeddable_type.eq(kind) & Embed::user_id.eq(user.id);
    let found_or_created = match embeddable.id() {
        Some(id) => {
            Embed::first_or_create(owned & Embed::embeddable_id.eq(id), create!(Embed { .. }))
                .found_or_created()
                .await?
        }
        None => {
            Embed::first_or_create(
                owned & Embed::embeddable_id.is_null(),
                create!(Embed {
                    embeddable_id: None::<String>,
                    ..
                }),
            )
            .found_or_created()
            .await?
        }
    };

    Ok(match found_or_created {
        laravel::model::FoundOrCreated::Found(embed) => (embed, false),
        laravel::model::FoundOrCreated::Created(embed) => (embed, true),
    })
}

/// `getPlayables`: the songs the embed plays, as its owner may see them.
pub async fn get_playables(embeddable: &Embeddable, owner: &User, edition: Edition) -> laravel::Result<Vec<SongRow>> {
    let viewer = Viewer::new(owner, edition).await?;

    match embeddable {
        Embeddable::Playable(song) => songs::get_many(&[song.id.to_string()], false, &viewer).await,
        Embeddable::Album(album) => songs::get_by_album(album.id.as_str(), &viewer).await,
        Embeddable::Artist(artist) => songs::get_by_artist(artist.id.as_str(), &viewer).await,
        Embeddable::Playlist(playlist) => Ok(songs::get_by_playlist(playlist, &viewer)
            .await?
            .into_iter()
            .map(|row| row.song)
            .collect()),
        // `getFavorites(scopedUser: $embeddable)`, and the embeddable is the owner.
        Embeddable::Favorites(_) => songs::get_favorites(&viewer, None).await,
    }
}
