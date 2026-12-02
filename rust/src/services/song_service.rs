//! The scan functions of `App\Services\SongService` (`createOrUpdateSongFromScan` and its helpers)
//! and `App\Services\Concerns\ScansAndStoresSong`: turning a scanned file into library rows, plus
//! `fillMissingFileSize`.

use std::path::Path;

use laravel::model::update;

use crate::enums::SongStorageType;
use crate::helpers::{php, sort_title};
use crate::media::image::ImageStorage;
use crate::media::scanning::cache::ScannerCache;
use crate::media::scanning::configuration::ScanConfiguration;
use crate::media::scanning::tags::{FileScanner, ScanInformation};
use crate::models::{Album, Artist, Song, User};
use crate::repositories::songs;
use crate::services::album_service;
use crate::services::media_browser::MediaBrowser;

/// The keys that go with an ignored tag on a rescan: ignoring `artist` keeps the artist's
/// MusicBrainz ID too, and ignoring `track` keeps the vinyl track label.
const KEYS_TIED_TO_IGNORED_NAMES: [(&str, &str); 4] = [
    ("artist", "artist_mbid"),
    ("albumartist", "albumartist_mbid"),
    ("album", "album_mbid"),
    ("track", "track_label"),
];

/// How many resolved artists and albums a scan remembers.
const CACHE_SIZE: usize = 1000;

/// Writes scanned files into the library. One value serves a whole scan: it remembers the
/// artists, albums and folders it resolved, as PHP's scanner cache and `MediaBrowser`'s static
/// cache do.
#[derive(Clone, Debug)]
pub struct SongService {
    artists: ScannerCache<Artist>,
    albums: ScannerCache<Album>,
    browser: MediaBrowser,
}

impl Default for SongService {
    fn default() -> Self {
        Self::new()
    }
}

impl SongService {
    pub fn new() -> Self {
        Self {
            artists: ScannerCache::new(CACHE_SIZE),
            albums: ScannerCache::new(CACHE_SIZE),
            browser: MediaBrowser::default(),
        }
    }

