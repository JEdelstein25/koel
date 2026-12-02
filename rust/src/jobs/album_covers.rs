use laravel::queue::{Queueable, job};

use crate::models::Album;
use crate::services::album_service;

/// app/Jobs/GenerateAlbumThumbnailJob.php. A failure is reported and the job ends, as PHP's
/// `rescue()` does.
#[derive(Queueable)]
pub struct GenerateAlbumThumbnail {
    pub album: Album,
}

#[job(name = "koel.generate-album-thumbnail")]
impl GenerateAlbumThumbnail {
    async fn handle(self) -> laravel::Result<()> {
        if let Err(error) = album_service::generate_album_thumbnail(&self.album).await {
            laravel::report(error);
        }

        Ok(())
    }
}

/// app/Jobs/GenerateAlbumSmallCoverJob.php. A failure is reported and the job ends, as PHP's
/// `rescue()` does.
#[derive(Queueable)]
pub struct GenerateAlbumSmallCover {
    pub album: Album,
}

#[job(name = "koel.generate-album-small-cover")]
impl GenerateAlbumSmallCover {
    async fn handle(mut self) -> laravel::Result<()> {
        if let Err(error) = album_service::generate_album_small_cover(&mut self.album).await {
            laravel::report(error);
        }

        Ok(())
    }
}
