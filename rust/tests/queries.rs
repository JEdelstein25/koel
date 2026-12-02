//! The query builders (app/Builders): who sees which rows, the viewer's favorites, ratings and
//! plays alongside them, and sorting. Ports tests/Integration/Builders/SongBuilderTest.php and
//! checks the visibility rules each builder has, then compares the same queries with PHP's on one
//! database where PHP is present.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use app::enums::{Edition, PlayableType, ScanResultType};
use app::helpers::{TestableIdentifier, Ulid};
use app::models::*;
use app::queries::{self, InUserContext, Viewer, albums, artists, podcasts, radio_stations, songs, users};
use app::testing::SharedDatabase;
use laravel::db::{self, col};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::civil::DateTime;
use serde::Serialize;
use serde_json::{Value, json};

/// The rows every test here queries. Titles and names are distinct, so sorting by them is total.
#[derive(Serialize)]
struct Seed {
    users: BTreeMap<&'static str, i64>,
    emails: BTreeMap<&'static str, String>,
    songs: BTreeMap<&'static str, String>,
    albums: BTreeMap<&'static str, String>,
    artists: BTreeMap<&'static str, String>,
    stations: BTreeMap<&'static str, String>,
    podcast: String,
}

impl Seed {
    fn song(&self, name: &str) -> String {
        self.songs[name].clone()
    }

    fn songs(&self, names: &[&str]) -> Vec<String> {
        names.iter().map(|name| self.song(name)).collect()
    }

    async fn viewer(&self, name: &str, edition: Edition) -> laravel::Result<Viewer> {
        let user = User::find_or_fail(self.users[name]).await?;
        Viewer::new(&user, edition).await
    }
}

async fn user(organization: &str, name: &'static str, role: Role, public_media: bool) -> laravel::Result<User> {
    let preferences = UserPreferences::default().set("include_public_media", json!(public_media))?;
    let user = create!(User {
        organization_id: organization,
        name: name,
        email: format!("{name}@queries.test"),
        password: "secret-password",
        preferences: preferences.to_column()?,
    })
    .await?;
    user.sync_role(role).await?;

    Ok(user)
}

async fn artist(owner: &User, name: &str) -> laravel::Result<Artist> {
    create!(Artist {
        user_id: owner.id,
        raw_name: name
    })
    .await
}

async fn album(owner: &User, artist: &Artist, name: &str, cover: &str) -> laravel::Result<Album> {
    create!(Album {
        user_id: owner.id,
        artist: artist,
        artist_name: artist.name(),
        raw_name: name,
        cover: cover,
    })
    .await
}

async fn song(owner: &User, album: &Album, artist: &Artist, title: &str, public: bool) -> laravel::Result<Song> {
    create!(Song {
        owner_id: owner.id,
        artist_id: artist.id.clone(),
        artist_name: artist.name(),
        album_id: album.id.clone(),
        album_name: album.name(),
        raw_title: title,
        length: 100.5,
        raw_lyrics: "",
        path: format!("/queries/{title}.mp3"),
        mtime: 1_i64,
        is_public: public,
    })
    .await
}

async fn station(owner: &User, name: &str, public: bool) -> laravel::Result<RadioStation> {
    create!(RadioStation {
        user_id: owner.id,
        name: name,
        url: format!("https://radio.koel.test/{name}"),
        is_public: public,
        ..
    })
    .await
}

