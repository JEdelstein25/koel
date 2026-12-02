//! `App\Services\ArtistService`: editing an artist and merging it into another.

use laravel::db;
use laravel::model::update;

use crate::enums::Edition;
use crate::media::image::ImageStorage;
use crate::models::{Album, Artist, Song, now};
use crate::repositories::{albums, artists};
use crate::services::album_service::{self, NameConflict};
use crate::services::{favorite_service, library_summary_service, rating_service, rich_text_sanitizer};

/// `ArtistNameConflictException`'s message.
pub const NAME_CONFLICT: &str = "An artist with the same name already exists.";

/// `App\Values\Artist\ArtistUpdateData`.
#[derive(Clone, Debug, Default)]
pub struct ArtistUpdateData {
    pub name: String,
    /// `None` keeps the image, an empty string removes it, anything else is the new image.
    pub image: Option<String>,
    /// `None` keeps the description, an empty string removes it.
    pub description: Option<String>,
}

/// `updateArtist`: renames the artist, and sets its image and description when given. Another
/// artist with the name in any case (of the same owner in Plus) is a [`NameConflict`], and the
/// artist is left alone.
///
/// # Errors
///
/// Fails when the database fails. An image that can't be stored keeps the current one.
pub async fn update_artist(
    artist: &mut Artist,
    data: ArtistUpdateData,
    edition: Edition,
) -> laravel::Result<Result<(), NameConflict<Artist>>> {
    let owner_id = if edition.is_plus() { artist.user_id } else { None };
    let existing = artists::find_one_by_name_ignoring_case(&data.name, owner_id, artist.id.as_str()).await?;
    if let Some(existing) = existing {
        return Ok(Err(NameConflict(existing)));
    }

    let image = laravel::resolve::<ImageStorage>()
        .await?
        .store_optional_image(data.image.as_deref())
        .await;

    let mut update = artist.update().raw_name(data.name);
    if let Some(image) = image.attribute() {
        update = update.image(Some(image.to_owned()));
    }
    if let Some(description) = data.description {
        update = update.description(rich_text_sanitizer::sanitize(&description));
    }
    update.await?;

    *artist = Artist::find_or_fail(artist.id.clone()).await?;

    Ok(Ok(()))
}

/// `mergeArtists`: the source's songs, albums, favorites and ratings move to the target, then the
/// source is deleted. A source album that shares its name (in any case) with one of the target's
/// albums is merged into it instead.
///
/// # Errors
///
/// Fails when the database fails; nothing is merged then.
pub async fn merge_artists(source: Artist, target: &Artist) -> laravel::Result<Artist> {
    db::transaction(async move |_| {
        let target_id = target.id.to_string();
        for album in source.albums().get().await? {
            if let Some(namesake) =
                albums::find_one_by_artist_and_name_ignoring_case(&target_id, &album.name(), None).await?
            {
                album_service::merge_albums(album, &namesake).await?;
            }
        }

        update!(Album::query().filter(Album::artist_id.eq(source.id.clone())) {
            artist_id: Some(target.id.clone()),
            artist_name: Some(target.name()),
            updated: Some(now()),
        })
        .await?;
        update!(Song::query().filter(Song::artist_id.eq(source.id.clone())) {
            artist_id: Some(target.id.clone()),
            artist_name: Some(target.name()),
            updated: Some(now()),
        })
        .await?;
        favorite_service::transfer_favorites(&source, target).await?;
        rating_service::transfer_ratings(&source, target).await?;
        source.delete().await
    })
    .await?;
    library_summary_service::mark_library_changed().await?;

    Artist::find_or_fail(target.id.clone()).await
}
