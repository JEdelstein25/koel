//! `App\Services\LibraryStatisticsService`: the figures of the user's library the profile screen
//! shows.
//!
//! Like PHP's, the list goes through `apply_filters(Filter::LIBRARY_STATISTICS, statistics, user)`
//! (a `Vec<LibraryStatistic>` and the `User`) for plugins; a guest gets nothing even then.

use crate::config::koel::Koel;
use crate::enums::Edition;
use crate::hooks::{Filter, apply_filters};
use crate::models::{Organization, User};
use crate::queries::Viewer;
use crate::repositories::{podcasts, radio_stations, songs};
use crate::services::library_summary_service as summary;
use crate::values::{LibraryStatistic, LibraryStatisticUnit};

/// `getStatistics`: nothing for a guest; otherwise songs, albums and artists, then podcasts and
/// episodes and radio stations when those features are on, then the organization's storage for
/// its owner.
pub async fn get_statistics(user: &User, edition: Edition) -> laravel::Result<Vec<LibraryStatistic>> {
    if user.is_guest().await? {
        return Ok(Vec::new());
    }

    let viewer = Viewer::new(user, edition).await?;
    let config = laravel::config();
    let config = config.section::<Koel>();

    let mut statistics = vec![
        count("songs", "Songs", summary::get_song_count(&viewer).await?)?,
        count("albums", "Albums", summary::get_album_count(&viewer).await?)?,
        count("artists", "Artists", summary::get_artist_count(&viewer).await?)?,
    ];

    if config.podcasts_enabled {
        statistics.push(count(
            "podcasts",
            "Podcasts",
            podcasts::count_subscribed_by_user(&viewer).await?,
        )?);
        statistics.push(count(
            "episodes",
            "Episodes",
            songs::count_episodes_subscribed_by_user(user.id).await?,
        )?);
    }

    if config.radio_enabled {
        statistics.push(count(
            "radio_stations",
            "Radio stations",
            radio_stations::count_accessible_by_user(&viewer).await?,
        )?);
    }

    if Organization::find_or_fail(user.organization_id.clone())
        .await?
        .owned_by(user)
    {
        statistics.push(LibraryStatistic {
            key: "storage".into(),
            label: "Storage used".into(),
            value: summary::get_total_song_file_size(&viewer).await?,
            unit: LibraryStatisticUnit::Bytes,
            used: None,
            limit: None,
        });
    }

    Ok(apply_filters(Filter::LIBRARY_STATISTICS, statistics, user).await)
}

fn count(key: &str, label: &str, value: u64) -> laravel::Result<LibraryStatistic> {
    Ok(LibraryStatistic {
        key: key.into(),
        label: label.into(),
        value: i64::try_from(value)?,
        unit: LibraryStatisticUnit::Count,
        used: None,
        limit: None,
    })
}
