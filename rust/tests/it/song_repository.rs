//! SongRepository (app/Repositories/SongRepository.php). Ports
//! tests/Unit/Repositories/SongRepositoryTest.php, tests/Integration/Repositories/SongRepositoryTest.php
//! and its KoelPlus variant, except the cases of the smart playlist rule engine (#153). Then,
//! where PHP is present, calls every public method in PHP and Rust on
//! one database and compares the ids, their order and the cursors.

use std::collections::BTreeSet;
use std::path::PathBuf;

use app::enums::{Edition, PlayableType};
use app::helpers::{TestableIdentifier, Ulid};
use app::models::*;
use app::queries::Viewer;
use app::repositories::pagination::{CursorPage, Page, Strategy};
use app::repositories::songs::{self, InPlaylist, SongRow};
use app::testing::SharedDatabase;
use laravel::db;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::civil::DateTime;
use serde_json::{Map, Value, json};

async fn plus(user: &User) -> laravel::Result<Viewer> {
    Viewer::new(user, Edition::Plus).await
}

async fn community(user: &User) -> laravel::Result<Viewer> {
    Viewer::new(user, Edition::Community).await
}

fn ids(rows: &[SongRow]) -> Vec<String> {
    rows.iter().map(|row| row.id.to_string()).collect()
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

fn model_ids(songs: &[Song]) -> Vec<String> {
    sorted(songs.iter().map(|song| song.id.to_string()).collect())
}

async fn hide(user: &User, songs: &[Song]) -> laravel::Result<()> {
    for song in songs {
        create!(HiddenSong {
            user_id: user.id,
            song_id: &song.id
        })
        .await?;
    }
    Ok(())
}

async fn own_songs(user: &User, count: usize, public: bool) -> laravel::Result<Vec<Song>> {
    let mut songs = Vec::new();
    for _ in 0..count {
        songs.push(
            create!(Song::factory() {
                owner_id: user.id,
                is_public: public,
            })
            .await?,
        );
    }
    Ok(songs)
}

#[laravel::test]
async fn find_by_any_hash_finds_the_owners_song_only(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let other = User::factory().create().await?;
    let song = create!(Song::factory() {
        hash: "abc123",
        owner_id: user.id
    })
    .await?;

    let found = songs::find_by_any_hash(&["xyz789", "abc123"], user.id).await?;
    assert_eq!(found.map(|song| song.id), Some(song.id));
    assert!(songs::find_by_any_hash(&["deadbeef"], user.id).await?.is_none());
    assert!(songs::find_by_any_hash(&["abc123"], other.id).await?.is_none());

    Ok(())
}

#[laravel::test]
async fn finds_by_path_and_reads_the_mtime(_app: Application) -> laravel::Result<()> {
    let song = create!(Song::factory() {
        path: "foo",
        mtime: 1_700_000_000_i64
    })
    .await?;
    create!(Song::factory() { path: "bar" }).await?;
    create!(Song::factory() { path: "baz" }).await?;

    assert_eq!(
        songs::find_one_by_path("foo").await?.map(|song| song.id),
        Some(song.id.clone())
    );
    assert_eq!(songs::find_mtime_by_path("foo").await?, Some(1_700_000_000));
    assert_eq!(songs::find_mtime_by_path("qux").await?, None);
    assert_eq!(
        model_ids(&songs::get_many_by_paths(&["foo", "bar", "qux"]).await?).len(),
        2
    );

    Ok(())
}

#[laravel::test]
async fn gets_one_accessible_song_without_relations(_app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let other = User::factory().create().await?;
    let song = create!(Song::factory().private() { owner_id: owner.id }).await?;

    let found = songs::get_one_accessible_without_relations(&song.id.to_string(), &plus(&owner).await?).await?;
    assert_eq!(found.id, song.id);
    assert!(!found.album.is_loaded());

    let refused = songs::get_one_accessible_without_relations(&song.id.to_string(), &plus(&other).await?).await;
    assert!(refused.is_err_and(|error| error.is::<laravel::model::ModelNotFound>()));

    Ok(())
}

#[laravel::test]
async fn get_by_genre_randomly_picks_distinct_songs_of_the_genre(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let viewer = community(&user).await?;
    let rock = Genre::factory().create().await?;
    let jazz = Genre::factory().create().await?;
    let mut rock_songs = Vec::new();
    for _ in 0..5 {
        let song = Song::factory().create().await?;
        song.genres().attach(&[rock.id]).await?;
        rock_songs.push(song.id.to_string());
        let other = Song::factory().create().await?;
        other.genres().attach(&[jazz.id]).await?;
    }
    let genreless = own_songs(&user, 5, true).await?;

    let picked = ids(&songs::get_by_genre(Some(rock.id), 3, true, &viewer, 0).await?);
    assert_eq!(picked.iter().collect::<BTreeSet<_>>().len(), 3);
    assert!(picked.iter().all(|id| rock_songs.contains(id)));

    // Without a genre: the songs that have none, up to the limit or all of them.
    let picked = ids(&songs::get_by_genre(None, 3, true, &viewer, 0).await?);
    assert_eq!(picked.iter().collect::<BTreeSet<_>>().len(), 3);
    assert!(picked.iter().all(|id| model_ids(&genreless).contains(id)));
    assert_eq!(
        sorted(ids(&songs::get_by_genre(None, 10, true, &viewer, 0).await?)),
        model_ids(&genreless)
    );

    Ok(())
}

#[laravel::test]
async fn get_by_genre_lists_songs_without_genre_by_title(_app: Application) -> laravel::Result<()> {
    let rock = Genre::factory().create().await?;
    for _ in 0..2 {
        Song::factory().create().await?.genres().attach(&[rock.id]).await?;
    }
    let bravo = create!(Song::factory() { raw_title: "Bravo" }).await?;
    let alpha = create!(Song::factory() { raw_title: "Alpha" }).await?;
    let user = User::factory().create().await?;

    let rows = songs::get_by_genre(None, 10, false, &community(&user).await?, 0).await?;
    assert_eq!(ids(&rows), [alpha.id.to_string(), bravo.id.to_string()]);

    Ok(())
}

#[laravel::test]
async fn paginate_by_genre_walks_songs_without_genre_by_cursor(_app: Application) -> laravel::Result<()> {
    let rock = Genre::factory().create().await?;
    for _ in 0..2 {
        Song::factory().create().await?.genres().attach(&[rock.id]).await?;
    }
    let mut expected = Vec::new();
    for index in 0..51 {
        let song = create!(Song::factory() { raw_title: format!("Song {index:02}") }).await?;
        expected.push(song.id.to_string());
    }
    let viewer = community(&User::factory().create().await?).await?;

    let Page::Cursor(first) =
        songs::paginate_by_genre(None, &["title"], "asc", &Strategy::Cursor(None), &viewer).await?
    else {
        panic!("a cursor page");
    };
    let Page::Cursor(second) =
        songs::paginate_by_genre(None, &["title"], "asc", &Strategy::Cursor(first.next_cursor()), &viewer).await?
    else {
        panic!("a cursor page");
    };

    let walked: Vec<String> = ids(&first.items).into_iter().chain(ids(&second.items)).collect();
    assert_eq!(walked, expected);
    assert!(second.next_cursor().is_none());

    Ok(())
}

/// The KoelPlus variant: random picks, recent and least played lists and similar songs keep to the
/// songs the user may play.
#[laravel::test]
async fn lists_keep_to_accessible_songs_in_plus(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let viewer = plus(&user).await?;
    let artist = Artist::factory().create().await?;
    let rock = Genre::factory().create().await?;
    let own = own_songs(&user, 3, false).await?;
    for song in &own {
        song.genres().attach(&[rock.id]).await?;
    }
    let stranger = User::factory().create().await?;
    for song in own_songs(&stranger, 10, false).await? {
        song.genres().attach(&[rock.id]).await?;
    }

    assert_eq!(sorted(ids(&songs::get_random(3, &viewer).await?)), model_ids(&own));
    assert_eq!(
        sorted(ids(&songs::get_by_genre(Some(rock.id), 3, true, &viewer, 0).await?)),
        model_ids(&own)
    );

    // Without a genre, at the limit and above it (the fallback query).
    let loner = User::factory().create().await?;
    let loner_viewer = plus(&loner).await?;
    let genreless = own_songs(&loner, 3, false).await?;
    for limit in [3, 10] {
        assert_eq!(
            sorted(ids(&songs::get_by_genre(None, limit, true, &loner_viewer, 0).await?)),
            model_ids(&genreless),
            "limit {limit}"
        );
    }

    let played = create!(Song::factory() {
        owner_id: user.id,
        artist: &artist,
        is_public: false
    })
    .await?;
    let mut similar = Vec::new();
    for _ in 0..3 {
        similar.push(
            create!(Song::factory() {
                owner_id: user.id,
                artist: &artist,
                is_public: false
            })
            .await?,
        );
    }
    for _ in 0..10 {
        create!(Song::factory() {
            owner_id: stranger.id,
            artist: &artist,
            is_public: false
        })
        .await?;
    }
    assert_eq!(
        sorted(ids(&songs::get_similar(&played, 3, &viewer).await?)),
        model_ids(&similar)
    );

    Ok(())
}

#[laravel::test]
async fn recently_added_and_least_played_keep_to_accessible_songs(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let viewer = plus(&user).await?;
    let today: DateTime = "2026-12-01T12:00:00".parse().unwrap();
    let at = |days: i64| today.saturating_sub(laravel::time::SignedDuration::from_hours(24 * days));
    let oldest = create!(Song::factory() { owner_id: user.id, is_public: false, created: at(3) }).await?;
    let newest = create!(Song::factory() { owner_id: user.id, is_public: false, created: at(1) }).await?;
    let middle = create!(Song::factory() { owner_id: user.id, is_public: false, created: at(2) }).await?;
    own_songs(&User::factory().create().await?, 3, false).await?;

    assert_eq!(
        ids(&songs::get_recently_added(3, &viewer).await?),
        [newest.id.to_string(), middle.id.to_string(), oldest.id.to_string()]
    );

    for (song, plays) in [(&oldest, 3_i64), (&newest, 1), (&middle, 2)] {
        create!(Interaction {
            user_id: user.id,
            song_id: &song.id,
            play_count: plays
        })
        .await?;
    }
    assert_eq!(
        ids(&songs::get_least_played(3, &viewer, Some(PlayableType::Song)).await?),
        [newest.id.to_string(), middle.id.to_string(), oldest.id.to_string()]
    );

    // Unplayed songs come before played ones.
    let unplayed = create!(Song::factory() { owner_id: user.id, is_public: false }).await?;
    assert_eq!(
        ids(&songs::get_least_played(2, &viewer, Some(PlayableType::Song)).await?),
        [unplayed.id.to_string(), newest.id.to_string()]
    );

    Ok(())
}

#[laravel::test]
async fn hidden_songs_are_left_out_except_on_their_album(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let viewer = plus(&user).await?;
    let artist = Artist::factory().create().await?;
    let rock = Genre::factory().create().await?;
    let visible = vec![
        create!(Song::factory() { owner_id: user.id, artist: &artist }).await?,
        create!(Song::factory() { owner_id: user.id, artist: &artist }).await?,
    ];
    let hidden = vec![
        create!(Song::factory() { owner_id: user.id, artist: &artist }).await?,
        create!(Song::factory() { owner_id: user.id, artist: &artist, album_id: visible[0].album_id.clone() }).await?,
    ];
    for song in visible.iter().chain(&hidden) {
        song.genres().attach(&[rock.id]).await?;
    }
    hide(&user, &hidden).await?;

    let visible_ids = model_ids(&visible);
    assert_eq!(sorted(ids(&songs::get_random(4, &viewer).await?)), visible_ids);
    assert_eq!(
        sorted(ids(
            &songs::get_random_in_genre_and_years(4, None, None, None, &viewer).await?
        )),
        visible_ids
    );
    assert_eq!(
        sorted(ids(&songs::get_by_genre(Some(rock.id), 4, true, &viewer, 0).await?)),
        visible_ids
    );
    assert_eq!(
        sorted(ids(&songs::get_for_queue(&["title"], "asc", 4, &viewer).await?)),
        visible_ids
    );
    // The one played song's similar songs: the other visible one.
    assert_eq!(
        ids(&songs::get_similar(&visible[0], 4, &viewer).await?),
        [visible[1].id.to_string()]
    );

    let album = songs::get_by_album(&visible[0].album_id.clone().unwrap().to_string(), &viewer).await?;
    let hidden_by_id: Vec<(String, bool)> = album.iter().map(|row| (row.id.to_string(), row.hidden)).collect();
    assert!(hidden_by_id.contains(&(visible[0].id.to_string(), false)));
    assert!(hidden_by_id.contains(&(hidden[1].id.to_string(), true)));

    // Genreless songs, with and without the fallback.
    let loner = User::factory().create().await?;
    let loner_viewer = plus(&loner).await?;
    let visible = own_songs(&loner, 2, true).await?;
    hide(&loner, &own_songs(&loner, 2, true).await?).await?;
    for limit in [2, 10] {
        assert_eq!(
            sorted(ids(&songs::get_by_genre(None, limit, true, &loner_viewer, 0).await?)),
            model_ids(&visible)
        );
    }

    Ok(())
}

/// The search engine's candidates are filtered for access before the limit applies, so other
/// users' private matches don't crowd out the user's own (the KoelPlus case). Ranking is the
/// database engine's, not TNTSearch's (#226).
#[laravel::test]
async fn search_finds_own_songs_behind_other_users_private_ones(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let own = create!(Song::factory() {
        owner_id: user.id,
        raw_title: "Love Me Tender"
    })
    .await?;
    let stranger = User::factory().create().await?;
    for _ in 0..5 {
        create!(Song::factory().private() {
            owner_id: stranger.id,
            raw_title: "Love Hurts"
        })
        .await?;
    }

    assert_eq!(
        ids(&songs::search("love", 5, &plus(&user).await?).await?),
        [own.id.to_string()]
    );
    // In the Community edition every song is visible, and the limit holds.
    assert_eq!(songs::search("love", 3, &community(&user).await?).await?.len(), 3);

    Ok(())
}

#[laravel::test]
async fn rows_come_with_the_default_relations(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner_id: user.id }).await?;

    let row = songs::get_one(&song.id.to_string(), &plus(&user).await?).await?;
    assert!(row.album.is_loaded() && row.artist.is_loaded() && row.genres.is_loaded() && row.owner.is_loaded());
    assert!(row.album.as_ref().is_some_and(|album| album.artist.is_loaded()));
    assert!(row.analysis.is_loaded());

    Ok(())
}

