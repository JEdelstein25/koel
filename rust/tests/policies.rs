//! The library, playlist, podcast and radio policies, each ability on its allowed and denied side.
//! The cases come from the 403s of tests/Feature/SongVisibilityTest.php,
//! KoelPlus/SongVisibilityTest.php, PlaylistTest.php, KoelPlus/PlaylistCollaborationTest.php,
//! PodcastEpisodeTest.php, RadioStationTest.php, KoelPlus/PrivateLibraryAccessTest.php and the
//! podcast and radio parts of KoelPlus/GuestTest.php.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use app::enums::Edition;
use app::models::{
    Album, Artist, DuplicateUpload, Folder, JsonText, Organization, Playlist, PlaylistFolder, PlaylistRole,
    PlaylistUser, Podcast, PodcastState, PodcastUser, RadioStation, Song, User,
};
use app::policies::{
    AlbumPolicy, ArtistPolicy, DuplicateUploadPolicy, FolderPolicy, PlaylistFolderPolicy, PlaylistPolicy,
    PodcastPolicy, RadioStationPolicy, SongPolicy,
};
use app::services::license::LicenseStatus;
use laravel::model::create;
use laravel::testing::prelude::*;

/// Runs `body` once per ability, each a function of its own type.
macro_rules! for_each_ability {
    ([$($ability:path),+ $(,)?], |$name:ident| $body:block) => {
        $({
            let $name = $ability;
            $body
        })+
    };
}

static SONGS: AtomicUsize = AtomicUsize::new(0);

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

/// A user of another organization.
async fn outsider() -> laravel::Result<User> {
    let organization = Organization::factory().create().await?;

    User::factory().for_(User::organization, &organization).create().await
}

async fn artist(owner: &User, name: &str) -> laravel::Result<Artist> {
    create!(Artist {
        user_id: owner.id,
        raw_name: name
    })
    .await
}

async fn album(owner: &User, artist: &Artist, name: &str) -> laravel::Result<Album> {
    create!(Album {
        user_id: owner.id,
        artist: artist,
        artist_name: artist.name(),
        raw_name: name,
    })
    .await
}

async fn song(owner: &User, album: &Album, public: bool) -> laravel::Result<Song> {
    create!(Song {
        owner_id: owner.id,
        artist_id: album.artist_id.clone(),
        album_id: album.id.clone(),
        album_name: album.name(),
        raw_title: "Hoppípolla",
        length: 100.5,
        raw_lyrics: "",
        path: format!("/policies/{}.mp3", SONGS.fetch_add(1, Ordering::Relaxed)),
        mtime: 1_i64,
        is_public: public,
    })
    .await
}

async fn subscribe(user: &User, podcast: &Podcast) -> laravel::Result<PodcastUser> {
    create!(PodcastUser {
        user_id: user.id,
        podcast: podcast,
        state: JsonText(PodcastState::default()),
    })
    .await
}

#[laravel::test]
async fn every_song_is_accessible_in_community(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let private = Song::factory().private().create().await?;
    let outsiders = Song::factory()
        .private()
        .for_(Song::owner, &outsider().await?)
        .create()
        .await?;

    for song in [&private, &outsiders] {
        assert!(user.can(SongPolicy::access, song).await?);
        assert!(user.can(SongPolicy::download, song).await?);
        assert!(user.can(SongPolicy::embed, song).await?);
    }
    assert!(
        !User::factory()
            .guest()
            .create()
            .await?
            .can(SongPolicy::embed, &private)
            .await?
    );

    Ok(())
}

#[laravel::test]
async fn song_access_in_plus(app: Application) -> laravel::Result<()> {
    plus(&app);
    let owner = User::factory().create().await?;
    let peer = User::factory().create().await?;
    let admin = User::factory().admin().create().await?;
    let guest = User::factory().guest().create().await?;
    let outsider = outsider().await?;

    let private = Song::factory().private().for_(Song::owner, &owner).create().await?;
    let public = Song::factory().public().for_(Song::owner, &owner).create().await?;

    // PrivateLibraryAccessTest::refuseToScrobbleSomeoneElsesPrivateSong, also for an admin.
    assert!(owner.can(SongPolicy::access, &private).await?);
    assert!(!peer.can(SongPolicy::access, &private).await?);
    assert!(!admin.can(SongPolicy::access, &private).await?);
    assert!(!peer.can(SongPolicy::download, &private).await?);
    assert!(owner.can(SongPolicy::download, &private).await?);

    // A public song reaches its owner's organization only.
    assert!(peer.can(SongPolicy::access, &public).await?);
    assert!(!outsider.can(SongPolicy::access, &public).await?);

    // Guests play what's shared with them but never embed.
    assert!(guest.can(SongPolicy::access, &public).await?);
    assert!(!guest.can(SongPolicy::embed, &public).await?);
    assert!(peer.can(SongPolicy::embed, &public).await?);
    assert!(!peer.can(SongPolicy::embed, &private).await?);

    // An episode: only for the podcast's subscribers.
    let episode = Song::factory().as_episode().create().await?;
    let podcast = Podcast::find_or_fail(episode.podcast_id.clone().unwrap()).await?;
    assert!(!owner.can(SongPolicy::access, &episode).await?);
    subscribe(&owner, &podcast).await?;
    assert!(owner.can(SongPolicy::access, &episode).await?);

    Ok(())
}

