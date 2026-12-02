//! Port of app/Services/RadioService.php: deleting a user's stations so far. The rest comes with
//! the radio routes (#96).

use crate::models::{RadioStation, User};

/// Deletes each of the user's stations, as when the user is deleted. Each delete removes the
/// station's logo file, as PHP's `RadioStationObserver::deleted` does.
pub async fn delete_radio_stations_by_user(user: &User) -> laravel::Result<()> {
    let stations = RadioStation::query()
        .filter(RadioStation::user_id.eq(user.id))
        .get()
        .await?;

    for station in stations {
        station.delete().await?;
    }

    Ok(())
}