    /// `createOrUpdateSongFromScan`: creates the song of a new file, or updates the song of a
    /// file that changed since it was last scanned (or any file, when the scan is forced), with
    /// its artist, album artist, album, MusicBrainz IDs, cover, genres and folder. A song that
    /// exists keeps the tags the scan ignores, and its owner and visibility. An unchanged file's
    /// song comes back untouched.
    ///
    /// # Errors
    ///
    /// Fails when the database fails, the folder's cover can't be read, or the song's folders
    /// can't be made.
    pub async fn create_or_update_song_from_scan(
        &mut self,
        info: &ScanInformation,
        config: &ScanConfiguration,
    ) -> laravel::Result<Song> {
        let existing = songs::find_one_by_path(&info.path).await?;
        let is_file_new = existing.is_none();
        let is_file_modified = existing.as_ref().is_some_and(|song| song.is_file_modified(info.mtime));

        if let Some(song) = &existing
            && !is_file_modified
            && !config.force
        {
            return Ok(song.clone());
        }

        // A new file takes every tag; an existing one only those the scan doesn't ignore.
        let takes = |key: &str| {
            is_file_new
                || !(config.ignores(key)
                    || KEYS_TIED_TO_IGNORED_NAMES
                        .iter()
                        .any(|(tag, tied)| *tied == key && config.ignores(tag)))
        };

        let (artist_name, album_artist_name, album_name, owner_id) = match &existing {
            None => (
                info.artist_name.clone(),
                info.album_artist_name.clone(),
                info.album_name.clone(),
                config.owner_id,
            ),
            Some(song) => {
                let current = current_artist_and_album_names(song).await?;
                let owner_id = song
                    .owner_id
                    .ok_or_else(|| laravel::Error::msg(format!("Song {} has no owner", song.id)))?;
                (
                    if takes("artist") {
                        info.artist_name.clone()
                    } else {
                        current.0
                    },
                    if takes("albumartist") {
                        info.album_artist_name.clone()
                    } else {
                        current.1
                    },
                    if takes("album") {
                        info.album_name.clone()
                    } else {
                        current.2
                    },
                    owner_id,
                )
            }
        };

        let mut artist = self.resolve_artist(owner_id, &artist_name, config).await?;
        // The album artist, unless it's the song's artist.
        let mut album_artist = match php::truthy(&album_artist_name) {
            true => Some(self.resolve_artist(owner_id, &album_artist_name, config).await?)
                .filter(|album_artist| album_artist.id != artist.id),
            false => None,
        };
        let mut album = self
            .resolve_album(album_artist.as_ref().unwrap_or(&artist), &album_name)
            .await?;

        let mbid = |key: &str, mbid: &Option<String>| mbid.clone().filter(|_| takes(key));
        artist
            .set_mbid_if_missing(mbid("artist_mbid", &info.artist_mbid).as_deref())
            .await?;
        self.refresh_artist(owner_id, &artist_name, &artist);
        match &mut album_artist {
            Some(album_artist) => {
                album_artist
                    .set_mbid_if_missing(mbid("albumartist_mbid", &info.album_artist_mbid).as_deref())
                    .await?;
                self.refresh_artist(owner_id, &album_artist_name, album_artist);
            }
            None => {
                artist
                    .set_mbid_if_missing(mbid("albumartist_mbid", &info.album_artist_mbid).as_deref())
                    .await?;
                self.refresh_artist(owner_id, &artist_name, &artist);
            }
        }
        album
            .set_mbid_if_missing(mbid("album_mbid", &info.album_mbid).as_deref())
            .await?;

        if !config.ignores("cover") && set_missing_album_cover_from_scan(&mut album, info).await? {
            // The cover's jobs may have given the album a small cover since.
            album = Album::find_or_fail(album.id.clone()).await?;
        }
        self.refresh_album(&album_name, &album);

        let title_sort = takes("title_sort").then(|| {
            info.title_sort.clone().unwrap_or_else(|| {
                let title = match (&existing, takes("title")) {
                    (Some(song), false) => song.title(),
                    _ => info.title.clone(),
                };
                sort_title::from_title(&title)
            })
        });

        let mut song = match existing {
            None => {
                Song::create()
                    .raw_title(info.title.clone())
                    .title_sort(title_sort.unwrap_or_default())
                    .mbid(info.mbid.clone())
                    .track(Some(to_i32(info.track)))
                    .track_label(info.track_label.clone())
                    .disc(to_i32(info.disc))
                    .year(info.year.map(to_i32))
                    .raw_lyrics(info.lyrics.clone())
                    .length(info.length)
                    .path(info.path.clone())
                    .hash(Some(info.hash.clone()))
                    .mtime(info.mtime)
                    .mime_type(Some(info.mime_type.clone()))
                    .file_size(Some(i64::try_from(info.file_size).unwrap_or(i64::MAX)))
                    .album_id(Some(album.id.clone()))
                    .artist_id(Some(artist.id.clone()))
                    .album_name(Some(album.name()))
                    .artist_name(Some(artist.name()))
                    .owner_id(Some(config.owner_id))
                    .is_public(config.make_public)
                    .await?
            }
            Some(mut song) => {
                let mut write = song.update();
                if takes("title") {
                    write = write.raw_title(info.title.clone());
                }
                if let Some(title_sort) = title_sort {
                    write = write.title_sort(title_sort);
                }
                if takes("mbid") {
                    write = write.mbid(info.mbid.clone());
                }
                if takes("track") {
                    write = write.track(Some(to_i32(info.track)));
                }
                if takes("track_label") {
                    write = write.track_label(info.track_label.clone());
                }
                if takes("disc") {
                    write = write.disc(to_i32(info.disc));
                }
                if takes("year") {
                    write = write.year(info.year.map(to_i32));
                }
                if takes("lyrics") {
                    write = write.raw_lyrics(info.lyrics.clone());
                }
                if takes("length") {
                    write = write.length(info.length);
                }
                if takes("path") {
                    write = write.path(info.path.clone());
                }
                if takes("hash") {
                    write = write.hash(Some(info.hash.clone()));
                }
                if takes("mtime") {
                    write = write.mtime(info.mtime);
                }
                if takes("mime_type") {
                    write = write.mime_type(Some(info.mime_type.clone()));
                }
                if takes("file_size") {
                    write = write.file_size(Some(i64::try_from(info.file_size).unwrap_or(i64::MAX)));
                }
                write
                    .album_id(Some(album.id.clone()))
                    .artist_id(Some(artist.id.clone()))
                    .album_name(Some(album.name()))
                    .artist_name(Some(artist.name()))
                    .await?;
                song
            }
        };

        let keeps_current_genre = !is_file_new && config.ignores("genre");
        if !keeps_current_genre && info.genre != current_genre(&song).await? {
            song.sync_genres(&info.genre).await?;
        }

        if song.track_label.as_deref().is_some_and(php::truthy) && takes("track") {
            number_labeled_tracks_in_label_order(&album, song.disc).await?;
            song = Song::find_or_fail(song.id.clone()).await?;
        }

        // Only while the album has no year in the database, not just in the cached record
        // (section #4's rule for scans).
        if album.year.is_none_or(|year| year == 0)
            && let Some(year) = song.year.filter(|year| *year != 0)
        {
            update!(Album::query().filter(
                Album::id.eq(album.id.clone()) & (Album::year.is_null() | Album::year.eq(0))
            ) {
                year: Some(year),
                updated: Some(crate::models::now()),
            })
            .await?;
            album = Album::find_or_fail(album.id.clone()).await?;
            self.refresh_album(&album_name, &album);
        }

        if config.extract_folder_structure && song.folder_id.is_none() {
            if crate::jobs::should_queue() {
                crate::jobs::dispatch(crate::jobs::ExtractSongFolderStructure { song: song.clone() }).await?;
            } else {
                self.browser.maybe_create_folder_structure_for_song(&mut song).await?;
            }
        }

        Ok(song)
    }

