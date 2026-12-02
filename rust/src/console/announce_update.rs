//! `koel:announce-update`: app/Console/Commands/AnnounceUpdateCommand.php.

use laravel::console::{Console, command};

use super::output::ArtisanOutput;
use crate::events::NewVersionDeployed;
use crate::services::build_identifier;

/// Let open Koel tabs know that a new version has been deployed.
#[command("koel:announce-update")]
pub async fn announce_update(console: &mut Console) -> laravel::Result<()> {
    let Some(build) = build_identifier::koel_build_id().await else {
        console.components_warn("No front-end build found, nothing to announce.");

        return Ok(());
    };

    NewVersionDeployed { build: build.clone() }.dispatch().await?;
    console.components_info(format!("Announced build {build}."));

    Ok(())
}
