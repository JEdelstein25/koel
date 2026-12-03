//! Port of app/Services/RadioService.php: adding, changing and deleting radio stations.

use laravel::model::{create, update};

use crate::media::image::ImageStorage;
use crate::models::{RadioStation, User};
use crate::queries::{InUserContext, Viewer};
use crate::repositories::radio_stations;
use crate::services::license;

/// `RadioStationCreateData`.
#[derive(Clone, Debug, Default)]
pub struct RadioStationCreateData {
    pub url: String,
    pub name: String,
    pub description: String,
    /// The logo as a data URI, stored through `ImageStorage`.
    pub logo: Option<String>,
    pub is_public: bool,
    pub homepage_url: Option<String>,
}

/// `RadioStationUpdateData`.
#[derive(Clone, Debug, Default)]
pub struct RadioStationUpdateData {
    pub name: String,
    pub url: String,
    pub description: String,
    /// `None` keeps the logo, an empty string removes it, and anything else replaces it
    /// (`ImageStorage::store_optional_image`).
    pub logo: Option<String>,
    pub is_public: bool,
    pub homepage_url: Option<String>,
}

/// `createRadioStation`: the user's new station, with the user's favorite status.
pub async fn create_radio_station(
    data: RadioStationCreateData,
    user: &User,
) -> laravel::Result<InUserContext<RadioStation>> {
    let logo = laravel::resolve::<ImageStorage>()
        .await?
        .store_optional_image(data.logo.as_deref())
        .await
        .file_name()
        .map(str::to_owned);

    let station = create!(RadioStation {
        user_id: user.id,
        url: data.url,
        name: data.name,
        logo: logo,
        description: Some(data.description),
        is_public: data.is_public,
        homepage_url: data.homepage_url,
    })
    .await?;

    find_with_user_context(&station, user).await
}

/// `updateRadioStation`: replaces the station's details, and its logo unless `data` keeps it. The
/// station comes back with its owner's favorite status, as PHP reads it for `$radioStation->user`.
pub async fn update_radio_station(
    station: &mut RadioStation,
    data: RadioStationUpdateData,
) -> laravel::Result<InUserContext<RadioStation>> {
    let logo = laravel::resolve::<ImageStorage>()
        .await?
        .store_optional_image(data.logo.as_deref())
        .await;

    match logo.attribute() {
        Some(logo) => {
            update!(station {
                url: data.url,
                name: data.name,
                description: Some(data.description),
                is_public: data.is_public,
                homepage_url: data.homepage_url,
                logo: Some(logo.to_owned()),
            })
            .await?;
        }
        None => {
            update!(station {
                url: data.url,
                name: data.name,
                description: Some(data.description),
                is_public: data.is_public,
                homepage_url: data.homepage_url,
            })
            .await?;
        }
    }

    let owner = station.user().first_or_fail().await?;

    find_with_user_context(station, &owner).await
}

/// `deleteRadioStation`. The write hook deletes the logo (`RadioStationObserver::deleted`).
pub async fn delete_radio_station(station: RadioStation) -> laravel::Result<()> {
    station.delete().await
}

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

/// `RadioStationRepository::findOneWithUserContext($station->id, $user)`.
async fn find_with_user_context(station: &RadioStation, user: &User) -> laravel::Result<InUserContext<RadioStation>> {
    let viewer = Viewer::new(user, license::edition().await?).await?;

    radio_stations::find_one_with_user_context(station.id.as_str(), &viewer, true).await
}