// The comparison with PHP.

fn legacy_script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/song_repository/legacy.php")
}

/// The sorts `paginate` is compared in, each in both directions. `disc` is refused on both sides.
const SORTS: [&[&str]; 15] = [
    &["title"],
    &["track"],
    &["length"],
    &["created_at"],
    &["disc"],
    &["year"],
    &["artist_name"],
    &["album_name"],
    &["podcast_title"],
    &["podcast_author"],
    &["genre"],
    &["rating"],
    &["favorite"],
    &["songs.title"],
    &["year", "title"],
];

/// Owner, peer (same organization) and outsider (another one) with 120 songs of every kind of
/// sort value: repeated, empty and non-ASCII titles, NULL years and tracks, two discs, three
/// albums, a genre, a folder, lyrics, favorites, ratings, plays and hidden songs, plus a playlist
/// two users added to and a podcast owner subscribes to.
async fn seed() -> laravel::Result<Value> {
    let organization = db::query!("SELECT id FROM organizations ORDER BY created_at, id")
        .scalar::<String>()
        .await?
        .expect("the seed rows have an organization");
    let elsewhere = create!(Organization {
        id: Ulid::generate(),
        name: "Elsewhere",
        slug: "elsewhere-songs"
    })
    .await?;
    let owner = User::factory().create().await?;
    let peer = User::factory().create().await?;
    let outsider = create!(User::factory() { organization_id: elsewhere.id.clone() }).await?;
    let users = [&owner, &peer, &outsider];

    let rock = Genre::factory().create().await?;
    let folder = Folder::factory().create().await?;
    let mut albums = Vec::new();
    for user in users {
        albums.push(create!(Album::factory() { user_id: user.id }).await?);
    }

    // After the fixture's songs, and one minute apart, so "recently added" has one order.
    let base: DateTime = "2030-01-01T12:00:00".parse().unwrap();
    let mut all = Vec::new();
    for index in 0..120_usize {
        let i = index as i64;
        let title = match index {
            5 => String::new(),
            6 => "Café/Ünï".into(),
            _ if index % 7 == 0 => "Same Title".into(),
            _ => format!("Song {:03}", (index * 37) % 120),
        };
        let song = create!(Song::factory() {
            album: &albums[index % 3],
            owner_id: users[index % 3].id,
            is_public: index % 4 != 0,
            raw_title: title,
            year: (index % 5 != 0).then_some(1985 + (i % 30) as i32),
            // Unique on each album and disc, so the lists PHP orders by track have one order.
            track: (index % 12 != 3).then_some((i / 6) as i32 + 1),
            disc: 1 + (i % 2) as i32,
            folder_id: (index < 110).then(|| folder.id.clone()),
            created: base.saturating_add(laravel::time::SignedDuration::from_mins(i)),
            raw_lyrics: if index % 9 == 0 { "a zebrafish swims" } else { "plain words" },
            track_label: [0, 6].contains(&index).then(|| format!("A{index}")),
            file_size: (index % 11 != 0).then_some(4_000_000 + i),
        })
        .await?;
        if index % 4 == 1 {
            song.genres().attach(&[rock.id]).await?;
        }
        all.push(song);
    }

    let podcast = Podcast::factory().create().await?;
    let mut episodes = Vec::new();
    for index in 0..3 {
        episodes.push(
            create!(Song::factory().as_episode() {
                podcast: &podcast,
                episode_guid: format!("guid-{index}"),
                created: base.saturating_add(laravel::time::SignedDuration::from_hours(index)),
            })
            .await?,
        );
    }
    create!(PodcastUser {
        user_id: owner.id,
        podcast: &podcast,
        state: JsonText(PodcastState::default()),
    })
    .await?;

    let favorited_at: DateTime = "2026-11-30T10:00:00".parse().unwrap();
    for (user, song, position) in [
        (&owner, &all[1], 3_i64),
        (&owner, &all[2], 1),
        (&owner, &all[8], 2),
        (&owner, &all[13], 0),
        (&owner, &episodes[0], 4),
        (&peer, &all[4], 0),
        (&outsider, &all[3], 0),
    ] {
        create!(Favorite {
            user_id: user.id,
            favoriteable_id: song.id.to_string(),
            favoriteable_type: FavoriteableType::Playable,
            position: position,
            created: favorited_at,
        })
        .await?;
    }
    for (user, song, rating) in [
        (&owner, &all[1], 5_i64),
        (&owner, &all[7], 3),
        (&owner, &all[12], 4),
        (&owner, &all[20], 1),
        (&peer, &all[2], 2),
        (&outsider, &all[3], 4),
    ] {
        create!(Rating {
            user_id: user.id,
            rateable_id: song.id.to_string(),
            rateable_type: RateableType::Playable,
            rating: rating,
        })
        .await?;
    }
    for (offset, (user, song, plays)) in [
        (&owner, &all[1], 5_i64),
        (&owner, &all[3], 2),
        (&owner, &all[7], 9),
        (&owner, &all[11], 1),
        (&owner, &all[14], 4),
        (&owner, &episodes[1], 3),
        (&peer, &all[2], 6),
        (&outsider, &all[3], 7),
    ]
    .into_iter()
    .enumerate()
    {
        create!(Interaction {
            user_id: user.id,
            song_id: &song.id,
            play_count: plays,
            last_played_at: base.saturating_add(laravel::time::SignedDuration::from_hours(offset as i64)),
        })
        .await?;
    }
    for (offset, (user, song)) in [(&owner, &all[4]), (&owner, &all[16]), (&peer, &all[5])]
        .into_iter()
        .enumerate()
    {
        create!(HiddenSong {
            user_id: user.id,
            song_id: &song.id,
            created: base.saturating_add(laravel::time::SignedDuration::from_hours(offset as i64)),
        })
        .await?;
    }

    let playlist = Playlist::factory().owned_by(&owner).create().await?;
    for (position, (user, song)) in [(&owner, &all[1]), (&peer, &all[2]), (&owner, &all[5]), (&peer, &all[9])]
        .into_iter()
        .enumerate()
    {
        create!(PlaylistSong {
            playlist_id: &playlist.id,
            song_id: &song.id,
            user_id: user.id,
            position: position as i64,
            created: base.saturating_add(laravel::time::SignedDuration::from_mins(position as i64)),
        })
        .await?;
    }

    let many: Vec<String> = [&all[2], &all[0], &all[4], &all[3], &episodes[0], &all[1]]
        .iter()
        .map(|song| song.id.to_string())
        .collect();

    Ok(json!({
        "emails": users.iter().map(|user| user.email.clone()).collect::<Vec<_>>(),
        "owner": owner.id,
        "organization": organization,
        "genre": rock.id,
        "folder": folder.id.to_string(),
        "playlist": playlist.id.to_string(),
        "podcast": podcast.id.to_string(),
        "song": all[0].id.to_string(),
        "other_song": all[1].id.to_string(),
        "path": all[0].path,
        "paths": [all[0].path, all[1].path],
        "hash": all[0].hash,
        "artist_name": all[1].artist_name,
        "title": all[1].raw_title,
        "many": many,
        "sorts": SORTS,
    }))
}

