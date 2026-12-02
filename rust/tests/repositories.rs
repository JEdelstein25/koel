//! The repositories (app/Repositories) other than songs. Ports
//! tests/Integration/KoelPlus/Repositories/{Album,Artist,Folder}RepositoryTest.php, then calls
//! each public function in PHP and Rust on one seeded database where PHP is present.

#![recursion_limit = "256"]

use std::path::{Path, PathBuf};

use app::enums::{Edition, ScanResultType};
use app::models::*;
use app::queries::Viewer;
use app::repositories::pagination;
use app::repositories::{self as repos, *};
use app::testing::SharedDatabase;
use laravel::db;
use laravel::model::create;
use laravel::stream::TryStreamExt;
use laravel::testing::prelude::*;
use laravel::time::civil::DateTime;
use serde_json::{Value, json};

async fn plus(user: &User) -> laravel::Result<Viewer> {
    Viewer::new(user, Edition::Plus).await
}

fn days_ago(days: i64) -> DateTime {
    now().checked_sub(laravel::time::Span::new().days(days)).unwrap()
}

/// The ids of the rows, in order.
macro_rules! ids {
    ($rows:expr) => {
        $rows.iter().map(|row| row.id.to_string()).collect::<Vec<String>>()
    };
}

fn sorted(mut values: Vec<String>) -> Vec<String> {
    values.sort();
    values
}

async fn played_album(owner: &User, listener: &User, play_count: i64) -> laravel::Result<Album> {
    let album = create!(Album::factory() { user_id: owner.id }).await?;
    let song = create!(Song::factory().private() { album: &album }).await?;
    create!(Interaction::factory() {
        user_id: listener.id,
        song_id: &song.id,
        play_count: play_count,
    })
    .await?;

    Ok(album)
}

#[laravel::test]
async fn albums_most_played_are_the_accessible_played_ones_in_play_count_order(
    _app: Application,
) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let least_played = played_album(&user, &user, 1).await?;
    let most_played = played_album(&user, &user, 3).await?;
    let second_most_played = played_album(&user, &user, 2).await?;
    let unplayed = create!(Album::factory() { user_id: user.id }).await?;
    create!(Song::factory().private() { album: &unplayed }).await?;

    let someone_else = User::factory().create().await?;
    for _ in 0..3 {
        played_album(&someone_else, &user, 10).await?;
    }

    let albums = albums::get_most_played(4, 0, &plus(&user).await?).await?;

    assert_eq!(
        ids!(albums),
        [most_played.id, second_most_played.id, least_played.id].map(|id| id.to_string())
    );

    Ok(())
}

#[laravel::test]
async fn albums_recently_added_are_the_accessible_ones_newest_first(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let oldest = create!(Album::factory() { user_id: user.id, created: days_ago(3) }).await?;
    let newest = create!(Album::factory() { user_id: user.id, created: days_ago(1) }).await?;
    let middle = create!(Album::factory() { user_id: user.id, created: days_ago(2) }).await?;
    let someone_else = User::factory().create().await?;
    for _ in 0..3 {
        create!(Album::factory() { user_id: someone_else.id }).await?;
    }

    let albums = albums::get_recently_added(3, 0, &plus(&user).await?).await?;

    assert_eq!(ids!(albums), [newest.id, middle.id, oldest.id].map(|id| id.to_string()));

    Ok(())
}

#[laravel::test]
async fn albums_random_are_only_accessible_ones(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let mut own = Vec::new();
    for _ in 0..3 {
        let album = create!(Album::factory() { user_id: user.id }).await?;
        create!(Song::factory() { album: &album }).await?;
        own.push(album.id.to_string());
    }
    let someone_else = User::factory().create().await?;
    for _ in 0..10 {
        let album = create!(Album::factory() { user_id: someone_else.id }).await?;
        create!(Song::factory().private() { album: &album }).await?;
    }

    let albums = albums::get_random(3, &plus(&user).await?).await?;

    assert_eq!(sorted(ids!(albums)), sorted(own));

    Ok(())
}

#[laravel::test]
async fn albums_random_returns_the_requested_number_when_one_album_has_many_songs(
    _app: Application,
) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let with_many_songs = create!(Album::factory() { user_id: user.id }).await?;
    for _ in 0..60 {
        create!(Song::factory() { album: &with_many_songs }).await?;
    }
    let mut expected = vec![with_many_songs.id.to_string()];
    for _ in 0..2 {
        let album = create!(Album::factory() { user_id: user.id }).await?;
        create!(Song::factory() { album: &album }).await?;
        expected.push(album.id.to_string());
    }

    let albums = albums::get_random(3, &plus(&user).await?).await?;

    assert_eq!(sorted(ids!(albums)), sorted(expected));

    Ok(())
}

async fn artist_with_album(owner: &User, created: Option<DateTime>) -> laravel::Result<Artist> {
    let artist = match created {
        Some(created) => create!(Artist::factory() { user_id: owner.id, created: created }).await?,
        None => create!(Artist::factory() { user_id: owner.id }).await?,
    };
    create!(Album::factory() { user_id: owner.id, artist: &artist }).await?;

    Ok(artist)
}

async fn played_artist(owner: &User, listener: &User, play_count: i64) -> laravel::Result<Artist> {
    let artist = artist_with_album(owner, None).await?;
    let album = Album::query()
        .filter(db::col("artist_id").eq(artist.id.to_string()))
        .sole()
        .await?;
    let song = create!(Song::factory().private() { album: &album }).await?;
    create!(Interaction::factory() {
        user_id: listener.id,
        song_id: &song.id,
        play_count: play_count,
    })
    .await?;

    Ok(artist)
}

#[laravel::test]
async fn artists_most_played_are_the_accessible_played_ones_in_play_count_order(
    _app: Application,
) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let least_played = played_artist(&user, &user, 1).await?;
    let most_played = played_artist(&user, &user, 3).await?;
    let second_most_played = played_artist(&user, &user, 2).await?;
    artist_with_album(&user, None).await?;
    let someone_else = User::factory().create().await?;
    for _ in 0..3 {
        played_artist(&someone_else, &user, 10).await?;
    }

    let artists = artists::get_most_played(4, &plus(&user).await?).await?;

    assert_eq!(
        ids!(artists),
        [most_played.id, second_most_played.id, least_played.id].map(|id| id.to_string())
    );

    Ok(())
}

