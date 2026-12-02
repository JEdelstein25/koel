use std::sync::LazyLock;

use laravel::model::{BelongsTo, BelongsToMany, Changes, Draft, HasOne, Hooks, model};
use laravel::time::civil::DateTime;
use regex::Regex;

use super::{Album, Artist, Folder, Genre, SongAnalysis, Transcode, UlidKey, UuidKey};
use crate::enums::{PlayableType, SongStorageType};
use crate::helpers::{html_entity_decode, php, simple_hash, sort_title};
use crate::values::{EpisodeMetadata, SongStorageMetadata};

static LINE_BREAK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<br\s*/?>").expect("the line break pattern is valid"));

/// A song or, with a `podcast_id`, a podcast episode.
///
/// Writes keep the columns PHP's `SongObserver` keeps: `path_hash` follows `path`, and
/// `title_sort` follows the title unless it was set from a sort-title tag. A title written is
/// HTML-entity-decoded, as `SongTitleCast` does.
#[model(hooks, morph = "playable")]
pub struct Song {
    pub id: UuidKey,
    pub owner_id: Option<i64>,
    pub artist_id: Option<UlidKey>,
    pub artist_name: Option<String>,
    pub album_id: Option<UlidKey>,
    pub album_name: Option<String>,
    pub folder_id: Option<UuidKey>,
    pub podcast_id: Option<UuidKey>,
    /// Read it through [`Song::title`].
    #[column("title")]
    #[serde(rename = "title")]
    pub raw_title: String,
    #[default]
    pub title_sort: String,
    pub length: f64,
    pub track: Option<i32>,
    pub track_label: Option<String>,
    #[default]
    pub disc: i32,
    pub year: Option<i32>,
    /// Read it through [`Song::lyrics`].
    #[column("lyrics")]
    #[serde(rename = "lyrics")]
    pub raw_lyrics: String,
    pub path: String,
    pub path_hash: Option<String>,
    pub mtime: i64,
    pub hash: Option<String>,
    pub file_size: Option<i64>,
    pub mime_type: Option<String>,
    #[default]
    pub storage: SongStorageType,
    #[default]
    pub is_public: bool,
    pub mbid: Option<String>,
    pub episode_guid: Option<String>,
    #[default]
    pub episode_metadata: EpisodeMetadata,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub artist: BelongsTo<Option<Artist>>,
    #[belongs_to]
    pub album: BelongsTo<Option<Album>>,
    #[belongs_to]
    pub folder: BelongsTo<Option<Folder>>,
    #[belongs_to_many]
    pub genres: BelongsToMany<Genre>,
    #[has_one]
    pub analysis: HasOne<Option<SongAnalysis>>,
    #[has_one(filter = Transcode::is_preview.eq(true))]
    pub preview: HasOne<Option<Transcode>>,
}

impl Song {
    /// The title, or the file name without its extension when the title is empty.
    pub fn title(&self) -> String {
        title_or_file_name(&self.raw_title, &self.path)
    }

    /// The lyrics with `<br>` turned into line breaks and tags stripped. LRC timestamps stay.
    pub fn lyrics(&self) -> String {
        if !php::truthy(&self.raw_lyrics) {
            return String::new();
        }

        php::strip_tags(&LINE_BREAK.replace_all(&self.raw_lyrics, "\n"))
    }

    pub fn playable_type(&self) -> PlayableType {
        if self.podcast_id.is_some() {
            PlayableType::PodcastEpisode
        } else {
            PlayableType::Song
        }
    }

    pub fn is_episode(&self) -> bool {
        self.playable_type() == PlayableType::PodcastEpisode
    }

    /// The file name of a song's path. PHP asserts it isn't an episode.
    pub fn basename(&self) -> &str {
        basename(&self.path)
    }

    pub fn storage_metadata(&self) -> SongStorageMetadata {
        SongStorageMetadata::from_location(self.storage, &self.path)
    }

    pub fn is_stored_on_cloud(&self) -> bool {
        self.storage.is_cloud()
    }

    /// The genre names, sorted and joined with `, `. The genres must be loaded.
    pub fn genre(&self) -> String {
        let mut names: Vec<&str> = self.genres.iter().map(|genre| genre.name.as_str()).collect();
        names.sort_unstable();

        names.join(", ")
    }

    pub fn owned_by(&self, user_id: i64) -> bool {
        self.owner_id == Some(user_id)
    }

    /// Whether the file changed since the last scan, by its modification time.
    pub fn is_file_modified(&self, last_modified: i64) -> bool {
        self.mtime != last_modified
    }

    pub fn path_from_s3_bucket_and_key(bucket: &str, key: &str) -> String {
        format!("s3://{bucket}/{key}")
    }
}

/// `SongTitleCast::get`.
fn title_or_file_name(title: &str, path: &str) -> String {
    if php::truthy(title) {
        return title.to_owned();
    }

    let name = basename(path);
    name.rsplit_once('.').map_or(name, |(stem, _)| stem).to_owned()
}

/// PHP's `basename()` on a `/`-separated path.
fn basename(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or_default()
}

impl Hooks for Song {
    async fn creating(song: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(song, Self::created, Self::updated);

        if let Some(path) = song.get(Self::path).cloned() {
            song.set(Self::path_hash, Some(simple_hash(Some(&path))));
        }
        if let Some(title) = song.get(Self::raw_title).cloned() {
            let title = html_entity_decode(&title);
            song.set(Self::raw_title, title.clone());

            if song.get(Self::title_sort).is_none() {
                let path = song.get(Self::path).cloned().unwrap_or_default();
                song.set(
                    Self::title_sort,
                    sort_title::from_title(&title_or_file_name(&title, &path)),
                );
            }
        }
        super::writing::<Self>();

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(super::now());
        }
        if changes.has(Self::path) {
            self.path_hash = Some(simple_hash(Some(&self.path)));
        }
        if changes.has(Self::raw_title) {
            self.raw_title = html_entity_decode(&self.raw_title);

            let previous = title_or_file_name(changes.old(Self::raw_title), &self.path);
            let tagged = php::truthy(&self.title_sort) && self.title_sort != sort_title::from_title(&previous);
            if !changes.has(Self::title_sort) && !tagged {
                self.title_sort = sort_title::from_title(&self.title());
            }
        }
        super::writing::<Self>();

        Ok(())
    }
}
