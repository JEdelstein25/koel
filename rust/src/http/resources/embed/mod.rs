//! `EmbedResource`, `EmbedOptionsResource` and `FavoritesEmbeddableResource`.

use laravel::model::{ModelList, Relation};
use serde_json::{Value, json};

use super::{Fields, ResourceContext, album, artist, embedded_playlist, playlist, song};
use crate::models::{Album, Embed, Song, User};
use crate::queries::InUserContext;
use crate::services::embed::Embeddable;
use crate::values::embed::EmbedOptions;

/// `EmbedResource`. `owner` is the embed's user, whose public id the resource shows outside the
/// `embeds.payload` route (`context` embedding); `playables` are the rendered songs the payload
/// adds.
pub fn embed(
    embed: &Embed,
    owner: &User,
    embeddable: Value,
    playables: Option<Vec<Value>>,
    context: &ResourceContext,
) -> Value {
    let mut data = Fields::default();
    data.put("type", "embeds")
        .put("id", embed.id.as_str())
        .put("embeddable_type", json!(embed.embeddable_type))
        .put("embeddable_id", embed.embeddable_id.as_deref())
        .put_when(!context.embedding_mode(), "user_id", || {
            json!(owner.public_id.as_deref())
        })
        .put("embeddable", embeddable);
    if let Some(playables) = playables {
        data.put("playables", playables);
    }

    data.into_value()
}

/// The embeddable as `EmbeddableType::resourceClass()` renders it: `SongResource`,
/// `AlbumResource`, `ArtistResource`, `PlaylistResource` (for `user`, outside the payload route)
/// or `FavoritesEmbeddableResource`. The model comes from a plain lookup, without the viewer's
/// columns, and its relations load here as PHP's resources load them.
pub async fn embeddable(
    embeddable: &Embeddable,
    context: &ResourceContext,
    user: Option<&User>,
) -> laravel::Result<Value> {
    Ok(match embeddable {
        Embeddable::Playable(model) => {
            let mut model: Song = (**model).clone();
            let songs = std::slice::from_mut(&mut model);
            songs
                .load((
                    Song::album.with(Album::artist),
                    Song::artist,
                    Song::podcast,
                    Song::genres,
                    Song::owner,
                ))
                .await?;
            if context.edition.is_plus() {
                songs.load(Song::analysis).await?;
            }
            song(&model, context)
        }
        Embeddable::Album(model) => {
            let mut model: Album = model.clone();
            std::slice::from_mut(&mut model).load(Album::artist).await?;
            album(&model, context)
        }
        Embeddable::Artist(model) => artist(model, context),
        Embeddable::Playlist(model) => match user {
            Some(user) if !context.embedding_mode() => playlist(model, user).await?,
            _ => embedded_playlist(model),
        },
        Embeddable::Favorites(owner) => json!({ "type": "favorites", "owner_name": owner.name }),
    })
}

/// The payload's songs: a `SongResourceCollection` in embedding mode.
pub fn playables(rows: &[InUserContext<Song>], context: &ResourceContext) -> Vec<Value> {
    rows.iter().map(|row| song(row, context)).collect()
}

/// `EmbedOptionsResource`.
pub fn embed_options(options: &EmbedOptions) -> Value {
    json!({
        "type": "embed-options",
        "theme": options.theme,
        "layout": options.layout,
        "preview": options.preview,
    })
}
