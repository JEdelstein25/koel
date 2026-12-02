//! The edition koel runs as, for code that has no request-wide [`Edition`] passed in, such as
//! policies: PHP's `License::isPlus()` and `License::isCommunity()`.
//!
//! The license itself is section #10's. Until it registers the real license service under
//! [`LicenseStatus`], koel runs as Community. A test makes koel Plus with
//! `app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>)`.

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
    match laravel::resolve::<dyn LicenseStatus>().await {
        Ok(status) => status.edition().await,
        Err(_) => Ok(Edition::Community),
    }
}