#[laravel::test]
async fn artists_recently_added_are_the_accessible_ones_newest_first(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let oldest = artist_with_album(&user, Some(days_ago(3))).await?;
    let newest = artist_with_album(&user, Some(days_ago(1))).await?;
    let middle = artist_with_album(&user, Some(days_ago(2))).await?;
    let someone_else = User::factory().create().await?;
    for _ in 0..3 {
        artist_with_album(&someone_else, None).await?;
    }

    let artists = artists::get_recently_added(3, &plus(&user).await?).await?;

    assert_eq!(
        ids!(artists),
        [newest.id, middle.id, oldest.id].map(|id| id.to_string())
    );

    Ok(())
}

#[laravel::test]
async fn artists_random_are_only_accessible_ones(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let mut own = Vec::new();
    for _ in 0..3 {
        own.push(artist_with_album(&user, None).await?.id.to_string());
    }
    let someone_else = User::factory().create().await?;
    for _ in 0..10 {
        artist_with_album(&someone_else, None).await?;
    }

    let artists = artists::get_random(3, &plus(&user).await?).await?;

    assert_eq!(sorted(ids!(artists)), sorted(own));

    Ok(())
}

#[laravel::test]
async fn folders_by_paths_leave_out_what_the_user_may_not_browse(_app: Application) -> laravel::Result<()> {
    let user = create!(User::factory() { id: 99_i64 }).await?;
    let foo = create!(Folder::factory() { path: "foo" }).await?;
    let bar = create!(Folder::factory() { path: "foo/bar" }).await?;
    // Another user's uploads folder.
    create!(Folder::factory() { path: "__KOEL_UPLOADS_$1__" }).await?;

    let folders = folders::get_by_paths(&["foo", "foo/bar", "__KOEL_UPLOADS_$1__"], user.id).await?;

    assert_eq!(
        sorted(folders.iter().map(|folder| folder.id.to_string()).collect()),
        sorted(vec![foo.id.to_string(), bar.id.to_string()])
    );

    Ok(())
}

