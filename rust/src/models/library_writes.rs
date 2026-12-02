//! The rules PHP's library observers keep on every write of a song, album, artist, folder or genre
//! (app/Observers/{Song,Album,Artist,Folder,Genre}Observer.php), in one place, so every writer
//! (the scanner, uploads, the editing routes) keeps them by writing through the models.
//!
//! The rules that fill or fix the row being written are the models' [`Hooks`], which run before
//! the write, as PHP's `creating`, `updating` and `saving` callbacks do. The rules that write other
//! rows after an update, as PHP's `updated` callbacks do, listen to the model's `Updated` event at
//! dispatch, so they commit or roll back with the write; like PHP's observers, they don't run for
//! quiet writes (`quietly()`, `without_events`) or bulk query writes. The song and album hooks
//! also fill the names a create leaves out from the album or artist it names, as the factories
//! need.
//!
//! The image files `ModelImageObserver` deletes go when a cover or image changes, in the updating
//! hooks, as PHP deletes them in `updating`, and when the model is deleted, in `Deleted` listeners.
//!
//! `AlbumObserver::saved` dispatches the jobs that make an album's thumbnail and small cover from
//! its cover after each create and update, through koel's dispatcher (`jobs::dispatch`).

use laravel::event::{Dispatcher, Event};
use laravel::model::{Changes, Created, Deleted, Draft, Hooks, Updated, update};

use super::{Album, Artist, Folder, Genre, Song, now, song::title_or_file_name, stamp_new};
use crate::helpers::{TestableIdentifier, Ulid, html_entity_decode, php, simple_hash, sort_title};
use crate::jobs::{GenerateAlbumSmallCover, GenerateAlbumThumbnail};
use crate::media::image::{ImageStorage, ModelImage, delete_model_image};

const ALBUM_COVER: ModelImage = ModelImage {
    column: "cover",
    has_thumbnail: true,
};
const ALBUM_SMALL_COVER: ModelImage = ModelImage {
    column: "small_cover",
    has_thumbnail: false,
};
const ARTIST_IMAGE: ModelImage = ModelImage {
    column: "image",
    has_thumbnail: false,
};

/// Registers the rules that run after a write. [`super::writes::listen`] calls it.
pub(super) fn listen(events: &mut Dispatcher) {
    events
        .listen_at_dispatch(album_created)
        .listen_at_dispatch(album_updated)
        .listen_at_dispatch(album_deleted)
        .listen_at_dispatch(artist_updated)
        .listen_at_dispatch(artist_deleted);
}

/// `SongObserver::saving`: `path_hash` follows `path`, and `title_sort` follows the title unless
/// the write sets it or it came from a sort-title tag. A title written is HTML-entity-decoded, as
/// `SongTitleCast::set` does.
impl Hooks for Song {
    async fn creating(song: &mut Draft<Self>) -> laravel::Result<()> {
        stamp_new(song, Self::created, Self::updated);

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
            self.updated = Some(now());
        }
        if changes.has(Self::path) {
            self.path_hash = Some(simple_hash(Some(&self.path)));
        }
        if changes.has(Self::raw_title) {
            self.raw_title = html_entity_decode(&self.raw_title);

            // `hasTaggedSortTitle`: a sort title other than the one the old title gives.
            let previous = title_or_file_name(changes.old(Self::raw_title), &self.path);
            let tagged = php::truthy(&self.title_sort) && self.title_sort != sort_title::from_title(&previous);
            if !changes.has(Self::title_sort) && !tagged {
                self.title_sort = sort_title::from_title(&self.title());
            }
        }

        Ok(())
    }
}

/// `AlbumObserver::updating`: a new cover drops the small cover made from the old one, and the
/// old cover (with its thumbnail) and small cover files go.
impl Hooks for Album {
    async fn creating(album: &mut Draft<Self>) -> laravel::Result<()> {
        stamp_new(album, Self::created, Self::updated);

        // The artist's name, for a create that names the artist but not its name, as factories do.
        if album.get(Self::artist_name).is_none()
            && let Some(Some(artist_id)) = album.get(Self::artist_id).cloned()
            && let Some(artist) = Artist::find(artist_id).await?
        {
            album.set(Self::artist_name, Some(artist.name()));
        }

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(now());
        }
        let mut old_small_cover = changes
            .has(Self::small_cover)
            .then(|| changes.old(Self::small_cover).clone())
            .flatten();
        if changes.has(Self::cover) {
            let old_cover = changes.old(Self::cover).clone();
            delete_model_image(old_cover.as_deref(), ALBUM_COVER).await;
            if !changes.has(Self::small_cover) {
                old_small_cover = self.small_cover.clone();
            }
            self.small_cover = None;
        }
        delete_model_image(old_small_cover.as_deref(), ALBUM_SMALL_COVER).await;