#[laravel::test]
async fn owning_editing_and_deleting_songs(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let admin = User::factory().admin().create().await?;
    let song = Song::factory().for_(Song::owner, &owner).create().await?;

    // KoelPlus/SongVisibilityTest: only the owner changes a song's visibility.
    assert!(owner.can(SongPolicy::own, &song).await?);
    assert!(!admin.can(SongPolicy::own, &song).await?);

    // Community: those who manage songs, owner or not.
    assert!(admin.can(SongPolicy::edit, &song).await?);
    assert!(admin.can(SongPolicy::delete, &song).await?);
    assert!(!owner.can(SongPolicy::edit, &song).await?);
    assert!(!owner.can(SongPolicy::delete, &song).await?);

    // Plus: the owner only, not even an admin.
    plus(&app);
    assert!(owner.can(SongPolicy::edit, &song).await?);
    assert!(owner.can(SongPolicy::delete, &song).await?);
    assert!(!admin.can(SongPolicy::edit, &song).await?);
    assert!(!admin.can(SongPolicy::delete, &song).await?);

    Ok(())
}

#[laravel::test]
async fn album_and_artist_access(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let peer = User::factory().create().await?;
    let stranger = User::factory().create().await?;
    let guest = User::factory().guest().create().await?;

    let shared_artist = artist(&owner, "Sigur Rós").await?;
    let shared_album = album(&owner, &shared_artist, "Takk...").await?;
    song(&owner, &shared_album, true).await?;
    let private_artist = artist(&owner, "Múm").await?;
    let private_album = album(&owner, &private_artist, "Summer Make Good").await?;
    song(&owner, &private_album, false).await?;

    // Community: everything.
    assert!(stranger.can(AlbumPolicy::access, &private_album).await?);
    assert!(stranger.can(ArtistPolicy::access, &private_artist).await?);

    plus(&app);
    // PrivateLibraryAccessTest::refuseSomeoneElsesAlbum and refuseSomeoneElsesArtist.
    assert!(!peer.can(AlbumPolicy::access, &private_album).await?);
    assert!(!peer.can(ArtistPolicy::access, &private_artist).await?);
    assert!(owner.can(AlbumPolicy::access, &private_album).await?);
    assert!(owner.can(ArtistPolicy::access, &private_artist).await?);
    // A public song shares its album and artist with the organization.
    assert!(peer.can(AlbumPolicy::access, &shared_album).await?);
    assert!(peer.can(ArtistPolicy::access, &shared_artist).await?);
    assert!(!outsider().await?.can(AlbumPolicy::access, &shared_album).await?);

    assert!(peer.can(AlbumPolicy::embed, &shared_album).await?);
    assert!(peer.can(ArtistPolicy::embed, &shared_artist).await?);
    assert!(!peer.can(AlbumPolicy::embed, &private_album).await?);
    assert!(!peer.can(ArtistPolicy::embed, &private_artist).await?);
    assert!(guest.can(AlbumPolicy::access, &shared_album).await?);
    assert!(!guest.can(AlbumPolicy::embed, &shared_album).await?);
    assert!(!guest.can(ArtistPolicy::embed, &shared_artist).await?);

    Ok(())
}

#[laravel::test]
async fn updating_and_merging_albums(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let admin = User::factory().admin().create().await?;
    let artist = artist(&owner, "Sigur Rós").await?;
    let source = album(&owner, &artist, "Takk...").await?;
    let target = album(&owner, &artist, "Takk").await?;
    let others = album(&admin, &artist, "Valtari").await?;
    let unknown = album(&owner, &artist, Album::UNKNOWN_NAME).await?;

    // Community: those who manage songs, never the Unknown Album.
    assert!(admin.can(AlbumPolicy::update, &source).await?);
    assert!(admin.can(AlbumPolicy::edit, &source).await?);
    assert!(admin.can(AlbumPolicy::merge, (&source, &target)).await?);
    assert!(!admin.can(AlbumPolicy::update, &unknown).await?);
    assert!(!admin.can(AlbumPolicy::merge, (&source, &unknown)).await?);
    assert!(!owner.can(AlbumPolicy::update, &source).await?);
    assert!(!owner.can(AlbumPolicy::edit, &source).await?);
    assert!(!owner.can(AlbumPolicy::merge, (&source, &target)).await?);

    // Plus: the owner of both, not an admin.
    plus(&app);
    assert!(owner.can(AlbumPolicy::update, &source).await?);
    assert!(owner.can(AlbumPolicy::edit, &source).await?);
    assert!(owner.can(AlbumPolicy::merge, (&source, &target)).await?);
    assert!(!owner.can(AlbumPolicy::merge, (&source, &others)).await?);
    assert!(!owner.can(AlbumPolicy::update, &unknown).await?);
    assert!(!admin.can(AlbumPolicy::update, &source).await?);
    assert!(!admin.can(AlbumPolicy::edit, &source).await?);

    Ok(())
}

