//! app/Policies/PlaylistFolderPolicy.php.

use laravel::auth::policy;

use crate::models::{PlaylistFolder, User};

pub struct PlaylistFolderPolicy;

#[policy]
impl PlaylistFolderPolicy {
    pub fn own(user: &User, folder: &PlaylistFolder) -> bool {
        folder.user_id == user.id
    }
}
