//! `App\Services\SongService` and `App\Services\Concerns\ScansAndStoresSong`: turning a scanned
//! file into library rows (`createOrUpdateSongFromScan` and its helpers), editing songs
//! (`updateSongs`), changing their visibility (`markSongsAsPublic`, `markSongsAsPrivate`),
//! deleting songs (`deleteSongs`, `deleteSongsByUser`), and `fillMissingFileSize`.

use std::path::Path;

use laravel::db::{self, col};
use laravel::model::update;

use crate::enums::SongStorageType;
use crate::events::LibraryChanged;
use crate::helpers::{html_entity_decode, php, sort_title};
use crate::jobs::{self, DeleteSongFiles, DeleteTranscodeFiles};
use crate::media::image::ImageStorage;
use crate::media::scanning::cache::ScannerCache;
use crate::media::scanning::configuration::ScanConfiguration;
use crate::media::scanning::tags::{FileScanner, ScanInformation};
use crate::media::storage::SongFileInfo;
use crate::models::{Album, Artist, Song, Transcode, User};
use crate::queries::Viewer;
use crate::repositories::songs::{self, SongRow};
use crate::services::media_browser::MediaBrowser;
use crate::services::transcoding::TranscodeFileInfo;
use crate::services::{album_service, library_manager, library_summary_service, license};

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

        // PHP's audit lists the length it set, getID3's full value, not the 14 digits PDO stores.
        let full_length = vec![("length", serde_json::Value::from(info.length))];
        let mut song = match existing {
            None => {
                let create = Song::create()
                    .raw_title(info.title.clone())
                    .title_sort(title_sort.unwrap_or_default())
                    .mbid(info.mbid.clone())
                    .track(Some(to_i32(info.track)))
                    .track_label(info.track_label.clone())
                    .disc(to_i32(info.disc))
                    .year(info.year.map(to_i32))
                    .raw_lyrics(info.lyrics.clone())
                    .length(php::stored_float(info.length))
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
                    .is_public(config.make_public);
                crate::models::writes::with_set_values(full_length, async { create.await }).await?
            }
            Some(mut song) => {
                let stored_length = song.length;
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
                // Laravel's float comparison (`originalIsEquivalent`): a length 4 ε or more away is a
                // change, which PHP saves, touching `updated_at`, even when the 14 digits it binds
                // are the ones already stored.
                let length_changed = takes("length") && (info.length - stored_length).abs() >= 4.0 * f64::EPSILON;
                if length_changed {
                    write = write
                        .length(php::stored_float(info.length))
                        .updated(Some(crate::models::now()));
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
                let write = write
                    .album_id(Some(album.id.clone()))
                    .artist_id(Some(artist.id.clone()))
                    .album_name(Some(album.name()))
                    .artist_name(Some(artist.name()));
                let set = if length_changed { full_length } else { Vec::new() };
                crate::models::writes::with_set_values(set, async { write.await }).await?;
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
            let updated = update!(Album::query().filter(
                Album::id.eq(album.id.clone()) & (Album::year.is_null() | Album::year.eq(0))
            ) {
                year: Some(year),
                updated: Some(crate::models::now()),
            })
            .await?;
            // `$album->update(['year' => ..])` is audited.
            if updated > 0 {
                crate::models::writes::audit_update(
                    &album,
                    vec![("year", serde_json::json!(album.year))],
                    vec![("year", serde_json::json!(year))],
                )
                .await?;
            }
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
    /// storage. Run it through [`scanning::thread::run`](crate::media::scanning::thread::run),
    /// as every scan a request or job starts.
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
            point_song_at(&mut song, storage_location, storage).await?;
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

/// `SongUpdateData`: what the song editor sends. `None` keeps a song's value; the request sets
/// `track`, `disc` and `year` always, as PHP's `(int)` casts do.
#[derive(Clone, Debug, Default)]
pub struct SongUpdateData {
    pub title: Option<String>,
    pub artist_name: Option<String>,
    pub album_name: Option<String>,
    /// Empty: the song's artist.
    pub album_artist_name: Option<String>,
    pub track: Option<i64>,
    pub disc: Option<i64>,
    pub genre: Option<String>,
    pub year: Option<i64>,
    pub lyrics: Option<String>,
}

/// `SongUpdateResult`: the edited songs in the viewer's context, and the albums, artists and
/// genres (by `public_id`) the edit left empty and deleted.
#[derive(Debug, Default)]
pub struct SongUpdateResult {
    pub updated_songs: Vec<SongRow>,
    pub removed_artist_ids: Vec<String>,
    pub removed_album_ids: Vec<String>,
    pub removed_genre_ids: Vec<String>,
}

/// `updateSongs`, in one transaction: each song moves to the artist, album artist and album its
/// new names give (made for the owners of its current artist and album artist when they don't
/// exist), takes the other fields, and has its genres synced; then the albums and artists the
/// songs left without songs (or albums), and every genre without songs, are deleted.
///
/// `ids` are the requested ids as `findMany` binds them. A single song takes empty fields as
/// cleared: disc 1, track 0, no lyrics, no genre (the year stays, as PHP's `?:` then `??=` keep
/// it). For several songs, track 0 keeps each song's track.
///
/// # Errors
///
/// Fails when the database fails, a song has no album, artist or album artist, an artist has no
/// owner, or an edited song isn't one the viewer may see (a 404, as `getOne`'s `findOrFail`).
pub async fn update_songs(
    ids: &[db::Value<'static>],
    mut data: SongUpdateData,
    viewer: &Viewer,
) -> laravel::Result<SongUpdateResult> {
    if ids.len() == 1 {
        data.disc = data.disc.filter(|disc| *disc != 0).or(Some(1));
        data.track = data.track.or(Some(0));
        data.lyrics = Some(data.lyrics.filter(|lyrics| php::truthy(lyrics)).unwrap_or_default());
        data.year = data.year.filter(|year| *year != 0);
        data.genre = Some(data.genre.filter(|genre| php::truthy(genre)).unwrap_or_default());
    }

    db::transaction(async |_| {
        let mut result = SongUpdateResult::default();
        let no_track_update = ids.len() > 1 && data.track.is_none_or(|track| track == 0);
        let mut affected_albums: Vec<Album> = Vec::new();
        let mut affected_artists: Vec<Artist> = Vec::new();

        for mut song in songs::get_many_regardless_of_access(ids.to_vec()).await? {
            let missing = |what: &str| laravel::Error::msg(format!("Song {} has no {what}", song.id));
            let album = song.album().first().await?.ok_or_else(|| missing("album"))?;
            let artist = song.artist().first().await?.ok_or_else(|| missing("artist"))?;
            let album_artist = album.artist().first().await?.ok_or_else(|| missing("album artist"))?;

            if no_track_update {
                data.track = song.track.map(i64::from);
            }
            if !affected_albums.iter().any(|affected| affected.id == album.id) {
                affected_albums.push(album.clone());
            }
            if !affected_artists.iter().any(|affected| affected.id == artist.id) {
                affected_artists.push(artist.clone());
            }
            if !affected_artists.iter().any(|affected| affected.id == album_artist.id) {
                affected_artists.push(album_artist.clone());
            }

            update_song(&mut song, data.clone(), &album, &artist, &album_artist, viewer).await?;
            result
                .updated_songs
                .push(songs::get_one(song.id.as_str(), viewer).await?);

            if no_track_update {
                data.track = None;
            }
        }

        for album in affected_albums {
            if Song::query()
                .filter(Song::album_id.eq(album.id.clone()))
                .count()
                .await?
                == 0
            {
                let id = album.id.to_string();
                if !result.removed_album_ids.contains(&id) {
                    result.removed_album_ids.push(id);
                }
                album.delete().await?;
            }
        }

        for artist in affected_artists {
            let songs = Song::query()
                .filter(Song::artist_id.eq(artist.id.clone()))
                .count()
                .await?;
            if songs == 0
                && Album::query()
                    .filter(Album::artist_id.eq(artist.id.clone()))
                    .count()
                    .await?
                    == 0
            {
                let id = artist.id.to_string();
                if !result.removed_artist_ids.contains(&id) {
                    result.removed_artist_ids.push(id);
                }
                artist.delete().await?;
            }
        }

        for genre in library_manager::prune_empty_genres().await? {
            if !result.removed_genre_ids.contains(&genre.public_id) {
                result.removed_genre_ids.push(genre.public_id);
            }
        }

        Ok(result)
    })
    .await
}

/// `updateSong`: empty names and title keep the song's (its title falls back to the file name, as
/// PHP reads it), and unset fields keep the song's values. Without an album artist, a compilation
/// song (album artist other than its artist) keeps its album artist and any other song follows
/// its artist.
async fn update_song(
    song: &mut Song,
    data: SongUpdateData,
    album: &Album,
    artist: &Artist,
    album_artist: &Artist,
    viewer: &Viewer,
) -> laravel::Result<()> {
    let given = |value: Option<String>| value.filter(|value| php::truthy(value));
    let album_name = given(data.album_name).unwrap_or_else(|| album.name());
    let artist_name = given(data.artist_name).unwrap_or_else(|| artist.name());
    let title = given(data.title).unwrap_or_else(|| song.title());
    let album_artist_name = match data.album_artist_name {
        None if album_artist.id != artist.id => album_artist.name(),
        None => artist_name.clone(),
        Some(name) if name.is_empty() => artist_name.clone(),
        Some(name) => name,
    };
    let lyrics = data.lyrics.unwrap_or_else(|| song.lyrics());
    let track = data.track.map(to_i32).or(song.track);
    let disc = data.disc.map_or(song.disc, to_i32);
    let year = data.year.map(to_i32).or(song.year);
    let current_genre = current_genre(song).await?;
    let genre = data.genre.unwrap_or_else(|| current_genre.clone());

    let owner = |artist: &Artist| {
        artist
            .user_id
            .ok_or_else(|| laravel::Error::msg(format!("Artist {} has no owner", artist.id)))
    };
    let new_album_artist = Artist::get_or_create(owner(album_artist)?, &album_artist_name, viewer.edition).await?;
    let new_artist = Artist::get_or_create(owner(artist)?, &artist_name, viewer.edition).await?;
    let new_album = Album::get_or_create(&new_album_artist, &album_name).await?;

    let track_changed = track != song.track;
    let mut write = song
        .update()
        .album_id(Some(new_album.id.clone()))
        .album_name(Some(new_album.name()))
        .artist_id(Some(new_artist.id.clone()))
        .artist_name(Some(new_artist.name()))
        // `SongTitleCast::set` decodes before Eloquent compares it with the stored title.
        .raw_title(html_entity_decode(&title))
        .raw_lyrics(lyrics)
        .track(track)
        .disc(disc)
        .year(year);
    if track_changed {
        write = write.track_label(None::<String>);
    }
    write.await?;

    if !genre_equals(&current_genre, &genre) {
        song.sync_genres(&genre).await?;
        library_summary_service::mark_library_changed().await?;
    }

    Ok(())
}

/// `genreEqualsTo`: whether a comma-separated list names the song's genres (`current`, sorted and
/// joined with `, `).
fn genre_equals(current: &str, genres: &str) -> bool {
    let mut names: Vec<&str> = Vec::new();
    for name in genres.split(',').map(php::trim).filter(|name| php::truthy(name)) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.sort_unstable();
    let names = names.join(", ");

    (current.is_empty() && names.is_empty()) || current == names
}

const DELETION_BATCH_SIZE: usize = 500;

/// `deleteSongsByUser`: deletes every song the user owns, as [`delete_songs`] does. User deletion
/// calls it (after [`library_manager::hand_over_scanned_library_of_user`] in Plus).
///
/// # Errors
///
/// Fails when the database fails or a file deletion job can't be queued.
pub async fn delete_songs_by_user(user: &User) -> laravel::Result<()> {
    let ids: Vec<String> = db::table("songs")
        .filter(col("owner_id").eq(user.id))
        .order_by("id")
        .pluck("id")
        .await?;

    delete_songs_in_batches(ids.into_iter().map(|id| db::Value::Text(Some(id.into()))).collect()).await
}

/// `deleteSongs`: deletes the songs with these ids (bound as given, as PHP's `whereKey` binds
/// them) in batches of 500. For each batch it deletes the rows (the database cascades to their
/// transcodes, genres, playlist entries and plays), prunes the albums and artists the songs left
/// empty and every empty genre, then queues [`DeleteSongFiles`] for the files and
/// [`DeleteTranscodeFiles`] for any transcodes. When it deleted anything, it fires
/// [`LibraryChanged`] once, which prunes the library and invalidates its summaries.
///
/// Both jobs go to Rust's own queue, so a PHP worker never deletes the same files.
///
/// # Errors
///
/// Fails when the database fails or a job can't be queued (or, run inline, fails).
pub async fn delete_songs(ids: &[db::Value<'static>]) -> laravel::Result<()> {
    delete_songs_in_batches(ids.to_vec()).await
}

async fn delete_songs_in_batches(ids: Vec<db::Value<'static>>) -> laravel::Result<()> {
    let mut deleted = 0;
    for batch in ids.chunks(DELETION_BATCH_SIZE) {
        deleted += delete_songs_and_queue_file_removal(batch).await?;
    }

    if deleted > 0 {
        LibraryChanged.dispatch().await?;
    }

    Ok(())
}

async fn delete_songs_and_queue_file_removal(ids: &[db::Value<'static>]) -> laravel::Result<u64> {
    // The rows (and, by cascade, their transcodes) go away, so read what the files' removal needs
    // first.
    let songs = Song::query().filter(col("songs.id").is_in(ids.to_vec())).get().await?;
    let transcode_files: Vec<TranscodeFileInfo> = Transcode::query()
        .filter(col("song_id").is_in(ids.to_vec()))
        .get()
        .await?
        .into_iter()
        .filter_map(|transcode| {
            let song = songs.iter().find(|song| song.id == transcode.song_id)?;
            Some(TranscodeFileInfo {
                location: transcode.location,
                storage: song.storage,
            })
        })
        .collect();

    if songs.is_empty() {
        return Ok(0);
    }

    let song_ids: Vec<String> = songs.iter().map(|song| song.id.to_string()).collect();
    let deleted = db::table("songs").filter(col("id").is_in(song_ids)).delete().await?;
    if deleted == 0 {
        return Ok(0);
    }

    library_manager::prune_albums_and_artists_of_songs(&songs).await?;
    library_manager::prune_empty_genres().await?;

    jobs::dispatch(DeleteSongFiles {
        files: songs.iter().map(SongFileInfo::from_song).collect(),
    })
    .await?;

    if !transcode_files.is_empty() {
        jobs::dispatch(DeleteTranscodeFiles { files: transcode_files }).await?;
    }

    Ok(deleted)
}

/// `markSongsAsPublic`.
///
/// # Errors
///
/// Fails when the database or the cache fails.
pub async fn mark_songs_as_public(songs: &[Song]) -> laravel::Result<()> {
    let ids: Vec<String> = songs.iter().map(|song| song.id.to_string()).collect();
    update!(Song::query().filter(col("songs.id").is_in(ids)) {
        is_public: true,
        updated: Some(crate::models::now()),
    })
    .await?;

    library_summary_service::mark_library_changed().await
}

/// `markSongsAsPrivate` (Plus): makes the songs private, except those in a playlist with a
/// collaborator, and returns the ids of the songs it made private, in the order given.
///
/// # Errors
///
/// Fails without Plus, or when the database or the cache fails.
pub async fn mark_songs_as_private(songs: &[Song]) -> laravel::Result<Vec<String>> {
    license::require_plus().await?;

    let ids: Vec<String> = songs.iter().map(|song| song.id.to_string()).collect();
    let collaborative: Vec<String> = db::table("songs")
        .join("playlist_song", col("songs.id").eq(col("playlist_song.song_id")))
        .join(
            "playlist_user",
            col("playlist_song.playlist_id").eq(col("playlist_user.playlist_id")),
        )
        .filter(col("songs.id").is_in(ids.clone()))
        .filter(col("playlist_user.role").eq("collaborator"))
        .distinct()
        .pluck::<String>("songs.id")
        .await?;

    let applicable: Vec<String> = ids.into_iter().filter(|id| !collaborative.contains(id)).collect();
    if !applicable.is_empty() {
        update!(Song::query().filter(col("songs.id").is_in(applicable.clone())) {
            is_public: false,
            updated: Some(crate::models::now()),
        })
        .await?;
    }

    library_summary_service::mark_library_changed().await?;

    Ok(applicable)
}

/// `$song->update(['path' => .., 'storage' => ..])` and its audit, which lists what PHP's save finds
/// dirty in PHP's order: the path and the `path_hash` SongObserver derives from it when the path
/// changes, then the storage unless the row already holds it (a song the scan just created holds
/// NULL, which PHP's model doesn't count as its storage).
async fn point_song_at(song: &mut Song, location: &str, storage: SongStorageType) -> laravel::Result<()> {
    let stored_storage = laravel::db::query!("SELECT storage FROM songs WHERE id = {song.id}")
        .scalar::<Option<String>>()
        .await?
        .flatten();
    let path_hash = crate::helpers::simple_hash(Some(location));

    update!(Song::query().filter(Song::id.eq(song.id.clone())) {
        path: location.to_owned(),
        path_hash: Some(path_hash.clone()),
        storage: storage,
        updated: Some(crate::models::now()),
    })
    .await?;

    let (mut old, mut new) = (Vec::new(), Vec::new());
    if song.path != location {
        old.push(("path", serde_json::json!(song.path)));
        new.push(("path", serde_json::json!(location)));
        old.push(("path_hash", serde_json::json!(song.path_hash)));
        new.push(("path_hash", serde_json::json!(path_hash)));
    }
    if stored_storage.as_deref() != Some(storage.value()) {
        old.push(("storage", serde_json::json!(stored_storage)));
        new.push(("storage", serde_json::json!(storage.value())));
    }

    song.path = location.to_owned();
    song.path_hash = Some(path_hash);
    song.storage = storage;

    crate::models::writes::audit_update(&*song, old, new).await
}
