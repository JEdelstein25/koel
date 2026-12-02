//! The edition koel runs as, for code that has no request-wide [`Edition`] passed in, such as
//! policies: PHP's `License::isPlus()` and `License::isCommunity()`.
//!
//! The license itself is section #10's. Until it registers the real license service under
//! [`LicenseStatus`], koel runs as Community. A test makes koel Plus with
//! `app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>)`, and a parity run with
//! `KOEL_TESTING_EDITION` (debug builds only, see [`known_edition`]).

use async_trait::async_trait;

use crate::enums::Edition;

/// Tells which edition koel runs as.
#[async_trait]
pub trait LicenseStatus: Send + Sync {
    async fn edition(&self) -> laravel::Result<Edition>;
}

/// A fixed edition, for tests.
#[async_trait]
impl LicenseStatus for Edition {
    async fn edition(&self) -> laravel::Result<Edition> {
        Ok(*self)
    }
}

/// The edition the registered [`LicenseStatus`] reports, or Community when none is registered.
pub async fn edition() -> laravel::Result<Edition> {
    Ok(known_edition().await?.unwrap_or(Edition::Community))
}

/// The edition when Rust can tell it: what the registered [`LicenseStatus`] reports, `None` when
/// none is registered. A Plus route answers from PHP while this is `None` (see
/// [`crate::http::middleware::requires_plus`]), so a Plus install keeps its Plus routes until
/// section #10 resolves the license in Rust.
///
/// In debug builds, `KOEL_TESTING_EDITION=plus` or `community` in the environment decides it
/// instead, so the side-by-side parity check (`verify/parity.py`, whose `--plus` makes PHP Plus
/// through its license cache) runs the Rust side as the same edition. Release builds ignore it.
pub async fn known_edition() -> laravel::Result<Option<Edition>> {
    if let Some(edition) = testing_edition() {
        return Ok(Some(edition));
    }

    match laravel::resolve::<dyn LicenseStatus>().await {
        Ok(status) => status.edition().await.map(Some),
        Err(_) => Ok(None),
    }
}

fn testing_edition() -> Option<Edition> {
    if !cfg!(debug_assertions) {
        return None;
    }

    match std::env::var("KOEL_TESTING_EDITION").ok()?.as_str() {
        "plus" => Some(Edition::Plus),
        "community" => Some(Edition::Community),
        _ => None,
    }
}