/// Owner and peer share the default organization, as do loner (who leaves out public media) and
/// guest (whose role includes it anyway); outsider is in another organization.
async fn seed() -> laravel::Result<Seed> {
    let organization = db::query!("SELECT id FROM organizations ORDER BY created_at, id")
        .scalar::<String>()
        .await?
        .expect("the seed rows have an organization");
    let other = create!(Organization {
        id: Ulid::generate(),
        name: "Elsewhere",
        slug: "elsewhere"
    })
    .await?;

    let owner = user(&organization, "owner", Role::User, true).await?;
    let peer = user(&organization, "peer", Role::User, true).await?;
    let loner = user(&organization, "loner", Role::User, false).await?;
    let guest = user(&organization, "guest", Role::Guest, false).await?;
    let outsider = user(&other.id, "outsider", Role::User, true).await?;

    let artist_a = artist(&owner, "Queries Artist A").await?;
    let artist_p = artist(&peer, "Queries Artist P").await?;
    let artist_x = artist(&outsider, "Queries Artist X").await?;
    let album_a = album(&owner, &artist_a, "Queries Album A1", "a1.jpg").await?;
    let album_p = album(&peer, &artist_p, "Queries Album P1", "").await?;
    let hits = album(&peer, &artist_p, "Queries Hits", "hits.jpg").await?;
    let album_x = album(&outsider, &artist_x, "Queries Album X1", "x1.jpg").await?;

    let alpha = song(&owner, &album_a, &artist_a, "Q Alpha", false).await?;
    let bravo = song(&owner, &album_a, &artist_a, "Q Bravo", true).await?;
    let charlie = song(&peer, &album_p, &artist_p, "Q Charlie", true).await?;
    let delta = song(&peer, &album_p, &artist_p, "Q Delta", false).await?;
    // Artist A appears on peer's compilation.
    let echo = song(&peer, &hits, &artist_a, "Q Echo", true).await?;
    let foxtrot = song(&outsider, &album_x, &artist_x, "Q Foxtrot", true).await?;

    let podcast = create!(Podcast {
        url: "https://queries.koel.test/feed.xml",
        link: "https://podcast.koel.test/",
        title: "Queries Podcast",
        image: "https://podcast.koel.test/cover.jpg",
        description: "A podcast",
        categories: JsonText(Vec::new()),
        explicit: false,
        language: "en",
        metadata: JsonText(ChannelMetadata::default()),
        added_by: owner.id,
        last_synced_at: now(),
        ..
    })
    .await?;
    let golf = create!(Song {
        podcast_id: podcast.id.clone(),
        raw_title: "Q Golf",
        length: 60.0,
        raw_lyrics: "",
        path: "https://podcast.koel.test/golf.mp3",
        mtime: 1_i64,
        episode_guid: "golf",
    })
    .await?;
    create!(PodcastUser {
        user_id: owner.id,
        podcast: &podcast,
        state: JsonText(PodcastState::default()),
    })
    .await?;

    let r1 = station(&owner, "Q Radio 1", false).await?;
    let r2 = station(&peer, "Q Radio 2", true).await?;
    let r3 = station(&peer, "Q Radio 3", false).await?;
    let r4 = station(&outsider, "Q Radio 4", true).await?;

    // Owner's own context.
    let favorited_at: DateTime = "2026-11-30T10:00:00".parse().unwrap();
    for (id, kind) in [
        (charlie.id.to_string(), FavoriteableType::Playable),
        (album_p.id.to_string(), FavoriteableType::Album),
        (artist_p.id.to_string(), FavoriteableType::Artist),
        (podcast.id.to_string(), FavoriteableType::Podcast),
        (r2.id.to_string(), FavoriteableType::RadioStation),
    ] {
        create!(Favorite {
            user_id: owner.id,
            favoriteable_id: id,
            favoriteable_type: kind,
            created: favorited_at,
        })
        .await?;
    }
    for (id, kind, rating) in [
        (bravo.id.to_string(), RateableType::Playable, 4),
        (album_a.id.to_string(), RateableType::Album, 3),
        (artist_a.id.to_string(), RateableType::Artist, 5),
        (podcast.id.to_string(), RateableType::Podcast, 2),
    ] {
        create!(Rating {
            user_id: owner.id,
            rateable_id: id,
            rateable_type: kind,
            rating: rating,
        })
        .await?;
    }
    let played_at: DateTime = "2026-12-01T08:00:00".parse().unwrap();
    for (song, plays) in [(&alpha, 3_i64), (&echo, 2)] {
        create!(Interaction {
            user_id: owner.id,
            song_id: &song.id,
            play_count: plays,
            last_played_at: played_at,
        })
        .await?;
    }
    create!(HiddenSong {
        user_id: owner.id,
        song_id: &charlie.id
    })
    .await?;
    // Peer's context, which owner's queries must not pick up.
    create!(Favorite {
        user_id: peer.id,
        favoriteable_id: alpha.id.to_string(),
        favoriteable_type: FavoriteableType::Playable,
    })
    .await?;
    create!(Rating {
        user_id: peer.id,
        rateable_id: alpha.id.to_string(),
        rateable_type: RateableType::Playable,
        rating: 1,
    })
    .await?;

    let users = [
        ("owner", &owner),
        ("peer", &peer),
        ("loner", &loner),
        ("guest", &guest),
        ("outsider", &outsider),
    ];

    Ok(Seed {
        users: users.iter().map(|(name, user)| (*name, user.id)).collect(),
        emails: users.iter().map(|(name, user)| (*name, user.email.clone())).collect(),
        songs: [
            ("alpha", &alpha),
            ("bravo", &bravo),
            ("charlie", &charlie),
            ("delta", &delta),
            ("echo", &echo),
            ("foxtrot", &foxtrot),
            ("golf", &golf),
        ]
        .into_iter()
        .map(|(name, song)| (name, song.id.to_string()))
        .collect(),
        albums: [("a1", &album_a), ("p1", &album_p), ("hits", &hits), ("x1", &album_x)]
            .into_iter()
            .map(|(name, album)| (name, album.id.to_string()))
            .collect(),
        artists: [("a", &artist_a), ("p", &artist_p), ("x", &artist_x)]
            .into_iter()
            .map(|(name, artist)| (name, artist.id.to_string()))
            .collect(),
        stations: [("r1", &r1), ("r2", &r2), ("r3", &r3), ("r4", &r4)]
            .into_iter()
            .map(|(name, station)| (name, station.id.to_string()))
            .collect(),
        podcast: podcast.id.to_string(),
    })
}

