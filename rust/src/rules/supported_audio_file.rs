//! Port of `App\Rules\SupportedAudioFile` and `App\Rules\SupportedAudioFileName`.

use laravel::validation::{Field, InputValue, RuleError, ValidationRule};

use crate::config::koel::SUPPORTED_MIME_TYPES;
use crate::helpers::collect_accepted_audio_extensions;
use crate::services::streamer::local::mime_type;

/// Accepts an uploaded file whose content's MIME type (`File::mimeType`, libmagic) is one of
/// `koel.streaming.supported_mime_types`; its name doesn't matter.
///
/// PHP calls `getRealPath()` on the value, so anything but a file, such as text, a number or a
/// list, is PHP's `Error` (a 500), even though `file` already failed.
pub struct SupportedAudioFile;

impl ValidationRule for SupportedAudioFile {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let Some(InputValue::File(file)) = field.value else {
            return Err(RuleError::Failed(laravel::Error::msg(format!(
                "Error: Call to a member function getRealPath() on a non-file {}",
                field.name
            ))));
        };

        let mime = mime_type(&file.path().to_string_lossy(), file.size())
            .await?
            .to_lowercase();

        if SUPPORTED_MIME_TYPES.iter().any(|(supported, _)| *supported == mime) {
            Ok(())
        } else {
            Err(RuleError::invalid("Unsupported audio file"))
        }
    }
}

/// Accepts a file name whose extension (`pathinfo($value, PATHINFO_EXTENSION)`, lowercased) is one
/// of `collect_accepted_audio_extensions()`.
pub struct SupportedAudioFileName;

impl ValidationRule for SupportedAudioFileName {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let name = match field.value {
            Some(InputValue::String(text)) => text.as_str(),
            _ => return Err(RuleError::invalid("Unsupported audio file")),
        };

        if is_supported_audio_file_name(name) {
            Ok(())
        } else {
            Err(RuleError::invalid("Unsupported audio file"))
        }
    }
}

/// PHP's `SupportedAudioFileName`: `pathinfo($name, PATHINFO_EXTENSION)` lowercased, checked
/// against `collect_accepted_audio_extensions()`. Unlike Rust's `Path::extension`, PHP counts a
/// leading dot such as `".mp3"` as an extension.
pub fn is_supported_audio_file_name(name: &str) -> bool {
    let base = name.rsplit('/').next().unwrap_or(name);
    let extension = base.rsplit_once('.').map_or("", |(_, ext)| ext).to_lowercase();

    !extension.is_empty()
        && collect_accepted_audio_extensions()
            .iter()
            .any(|accepted| accepted == &extension)
}
