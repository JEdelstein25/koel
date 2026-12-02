use std::sync::LazyLock;

use laravel::model::{
    BelongsTo, BelongsToMany, Changes, Draft, Faker, HasOne, Hooks, IntoCreate, create, factory, model,
};
use laravel::time::civil::DateTime;
use regex::Regex;

use super::{Album, Artist, Folder, Genre, Podcast, SongAnalysis, Transcode, UlidKey, User, UuidKey, fake};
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

    #[belongs_to(foreign_key = "owner_id")]
    pub owner: BelongsTo<Option<User>>,
    #[belongs_to]
    pub artist: BelongsTo<Option<Artist>>,
    #[belongs_to]
    pub album: BelongsTo<Option<Album>>,
    #[belongs_to]
    pub folder: BelongsTo<Option<Folder>>,
    #[belongs_to]
    pub podcast: BelongsTo<Option<Podcast>>,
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

/// database/factories/SongFactory.php. `album_name`, `artist_id`, `artist_name` and `owner_id`
/// come from the album unless the create sets them; the `creating` hook fills them.
#[factory(Song)]
pub struct SongFactory;

impl SongFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Song> {
        let path = format!("/tmp/{}.mp3", fake.alphanumeric(23));

        create!(Song {
            album: Album::factory(),
            raw_title: fake.sentence(),
            length: fake::float(fake, 10.0..=500.0, 2),
            track: fake.number(1..=20),
            disc: fake.number(1..=5),
            raw_lyrics: fake.paragraph(),
            path,
            year: fake::year(fake),
            is_public: true,
            hash: fake::md5(fake),
            mtime: laravel::now().timestamp().as_second(),
            mime_type: "audio/mpeg",
            file_size: fake.number(4_000_000..=10_000_000i64),
            ..
        })
    }

    pub fn public(self) -> Self {
        self.state(|song, _| song.is_public(true))
    }

    pub fn private(self) -> Self {
        self.state(|song, _| song.is_public(false))
    }

    /// An episode of a new podcast.
    pub fn as_episode(self) -> Self {
        self.state(|song, fake| {
            let metadata = EpisodeMetadata {
                link: Some(fake.url()),
                description: Some(fake.paragraph()),
                duration: Some(fake.number(10..=500)),
                image: Some(fake::image_url(fake)),
                ..EpisodeMetadata::default()
            };

            song.podcast(Podcast::factory())
                .episode_metadata(metadata)
                .is_public(true)
                .artist_id(None::<UlidKey>)
                .owner_id(None::<i64>)
                .album_id(None::<UlidKey>)
                .path(fake.url())
                .raw_lyrics("")
                .track(None::<i32>)
                .disc(0)
                .year(None::<i32>)
                .mime_type(None::<String>)
                .file_size(None::<i64>)
        })
    }
}

impl Hooks for Song {
    async fn creating(song: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(song, Self::created, Self::updated);

        // The album's names, artist and owner, for a create that names the album but not them, as
        // factories do.
        let unset = [
            song.get(Self::album_name).is_none(),
            song.get(Self::artist_id).is_none(),
            song.get(Self::artist_name).is_none(),
            song.get(Self::owner_id).is_none(),
        ];
        if unset.contains(&true)
            && let Some(Some(album_id)) = song.get(Self::album_id).cloned()
            && let Some(album) = Album::find(album_id).await?
        {
            if unset[0] {
                song.set(Self::album_name, Some(album.name()));
            }
            if unset[1] {
                song.set(Self::artist_id, album.artist_id.clone());
            }
            if unset[2] {
                song.set(Self::artist_name, album.artist_name.clone());
            }
            if unset[3] {
                song.set(Self::owner_id, album.user_id);
            }
        }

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

        Ok(())
    }
}
