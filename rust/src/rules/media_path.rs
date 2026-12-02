//! Port of `App\Rules\MediaPath`.

use std::path::Path;

use laravel::validation::{Field, RuleError, ValidationRule};

use crate::config::koel::Koel;

/// With local storage, accepts a readable directory; with any other storage driver, rejects every
/// value, because only local storage has a media path.
pub struct MediaPath;

impl ValidationRule for MediaPath {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        if laravel::config().section::<Koel>().storage_driver != "local" {
            return Err(RuleError::invalid("Media path is not required for non-local storage."));
        }

        // PHP's `$value && File::isDirectory($value) && File::isReadable($value)`. Opening the
        // directory for reading is what `is_readable` checks.
        let passes = field
            .value
            .and_then(|value| value.as_str())
            .filter(|path| !path.is_empty() && *path != "0")
            .is_some_and(|path| Path::new(path).is_dir() && std::fs::read_dir(path).is_ok());

        if passes {
            Ok(())
        } else {
            Err(RuleError::invalid("Media path is required for local storage."))
        }
    }
}