async fn song_ids(query: db::Builder) -> laravel::Result<Vec<String>> {
    songs::sort(query, &["title"], "asc", None)?.pluck("songs.id").await
}

#[laravel::test]
async fn songs_are_visible_by_owner_organization_and_subscription_in_plus(_app: Application) -> laravel::Result<()> {
    let seed = seed().await?;
    let visible = async |name| {
        song_ids(songs::accessible(
            songs::table(),
            &seed.viewer(name, Edition::Plus).await?,
        ))
        .await
    };

    // Own songs, public songs of others in the organization, and episodes of subscribed podcasts.
    assert_eq!(
        visible("owner").await?,
        seed.songs(&["alpha", "bravo", "charlie", "echo", "golf"])
    );
    assert_eq!(
        visible("peer").await?,
        seed.songs(&["bravo", "charlie", "delta", "echo"])
    );
    // Leaving out public media leaves only one's own songs; guests see public media anyway.
    assert_eq!(visible("loner").await?, Vec::<String>::new());
    assert_eq!(visible("guest").await?, seed.songs(&["bravo", "charlie", "echo"]));
    assert_eq!(visible("outsider").await?, seed.songs(&["foxtrot"]));

    // A model query takes the same scope.
    let owner = seed.viewer("owner", Edition::Plus).await?;
    let models = songs::accessible(Song::query(), &owner)
        .filter(col("songs.id").eq(seed.song("delta")))
        .get()
        .await?;
    assert!(models.is_empty());

    let not_hidden = songs::where_not_hidden(songs::accessible(songs::table(), &owner), &owner);
    assert_eq!(
        song_ids(not_hidden).await?,
        seed.songs(&["alpha", "bravo", "echo", "golf"])
    );

    let episodes = songs::of_type(songs::accessible(songs::table(), &owner), PlayableType::PodcastEpisode);
    assert_eq!(song_ids(episodes).await?, seed.songs(&["golf"]));

    Ok(())
}

#[laravel::test]
async fn the_community_edition_shows_every_song(_app: Application) -> laravel::Result<()> {
    let seed = seed().await?;
    let all = seed.songs(&["alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf"]);

    for name in ["loner", "outsider"] {
        let viewer = seed.viewer(name, Edition::Community).await?;
        assert_eq!(song_ids(songs::accessible(songs::table(), &viewer)).await?, all);
        let not_hidden = songs::where_not_hidden(songs::table(), &viewer);
        assert_eq!(song_ids(not_hidden).await?, all);
    }

    Ok(())
}

