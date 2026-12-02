//! app/Policies/RadioStationPolicy.php.

use laravel::auth::policy;

use crate::models::{Permission, RadioStation, User};

pub struct RadioStationPolicy;

#[policy]
impl RadioStationPolicy {
    /// The user's own station, or a public one of someone in the user's organization.
    pub async fn access(user: &User, station: &RadioStation) -> laravel::Result<bool> {
        if station.user_id == user.id {
            return Ok(true);
        }

        Ok(station.is_public && Self::owner_organization_id(station).await? == user.organization_id)
    }

    /// Adding a station: anyone but a guest.
    pub async fn create(user: &User) -> laravel::Result<bool> {
        Ok(!user.is_guest().await?)
    }

    /// The owner, or anyone in the owner's organization who manages radio stations, whatever the
    /// edition.
    pub async fn edit(user: &User, station: &RadioStation) -> laravel::Result<bool> {
        if user.has_permission_to(Permission::ManageRadioStations).await?
            && user.organization_id == Self::owner_organization_id(station).await?
        {
            return Ok(true);
        }

        Ok(station.user_id == user.id)
    }

    pub async fn update(user: &User, station: &RadioStation) -> laravel::Result<bool> {
        Self::edit(user, station).await
    }

    pub async fn delete(user: &User, station: &RadioStation) -> laravel::Result<bool> {
        Self::edit(user, station).await
    }
}

impl RadioStationPolicy {
    async fn owner_organization_id(station: &RadioStation) -> laravel::Result<String> {
        let owner = match station.user.try_loaded() {
            Some(owner) => owner.clone(),
            None => station.user().first_or_fail().await?,
        };

        Ok(owner.organization_id)
    }
}
