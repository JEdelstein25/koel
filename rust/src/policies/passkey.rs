//! app/Policies/PasskeyPolicy.php.

use laravel::auth::policy;

use crate::models::{Passkey, User};

pub struct PasskeyPolicy;

#[policy]
impl PasskeyPolicy {
    pub fn delete(user: &User, passkey: &Passkey) -> bool {
        user.id == passkey.user_id
    }
}
