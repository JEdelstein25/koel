//! app/Policies/ThemePolicy.php.

use laravel::auth::policy;

use crate::models::{Theme, User};

pub struct ThemePolicy;

#[policy]
impl ThemePolicy {
    pub fn own(user: &User, theme: &Theme) -> bool {
        user.id == theme.user_id
    }
}