#[laravel::test]
async fn folder_ancestors_are_ordered_root_first_in_one_query(_app: Application) -> laravel::Result<()> {
    let music = create!(Folder::factory() { path: "Music" }).await?;
    let rock = create!(Folder::factory() { path: "Music/Rock", parent_id: music.id.clone() }).await?;
    let floyd = create!(Folder::factory() { path: "Music/Rock/PinkFloyd", parent_id: rock.id.clone() }).await?;
    let wall = create!(Folder::factory() {
        path: "Music/Rock/PinkFloyd/TheWall",
        parent_id: floyd.id.clone(),
    })
    .await?;

    let queries = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = queries.clone();
    db::listen(move |_| {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
    let ancestors = folders::get_ancestors(&wall).await?;

    assert_eq!(
        ancestors.iter().map(|folder| folder.id.to_string()).collect::<Vec<_>>(),
        [&music, &rock, &floyd].map(|folder| folder.id.to_string())
    );
    assert_eq!(queries.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(folders::get_ancestors(&music).await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn search_returns_matches_the_viewer_may_see_up_to_the_limit(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let someone_else = User::factory().create().await?;
    let mut own = Vec::new();
    for name in ["Searchable Alpha", "Searchable Beta"] {
        own.push(
            create!(Album::factory() { user_id: user.id, raw_name: name })
                .await?
                .id
                .to_string(),
        );
    }
    create!(Album::factory() { user_id: someone_else.id, raw_name: "Searchable Gamma" }).await?;
    create!(Album::factory() { user_id: user.id, raw_name: "Unrelated" }).await?;
    let station = create!(RadioStation::factory() { user_id: user.id, name: "Searchable FM" }).await?;
    create!(RadioStation::factory() { user_id: someone_else.id, name: "Searchable AM" }).await?;
    let viewer = plus(&user).await?;

    assert_eq!(
        sorted(ids!(albums::search("Searchable", 10, &viewer).await?)),
        sorted(own)
    );
    assert_eq!(albums::search("Searchable", 1, &viewer).await?.len(), 1);
    assert_eq!(
        ids!(radio_stations::search("Searchable", 10, &viewer).await?),
        [station.id.to_string()]
    );

    Ok(())
}

fn at(time: &str) -> DateTime {
    time.parse().expect("a valid time")
}

async fn seed_user(organization: &str, name: &str, role: Role, public_media: bool) -> laravel::Result<User> {
    let preferences = UserPreferences::default().set("include_public_media", json!(public_media))?;
    let user = create!(User::factory() {
        organization_id: organization,
        name: name,
        email: format!("{name}@repositories.test"),
        preferences: preferences.to_column()?,
    })
    .await?;
    user.sync_role(role).await?;

    Ok(user)
}

async fn seed_song(album: &Album, title: &str, public: bool, length: f64, mbid: Option<&str>) -> laravel::Result<Song> {
    create!(Song::factory() {
        album: album,
        raw_title: title,
        is_public: public,
        length: length,
        mbid: mbid.map(str::to_owned),
        path: format!("/repositories/{title}.mp3"),
    })
    .await
}

/// Rows for every repository on top of the PHP fixture, returned as the names `legacy.php` and
/// [`views`] look them up by. Times that order rows are distinct and later than the fixture's.
async fn seed() -> laravel::Result<Value> {
    let organization = repos::organizations::get_default().await?.id;
    let elsewhere = create!(Organization::factory() { name: "Elsewhere", slug: "repositories-elsewhere" }).await?;

    let owner = seed_user(&organization, "owner", Role::Admin, true).await?;
    let peer = seed_user(&organization, "peer", Role::User, true).await?;
    let loner = seed_user(&organization, "loner", Role::User, false).await?;
    let outsider = seed_user(&elsewhere.id, "outsider", Role::User, true).await?;
    db::table("users")
        .filter(db::col("id").eq(owner.id))
        .update(db::values! { sso_provider: "Google", sso_id: "g-1", subsonic_api_key_hash: "repositories-hash" })
        .await?;

    let artist = async |owner: &User, name: &str, created: &str, mbid: Option<&str>| {
        create!(Artist::factory() {
            user_id: owner.id,
            raw_name: name,
            created: at(created),
            mbid: mbid.map(str::to_owned),
        })
        .await
    };
    let artist_a = artist(&owner, "Repo Artist A", "2030-01-03T00:00:00", None).await?;
    let artist_p = artist(&peer, "Repo Artist P", "2030-01-02T00:00:00", Some("mb-p")).await?;
    let artist_x = artist(&outsider, "Repo Artist X", "2030-01-01T00:00:00", None).await?;

    let album = async |owner: &User,
                       artist: &Artist,
                       name: &str,
                       cover: &str,
                       small: Option<&str>,
                       year: i32,
                       created: &str,
                       mbid: Option<&str>| {
        create!(Album::factory() {
            user_id: owner.id,
            artist: artist,
            raw_name: name,
            cover: cover,
            small_cover: small.map(str::to_owned),
            year: year,
            created: at(created),
            mbid: mbid.map(str::to_owned),
        })
        .await
    };
    let a1 = album(
        &owner,
        &artist_a,
        "Repo Album A1",
        "a1.jpg",
        None,
        2001,
        "2030-01-05T00:00:00",
        Some("mb-a1"),
    )
    .await?;
    let a2 = album(
        &owner,
        &artist_a,
        "Repo Album A2",
        "",
        None,
        2005,
        "2030-01-04T00:00:00",
        None,
    )
    .await?;
    let p1 = album(
        &peer,
        &artist_p,
        "Repo Album P1",
        "p1.jpg",
        Some("p1-small.jpg"),
        1999,
        "2030-01-03T00:00:00",
        Some("mb-p1"),
    )
    .await?;
    let hits = album(
        &peer,
        &artist_p,
        "Repo Hits",
        "hits.jpg",
        None,
        2003,
        "2030-01-02T00:00:00",
        None,
    )
    .await?;
    let x1 = album(
        &outsider,
        &artist_x,
        "Repo Album X1",
        "x1.jpg",
        None,
        2001,
        "2030-01-01T00:00:00",
        None,
    )
    .await?;

    let alpha = seed_song(&a1, "Repo Alpha", false, 100.0, Some("mb-alpha")).await?;
    let bravo = seed_song(&a1, "Repo Bravo", true, 80.0, Some("mb-bravo")).await?;
    let charlie = seed_song(&p1, "Repo Charlie", true, 250.0, Some("mb-charlie")).await?;
    let delta = seed_song(&p1, "Repo Delta", false, 40.0, None).await?;
    // Artist A appears on peer's compilation.
    let echo = create!(Song::factory() {
        album: &hits,
        artist_id: artist_a.id.clone(),
        artist_name: artist_a.name(),
        raw_title: "Repo Echo",
        is_public: true,
        length: 30.0,
        path: "/repositories/Repo Echo.mp3",
    })
    .await?;
    let foxtrot = seed_song(&x1, "Repo Foxtrot", true, 60.0, None).await?;
    let golf = seed_song(&a2, "Repo Golf", true, 70.0, None).await?;

    let rock = create!(Genre::factory() { name: "Repo Rock" }).await?;
    let jazz = create!(Genre::factory() { name: "Repo Jazz" }).await?;
    for (genre, song) in [
        (&rock, &alpha),
        (&rock, &bravo),
        (&jazz, &bravo),
        (&jazz, &charlie),
        (&rock, &foxtrot),
    ] {
        db::table("genre_song")
            .insert(db::values! { genre_id: genre.id, song_id: song.id.to_string() })
            .await?;
    }

    for (user, song, plays, last) in [
        (&owner, &alpha, 3_i64, "2030-01-10T00:00:00"),
        (&owner, &echo, 2, "2030-01-12T00:00:00"),
        (&owner, &charlie, 1, "2030-01-11T00:00:00"),
        (&peer, &bravo, 4, "2030-01-10T00:00:00"),
    ] {
        create!(Interaction::factory() {
            user_id: user.id,
            song_id: &song.id,
            play_count: plays,
            last_played_at: at(last),
        })
        .await?;
    }
    for (id, rating) in [(&a1.id, 3_i64), (&p1.id, 5), (&hits.id, 4)] {
        create!(Rating::factory() {
            user_id: owner.id,
            rateable_id: id.to_string(),
            rateable_type: RateableType::Album,
            rating: rating,
        })
        .await?;
    }
    for (id, kind, position) in [
        (p1.id.to_string(), FavoriteableType::Album, 1_i64),
        (a1.id.to_string(), FavoriteableType::Album, 2),
        (artist_p.id.to_string(), FavoriteableType::Artist, 1),
        (artist_a.id.to_string(), FavoriteableType::Artist, 2),
    ] {
        create!(Favorite::factory() {
            user_id: owner.id,
            favoriteable_id: id,
            favoriteable_type: kind,
            position: position,
        })
        .await?;
    }
    for (user, song, played_at) in [
        (&owner, &alpha, "2026-11-01T08:15:00"),
        (&owner, &alpha, "2026-11-01T08:40:00"),
        (&owner, &alpha, "2026-11-02T10:00:00"),
        (&owner, &charlie, "2026-11-03T09:00:00"),
        (&owner, &echo, "2026-10-01T07:00:00"),
        (&owner, &echo, "2026-10-02T07:30:00"),
        (&peer, &bravo, "2026-11-05T12:00:00"),
        (&peer, &charlie, "2026-11-06T12:00:00"),
        (&peer, &charlie, "2026-11-07T12:00:00"),
    ] {
        create!(Play::factory() { user_id: user.id, song_id: &song.id, played_at: at(played_at) }).await?;
    }

    let folder = async |path: String, parent: Option<&Folder>| {
        create!(Folder::factory() { path: path, parent_id: parent.map(|parent| parent.id.clone()) }).await
    };
    let music = folder("repo-music".into(), None).await?;
    let rock_folder = folder("repo-music/rock".into(), Some(&music)).await?;
    let floyd = folder("repo-music/rock/floyd".into(), Some(&rock_folder)).await?;
    let jazz_folder = folder("repo-music/jazz".into(), Some(&music)).await?;
    let owner_uploads = folder(format!("__KOEL_UPLOADS_${}__", owner.id), None).await?;
    let peer_uploads = folder(format!("__KOEL_UPLOADS_${}__", peer.id), None).await?;

    let mix = create!(Playlist {
        name: "Repo Mix",
        rules: JsonText(None),
        ..
    })
    .await?;
    let solo = create!(Playlist {
        name: "Repo Solo",
        rules: JsonText(None),
        ..
    })
    .await?;
    for (user, playlist, role) in [
        (&owner, &mix, PlaylistRole::Owner),
        (&peer, &mix, PlaylistRole::Collaborator),
        (&peer, &solo, PlaylistRole::Owner),
    ] {
        create!(PlaylistUser {
            user_id: user.id,
            playlist: playlist,
            role: role,
            ..
        })
        .await?;
    }
    for (song, position) in [(&bravo, 1_i64), (&alpha, 2)] {
        create!(PlaylistSong {
            playlist: &mix,
            song_id: &song.id,
            user_id: owner.id,
            position: position,
            ..
        })
        .await?;
    }
    for (user, name) in [
        (&owner, "Repo Folder 1"),
        (&owner, "Repo Folder 2"),
        (&peer, "Repo Folder 3"),
    ] {
        create!(PlaylistFolder::factory() { user_id: user.id, name: name }).await?;
    }

    let podcast = async |title: &str| {
        create!(Podcast::factory() {
            title: title,
            url: format!("https://repositories.koel.test/{title}.xml"),
            added_by: owner.id,
        })
        .await
    };
    let pod_one = podcast("repo-one").await?;
    let pod_two = podcast("repo-two").await?;
    for (user, podcast, created) in [
        (&owner, &pod_one, "2030-01-02T00:00:00"),
        (&owner, &pod_two, "2030-01-03T00:00:00"),
        (&peer, &pod_one, "2030-01-01T00:00:00"),
    ] {
        create!(PodcastUser {
            user_id: user.id,
            podcast: podcast,
            state: JsonText(PodcastState::default()),
            created: at(created),
        })
        .await?;
    }
    create!(Favorite::factory() {
        user_id: owner.id,
        favoriteable_id: pod_two.id.to_string(),
        favoriteable_type: FavoriteableType::Podcast,
    })
    .await?;

    let station = async |user: &User, name: &str, public: bool, created: &str| {
        create!(RadioStation::factory() { user_id: user.id, name: name, is_public: public, created: at(created) }).await
    };
    let r1 = station(&owner, "Repo Radio 1", false, "2030-01-01T00:00:00").await?;
    let r2 = station(&peer, "Repo Radio 2", true, "2030-01-02T00:00:00").await?;
    let r3 = station(&outsider, "Repo Radio 3", true, "2030-01-03T00:00:00").await?;
    let r4 = station(&peer, "Repo Radio 4", false, "2030-01-04T00:00:00").await?;
    create!(Favorite::factory() {
        user_id: owner.id,
        favoriteable_id: r2.id.to_string(),
        favoriteable_type: FavoriteableType::RadioStation,
    })
    .await?;

    for (scan, path, kind, created) in [
        ("scan-old", "/old/a.mp3", ScanResultType::Success, "2026-10-01T00:00:00"),
        ("scan-old", "/old/b.mp3", ScanResultType::Skipped, "2026-10-01T00:00:00"),
        ("scan-new", "/new/a.mp3", ScanResultType::Success, "2026-11-30T00:00:00"),
        ("scan-new", "/new/b.mp3", ScanResultType::Error, "2026-11-30T00:00:00"),
        ("scan-new", "/new/c.mp3", ScanResultType::Skipped, "2026-11-30T00:00:00"),
    ] {
        create!(ScannedFile {
            scan_id: scan,
            path: path,
            path_hash: app::helpers::simple_hash(Some(path)),
            kind: kind,
            created: at(created),
            ..
        })
        .await?;
    }

    let mut uploads = Vec::new();
    for (user, song, location, created) in [
        (&owner, Some(&alpha), "s3://repositories/1.mp3", days_ago(30)),
        (&owner, None, "s3://repositories/2.mp3", now()),
        (&peer, Some(&charlie), "s3://repositories/3.mp3", days_ago(10)),
    ] {
        let upload = create!(DuplicateUpload::factory() {
            user_id: user.id,
            existing_song_id: song.map(|song| song.id.clone()),
            location: location,
            created: created,
        })
        .await?;
        uploads.push(upload.id.to_string());
    }
    for song in [&alpha, &bravo, &charlie] {
        create!(Transcode::factory() { song: song }).await?;
    }
    let mut themes = Vec::new();
    for (user, created) in [
        (&owner, "2030-01-01T00:00:00"),
        (&owner, "2030-01-02T00:00:00"),
        (&peer, "2030-01-03T00:00:00"),
    ] {
        themes.push(
            create!(Theme::factory() { user_id: user.id, created: at(created) })
                .await?
                .id,
        );
    }

    // Enough of the owner's albums and artists for a second page of 60.
    for index in 0..61 {
        let artist =
            create!(Artist::factory() { user_id: owner.id, raw_name: format!("Repo Filler Artist {index:02}"), created: at(&format!("2029-01-01T{:02}:{:02}:00", index / 60, index % 60)) })
                .await?;
        create!(Album::factory() {
            user_id: owner.id,
            artist: &artist,
            raw_name: format!("Repo Filler {index:02}"),
            year: 1900,
        })
        .await?;
    }
    for (song, folder) in [
        (&alpha, &rock_folder),
        (&bravo, &floyd),
        (&charlie, &jazz_folder),
        (&echo, &owner_uploads),
        (&delta, &peer_uploads),
    ] {
        db::table("songs")
            .filter(db::col("id").eq(song.id.to_string()))
            .update(db::values! { folder_id: folder.id.to_string() })
            .await?;
    }

    let owner = User::find_or_fail(owner.id).await?;
    let id = |value: &dyn ToString| value.to_string();

    Ok(json!({
        "users": {
            "owner": owner.id, "peer": peer.id, "loner": loner.id, "outsider": outsider.id,
        },
        "emails": {
            "owner": owner.email, "peer": peer.email, "loner": loner.email, "outsider": outsider.email,
        },
        "owner_public_id": owner.public_id,
        "organizations": { "default": organization, "elsewhere": elsewhere.id },
        "artists": { "a": id(&artist_a.id), "p": id(&artist_p.id), "x": id(&artist_x.id) },
        "albums": { "a1": id(&a1.id), "a2": id(&a2.id), "p1": id(&p1.id), "hits": id(&hits.id), "x1": id(&x1.id) },
        "songs": {
            "alpha": id(&alpha.id), "bravo": id(&bravo.id), "charlie": id(&charlie.id), "delta": id(&delta.id),
            "echo": id(&echo.id), "foxtrot": id(&foxtrot.id), "golf": id(&golf.id),
        },
        "genres": { "rock": rock.id, "jazz": jazz.id },
        "folders": {
            "music": id(&music.id), "rock": id(&rock_folder.id), "floyd": id(&floyd.id), "jazz": id(&jazz_folder.id),
            "owner_uploads": id(&owner_uploads.id), "owner_uploads_path": owner_uploads.path,
            "peer_uploads": id(&peer_uploads.id), "peer_uploads_path": peer_uploads.path,
        },
        "playlists": { "mix": id(&mix.id), "solo": id(&solo.id) },
        "podcasts": { "one": id(&pod_one.id), "two": id(&pod_two.id), "one_url": pod_one.url },
        "stations": { "r1": id(&r1.id), "r2": id(&r2.id), "r3": id(&r3.id), "r4": id(&r4.id) },
        "uploads": uploads,
        "themes": themes,
    }))
}

fn s(value: &Value) -> &str {
    value.as_str().expect("a string")
}

fn strings(values: &[&Value]) -> Vec<String> {
    values.iter().map(|value| s(value).to_owned()).collect()
}

/// `null` for a failed lookup, as `legacy.php` prints for a `ModelNotFoundException`.
fn or_null<T>(result: laravel::Result<T>, map: impl FnOnce(T) -> Value) -> laravel::Result<Value> {
    match result {
        Ok(value) => Ok(map(value)),
        Err(error) if error.downcast_ref::<db::RecordNotFound>().is_some() => Ok(Value::Null),
        Err(error) => Err(error),
    }
}

async fn collect_ids<T>(
    stream: laravel::stream::BoxStream<'static, laravel::Result<T>>,
    id: impl Fn(&T) -> String,
) -> laravel::Result<Vec<String>> {
    let rows: Vec<T> = stream.try_collect().await?;
    Ok(sorted(rows.iter().map(id).collect()))
}

/// What every function returns that needs no viewer.
async fn global_view(seed: &Value) -> laravel::Result<Value> {
    let user = |name: &str| seed["users"][name].as_i64().unwrap();
    let owner = User::find_or_fail(user("owner")).await?;
    let fixture_admin = repos::users::get_or_create_first_admin().await?;
    let songs = &seed["songs"];
    let folders = &seed["folders"];
    let music = Folder::find_or_fail(UuidKey::new(s(&folders["music"]))).await?;
    let floyd = Folder::find_or_fail(UuidKey::new(s(&folders["floyd"]))).await?;
    let mix = Playlist::find_or_fail(UuidKey::new(s(&seed["playlists"]["mix"]))).await?;
    let rock = Genre::find_or_fail(seed["genres"]["rock"].as_i64().unwrap()).await?;
    let email = |user: Option<User>| json!(user.map(|user| user.email));
    let folder_ids = |folders: Vec<Folder>| json!(sorted(ids!(folders)));

    let mut settings = repos::settings::get_install_wide_as_key_value_array().await?;
    settings.sort_keys();
    let mut plays = serde_json::Map::new();
    for name in ["owner", "peer"] {
        let id = user(name);
        let since = Some(at("2026-11-01T00:00:00"));
        let summary = |summary: plays::ListeningSummary| {
            json!([
                summary.plays,
                summary.listening_time,
                summary.song_count,
                summary.artist_count
            ])
        };
        let top_artists = plays::get_top_artist_ids(id, None).await?;
        let artist_ids: Vec<String> = top_artists.keys().cloned().collect();
        let mut played_hours = plays::get_played_hours(id).await?;
        played_hours.sort();
        plays.insert(name.to_owned(), json!({
            "summary": summary(plays::get_summary(id, None, None).await?),
            "summary_between": summary(plays::get_summary(id, since, Some(at("2026-11-03T00:00:00"))).await?),
            "top_songs": plays::get_top_song_ids(id, None).await?.into_iter().collect::<Vec<_>>(),
            "top_songs_since": plays::get_top_song_ids(id, since).await?.into_iter().collect::<Vec<_>>(),
            "top_artists": top_artists.into_iter().collect::<Vec<_>>(),
            "top_albums": plays::get_top_album_ids(id, None).await?.into_iter().collect::<Vec<_>>(),
            "covers": plays::get_most_listened_album_covers(id, None, &artist_ids).await?.into_iter().collect::<Vec<_>>(),
            "top_genres": plays::get_top_genres(id, None).await?.into_iter()
                .map(|genre| json!([genre.id, genre.name, genre.listening_time])).collect::<Vec<_>>(),
            "hourly": plays::get_hourly_listening(id, None).await?.into_iter()
                .map(|(hour, listening)| json!([hour, listening.plays, listening.listening_time])).collect::<Vec<_>>(),
            "hourly_since": plays::get_hourly_listening(id, since).await?.into_iter()
                .map(|(hour, listening)| json!([hour, listening.plays, listening.listening_time])).collect::<Vec<_>>(),
            "played_hours": played_hours,
            "songs_first_played": plays::count_songs_first_played_since(id, at("2026-11-01T00:00:00")).await?,
            "artists_first_played": plays::count_artists_first_played_since(id, at("2026-11-01T00:00:00")).await?,
        }));
    }

    let uploads = duplicate_uploads::get_all_for_user(owner.id).await?;
    let mut uploads: Vec<Value> = uploads
        .iter()
        .map(|upload| {
            json!([
                upload.id.to_string(),
                upload.existing_song.as_ref().map(|song| song.id.to_string())
            ])
        })
        .collect();
    uploads.sort_by_key(ToString::to_string);

    let positions: std::collections::BTreeMap<String, i64> = playlists::get_playable_positions_in_playlist(
        &mix,
        &strings(&[&songs["alpha"], &songs["bravo"], &songs["charlie"]]),
    )
    .await?
    .into_iter()
    .collect();

    Ok(json!({
        "settings": settings,
        "organizations": [organizations::get_default().await?.id, organizations::get_requested_organization().await?.id],
        "playlist_folders": sorted(ids!(playlist_folders::get_all_owned_by(owner.id).await?)),
        "transcodes": sorted(ids!(transcodes::find_by_song_ids(&strings(&[&songs["alpha"], &songs["bravo"]])).await?)),
        "themes": themes::get_all_by_user(owner.id).await?.into_iter().map(|theme| theme.id).collect::<Vec<_>>(),
        "theme_of_owner": themes::find_user_theme_by_id(s(&seed["themes"][0]), owner.id).await?.map(|theme| theme.id),
        "theme_of_other": themes::find_user_theme_by_id(s(&seed["themes"][2]), owner.id).await?.map(|theme| theme.id),
        "duplicate_uploads": uploads,
        "upload_exists": [
            duplicate_uploads::exists_at_location("s3://repositories/2.mp3").await?,
            duplicate_uploads::exists_at_location("s3://repositories/9.mp3").await?,
        ],
        "stale_uploads": sorted(ids!(duplicate_uploads::get_stale_uploads(7).await?)),
        "scanned": collect_ids(scanned_files::lazy_get_by_scan_id("scan-new", None), |file| file.path.clone()).await?,
        "scanned_errors": collect_ids(scanned_files::lazy_get_by_scan_id("scan-new", Some(ScanResultType::Error)), |file| file.path.clone()).await?,
        "unskipped": collect_ids(scanned_files::lazy_get_unskipped_paths_by_scan_id("scan-new"), Clone::clone).await?,
        "inactive_scans": sorted(scanned_files::get_ids_of_scans_inactive_since(at("2026-11-15T00:00:00")).await?),
        "first_admin": fixture_admin.email,
        "oldest_admin_other_than_owner": email(users::find_oldest_admin_other_than(&owner).await?),
        "oldest_admin_other_than_first": email(users::find_oldest_admin_other_than(&fixture_admin).await?),
        "by_email": email(users::find_one_by_email(&owner.email).await?),
        "by_email_elsewhere": email(users::find_one_by_email_in_organization(&owner.email, s(&seed["organizations"]["elsewhere"])).await?),
        "by_email_in_organization": email(users::find_one_by_email_in_organization(&owner.email, &owner.organization_id).await?),
        "in_organization": sorted(users::get_all_in_organization(&owner.organization_id).await?.into_iter().map(|user| user.email).collect()),
        "by_subsonic_hash": email(users::find_one_by_subsonic_api_key_hash("repositories-hash").await?),
        "by_sso": email(users::find_one_by_sso("Google", "g-1", "nobody@repositories.test").await?),
        "by_sso_email": email(users::find_one_by_sso("Google", "g-2", s(&seed["emails"]["peer"])).await?),
        "locked": users::get_one_locked_for_update(owner.id).await?.email,
        "by_public_id": users::get_one_by_public_id(owner.public_id.as_deref().unwrap()).await?.email,
        "root_folders": folder_ids(folders::get_subfolders(None, owner.id).await?),
        "subfolders": ids!(folders::get_subfolders(Some(&music), owner.id).await?),
        "folder_by_path": folders::find_by_path(Some("/repo-music/rock/")).await?.map(|folder| folder.id.to_string()),
        "folder_by_public_id": folders::find_one_by_public_id(Some(s(&folders["jazz"]))).await?.map(|folder| folder.id.to_string()),
        "ancestors": ids!(folders::get_ancestors(&floyd).await?),
        "descendants": sorted(folders::get_ids_including_descendants(&[s(&folders["music"]).to_owned()]).await?),
        "folders_by_paths": folder_ids(folders::get_by_paths(&strings(&[&folders["owner_uploads_path"], &folders["peer_uploads_path"]]).into_iter().chain(["repo-music/jazz".to_owned()]).collect::<Vec<_>>(), owner.id).await?),
        "folders_by_ids": folder_ids(folders::get_by_public_ids(&strings(&[&folders["owner_uploads"], &folders["peer_uploads"], &folders["rock"]]), owner.id).await?),
        "genre_by_name": genres::search_by_name("po Ja").await?.map(|genre| genre.public_id),
        "plays": plays,
        "positions": positions,
        "podcast_by_url": podcasts::find_one_by_url(s(&seed["podcasts"]["one_url"])).await?.map(|podcast| podcast.id.to_string()),
        "album_by_name": albums::find_one_by_artist_and_name_ignoring_case(s(&seed["artists"]["a"]), "repo album a1", None).await?.map(|album| album.id.to_string()),
        "album_by_name_excluded": albums::find_one_by_artist_and_name_ignoring_case(s(&seed["artists"]["a"]), "REPO ALBUM A1", Some(s(&seed["albums"]["a1"]))).await?.map(|album| album.id.to_string()),
        "albums_incomplete": collect_ids(albums::lazy_get_with_incomplete_mbids(), |album| album.id.to_string()).await?,
        "albums_incomplete_count": albums::count_with_incomplete_mbids().await?,
        "albums_without_small_cover": collect_ids(albums::lazy_get_without_small_cover(), |album| album.id.to_string()).await?,
        "albums_without_small_cover_count": albums::count_without_small_cover().await?,
        "albums_used_by_others": sorted(ids!(albums::get_owned_by_user_but_used_by_others(owner.id).await?)),
        "artist_by_name": artists::find_one_by_name_ignoring_case("repo artist a", Some(owner.id), s(&seed["artists"]["p"])).await?.map(|artist| artist.id.to_string()),
        "artist_by_name_excluded": artists::find_one_by_name_ignoring_case("repo artist a", None, s(&seed["artists"]["a"])).await?.map(|artist| artist.id.to_string()),
        "artists_used_by_others": sorted(ids!(artists::get_owned_by_user_but_used_by_others(owner.id).await?)),
        "artists_used_by_others_of_peer": sorted(ids!(artists::get_owned_by_user_but_used_by_others(user("peer")).await?)),
        "artists_without_mbid": collect_ids(artists::lazy_get_without_mbid(), |artist| artist.id.to_string()).await?,
        "artists_without_mbid_count": artists::count_without_mbid().await?,
        "rock_genre_id": rock.public_id,
    }))
}

fn or_error(result: laravel::Result<Value>) -> Value {
    result.unwrap_or_else(|_| json!("error"))
}

fn page_json<T: std::ops::Deref<Target = M>, M: HasKey>(page: pagination::Page<T>) -> Value {
    match page {
        pagination::Page::Offset(page) => {
            json!({"ids": page.items.iter().map(|row| row.key()).collect::<Vec<_>>(), "page": page.current_page, "has_more": page.has_more})
        }
        pagination::Page::Cursor(page) => json!({
            "ids": page.items.iter().map(|row| row.key()).collect::<Vec<_>>(),
            "next": page.next_cursor(),
            "prev": page.prev_cursor(),
        }),
    }
}

trait HasKey {
    fn key(&self) -> String;
}

impl HasKey for Album {
    fn key(&self) -> String {
        self.id.to_string()
    }
}

impl HasKey for Artist {
    fn key(&self) -> String {
        self.id.to_string()
    }
}

fn cursor_of(page: &Value, which: &str) -> pagination::Strategy {
    pagination::Strategy::Cursor(page[which].as_str().map(str::to_owned))
}

/// Offset pages 1 and 2, then cursor pages: the first, the next, and back.
async fn pages<T: std::ops::Deref<Target = M>, M: HasKey>(
    paginate: impl AsyncFn(pagination::Strategy) -> laravel::Result<pagination::Page<T>>,
) -> laravel::Result<Value> {
    let mut offset = Vec::new();
    for page in [1, 2] {
        offset.push(page_json(paginate(pagination::Strategy::Offset { page }).await?));
    }
    let first = page_json(paginate(pagination::Strategy::Cursor(None)).await?);
    let second = page_json(paginate(cursor_of(&first, "next")).await?);
    let back = page_json(paginate(cursor_of(&second, "prev")).await?);

    Ok(json!({"offset": offset, "cursor": [first, second, back]}))
}

/// What every function that takes a viewer returns for one user in one edition.
async fn viewer_view(seed: &Value, viewer: &Viewer) -> laravel::Result<Value> {
    let albums_of = |name: &str| s(&seed["albums"][name]).to_owned();
    let artist_of = |name: &str| s(&seed["artists"][name]).to_owned();
    let station_of = |name: &str| s(&seed["stations"][name]).to_owned();
    let podcast_of = |name: &str| s(&seed["podcasts"][name]).to_owned();
    let rock = Genre::find_or_fail(seed["genres"]["rock"].as_i64().unwrap()).await?;
    let summary =
        |summary: genres::GenreSummary| json!([summary.public_id, summary.name, summary.song_count, summary.length]);

    let mut paged = serde_json::Map::new();
    for (column, direction) in [
        ("name", "asc"),
        ("year", "desc"),
        ("artist_name", "asc"),
        ("favorite", "desc"),
        ("length", "asc"),
        ("rating", "desc"),
    ] {
        let value = pages(async |strategy| albums::paginate(column, direction, &strategy, false, viewer).await).await;
        paged.insert(format!("albums/{column}/{direction}"), or_error(value));
    }
    paged.insert(
        "albums/favorites".into(),
        or_error(pages(async |strategy| albums::paginate("name", "asc", &strategy, true, viewer).await).await),
    );
    for (column, direction) in [
        ("name", "asc"),
        ("created_at", "desc"),
        ("favorite", "desc"),
        ("rating", "desc"),
    ] {
        let value = pages(async |strategy| artists::paginate(column, direction, &strategy, false, viewer).await).await;
        paged.insert(format!("artists/{column}/{direction}"), or_error(value));
    }
    let folders = &seed["folders"];
    let under = async |paths: &[Option<&str>], random: bool| -> laravel::Result<Vec<String>> {
        Ok(ids!(songs::get_under_paths(paths, 500, random, viewer).await?))
    };

    Ok(json!({
        "paginated": paged,
        "under_rock": under(&[Some("/repo-music/rock/")], false).await?,
        "under_root": under(&[Some("repo-music"), None], false).await?,
        "under_uploads": under(&[Some(s(&folders["owner_uploads_path"])), Some(s(&folders["peer_uploads_path"])), Some("repo-music/jazz")], false).await?,
        "under_random": sorted(under(&[Some("repo-music")], true).await?),
        "under_nothing": under(&[], false).await?,
        "genre_summaries": genres::get_all_summaries(viewer).await?.into_iter().map(summary).collect::<Vec<_>>(),
        "genre_album_counts": genres::get_album_counts_by_genre(viewer).await?,
        "rock_summary": summary(genres::get_summary_for_genre(&rock, viewer).await?),
        "no_genre_summary": summary(genres::get_summary_for_no_genre(viewer).await?),
        "playlists": sorted(ids!(playlists::get_all_accessible_by_user(viewer).await?)),
        "playlist_by_name": playlists::search_accessible_by_name("po Mi", viewer).await?.map(|playlist| playlist.id.to_string()),
        "podcast": or_null(podcasts::get_one(&podcast_of("two"), viewer).await, |podcast| json!([podcast.id.to_string(), podcast.favorite, podcast.subscription.is_some()]))?,
        "podcasts_subscribed": sorted(ids!(podcasts::get_all_subscribed_by_user(false, viewer).await?)),
        "podcasts_favorite": sorted(ids!(podcasts::get_all_subscribed_by_user(true, viewer).await?)),
        "podcasts_count": podcasts::count_subscribed_by_user(viewer).await?,
        "podcasts_recent": ids!(podcasts::get_recently_subscribed_by_user(1, viewer).await?),
        "podcasts_many": ids!(podcasts::get_many(&[podcast_of("two"), podcast_of("one")], true, viewer).await?),
        "stations_many": ids!(radio_stations::get_many(&[station_of("r4"), station_of("r3"), station_of("r2"), station_of("r1")], true, viewer).await?),
        "stations": sorted(ids!(radio_stations::get_all_for_user(viewer).await?)),
        "stations_count": radio_stations::count_accessible_by_user(viewer).await?,
        "stations_recent": ids!(radio_stations::get_recently_added_for_user(2, viewer).await?),
        "station": or_null(radio_stations::find_one_with_user_context(&station_of("r2"), viewer, true).await, |station| json!([station.id.to_string(), station.favorite]))?,
        "album_accessible": albums::is_accessible_by_user(&albums_of("p1"), viewer).await?,
        "albums_accessible_count": albums::count_accessible_by_user(viewer).await?,
        "album": or_null(albums::get_one(&albums_of("p1"), viewer).await, |album| json!([album.id.to_string(), album.favorite, album.rating, album.length]))?,
        "album_found": albums::find_one(&albums_of("a1"), viewer).await?.map(|album| album.id.to_string()),
        "albums_recent": ids!(albums::get_recently_added(3, 1, viewer).await?),
        "albums_most_played": ids!(albums::get_most_played(6, 0, viewer).await?),
        "albums_recently_played": ids!(albums::get_recently_played(6, 0, viewer).await?),
        "albums_by_years": ids!(albums::get_by_year_range(2005, 1999, 4, 0, viewer).await?),
        "albums_by_genre": ids!(albums::get_by_genre("Repo Rock", 10, 0, viewer).await?),
        "albums_highest_rated": ids!(albums::get_highest_rated(10, 0, viewer).await?),
        "albums_many": ids!(albums::get_many(&[albums_of("x1"), albums_of("hits"), albums_of("a1"), albums_of("p1")], true, viewer).await?),
        "albums_by_artist": ids!(albums::get_by_artist(&artist_of("a"), viewer).await?),
        "albums_favorite": ids!(albums::get_favorites(None, 0, viewer).await?),
        "albums_favorite_page": ids!(albums::get_favorites(Some(1), 1, viewer).await?),
        "albums_random": sorted(ids!(albums::get_random(500, viewer).await?)),
        "albums_ordered": ids!(albums::get_ordered("year", "desc", 4, 1, viewer).await?),
        "artist_accessible": artists::is_accessible_by_user(&artist_of("p"), viewer).await?,
        "artists_accessible_count": artists::count_accessible_by_user(viewer).await?,
        "artist": or_null(artists::get_one(&artist_of("a"), viewer).await, |artist| json!([artist.id.to_string(), artist.favorite, artist.album_cover]))?,
        "artist_found": artists::find_one(&artist_of("p"), viewer).await?.map(|artist| artist.id.to_string()),
        "artists_recent": ids!(artists::get_recently_added(3, viewer).await?),
        "artists_most_played": ids!(artists::get_most_played(6, viewer).await?),
        "artists_random": sorted(ids!(artists::get_random(500, viewer).await?)),
        "artists_many": ids!(artists::get_many(&[artist_of("x"), artist_of("p"), artist_of("a")], true, viewer).await?),
        "artists_favorite": ids!(artists::get_favorites(None, 0, viewer).await?),
        "artists_all": artists::get_all(viewer).await?.iter()
            .map(|artist| json!([artist.id.to_string(), artist.has_album_cover, artist.albums_count])).collect::<Vec<_>>(),
        "artists_ordered": ids!(artists::get_ordered("name", "desc", 3, 1, viewer).await?),
    }))
}

async fn views(seed: &Value) -> laravel::Result<Value> {
    let mut views = serde_json::Map::new();
    views.insert("global".into(), global_view(seed).await?);
    for name in ["owner", "peer", "loner", "outsider"] {
        let user = User::find_or_fail(seed["users"][name].as_i64().unwrap()).await?;
        for edition in [Edition::Plus, Edition::Community] {
            let key = format!("{name}/{}", if edition.is_plus() { "plus" } else { "community" });
            views.insert(key, viewer_view(seed, &Viewer::new(&user, edition).await?).await?);
        }
    }

    Ok(Value::Object(views))
}

fn legacy_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/repositories/legacy.php")
}

/// The acceptance check: every function here and its PHP method, on one database (the PHP
/// fixture dump plus the seed), return the same rows in the same order.
#[laravel::test]
async fn php_and_rust_repositories_return_the_same_results(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_repositories_compare") else {
        return Ok(());
    };

    let (seed, rust) = shared
        .app()
        .scope(async || {
            let seed = seed().await?;
            let views = views(&seed).await?;
            Ok::<_, laravel::Error>((seed, views))
        })
        .await?;
    let output = shared.php(&legacy_script(), &[], &seed.to_string());
    let php: Value = serde_json::from_str(&output).unwrap_or_else(|_| panic!("legacy.php printed JSON: {output}"));

    let mut differences = Vec::new();
    for (view, rust_view) in rust.as_object().unwrap() {
        for (key, rust_value) in rust_view.as_object().unwrap() {
            let php_value = &php[view][key];
            if rust_value != php_value {
                differences.push(format!("{view} {key}:\n  Rust {rust_value}\n  PHP  {php_value}"));
            }
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));

    // Every paginated sort answers, and the owner's albums and artists reach a second page.
    for (view, value) in rust.as_object().unwrap() {
        for (key, pages) in value.get("paginated").and_then(Value::as_object).into_iter().flatten() {
            assert_ne!(pages, &json!("error"), "{view} {key}");
        }
    }
    for key in [
        "albums/name/asc",
        "albums/year/desc",
        "albums/length/asc",
        "artists/rating/desc",
    ] {
        let pages = &rust["owner/plus"]["paginated"][key];
        assert!(pages["cursor"][0]["next"].is_string(), "{key}");
        assert_eq!(pages["cursor"][2], pages["cursor"][0], "{key}: back to the first page");
        assert_eq!(pages["offset"][0]["has_more"], json!(true), "{key}");
    }

    // The seed reaches every list: none of these is empty for the owner.
    for key in [
        "albums_random",
        "artists_all",
        "genre_summaries",
        "playlists",
        "stations",
        "podcasts_subscribed",
    ] {
        assert!(!rust["owner/plus"][key].as_array().unwrap().is_empty(), "{key}");
    }

    Ok(())
}
