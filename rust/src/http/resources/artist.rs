//! `ArtistResource`.

use serde_json::{Value, json};

use super::{Fields, ResourceContext, Row, image_url, serialize_date};
use crate::models::Artist;

/// `ArtistResource`. Its `album_cover` is the row's, which the artist queries' `with_album_cover`
/// selects.
pub fn artist(row: &impl Row<Artist>, context: &ResourceContext) -> Value {
    let artist = row.model();
    let viewer = !context.embedding_mode();

    let mut data = Fields::default();
    data.put("type", "artists")
        .put("id", artist.id.as_str())
        .put("name", artist.name())
        .put("image", image_url(artist.image.as_deref()))
        .put("album_cover", image_url(row.album_cover()))
        .put_when(viewer, "description", || json!(artist.description))
        .put_when(viewer, "created_at", || serialize_date(artist.created))
        .put_when(context.musicbrainz_enabled && viewer, "mbid", || json!(artist.mbid))
        .put_when(viewer, "is_external", || {
            json!(context.edition.is_plus() && artist.user_id != context.user_id())
        })
        .put_when(viewer, "favorite", || json!(row.favorite()))
        .put_when(viewer, "rating", || json!(row.rating()))
        .put_when(
            viewer,
            "permissions",
            || json!({ "edit": context.can_edit(artist.is_standard(), artist.user_id) }),
        );

    data.into_value()
}