fn cursor_page(page: &CursorPage<SongRow>) -> Value {
    json!({"ids": ids(&page.items), "next": page.next_cursor(), "prev": page.prev_cursor()})
}

fn in_playlist(rows: &[InPlaylist]) -> Value {
    rows.iter()
        .map(|row| {
            json!({
                "id": row.song.id.to_string(),
                "collaborator": row.collaborator.as_ref().map(|collaborator| collaborator.email.clone()),
                "added_at": row.added_at.map(|time| time.strftime("%Y-%m-%d %H:%M:%S").to_string()),
            })
        })
        .collect()
}

fn or_error<T: Into<Value>>(result: laravel::Result<T>) -> Value {
    result.map_or_else(|_| json!("error"), Into::into)
}

async fn offset_page(columns: &[&str], direction: &str, page: u64, viewer: &Viewer) -> laravel::Result<Value> {
    let Page::Offset(page) = songs::paginate(columns, direction, &Strategy::Offset { page }, viewer).await? else {
        unreachable!("an offset strategy gives an offset page");
    };
    Ok(json!({"ids": ids(&page.items), "page": page.current_page, "has_more": page.has_more}))
}

async fn cursor_walk(
    paginate: impl AsyncFn(Strategy) -> laravel::Result<Page<SongRow>>,
    back: bool,
) -> laravel::Result<Value> {
    let cursor = |page: Page<SongRow>| match page {
        Page::Cursor(page) => page,
        Page::Offset(_) => unreachable!("a cursor strategy gives a cursor page"),
    };
    let first = cursor(paginate(Strategy::Cursor(None)).await?);
    let second = cursor(paginate(Strategy::Cursor(first.next_cursor())).await?);
    let mut pages = vec![cursor_page(&first), cursor_page(&second)];
    if back {
        pages.push(cursor_page(&cursor(
            paginate(Strategy::Cursor(second.prev_cursor())).await?,
        )));
    }

    Ok(Value::Array(pages))
}

