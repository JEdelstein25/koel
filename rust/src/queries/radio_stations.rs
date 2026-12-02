//! `RadioStationBuilder`: queries of `radio_stations`.

use laravel::db::{self, Builder, col};

use super::Viewer;

/// Every column of `radio_stations`, for scopes that add columns.
pub fn table() -> Builder {
    db::table("radio_stations").select(["radio_stations.*"])
}

/// The stations the viewer may listen to, in every edition: their own, plus, when they include
/// public media, the public stations of their organization.
pub fn accessible<M>(query: Builder<M>, viewer: &Viewer) -> Builder<M> {
    let owned = col("radio_stations.user_id").eq(viewer.user_id);
    if !viewer.includes_public_media {
        return query.filter(owned);
    }

    query
        .join("users", col("users.id").eq(col("radio_stations.user_id")))
        .join(
            "organizations",
            col("organizations.id").eq(col("users.organization_id")),
        )
        .filter(
            owned
                | (col("radio_stations.is_public").eq(true)
                    & col("organizations.id").eq(viewer.organization_id.as_str())),
        )
}

/// `RadioStationBuilder::withUserContext`: the stations the viewer may listen to, with their
/// favorite status unless `favorite_status` is false. With `favorites_only`, only the stations
/// they favorited.
pub fn with_user_context(query: Builder, viewer: &Viewer, favorite_status: bool, favorites_only: bool) -> Builder {
    accessible(query, viewer).when(favorite_status, |query| {
        super::with_favorite_status(query, "radio_stations.id", "radio-station", viewer, favorites_only)
    })
}