    /// `ScansAndStoresSong::scanAndStore`, for uploads: scans the local copy, writes it as the
    /// owner's (public when they make uploads public), and points the song at its location in the
    /// storage.
    ///
    /// # Errors
    ///
    /// Fails when the file can't be read or the song can't be written.
    pub async fn scan_and_store(
        &mut self,
        local_file_path: &Path,
        storage_location: &str,
        original_file_name: &str,
        owner: &User,
        storage: SongStorageType,
        edition: crate::enums::Edition,
    ) -> laravel::Result<Song> {
        let config = ScanConfiguration {
            make_public: owner.decoded_preferences()?.make_uploads_public,
            extract_folder_structure: storage.supports_folder_structure_extraction(),
            edition,
            ..ScanConfiguration::new(owner.id)
        };

        let info = FileScanner::from_config().scan(local_file_path, Some(original_file_name))?;
        let mut song = self.create_or_update_song_from_scan(&info, &config).await?;

        if song.path != storage_location || song.storage != storage {
            update!(song {
                path: storage_location.to_owned(),
                storage: storage,
            })
            .await?;
        }

        crate::media::scanning::file_handler::transcode_and_analyze_song(&song, local_file_path).await;

        Ok(song)
    }

    async fn resolve_artist(
        &mut self,
        owner_id: i64,
        name: &str,
        config: &ScanConfiguration,
    ) -> laravel::Result<Artist> {
        let name = php::trim(name);
        let edition = config.edition;

        self.artists
            .remember(&artist_key(owner_id, name), || {
                Artist::get_or_create(owner_id, name, edition)
            })
            .await
    }

    async fn resolve_album(&mut self, artist: &Artist, name: &str) -> laravel::Result<Album> {
        let name = php::trim(name);

        self.albums
            .remember(&album_key(artist, name), || Album::get_or_create(artist, name))
            .await
    }

    fn refresh_artist(&mut self, owner_id: i64, name: &str, artist: &Artist) {
        self.artists.refresh(&artist_key(owner_id, php::trim(name)), artist);
    }

    fn refresh_album(&mut self, name: &str, album: &Album) {
        // The album artist is the album's artist, whose ID the key holds.
        let key = format!(
            "album.{}.{}",
            album.artist_id.as_ref().map_or("", |id| id.as_str()),
            php::trim(name)
        );
        self.albums.refresh(&key, album);
    }
}

