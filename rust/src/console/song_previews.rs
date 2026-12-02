//! `koel:create-song-previews`: app/Console/Commands/CreateSongPreviewsCommand.php.

use laravel::console::{Console, command};
use laravel::stream::TryStreamExt;

use super::output::{ArtisanOutput, ProgressBar};
use crate::jobs::{self, CreateSongPreview};
use crate::repositories::songs;

/// Create 30-second previews of songs that do not have one yet, for embeds in Preview mode.
#[command("koel:create-song-previews")]
pub async fn create_song_previews(console: &mut Console) -> laravel::Result<u8> {
    let total = songs::count_songs_without_preview().await?;

    if total == 0 {
        console.info_line("Every song already has a preview.");

        return Ok(0);
    }

    let (mut started, mut failed, mut skipped) = (0u64, 0u64, 0u64);
    let mut progress = ProgressBar::new(total);
    let mut pending = songs::lazy_get_songs_without_preview();

    while let Some(song) = pending.try_next().await? {
        if !song.storage.supported().await? {
            skipped += 1;
        } else if let Err(error) = jobs::dispatch(CreateSongPreview { song }).await {
            // PHP's `rescue()`: report the failure and go on with the next song.
            laravel::report(error);
            failed += 1;
        } else {
            started += 1;
        }

        progress.advance(console, 1);
    }

    // PHP's `newLine(2)`: the first ends the progress bar's line.
    console.blank_line();
    console.blank_line();

    console.table(
        ["Result", "Songs"],
        [
            ["Created or queued".to_owned(), started.to_string()],
            ["Failed".to_owned(), failed.to_string()],
            ["Skipped (storage needs Koel Plus)".to_owned(), skipped.to_string()],
        ],
    );

    Ok(0)
}
