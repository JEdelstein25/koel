//! `AlbumResource`.

use laravel::model::ModelList;
use serde_json::{Value, json};

use super::{Fields, ResourceContext, Row, image_url, or_else, serialize_date};
use crate::models::Album;
use crate::queries::InUserContext;

/// Loads each album's artist, which the album resource reads.
pub async fn load_album_relations(rows: Vec<InUserContext<Album>>) -> laravel::Result<Vec<InUserContext<Album>>> {
    let (mut albums, rows): (Vec<Album>, Vec<InUserContext<()>>) = rows.into_iter().map(|row| row.take_model()).unzip();
    albums.load(Album::artist).await?;

    Ok(rows
        .into_iter()
        .zip(albums)
        .map(|(row, album)| row.with_model(album))
        .collect())
}

/// `AlbumResource`. Load the artist first, with [`load_album_relations`] or [`Album::artist`].
pub fn album(row: &impl Row<Album>, context: &ResourceContext) -> Value {
    let album = row.model();
    let artist = album.artist.as_ref();
    let viewer = !context.embedding_mode();

    let mut data = Fields::default();
    data.put("type", "albums")
        .put("id", album.id.as_str())
        .put("name", album.name())
        .put("artist_id", json!(artist.map(|artist| &artist.id)))
        .put("artist_name", artist.map(|artist| artist.name()))
        .put("cover", image_url(album.cover.as_deref()))
        .put(
            "small_cover",
            image_url(or_else(album.small_cover.as_deref(), album.cover.as_deref())),
        )
        .put_when(viewer, "created_at", || serialize_date(album.created))
        .put_when(context.musicbrainz_enabled && viewer, "mbid", || json!(album.mbid))
        .put("year", album.year)
        .put_when(viewer, "description", || json!(album.description))
        .put_when(viewer, "is_external", || {
            json!(context.edition.is_plus() && album.user_id != context.user_id())
        })
        .put_when(viewer, "favorite", || json!(row.favorite()))
        .put_when(viewer, "length", || json!(row.length()))
        .put_when(viewer, "rating", || json!(row.rating()))
        .put_when(
            viewer,
            "permissions",
            || json!({ "edit": context.can_edit(album.is_standard(), album.user_id) }),
        );

    data.into_value()
}