fn artist_key(owner_id: i64, name: &str) -> String {
    format!("artist.{owner_id}.{name}")
}

fn album_key(artist: &Artist, name: &str) -> String {
    format!("album.{}.{name}", artist.id)
}

/// `getCurrentArtistAndAlbumNames`: the song's artist, album artist and album names.
async fn current_artist_and_album_names(song: &Song) -> laravel::Result<(String, String, String)> {
    let missing = |what: &str| laravel::Error::msg(format!("Song {} has no {what}", song.id));
    let artist = match song.artist.try_loaded() {
        Some(artist) => artist.clone(),
        None => song.artist().first().await?,
    }
    .ok_or_else(|| missing("artist"))?;
    let album = match song.album.try_loaded() {
        Some(album) => album.clone(),
        None => song.album().first().await?,
    }
    .ok_or_else(|| missing("album"))?;
    let album_artist = match album.artist.try_loaded() {
        Some(album_artist) => album_artist.clone(),
        None => album.artist().first().await?,
    }
    .ok_or_else(|| missing("album artist"))?;

    Ok((artist.name(), album_artist.name(), album.name()))
}

/// `$song->genre`: the song's genre names, sorted and joined with `, `.
async fn current_genre(song: &Song) -> laravel::Result<String> {
    if song.genres.try_loaded().is_some() {
        return Ok(song.genre());
    }

    let mut names: Vec<String> = song.genres().get().await?.into_iter().map(|genre| genre.name).collect();
    names.sort_unstable();

    Ok(names.join(", "))
}

/// `setMissingAlbumCoverFromScan`: an album without a stored cover takes the file's embedded
/// picture or, without one, its folder's cover file. A picture that can't be stored is reported
/// and the scan goes on. Returns whether it tried to set a cover.
async fn set_missing_album_cover_from_scan(album: &mut Album, info: &ScanInformation) -> laravel::Result<bool> {
    let storage = laravel::resolve::<ImageStorage>().await?;
    if storage.exists(album.cover.as_deref()).await {
        return Ok(false);
    }

    match info.cover.as_ref().filter(|cover| !cover.data.is_empty()) {
        Some(cover) => {
            if let Err(error) = album_service::store_album_cover(album, &cover.data).await {
                laravel::report(error);
            }
        }
        None => {
            let directory = Path::new(&info.path).parent().unwrap_or(Path::new("."));
            album_service::try_set_album_cover_from_directory(album, directory).await?;
        }
    }

    Ok(true)
}

/// `numberLabeledTracksInLabelOrder`: numbers the vinyl-labelled tracks on the album's disc 1, 2,
/// 3… in the natural order of their labels (A1, A2, A10, B1).
async fn number_labeled_tracks_in_label_order(album: &Album, disc: i32) -> laravel::Result<()> {
    let mut tracks = songs::get_labeled_tracks_on_disc(album.id.as_str(), disc).await?;
    tracks.sort_by(|a, b| {
        php::strnatcasecmp(
            a.track_label.as_deref().unwrap_or_default(),
            b.track_label.as_deref().unwrap_or_default(),
        )
    });

    for (index, mut track) in tracks.into_iter().enumerate() {
        let number = i32::try_from(index + 1).unwrap_or(i32::MAX);
        update!(track { track: Some(number) }).await?;
    }

    Ok(())
}

fn to_i32(value: i64) -> i32 {
    i32::try_from(value).unwrap_or(if value < 0 { i32::MIN } else { i32::MAX })
}

/// `fillMissingFileSize`: records the size of the song's file, saved without the song's events
/// (`updateQuietly`). Returns whether the file was found.
///
/// # Errors
///
/// Fails when the song's storage isn't ported yet, or the storage or database fails.
pub async fn fill_missing_file_size(song: &mut Song) -> laravel::Result<bool> {
    let metadata = song.storage_metadata();
    let Some(file_size) = crate::media::storage::make(song.storage)?
        .file_size(metadata.path())
        .await?
    else {
        return Ok(false);
    };

    update!(song {
        file_size: Some(file_size as i64)
    })
    .quietly()
    .await?;

    Ok(true)
}
