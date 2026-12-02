//! app/Policies/FolderPolicy.php.

use laravel::auth::{Access, policy};

use crate::models::{Folder, User};

pub struct FolderPolicy;

#[policy]
impl FolderPolicy {
    /// Any folder but another user's uploads folder.
    pub fn browse(user: &User, folder: &Folder) -> Access {
        if folder.browsable_by(user.id) {
            Access::allow()
        } else {
            Access::deny("You do not have permission to browse this folder.")
        }
    }
}