/// What PHP's legacy.php prints for one user and edition.
#[allow(
    clippy::too_many_lines,
    reason = "one entry per repository method, as legacy.php lists them"
)]
async fn view(seed: &Value, user: &User, viewer: &Viewer) -> laravel::Result<Value> {
    let text = |key: &str| seed[key].as_str().unwrap().to_owned();
    let many: Vec<String> = serde_json::from_value(seed["many"].clone())?;
    let paths: Vec<String> = serde_json::from_value(seed["paths"].clone())?;
    let owner = seed["owner"].as_i64().unwrap();
    let genre = seed["genre"].as_i64().unwrap();
    let song = Song::find_or_fail(UuidKey::new(text("song"))).await?;
    let other_song = Song::find_or_fail(UuidKey::new(text("other_song"))).await?;
    let album_id = song.album_id.clone().unwrap().to_string();
    let artist_id = song.artist_id.clone().unwrap().to_string();
    let folder = text("folder");
    let paths_with_nope: Vec<&str> = paths.iter().map(String::as_str).chain(["nope"]).collect();
    let _ = user;

    let mut r = Map::new();
    let mut put = |name: &str, value: Value| {
        r.insert(name.to_owned(), value);
    };

    put(
        "find_one_by_path",
        json!(
            songs::find_one_by_path(&text("path"))
                .await?
                .map(|song| song.id.to_string())
        ),
    );
    put(
        "find_mtime_by_path",
        json!([
            songs::find_mtime_by_path(&text("path")).await?,
            songs::find_mtime_by_path("nope").await?
        ]),
    );
    put("get_ids_by_owner", json!(songs::get_ids_by_owner(owner).await?));
    put(
        "get_many_by_paths",
        json!(model_ids(&songs::get_many_by_paths(&paths_with_nope).await?)),
    );
    put(
        "get_labeled_tracks_on_disc",
        json!(model_ids(&songs::get_labeled_tracks_on_disc(&album_id, 1).await?)),
    );
    put(
        "find_by_any_hash",
        json!(
            songs::find_by_any_hash(&["nope".to_owned(), text("hash")], owner)
                .await?
                .map(|song| song.id.to_string())
        ),
    );
    let by_artist_and_title = [
        songs::find_one_by_artist_and_title(Some(&text("artist_name")), Some(&text("title")), viewer).await?,
        songs::find_one_by_artist_and_title(None, Some(&text("title")), viewer).await?,
        songs::find_one_by_artist_and_title(Some(""), None, viewer).await?,
    ];
    put(
        "find_one_by_artist_and_title",
        json!(
            by_artist_and_title
                .iter()
                .map(|row| row.as_ref().map(|row| row.id.to_string()))
                .collect::<Vec<_>>()
        ),
    );
    put(
        "has_locally_stored_songs",
        json!(songs::has_locally_stored_songs().await?),
    );
    put(
        "get_recently_added",
        json!(ids(&songs::get_recently_added(8, viewer).await?)),
    );
    put(
        "get_most_played",
        json!([
            ids(&songs::get_most_played(8, viewer, None).await?),
            ids(&songs::get_most_played(8, viewer, Some(PlayableType::Song)).await?),
        ]),
    );
    put(
        "get_least_played",
        json!(sorted(ids(&songs::get_least_played(
            500,
            viewer,
            Some(PlayableType::Song)
        )
        .await?))),
    );
    let least_played = ids(&songs::get_least_played(500, viewer, None).await?);
    put(
        "get_least_played_tail",
        json!(least_played[least_played.len().saturating_sub(3)..]),
    );
    put(
        "get_recently_played",
        json!(ids(&songs::get_recently_played(8, viewer, None).await?)),
    );
    put(
        "get_for_queue",
        json!([
            ids(&songs::get_for_queue(&["artist_name"], "desc", 500, viewer).await?),
            ids(&songs::get_for_queue(&["track"], "asc", 10, viewer).await?),
            ids(&songs::get_for_queue(&["rating", "created_at"], "desc", 20, viewer).await?),
        ]),
    );
    put(
        "get_ordered_by_id",
        json!(ids(&songs::get_ordered_by_id(10, 5, viewer).await?)),
    );
    put(
        "get_favorites",
        json!([
            ids(&songs::get_favorites(viewer, None).await?),
            ids(&songs::get_favorites(viewer, Some(PlayableType::Song)).await?),
        ]),
    );
    put("get_hidden", json!(ids(&songs::get_hidden(viewer).await?)));
    put(
        "get_by_album",
        json!(ids(&songs::get_by_album(&album_id, viewer).await?)),
    );
    put(
        "get_by_artist",
        json!(ids(&songs::get_by_artist(&artist_id, viewer).await?)),
    );
    put(
        "get_by_standard_playlist",
        in_playlist(&songs::get_by_standard_playlist(&text("playlist"), viewer).await?),
    );
    put(
        "get_random_in_genre_and_years",
        json!([
            sorted(ids(&songs::get_random_in_genre_and_years(
                500,
                Some(genre),
                Some(1990),
                Some(2010),
                viewer
            )
            .await?)),
            sorted(ids(&songs::get_random_in_genre_and_years(
                500, None, None, None, viewer
            )
            .await?)),
        ]),
    );
    put("get_random", json!(sorted(ids(&songs::get_random(500, viewer).await?))));
    put(
        "get_ids_of_scanned_songs_owned_by",
        json!(sorted(songs::get_ids_of_scanned_songs_owned_by(owner).await?)),
    );
    put(
        "get_many",
        json!([
            ids(&songs::get_many(&many, true, viewer).await?),
            sorted(ids(&songs::get_many(&many, false, viewer).await?)),
        ]),
    );
    put(
        "count_accessible_by_ids",
        json!(songs::count_accessible_by_ids(&many, viewer).await?),
    );
    let mut collaborative = songs::get_many_in_collaborative_context(&text("playlist"), &many, viewer).await?;
    collaborative.sort_by_key(|row| row.song.id.to_string());
    put("get_many_in_collaborative_context", in_playlist(&collaborative));
    let mut get_one = Vec::new();
    let mut find_one = Vec::new();
    let mut accessible = Vec::new();
    for id in &many {
        get_one.push(or_error(songs::get_one(id, viewer).await.map(|row| row.id.to_string())));
        find_one.push(json!(songs::find_one(id, viewer).await?.map(|row| row.id.to_string())));
        accessible.push(or_error(
            songs::get_one_accessible_without_relations(id, viewer)
                .await
                .map(|song| song.id.to_string()),
        ));
    }
    put("get_one", json!(get_one));
    put("find_one", json!(find_one));
    put(
        "get_one_without_relations",
        json!(songs::get_one_without_relations(&text("song")).await?.id.to_string()),
    );
    put("get_one_accessible_without_relations", json!(accessible));
    put("count_songs", json!(songs::count_songs(viewer).await?));
    let length = songs::get_total_song_length(viewer).await?;
    put("get_total_song_length", json!((length * 1e6).round() / 1e6));
    put(
        "get_by_genre",
        json!([
            ids(&songs::get_by_genre(Some(genre), 500, false, viewer, 0).await?),
            ids(&songs::get_by_genre(None, 10, false, viewer, 3).await?),
            sorted(ids(&songs::get_by_genre(Some(genre), 500, true, viewer, 0).await?)),
            sorted(ids(&songs::get_by_genre(None, 500, true, viewer, 0).await?)),
        ]),
    );
    let mut guids = songs::get_episode_guids_by_podcast(&text("podcast")).await?;
    guids.sort();
    put("get_episode_guids_by_podcast", json!(guids));
    put(
        "get_episodes_by_podcast",
        json!(ids(&songs::get_episodes_by_podcast(&text("podcast"), viewer).await?)),
    );
    put(
        "count_episodes_subscribed_by_user",
        json!(songs::count_episodes_subscribed_by_user(viewer.user_id).await?),
    );
    put(
        "get_total_song_file_size",
        json!(songs::get_total_song_file_size(&text("organization")).await?),
    );
    use futures_util::TryStreamExt as _;
    let without_file_size: Vec<Song> = songs::lazy_get_songs_without_file_size().try_collect().await?;
    put(
        "songs_without_file_size",
        json!([
            songs::count_songs_without_file_size().await?,
            model_ids(&without_file_size)
        ]),
    );
    let without_preview: Vec<Song> = songs::lazy_get_songs_without_preview().try_collect().await?;
    put(
        "songs_without_preview",
        json!([songs::count_songs_without_preview().await?, model_ids(&without_preview)]),
    );
    put(
        "get_newest_episodes_for_user",
        json!(ids(&songs::get_newest_episodes_for_user(5, viewer).await?)),
    );
    put(
        "get_in_folder",
        json!([
            ids(&songs::get_in_folder(Some(&folder), 500, viewer).await?),
            ids(&songs::get_in_folder(None, 500, viewer).await?),
        ]),
    );
    put(
        "search_by_lyrics",
        json!(sorted(ids(&songs::search_by_lyrics("zebrafish", 50, viewer).await?))),
    );
    put(
        "get_similar",
        json!(sorted(ids(&songs::get_similar(&song, 500, viewer).await?))),
    );
    put(
        "get_similar_to_many",
        json!(sorted(ids(&songs::get_similar_to_many(
            &[song.clone(), other_song],
            500,
            viewer
        )
        .await?))),
    );

    for (index, folder_id) in [Some(folder.as_str()), None].into_iter().enumerate() {
        let first = songs::paginate_in_folder(None, folder_id, viewer).await?;
        let second = songs::paginate_in_folder(first.next_cursor().as_deref(), folder_id, viewer).await?;
        let back = songs::paginate_in_folder(second.prev_cursor().as_deref(), folder_id, viewer).await?;
        put(
            &format!("paginate_in_folder/{index}"),
            json!([cursor_page(&first), cursor_page(&second), cursor_page(&back)]),
        );
    }

    for columns in SORTS {
        for direction in ["asc", "desc"] {
            let result: laravel::Result<Value> = async {
                Ok(json!({
                    "offset": [
                        offset_page(columns, direction, 1, viewer).await?,
                        offset_page(columns, direction, 2, viewer).await?,
                    ],
                    "cursor": cursor_walk(async |strategy| songs::paginate(columns, direction, &strategy, viewer).await, true).await?,
                }))
            }
            .await;
            put(&format!("paginate/{}/{direction}", columns.join(",")), or_error(result));
        }
    }

    for (index, genre_id) in [Some(genre), None].into_iter().enumerate() {
        put(
            &format!("paginate_by_genre/{index}"),
            cursor_walk(
                async |strategy| songs::paginate_by_genre(genre_id, &["title"], "asc", &strategy, viewer).await,
                false,
            )
            .await?,
        );
    }

    Ok(Value::Object(r))
}