        Ok(())
    }
}

/// `AlbumObserver::saved` after a create.
async fn album_created(event: Event<Created<Album>>) -> laravel::Result<()> {
    album_saved(&event.model).await
}

/// `AlbumObserver::saved`: an album with a cover gets a thumbnail when its file is missing, and a
/// small cover when it has none.
async fn album_saved(album: &Album) -> laravel::Result<()> {
    if !album.cover.as_deref().is_some_and(php::truthy) {
        return Ok(());
    }

    let storage = laravel::resolve::<ImageStorage>().await?;
    if !storage.exists(album.thumbnail().as_deref()).await {
        crate::jobs::dispatch(GenerateAlbumThumbnail { album: album.clone() }).await?;
    }
    if !album.small_cover.as_deref().is_some_and(php::truthy) {
        crate::jobs::dispatch(GenerateAlbumSmallCover { album: album.clone() }).await?;
    }

    Ok(())
}

/// `AlbumObserver::saved` and `updated`: a new name is copied to the album's songs.
async fn album_updated(event: Event<Updated<Album>>) -> laravel::Result<()> {
    album_saved(&event.model).await?;

    if !event.changes.has(Album::raw_name) {
        return Ok(());
    }
    let album = &event.model;
    update!(album.songs() {
        album_name: Some(album.raw_name.clone()),
        updated: Some(now()),
    })
    .await?;

    Ok(())
}

impl Hooks for Artist {
    async fn creating(artist: &mut Draft<Self>) -> laravel::Result<()> {
        stamp_new(artist, Self::created, Self::updated);

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(now());
        }
        // `ArtistObserver::updating`: the old image goes...
        if changes.has(Self::image) {
            let old_image = changes.old(Self::image).clone();
            delete_model_image(old_image.as_deref(), ARTIST_IMAGE).await;
        }

        Ok(())
    }
}

/// `AlbumObserver::deleted`: the cover, its thumbnail and the small cover go.
async fn album_deleted(event: Event<Deleted<Album>>) -> laravel::Result<()> {
    let (cover, small_cover) = (event.model.cover.clone(), event.model.small_cover.clone());
    delete_model_image(cover.as_deref(), ALBUM_COVER).await;
    delete_model_image(small_cover.as_deref(), ALBUM_SMALL_COVER).await;

    Ok(())
}

/// `ArtistObserver::deleted`: the image goes.
async fn artist_deleted(event: Event<Deleted<Artist>>) -> laravel::Result<()> {
    let image = event.model.image.clone();
    delete_model_image(image.as_deref(), ARTIST_IMAGE).await;

    Ok(())
}

/// `ArtistObserver::updated`: a new name is copied to the artist's songs and albums.
async fn artist_updated(event: Event<Updated<Artist>>) -> laravel::Result<()> {
    if !event.changes.has(Artist::raw_name) {
        return Ok(());
    }
    let artist = &event.model;
    update!(artist.songs() {
        artist_name: Some(artist.raw_name.clone()),
        updated: Some(now()),
    })
    .await?;
    update!(artist.albums() {
        artist_name: Some(artist.raw_name.clone()),
        updated: Some(now()),
    })
    .await?;

    Ok(())
}

/// `FolderObserver::creating`: `hash` is `simple_hash` of the path unless the create sets it.
impl Hooks for Folder {
    async fn creating(folder: &mut Draft<Self>) -> laravel::Result<()> {
        if folder.get(Self::hash).is_none_or(Option::is_none) {
            let hash = simple_hash(folder.get(Self::path).map(String::as_str));
            folder.set(Self::hash, Some(hash));
        }

        Ok(())
    }
}

/// `GenreObserver::creating`: `public_id` is a new lowercase ULID unless the create sets it.
impl Hooks for Genre {
    async fn creating(genre: &mut Draft<Self>) -> laravel::Result<()> {
        if genre.get(Self::public_id).is_none() {
            genre.set(Self::public_id, Ulid::generate());
        }

        Ok(())
    }
}
