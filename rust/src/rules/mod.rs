//! Port of `app/Rules`: custom validation rules.

mod customizable_user_preference;
mod has_audio_content_type;
mod is_url;
mod media_path;
mod role;
mod safe_url;
mod scalar;
mod size;
mod supported_audio_file;
mod uncompromised;
mod unique_user_email;
mod valid_image_data;
mod valid_smart_playlist_rule_payload;

pub use customizable_user_preference::CustomizableUserPreference;
pub use has_audio_content_type::HasAudioContentType;
pub use is_url::{IsUrl, is_url};
pub use media_path::MediaPath;
pub use role::{AvailableRole, UserCanManageRole};
pub use safe_url::SafeUrl;
pub use scalar::{Boolean, Integer, IsString, Numeric, is_int_text, is_numeric};
pub use size::Size;
pub use supported_audio_file::{SupportedAudioFile, SupportedAudioFileName, is_supported_audio_file_name};
pub use uncompromised::Uncompromised;
pub use unique_user_email::UniqueUserEmail;
pub use valid_image_data::{ValidImageData, is_image_data};
pub use valid_smart_playlist_rule_payload::ValidSmartPlaylistRulePayload;
