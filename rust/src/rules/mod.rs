//! Port of `app/Rules`: custom validation rules.

mod safe_url;
mod size;

pub use safe_url::SafeUrl;
pub use size::Size;