#[laravel::test]
async fn albums_artists_and_stations_follow_the_same_rules(_app: Application) -> laravel::Result<()> {
    let seed = seed().await?;
    let album_ids = async |name, edition| -> laravel::Result<Vec<String>> {
        let viewer = seed.viewer(name, edition).await?;
        albums::sort(albums::accessible(albums::table(), &viewer), "name", "asc")?
            .pluck("albums.id")
            .await
    };
    let artist_ids = async |name, edition| -> laravel::Result<Vec<String>> {
        let viewer = seed.viewer(name, edition).await?;
        artists::sort(artists::accessible(artists::table(), &viewer), "name", "asc")?
            .pluck("artists.id")
            .await
    };
    let station_ids = async |name, edition| -> laravel::Result<Vec<String>> {
        let viewer = seed.viewer(name, edition).await?;
        radio_stations::accessible(radio_stations::table(), &viewer)
            .order_by("radio_stations.name")
            .pluck("radio_stations.id")
            .await
    };
    let ids = |map: &BTreeMap<&str, String>, names: &[&str]| -> Vec<String> {
        names.iter().map(|name| map[name].clone()).collect()
    };

    // Owner's album, and peer's albums with a public song.
    assert_eq!(
        album_ids("owner", Edition::Plus).await?,
        ids(&seed.albums, &["a1", "p1", "hits"])
    );
    assert_eq!(album_ids("loner", Edition::Plus).await?, Vec::<String>::new());
    assert_eq!(album_ids("outsider", Edition::Plus).await?, ids(&seed.albums, &["x1"]));
    assert_eq!(
        album_ids("loner", Edition::Community).await?,
        ids(&seed.albums, &["a1", "p1", "x1", "hits"])
    );

    // Peer sees artist A through owner's public song by A; outsider sees only their own.
    assert_eq!(
        artist_ids("peer", Edition::Plus).await?,
        ids(&seed.artists, &["a", "p"])
    );
    assert_eq!(
        artist_ids("guest", Edition::Plus).await?,
        ids(&seed.artists, &["a", "p"])
    );
    assert_eq!(artist_ids("outsider", Edition::Plus).await?, ids(&seed.artists, &["x"]));
    assert_eq!(artist_ids("loner", Edition::Plus).await?, Vec::<String>::new());

    // Stations are scoped in both editions.
    for edition in [Edition::Plus, Edition::Community] {
        assert_eq!(station_ids("owner", edition).await?, ids(&seed.stations, &["r1", "r2"]));
        assert_eq!(station_ids("guest", edition).await?, ids(&seed.stations, &["r2"]));
        assert_eq!(station_ids("loner", edition).await?, Vec::<String>::new());
        assert_eq!(station_ids("outsider", edition).await?, ids(&seed.stations, &["r4"]));
    }

    let owner = seed.viewer("owner", Edition::Plus).await?;
    let subscribed: Vec<String> = podcasts::subscribed(podcasts::table(), &owner)
        .pluck("podcasts.id")
        .await?;
    assert_eq!(subscribed, std::slice::from_ref(&seed.podcast));
    let peer = seed.viewer("peer", Edition::Plus).await?;
    assert!(podcasts::subscribed(Podcast::query(), &peer).get().await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn user_context_reads_the_viewers_own_favorites_ratings_and_plays(_app: Application) -> laravel::Result<()> {
    let seed = seed().await?;
    let owner = seed.viewer("owner", Edition::Plus).await?;
    let favorited_at: DateTime = "2026-11-30T10:00:00".parse().unwrap();
    let played_at: DateTime = "2026-12-01T08:00:00".parse().unwrap();

    let rows: Vec<InUserContext<Song>> = songs::sort(
        songs::with_user_context(songs::table(), &owner, Default::default()),
        &["title"],
        "asc",
        None,
    )?
    .get()
    .await?;
    let by_title: BTreeMap<String, &InUserContext<Song>> = rows.iter().map(|row| (row.title(), row)).collect();
    assert_eq!(by_title.len(), 5);
    let charlie = by_title["Q Charlie"];
    assert!(charlie.favorite && charlie.hidden);
    assert_eq!(charlie.favorited_at, Some(favorited_at));
    // Peer's favorite and rating of alpha don't show for owner.
    let alpha = by_title["Q Alpha"];
    assert!(!alpha.favorite && !alpha.hidden);
    assert_eq!(
        (alpha.rating, alpha.play_count, alpha.last_played_at),
        (0, 3, Some(played_at))
    );
    assert_eq!((by_title["Q Bravo"].rating, by_title["Q Bravo"].play_count), (4, 0));
    assert_eq!(by_title["Q Echo"].play_count, 2);

    let favorites: Vec<InUserContext<Song>> = songs::with_user_context(
        songs::table(),
        &owner,
        songs::UserContext {
            favorites_only: true,
            ..Default::default()
        },
    )
    .get()
    .await?;
    assert_eq!(favorites.len(), 1);
    assert_eq!(favorites[0].id.to_string(), seed.song("charlie"));

    // The hidden status is Plus only.
    let community = seed.viewer("owner", Edition::Community).await?;
    let rows: Vec<InUserContext<Song>> = songs::with_user_context(songs::table(), &community, Default::default())
        .filter(col("songs.id").eq(seed.song("charlie")))
        .get()
        .await?;
    assert!(rows[0].favorite && !rows[0].hidden);

    let albums: Vec<InUserContext<Album>> = albums::sort(
        albums::with_user_context(
            albums::table(),
            &owner,
            albums::UserContext {
                play_count: true,
                ..Default::default()
            },
        ),
        "name",
        "asc",
    )?
    .get()
    .await?;
    let summary: Vec<_> = albums
        .iter()
        .map(|row| {
            (
                row.name(),
                row.favorite,
                row.rating,
                row.play_count,
                row.length,
                row.last_played_at,
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("Queries Album A1".to_owned(), false, 3, 3, 201.0, Some(played_at)),
            ("Queries Album P1".to_owned(), true, 0, 0, 201.0, None),
            ("Queries Hits".to_owned(), false, 0, 2, 100.5, Some(played_at)),
        ]
    );

    let artists: Vec<InUserContext<Artist>> = artists::sort(
        artists::with_album_count_including_appearances(
            artists::with_user_context(
                artists::table(),
                &owner,
                artists::UserContext {
                    play_count: true,
                    ..Default::default()
                },
            ),
            Some(&owner),
        )?,
        "name",
        "asc",
    )?
    .get()
    .await?;
    let summary: Vec<_> = artists
        .iter()
        .map(|row| {
            (
                row.name(),
                row.favorite,
                row.rating,
                row.play_count,
                row.albums_count,
                row.album_cover.clone(),
            )
        })
        .collect();
    // Artist A has its own album and appears on peer's compilation; P1 has no cover, so P's
    // cover is the compilation's.
    assert_eq!(
        summary,
        [
            ("Queries Artist A".to_owned(), false, 5, 5, 2, Some("a1.jpg".to_owned())),
            (
                "Queries Artist P".to_owned(),
                true,
                0,
                0,
                2,
                Some("hits.jpg".to_owned())
            ),
        ]
    );

    let podcast: Vec<InUserContext<Podcast>> = podcasts::with_user_context(podcasts::table(), &owner, true)
        .get()
        .await?;
    assert_eq!(podcast.len(), 1);
    assert_eq!((podcast[0].favorite, podcast[0].rating), (true, 2));

    let stations: Vec<InUserContext<RadioStation>> =
        radio_stations::with_user_context(radio_stations::table(), &owner, true, false)
            .order_by("radio_stations.name")
            .get()
            .await?;
    let favorites: Vec<_> = stations.iter().map(|row| (row.name.clone(), row.favorite)).collect();
    assert_eq!(
        favorites,
        [("Q Radio 1".to_owned(), false), ("Q Radio 2".to_owned(), true)]
    );

    Ok(())
}

/// SongBuilderTest::sortingByAlbumKeepsTheTrackOrderOfACompilation
#[laravel::test]
async fn sorting_by_album_keeps_the_track_order_of_a_compilation(_app: Application) -> laravel::Result<()> {
    let owner = user(
        &db::query!("SELECT id FROM organizations")
            .scalar::<String>()
            .await?
            .unwrap(),
        "owner",
        Role::User,
        true,
    )
    .await?;
    let various = artist(&owner, Artist::VARIOUS_NAME).await?;
    let compilation = album(&owner, &various, "Hits", "").await?;
    let zappa = artist(&owner, "Zappa").await?;
    let abba = artist(&owner, "ABBA").await?;
    let mut first = song(&owner, &compilation, &zappa, "First", false).await?;
    let mut second = song(&owner, &compilation, &abba, "Second", false).await?;
    for (song, track) in [(&mut first, 1), (&mut second, 2)] {
        laravel::model::update!(song { disc: 1, track: track }).await?;
    }

    let ids: Vec<String> = songs::sort(songs::table(), &["album_name"], "asc", None)?
        .pluck("songs.id")
        .await?;

    assert_eq!(ids, [first.id.to_string(), second.id.to_string()]);

    Ok(())
}

/// SongBuilderTest::sortingByTrackGoesByDiscFirst
#[laravel::test]
async fn sorting_by_track_goes_by_disc_first(_app: Application) -> laravel::Result<()> {
    let owner = user(
        &db::query!("SELECT id FROM organizations")
            .scalar::<String>()
            .await?
            .unwrap(),
        "owner",
        Role::User,
        true,
    )
    .await?;
    let artist = artist(&owner, "Artist").await?;
    let album = album(&owner, &artist, "Album", "").await?;
    let mut disc_two_track_one = song(&owner, &album, &artist, "A", false).await?;
    let mut disc_one_track_two = song(&owner, &album, &artist, "B", false).await?;
    laravel::model::update!(disc_two_track_one { disc: 2, track: 1 }).await?;
    laravel::model::update!(disc_one_track_two { disc: 1, track: 2 }).await?;

    let ids: Vec<String> = songs::sort(Song::query(), &["track"], "asc", None)?
        .pluck(Song::id)
        .await?
        .into_iter()
        .map(|id| id.to_string())
        .collect();

    assert_eq!(
        ids,
        [disc_one_track_two.id.to_string(), disc_two_track_one.id.to_string()]
    );

    Ok(())
}

#[laravel::test]
async fn sorting_takes_only_the_known_columns_and_directions(_app: Application) -> laravel::Result<()> {
    let seed = seed().await?;
    let owner = seed.viewer("owner", Edition::Plus).await?;

    // PHP refuses `disc` too: it normalizes to songs.disc, which isn't a sort column.
    for column in ["disc", "songs.path", "title; drop table songs"] {
        assert!(songs::sort(songs::table(), &[column], "asc", None).is_err(), "{column}");
    }
    assert!(songs::sort(songs::table(), &["title"], "sideways", None).is_err());
    assert!(
        songs::sort(songs::table(), &["rating"], "asc", None).is_err(),
        "rating needs a viewer"
    );
    assert!(albums::sort(albums::table(), "albums.description", "asc").is_err());
    assert!(artists::sort(artists::table(), "length", "asc").is_err());

    // Directions ignore case, and ties on rating go by title.
    let by_rating = songs::sort(
        songs::accessible(songs::table(), &owner),
        &["rating"],
        "DESC",
        Some(&owner),
    )?;
    assert_eq!(
        by_rating.pluck::<String>("songs.id").await?,
        seed.songs(&["bravo", "alpha", "charlie", "echo", "golf"])
    );

    Ok(())
}

/// SongBuilderTest::loadTheAnalysisWithoutWaveformInUserContextWithPlus and
/// skipTheAnalysisInUserContextWithoutPlus.
#[laravel::test]
async fn the_analysis_loads_in_user_context_only_in_plus(_app: Application) -> laravel::Result<()> {
    let seed = seed().await?;
    create!(SongAnalysis {
        song_id: UuidKey::new(seed.song("alpha")),
        loudness: -9.5,
        true_peak: 0.8,
        waveform: json!([0.1, 0.2]),
    })
    .await?;
    let alpha = async |edition| -> laravel::Result<InUserContext<Song>> {
        let viewer = seed.viewer("owner", edition).await?;
        let rows = songs::with_user_context(songs::table(), &viewer, Default::default())
            .filter(col("songs.id").eq(seed.song("alpha")))
            .get()
            .await?;
        let mut rows = songs::load_analysis(rows, &viewer).await?;
        Ok(rows.remove(0))
    };

    let plus = alpha(Edition::Plus).await?;
    let analysis = plus.analysis.as_ref().expect("the analysis loads in Plus");
    assert_eq!((analysis.loudness, analysis.true_peak), (-9.5, 0.8));
    assert_eq!(plus.play_count, 3, "the context survives loading");

    let community = alpha(Edition::Community).await?;
    assert!(!community.model.analysis.is_loaded());

    Ok(())
}

#[laravel::test]
async fn paths_scans_directories_and_storage(_app: Application) -> laravel::Result<()> {
    let seed = seed().await?;
    let ids = async |query: db::Builder| song_ids(query).await;

    assert_eq!(
        ids(songs::where_path(songs::table(), "/queries/Q Alpha.mp3")).await?,
        seed.songs(&["alpha"])
    );
    assert_eq!(
        ids(songs::where_path_in(
            songs::table(),
            &["/queries/Q Bravo.mp3", "/queries/Q Delta.mp3", "/nowhere.mp3"]
        ))
        .await?,
        seed.songs(&["bravo", "delta"])
    );
    assert_eq!(
        ids(songs::in_directory(songs::table(), " /queries ")).await?,
        seed.songs(&["alpha", "bravo", "charlie", "delta", "echo", "foxtrot"])
    );
    assert!(ids(songs::in_directory(songs::table(), "/quer")).await?.is_empty());
    assert_eq!(
        ids(songs::stored_locally(songs::table())).await?,
        seed.songs(&["alpha", "bravo", "charlie", "delta", "echo", "foxtrot"])
    );
    assert_eq!(
        ids(songs::genreless(songs::table())).await?,
        seed.songs(&["alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf"])
    );

    // A scan that found nothing leaves every song alone; one that found two misses the others.
    assert!(
        ids(songs::missing_from_scan(songs::table(), "scan-1"))
            .await?
            .is_empty()
    );
    for (path, kind) in [
        ("/queries/Q Alpha.mp3", ScanResultType::Success),
        ("/queries/Q Bravo.mp3", ScanResultType::Skipped),
        ("/queries/Q Charlie.mp3", ScanResultType::Error),
    ] {
        create!(ScannedFile {
            scan_id: "scan-1",
            path: path,
            path_hash: app::helpers::simple_hash(Some(path)),
            kind: kind,
        })
        .await?;
    }
    assert_eq!(
        ids(songs::of_type(
            songs::missing_from_scan(songs::table(), "scan-1"),
            PlayableType::Song
        ))
        .await?,
        seed.songs(&["charlie", "delta", "echo", "foxtrot"])
    );

    Ok(())
}

#[laravel::test]
async fn where_in_chunks_reads_and_counts_every_distinct_value(_app: Application) -> laravel::Result<()> {
    let seed = seed().await?;
    // 1,200 values over three chunks, with duplicates across chunks and two songs in different
    // chunks.
    let mut values: Vec<String> = (0..1_200).map(|n| format!("missing-{}", n % 700)).collect();
    values[3] = seed.song("alpha");
    values[1_100] = seed.song("bravo");
    values[1_150] = seed.song("alpha");

    let rows: Vec<Song> = queries::get_where_in_chunks(&songs::table(), "songs.id", &values).await?;
    let mut ids: Vec<String> = rows.iter().map(|song| song.id.to_string()).collect();
    ids.sort();
    let mut expected = seed.songs(&["alpha", "bravo"]);
    expected.sort();
    assert_eq!(ids, expected);
    assert_eq!(queries::where_in_chunks(&songs::table(), "songs.id", &values).len(), 2);

    let owner = seed.viewer("owner", Edition::Plus).await?;
    let charlie_and_delta = [seed.song("charlie"), seed.song("delta")];
    let count = queries::count_where_in_chunks(
        &songs::accessible(Song::query(), &owner),
        "songs.id",
        &charlie_and_delta,
    )
    .await?;
    assert_eq!(count, 1);

    Ok(())
}

#[laravel::test]
async fn where_role_finds_the_users_with_a_role(_app: Application) -> laravel::Result<()> {
    let seed = seed().await?;

    let guests: Vec<i64> = users::where_role(User::query(), &[Role::Guest]).pluck(User::id).await?;
    assert_eq!(guests, [seed.users["guest"]]);
    let mut members: Vec<i64> = users::where_role(User::query(), &[Role::Guest, Role::User])
        .pluck(User::id)
        .await?;
    members.sort_unstable();
    let mut expected: Vec<i64> = ["owner", "peer", "loner", "guest", "outsider"]
        .iter()
        .map(|name| seed.users[name])
        .collect();
    expected.sort_unstable();
    assert_eq!(members, expected);
    assert!(users::where_role(User::query(), &[Role::Admin]).get().await?.is_empty());

    Ok(())
}

fn legacy_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/queries/legacy.php")
}

fn time(value: Option<DateTime>) -> Value {
    value.map_or(Value::Null, |time| {
        json!(time.strftime("%Y-%m-%d %H:%M:%S").to_string())
    })
}

/// What `legacy.php` prints for each user, from the Rust queries.
async fn views(seed: &Seed) -> laravel::Result<Value> {
    let mut views = serde_json::Map::new();
    for name in seed.users.keys() {
        let mut view = serde_json::Map::new();
        for edition in [Edition::Plus, Edition::Community] {
            let viewer = seed.viewer(name, edition).await?;
            let key = if edition.is_plus() { "plus" } else { "community" };

            let songs: Vec<InUserContext<Song>> = songs::sort(
                songs::where_not_hidden(
                    songs::with_user_context(songs::table(), &viewer, Default::default()),
                    &viewer,
                ),
                &["title"],
                "asc",
                None,
            )?
            .get()
            .await?;
            let albums: Vec<InUserContext<Album>> = albums::sort(
                albums::with_user_context(
                    albums::table(),
                    &viewer,
                    albums::UserContext {
                        play_count: true,
                        ..Default::default()
                    },
                ),
                "name",
                "asc",
            )?
            .get()
            .await?;
            let artists: Vec<InUserContext<Artist>> = artists::sort(
                artists::with_album_count_including_appearances(
                    artists::with_user_context(
                        artists::table(),
                        &viewer,
                        artists::UserContext {
                            play_count: true,
                            ..Default::default()
                        },
                    ),
                    Some(&viewer),
                )?,
                "name",
                "asc",
            )?
            .get()
            .await?;
            let stations: Vec<InUserContext<RadioStation>> =
                radio_stations::with_user_context(radio_stations::table(), &viewer, true, false)
                    .order_by("radio_stations.name")
                    .get()
                    .await?;
            let podcasts: Vec<InUserContext<Podcast>> =
                podcasts::with_user_context(podcasts::subscribed(podcasts::table(), &viewer), &viewer, false)
                    .order_by("podcasts.title")
                    .get()
                    .await?;

            view.insert(
                key.to_owned(),
                json!({
                    "songs": songs.iter().map(|row| json!({
                        "id": row.id.to_string(),
                        "favorite": row.favorite,
                        "favorited_at": time(row.favorited_at),
                        "rating": row.rating,
                        "play_count": row.play_count,
                        "last_played_at": time(row.last_played_at),
                        "hidden": row.hidden,
                    })).collect::<Vec<_>>(),
                    "albums": albums.iter().map(|row| json!({
                        "id": row.id.to_string(),
                        "favorite": row.favorite,
                        "rating": row.rating,
                        "play_count": row.play_count,
                        "length": row.length,
                        "last_played_at": time(row.last_played_at),
                    })).collect::<Vec<_>>(),
                    "artists": artists.iter().map(|row| json!({
                        "id": row.id.to_string(),
                        "favorite": row.favorite,
                        "rating": row.rating,
                        "play_count": row.play_count,
                        "albums_count": row.albums_count,
                        "album_cover": row.album_cover,
                    })).collect::<Vec<_>>(),
                    "stations": stations.iter().map(|row| json!({
                        "id": row.id.to_string(),
                        "favorite": row.favorite,
                    })).collect::<Vec<_>>(),
                    "podcasts": podcasts.iter().map(|row| json!({
                        "id": row.id.to_string(),
                        "favorite": row.favorite,
                        "rating": row.rating,
                    })).collect::<Vec<_>>(),
                }),
            );
        }
        views.insert(seed.emails[name].clone(), Value::Object(view));
    }

    Ok(Value::Object(views))
}

/// The acceptance check: PHP's builders and these queries, on one database (the PHP fixture dump
/// plus the seed), give each user the same rows in the same order with the same context.
#[laravel::test]
async fn php_and_rust_give_each_user_the_same_rows(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_queries_compare") else {
        return Ok(());
    };

    let (emails, rust) = shared
        .app()
        .scope(async || {
            let seed = seed().await?;
            let views = views(&seed).await?;
            Ok::<_, laravel::Error>((seed.emails.values().cloned().collect::<Vec<_>>(), views))
        })
        .await?;
    let php: Value = serde_json::from_str(&shared.php(&legacy_script(), &[], &json!(emails).to_string()))?;

    // The fixture's own songs show up too: the check covers more than the seed.
    assert!(
        rust["owner@queries.test"]["community"]["songs"]
            .as_array()
            .unwrap()
            .len()
            > 7
    );
    for email in &emails {
        for edition in ["plus", "community"] {
            for list in ["songs", "albums", "artists", "stations", "podcasts"] {
                assert_eq!(
                    rust[email][edition][list], php[email][edition][list],
                    "{list} for {email} in {edition}: Rust left, PHP right"
                );
            }
        }
    }

    Ok(())
}
