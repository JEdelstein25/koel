//! app/Policies/DuplicateUploadPolicy.php.

use laravel::auth::policy;

use crate::models::{DuplicateUpload, User};

pub struct DuplicateUploadPolicy;

#[policy]
impl DuplicateUploadPolicy {
    pub fn own(user: &User, upload: &DuplicateUpload) -> bool {
        upload.user_id == user.id
    }
}