#[laravel::test]
async fn updating_and_merging_artists(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let admin = User::factory().admin().create().await?;
    let source = artist(&owner, "Sigur Ros").await?;
    let target = artist(&owner, "Sigur Rós").await?;
    let various = artist(&owner, Artist::VARIOUS_NAME).await?;
    let unknown = artist(&owner, Artist::UNKNOWN_NAME).await?;
    album(&owner, &source, "Takk...").await?;
    let mut namesake = album(&owner, &target, "TAKK...").await?;

    // Community: those who manage songs, never Unknown or Various Artists.
    assert!(admin.can(ArtistPolicy::update, &source).await?);
    assert!(admin.can(ArtistPolicy::edit, &source).await?);
    assert!(admin.can(ArtistPolicy::merge, (&source, &target)).await?);
    assert!(!admin.can(ArtistPolicy::update, &various).await?);
    assert!(!admin.can(ArtistPolicy::update, &unknown).await?);
    assert!(!admin.can(ArtistPolicy::merge, (&source, &various)).await?);
    assert!(!owner.can(ArtistPolicy::update, &source).await?);
    assert!(!owner.can(ArtistPolicy::edit, &source).await?);

    plus(&app);
    assert!(owner.can(ArtistPolicy::update, &source).await?);
    assert!(owner.can(ArtistPolicy::edit, &source).await?);
    assert!(!admin.can(ArtistPolicy::update, &source).await?);
    assert!(!admin.can(ArtistPolicy::merge, (&source, &target)).await?);
    // The owner owns every album to merge, including the target's namesake of each.
    assert!(owner.can(ArtistPolicy::merge, (&source, &target)).await?);

    // Someone else's album of the target with a source album's name stops the merge...
    let rival = User::factory().create().await?;
    laravel::model::update!(namesake { user_id: rival.id }).await?;
    assert!(!owner.can(ArtistPolicy::merge, (&source, &target)).await?);
    laravel::model::update!(namesake { user_id: owner.id }).await?;
    assert!(owner.can(ArtistPolicy::merge, (&source, &target)).await?);

    // ...and so does someone else's album of the source.
    album(&rival, &source, "Valtari").await?;
    assert!(!owner.can(ArtistPolicy::merge, (&source, &target)).await?);

    Ok(())
}

#[laravel::test]
async fn browsing_folders(_app: Application) -> laravel::Result<()> {
    let uploader = User::factory().create().await?;
    let other = User::factory().admin().create().await?;
    let uploads = create!(Folder {
        path: format!("__KOEL_UPLOADS_${}__", uploader.id)
    })
    .await?;
    let music = create!(Folder { path: "Music" }).await?;

    assert!(uploader.can(FolderPolicy::browse, &uploads).await?);
    assert!(other.can(FolderPolicy::browse, &music).await?);
    let denied = other.authorize(FolderPolicy::browse, &uploads).await.unwrap_err();
    assert_eq!(denied.to_string(), "You do not have permission to browse this folder.");

    Ok(())
}

#[laravel::test]
async fn duplicate_uploads_and_playlist_folders_belong_to_their_user(_app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let admin = User::factory().admin().create().await?;
    let upload = create!(DuplicateUpload::factory() { user: &owner }).await?;
    let folder = create!(PlaylistFolder::factory() { user: &owner }).await?;

    assert!(owner.can(DuplicateUploadPolicy::own, &upload).await?);
    assert!(!admin.can(DuplicateUploadPolicy::own, &upload).await?);
    assert!(owner.can(PlaylistFolderPolicy::own, &folder).await?);
    assert!(!admin.can(PlaylistFolderPolicy::own, &folder).await?);

    Ok(())
}

