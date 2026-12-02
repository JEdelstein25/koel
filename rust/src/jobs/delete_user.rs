use laravel::queue::{Queueable, job};

use crate::models::User;
use crate::services::user_service;

/// app/Jobs/DeleteUserJob.php: deletes a user whose deletion an admin asked for. The payload names
/// the user, who the job loads when it runs; a user already gone is skipped, as PHP's
/// `$deleteWhenMissingModels` does.
#[derive(Queueable)]
pub struct DeleteUser {
    pub user_id: i64,
}

#[job(name = "koel.delete-user")]
impl DeleteUser {
    async fn handle(self) -> laravel::Result<()> {
        let Some(user) = User::find(self.user_id).await? else {
            return Ok(());
        };

        user_service::delete_user(user).await
    }
}
