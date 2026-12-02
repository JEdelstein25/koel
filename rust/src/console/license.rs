//! The Koel Plus license commands: `koel:license:activate {key}`, `koel:license:deactivate` and
//! `koel:license:status` (app/Console/Commands/{Activate,Deactivate}LicenseCommand.php and
//! CheckLicenseStatusCommand.php).

use laravel::console::{Console, command};

use super::output::ArtisanOutput;
use crate::models::License;
use crate::services::license::{LicenseService, Status};

/// Symfony's `Command::FAILURE`.
const FAILURE: u8 = 1;

/// Activate a Koel Plus license
#[command("koel:license:activate")]
pub async fn activate(
    /// The license key to activate.
    key: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    console.components_info("Activating license…");

    let license = match LicenseService::activate(&key).await {
        Ok(license) => license,
        Err(error) => {
            console.components_error(&error.message);
            return Ok(FAILURE);
        }
    };

    console.success_block("Koel Plus activated! All Plus features are now available.");
    license_details(console, &license);

    Ok(0)
}

/// Deactivate the currently active Koel Plus license
#[command("koel:license:deactivate")]
pub async fn deactivate(console: &mut Console) -> laravel::Result<u8> {
    let status = LicenseService::status(true).await?;
    // A cached status may name a license deleted since; there's nothing left to deactivate then.
    let license = match status.license().await? {
        Some(license) if !status.has_no_license() => license,
        _ => {
            console.components_warn("No active Plus license found.");
            return Ok(0);
        }
    };

    // Laravel's `confirm` defaults to no.
    if !console
        .confirm("Are you sure you want to deactivate your Koel Plus license?")
        .default(false)
        .await?
    {
        console.warning_block("License deactivation aborted.");
        return Ok(0);
    }

    console.components_info("Deactivating your license…");

    match LicenseService::deactivate(&license).await {
        Ok(()) => {
            console.components_info("Koel Plus has been deactivated. Plus features are now disabled.");
            Ok(0)
        }
        Err(error) => {
            console.components_error(format!("Failed to deactivate Koel Plus: {error}"));
            Ok(FAILURE)
        }
    }
}

/// Check the current Koel Plus license status
#[command("koel:license:status")]
pub async fn status(console: &mut Console) -> laravel::Result<u8> {
    console.components_info("Checking your Koel Plus license status…");

    if License::query().count().await? > 1 {
        console.components_warn("Multiple licenses found. This can cause unexpected behaviors.");
    }

    let status = match LicenseService::status(false).await {
        Ok(status) => status,
        Err(error) => {
            console.error_block(error.to_string());
            return Ok(0);
        }
    };

    match status.status {
        Status::Valid => {
            console.success_block("You have a valid Koel Plus license. All Plus features are enabled.");
            if let Some(license) = status.license().await? {
                license_details(console, &license);
            }
        }
        Status::NoLicense => console.components_info("No license found. You can purchase one at https://koel.dev#plus"),
        Status::Invalid => console.components_error("Your license is invalid. Plus features will not be available."),
        Status::Unknown => console.components_warn("Your license status is unknown. Please try again later."),
    }

    Ok(0)
}

/// The key, customer and expiry both commands print for a valid license.
fn license_details(console: &mut Console, license: &License) {
    let meta = license.decoded_meta();
    let (name, email) = meta.as_ref().map_or(("", ""), |meta| {
        (meta.customer_name.as_str(), meta.customer_email.as_str())
    });

    console.components_two_column_detail("License Key", license.short_key());
    console.components_two_column_detail("Registered To", format!("{name} <{email}>"));
    console.components_two_column_detail("Expires On", "Never ever");
    console.blank_line();
}