#[laravel::test]
async fn playlists(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let collaborator = User::factory().create().await?;
    let admin = User::factory().admin().create().await?;
    let playlist = Playlist::factory().owned_by(&owner).create().await?;
    let smart = Playlist::factory().smart().owned_by(&owner).create().await?;
    create!(PlaylistUser {
        user_id: collaborator.id,
        playlist: &playlist,
        role: PlaylistRole::Collaborator,
    })
    .await?;

    // nonOwnerCannotUpdatePlaylist, nonOwnerCannotDeletePlaylist, listingIncludesEdit and
    // DeletePermissionForOwner: collaborators and admins neither edit nor delete.
    for_each_ability!(
        [PlaylistPolicy::own, PlaylistPolicy::edit, PlaylistPolicy::delete],
        |ability| {
            assert!(owner.can(ability, &playlist).await?);
            assert!(!collaborator.can(ability, &playlist).await?);
            assert!(!admin.can(ability, &playlist).await?);
        }
    );

    // collaboratorsCanAccessSharedPlaylist*.
    for_each_ability!(
        [
            PlaylistPolicy::access,
            PlaylistPolicy::collaborate,
            PlaylistPolicy::download,
            PlaylistPolicy::embed,
        ],
        |ability| {
            assert!(owner.can(ability, &playlist).await?);
            assert!(collaborator.can(ability, &playlist).await?);
            assert!(!admin.can(ability, &playlist).await?);
        }
    );
    let guest = User::factory().guest().create().await?;
    let guests = Playlist::factory().owned_by(&guest).create().await?;
    assert!(guest.can(PlaylistPolicy::access, &guests).await?);
    assert!(!guest.can(PlaylistPolicy::embed, &guests).await?);

    // createPlaylistCollaborationToken: Plus, the owner, a regular playlist.
    assert!(!owner.can(PlaylistPolicy::invite_collaborators, &playlist).await?);
    plus(&app);
    assert!(owner.can(PlaylistPolicy::invite_collaborators, &playlist).await?);
    assert!(!owner.can(PlaylistPolicy::invite_collaborators, &smart).await?);
    assert!(
        !collaborator
            .can(PlaylistPolicy::invite_collaborators, &playlist)
            .await?
    );

    Ok(())
}

#[laravel::test]
async fn podcasts(app: Application) -> laravel::Result<()> {
    let subscriber = User::factory().create().await?;
    let other = User::factory().admin().create().await?;
    let podcast = Podcast::factory().create().await?;
    subscribe(&subscriber, &podcast).await?;

    // PodcastEpisodeTest: listing and refreshing episodes takes a subscription.
    assert!(subscriber.can(PodcastPolicy::view, &podcast).await?);
    assert!(subscriber.can(PodcastPolicy::access, &podcast).await?);
    assert!(!other.can(PodcastPolicy::view, &podcast).await?);
    assert!(!other.can(PodcastPolicy::access, &podcast).await?);

    // GuestTest::cannotSubscribeToPodcasts.
    plus(&app);
    assert!(subscriber.can(PodcastPolicy::create, ()).await?);
    assert!(
        !User::factory()
            .guest()
            .create()
            .await?
            .can(PodcastPolicy::create, ())
            .await?
    );

    Ok(())
}

#[laravel::test]
async fn radio_stations(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let user = User::factory().create().await?;
    let admin = User::factory().admin().create().await?;
    let organization = Organization::factory().create().await?;
    let outsider = User::factory().for_(User::organization, &organization).create().await?;
    let foreign_admin = User::factory()
        .admin()
        .for_(User::organization, &organization)
        .create()
        .await?;
    let private = create!(RadioStation::factory() { user: &owner }).await?;
    let public = create!(RadioStation::factory() { user: &owner, is_public: true }).await?;

    assert!(owner.can(RadioStationPolicy::access, &private).await?);
    assert!(!user.can(RadioStationPolicy::access, &private).await?);
    assert!(!admin.can(RadioStationPolicy::access, &private).await?);
    assert!(user.can(RadioStationPolicy::access, &public).await?);
    assert!(!outsider.can(RadioStationPolicy::access, &public).await?);

    // normalNonAdminCannotUpdate, adminFromSameOrgCanUpdate, adminFromOtherOrgCannotUpdate, and
    // the same for deleting; the listing's edit and delete permissions.
    for_each_ability!(
        [
            RadioStationPolicy::edit,
            RadioStationPolicy::update,
            RadioStationPolicy::delete
        ],
        |ability| {
            assert!(owner.can(ability, &private).await?);
            assert!(admin.can(ability, &private).await?);
            assert!(!user.can(ability, &public).await?);
            assert!(!foreign_admin.can(ability, &public).await?);
        }
    );

    // GuestTest::cannotAddRadioStations.
    plus(&app);
    assert!(user.can(RadioStationPolicy::create, ()).await?);
    assert!(
        !User::factory()
            .guest()
            .create()
            .await?
            .can(RadioStationPolicy::create, ())
            .await?
    );

    Ok(())
}
