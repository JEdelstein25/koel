//! Port of `app/Policies`.
//!
//! PHP adds `Gate::after(fn (User $user) => $user->hasRole(Role::ADMIN))`, but Laravel's `after`
//! callbacks only decide an ability that no policy answered, and every koel policy method answers
//! with a bool or a `Response`. So admins get no blanket pass here either, and the policies have no
//! `before` hook: an admin may not update or delete themselves, as in PHP. An ability no policy
//! method answers goes through [`crate::models::User::gate_after`].

mod album;
mod artist;
mod duplicate_upload;
mod folder;
mod license;
mod passkey;
mod playlist;
mod playlist_folder;
mod podcast;
mod radio_station;
mod song;
mod theme;
mod user;

pub use album::AlbumPolicy;
pub use artist::ArtistPolicy;
pub use duplicate_upload::DuplicateUploadPolicy;
pub use folder::FolderPolicy;
pub use license::LicensePolicy;
pub use passkey::PasskeyPolicy;
pub use playlist::PlaylistPolicy;
pub use playlist_folder::PlaylistFolderPolicy;
pub use podcast::PodcastPolicy;
pub use radio_station::RadioStationPolicy;
pub use song::SongPolicy;
pub use theme::ThemePolicy;
pub use user::UserPolicy;
