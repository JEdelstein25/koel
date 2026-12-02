use laravel::queue::{Queueable, job};

use crate::models::{Song, User, UuidKey};
use crate::services::scrobble_service;

/// app/Jobs/ScrobbleJob.php: scrobbles a listen to every scrobbler the user connected. Like PHP's
/// `SerializesModels`, the payload names the user and song, which the job loads when it runs; it
/// fails when either is gone. Keeping only IDs also keeps the user's decrypted secrets out of the
/// `jobs` table.
#[derive(Queueable)]
pub struct Scrobble {
    pub user_id: i64,
    pub song_id: UuidKey,
    pub timestamp: i64,
}

#[job(name = "koel.scrobble")]
impl Scrobble {
    async fn handle(self) -> laravel::Result<()> {
        let user = User::find_or_fail(self.user_id).await?;
        let song = Song::find_or_fail(self.song_id).await?;

        scrobble_service::scrobble(&song, &user, self.timestamp).await;

        Ok(())
    }
}
