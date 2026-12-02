//! The library maintenance commands: app/Console/Commands/{PruneLibrary,TidyLibrary,
//! ExtractFolders,CollectTags,FillFileSizes,GenerateSmallCovers,CleanUpTempFiles}Command.php.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use laravel::console::{Console, command};
use laravel::stream::TryStreamExt;

use super::output::{ArtisanOutput, ProgressBar};
use crate::config::koel::Koel;
use crate::helpers::{artifact_path, php};
use crate::models::{Setting, Song};
use crate::queries::songs::stored_locally;
use crate::repositories::{albums, songs};
use crate::services::media_browser::MediaBrowser;
use crate::services::{album_service, library_manager, library_summary_service, song_service};

/// Symfony's `Command::FAILURE`.
const FAILURE: u8 = 1;
/// Symfony's `Command::INVALID`.
const INVALID: u8 = 2;

/// The tags a scan reads, which `koel:tags:collect` ignores except the ones it collects.
const ALL_TAGS: [&str; 10] = [
    "title",
    "album",
    "artist",
    "albumartist",
    "track",
    "disc",
    "year",
    "genre",
    "lyrics",
    "cover",
];

const COLLECTABLE_TAGS: [&str; 2] = ["year", "genre"];

fn storage_is_local() -> bool {
    laravel::config().section::<Koel>().storage_driver == "local"
}

/// Remove empty artists, albums, and genres
#[command("koel:prune")]
pub async fn prune(#[arg(long)] dry_run: bool, console: &mut Console) -> laravel::Result<u8> {
    let results = library_manager::prune(dry_run).await?;
    let (artists, albums, genres) = (results.artists.len(), results.albums.len(), results.genres.len());

    if dry_run {
        console.info_line("Dry run: no changes made.");
        console.info_line(format!(
            "Found {artists} empty artist(s), {albums} empty album(s), and {genres} empty genre(s)."
        ));

        for artist in &results.artists {
            console.plain_line(format!("Artist: {} (ID: {})", artist.name(), artist.id));
        }

        // PHP's message has the stray brace too.
        for album in &results.albums {
            console.plain_line(format!("Album: {} (ID: {}}})", album.name(), album.id));
        }

        for genre in &results.genres {
            console.plain_line(format!("Genre: {} (ID: {})", genre.name, genre.public_id));
        }

        return Ok(0);
    }

    console.info_line(format!(
        "{artists} empty artist(s), {albums} album(s), and {genres} genre(s) removed."
    ));

    Ok(0)
}

#[command("koel:tidy", hide = true)]
pub async fn tidy(console: &mut Console) -> u8 {
    console.warn_line("koel:tidy has been renamed. Use koel:prune instead.");

    0
}

/// Extract the folder structure from the existing song paths and store it in the database
#[command("koel:extract-folders")]
pub async fn extract_folders(console: &mut Console) -> laravel::Result<u8> {
    if !storage_is_local() {
        console.components_error("This command only works with the local storage driver.");

        return Ok(INVALID);
    }

    let media_path = Setting::get("media_path", None).await?;
    if !media_path
        .as_ref()
        .and_then(|value| value.as_str())
        .is_some_and(php::truthy)
    {
        console.components_error("The media path is not set. Please set it up first.");

        return Ok(INVALID);
    }

    let songs = stored_locally(Song::query())
        .filter(Song::folder_id.is_null())
        .order_by("songs.path")
        .get()
        .await?;

    console.components_info("Extracting folders from the song paths...");

    let mut browser = MediaBrowser::default();
    let mut progress = ProgressBar::new(songs.len() as u64);
    for mut song in songs {
        browser.maybe_create_folder_structure_for_song(&mut song).await?;
        progress.advance(console, 1);
    }

    // SymfonyStyle's `success()` block, without its padding to the terminal's width.
    console.blank_line();
    console.markup_line("<fg=black;bg=green> [OK] Done! </>");
    console.blank_line();

    Ok(0)
}