/// The acceptance check: every public method, in PHP and in Rust on one database (the PHP
/// fixture dump plus the seed), for three users in both editions.
#[laravel::test]
async fn php_and_rust_return_the_same_songs_and_cursors(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_song_repository_compare") else {
        return Ok(());
    };

    let (seed, rust) = shared
        .app()
        .scope(async || {
            let seed = seed().await?;
            let mut views = Map::new();
            for email in seed["emails"].as_array().unwrap() {
                let user = User::query()
                    .filter(User::email.eq(email.as_str().unwrap()))
                    .first_or_fail()
                    .await?;
                let mut editions = Map::new();
                editions.insert("plus".into(), view(&seed, &user, &plus(&user).await?).await?);
                editions.insert("community".into(), view(&seed, &user, &community(&user).await?).await?);
                views.insert(user.email.clone(), Value::Object(editions));
            }
            Ok::<_, laravel::Error>((seed, Value::Object(views)))
        })
        .await?;
    let output = shared.php(&legacy_script(), &[], &seed.to_string());
    let php: Value = serde_json::from_str(&output)
        .map_err(|error| laravel::Error::msg(format!("{error} in what legacy.php printed: {output:.3000}")))?;

    let mut compared = 0;
    let mut differences = Vec::new();
    for email in seed["emails"].as_array().unwrap() {
        let email = email.as_str().unwrap();
        for edition in ["plus", "community"] {
            let (rust, php) = (&rust[email][edition], &php[email][edition]);
            for (name, expected) in php.as_object().unwrap() {
                compared += 1;
                if &rust[name] != expected {
                    differences.push(format!(
                        "{name} for {email} in {edition}:\n  Rust {}\n  PHP  {expected}",
                        rust[name]
                    ));
                }
            }
            assert_eq!(rust.as_object().unwrap().len(), php.as_object().unwrap().len());
        }
    }

    // The checks see real pages: a second cursor page and cursors in both directions.
    let owner = seed["emails"][0].as_str().unwrap();
    let walk = &rust[owner]["plus"]["paginate/title/asc"]["cursor"];
    assert!(walk[1]["ids"].as_array().is_some_and(|ids| !ids.is_empty()), "{walk}");
    assert!(walk[1]["prev"].is_string());
    assert_eq!(rust[owner]["plus"]["paginate/disc/asc"], "error");

    assert!(
        differences.is_empty(),
        "{} of {compared} differ:\n{}",
        differences.len(),
        differences.join("\n")
    );

    Ok(())
}
