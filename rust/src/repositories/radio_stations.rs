//! `RadioStationRepository`. Each station comes with the viewer's favorite status.

use laravel::db::col;

use super::SEARCH_CANDIDATE_LIMIT;
use super::order_by_array;
use crate::models::RadioStation;
use crate::models::search::SearchKeys;
use crate::queries::radio_stations::{table, with_user_context};
use crate::queries::{InUserContext, Viewer, get_where_in_chunks};

pub async fn get_many(
    ids: &[impl AsRef<str>],
    preserve_order: bool,
    viewer: &Viewer,
) -> laravel::Result<Vec<InUserContext<RadioStation>>> {
    let stations = get_where_in_chunks(
        &with_user_context(table(), viewer, true, false),
        "radio_stations.id",
        ids,
    )
    .await?;

    Ok(if preserve_order {
        order_by_array(stations, ids, |station: &InUserContext<RadioStation>| {
            station.id.to_string()
        })
    } else {
        stations
    })
}

pub async fn get_all_for_user(viewer: &Viewer) -> laravel::Result<Vec<InUserContext<RadioStation>>> {
    with_user_context(table(), viewer, true, false).get().await
}

pub async fn count_accessible_by_user(viewer: &Viewer) -> laravel::Result<u64> {
    with_user_context(table(), viewer, false, false).count().await
}

/// The `count` newest stations the viewer may listen to.
pub async fn get_recently_added_for_user(
    count: u64,
    viewer: &Viewer,
) -> laravel::Result<Vec<InUserContext<RadioStation>>> {
    with_user_context(table(), viewer, true, false)
        .order_by(col("radio_stations.created_at").desc())
        .limit(count)
        .get()
        .await
}

/// The station, when the viewer may listen to it.
pub async fn find_one_with_user_context(
    id: &str,
    viewer: &Viewer,
    with_favorite_status: bool,
) -> laravel::Result<InUserContext<RadioStation>> {
    with_user_context(table(), viewer, with_favorite_status, false)
        .filter(col("radio_stations.id").eq(id))
        .sole()
        .await
}

/// Up to `limit` of the stations the viewer may listen to matching `keywords`, in the search engine's order.
pub async fn search(
    keywords: &str,
    limit: usize,
    viewer: &Viewer,
) -> laravel::Result<Vec<InUserContext<RadioStation>>> {
    let ids: Vec<String> = RadioStation::search_keys(keywords, SEARCH_CANDIDATE_LIMIT)
        .await?
        .iter()
        .map(ToString::to_string)
        .collect();
    let mut rows = get_many(&ids, true, viewer).await?;
    rows.truncate(limit);

    Ok(rows)
}