/// Collect additional tags from existing songs
#[command("koel:tags:collect")]
pub async fn collect_tags(#[arg(required = true)] tag: Vec<String>, console: &mut Console) -> laravel::Result<u8> {
    if !storage_is_local() {
        console.components_error("This command only works with the local storage driver.");

        return Ok(INVALID);
    }

    let mut tags: Vec<String> = Vec::new();
    for name in tag {
        if !tags.contains(&name) {
            tags.push(name);
        }
    }

    let invalid: Vec<&str> = tags
        .iter()
        .map(String::as_str)
        .filter(|name| !COLLECTABLE_TAGS.contains(name))
        .collect();

    if !invalid.is_empty() {
        console.error_line(format!(
            "Invalid tag(s): {}. Allowed tags are: {}.",
            invalid.join(", "),
            COLLECTABLE_TAGS.join(", ")
        ));

        return Ok(FAILURE);
    }

    let ignore: Vec<String> = ALL_TAGS
        .iter()
        .filter(|name| !tags.iter().any(|collected| collected == *name))
        .map(|name| (*name).to_owned())
        .collect();

    // PHP calls `koel:sync --force --ignore=...` and returns success whatever it returns.
    laravel::search::without_syncing(async || {
        super::scan::scan(None, None, false, false, ignore, Vec::new(), true, None, console).await
    })
    .await?;

    Ok(0)
}

/// Record the file size of songs that do not have one yet.
#[command("koel:fill-file-sizes")]
pub async fn fill_file_sizes(console: &mut Console) -> laravel::Result<u8> {
    let total = songs::count_songs_without_file_size().await?;

    if total == 0 {
        console.info_line("Every song already has a file size.");

        return Ok(0);
    }

    let (mut filled, mut missing, mut skipped) = (0u64, 0u64, 0u64);
    let mut progress = ProgressBar::new(total);
    let mut pending = songs::lazy_get_songs_without_file_size();

    while let Some(mut song) = pending.try_next().await? {
        if !song.storage.supported().await? {
            skipped += 1;
        } else if song_service::fill_missing_file_size(&mut song).await? {
            filled += 1;
        } else {
            missing += 1;
        }

        progress.advance(console, 1);
    }

    // PHP's `newLine(2)`: the first ends the progress bar's line.
    console.blank_line();
    console.blank_line();

    if filled > 0 {
        library_summary_service::mark_library_changed().await?;
    }

    console.table(
        ["Result", "Songs"],
        [
            ["Filled".to_owned(), filled.to_string()],
            ["File not found".to_owned(), missing.to_string()],
            ["Skipped (storage needs Koel Plus)".to_owned(), skipped.to_string()],
        ],
    );

    Ok(0)
}

/// Generate the small album covers used in lists, for albums that have none yet.
#[command("koel:generate-small-covers")]
pub async fn generate_small_covers(console: &mut Console) -> laravel::Result<u8> {
    let mut progress = ProgressBar::new(albums::count_without_small_cover().await?);
    let mut pending = albums::lazy_get_without_small_cover();

    while let Some(mut album) = pending.try_next().await? {
        // PHP's `rescue()`: report the failure and go on with the next album.
        if let Err(error) = album_service::generate_album_small_cover(&mut album).await {
            laravel::report(error);
        }

        progress.advance(console, 1);
    }

    console.blank_line();

    Ok(0)
}

/// Remove temporary files older than a certain age
#[command("koel:clean-up-temp-files")]
pub async fn clean_up_temp_files(
    /// The age of temporary files to remove in minutes
    #[arg(long, default_value_t = 1440)]
    age: i64,
    console: &mut Console,
) -> laravel::Result<u8> {
    let directory = artifact_path(Some("tmp"), false)?;
    let mut files = Vec::new();
    all_files(&directory, &mut files)?;
    files.sort();

    let now = SystemTime::now();
    let mut count = 0;

    for file in files {
        let modified = std::fs::metadata(&file)?.modified()?;
        let age_minutes = match now.duration_since(modified) {
            Ok(elapsed) => elapsed.as_secs_f64(),
            Err(ahead) => ahead.duration().as_secs_f64(),
        } / 60.0;

        if age_minutes <= age as f64 {
            continue;
        }

        std::fs::remove_file(&file)?;
        console.components_info(format!("Deleted {}", file.display()));
        count += 1;
    }

    if count == 0 {
        console.components_info(format!("No temporary files older than {age} minutes to delete."));
    } else {
        console.components_info(format!("Deleted {count} temporary files older than {age} minutes."));
    }

    Ok(0)
}

/// `File::allFiles`: the files under `directory`, recursively, leaving out dot files and dot
/// directories, as Symfony's Finder does by default. Fails when `directory` doesn't exist.
fn all_files(directory: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }

        let path = entry.path();
        if path.is_dir() {
            all_files(&path, files)?;
        } else if path.is_file() {
            files.push(path);
        }
    }

    Ok(())
}
