//! The playlist, activity, podcast and radio models against the rows PHP writes, and PHP against
//! the rows they write.

use std::path::{Path, PathBuf};

use app::models::*;
use app::testing::SharedDatabase;
use laravel::db;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn rule_groups() -> Vec<SmartPlaylistRuleGroup> {
    serde_json::from_value(json!([
        {
            "id": "7f4a0b1c-2d3e-4f50-8a6b-7c8d9e0f1a2b",
            "rules": [
                {
                    "id": "8a5b1c2d-3e4f-4061-9b7c-8d9e0f1a2b3c",
                    "model": "artist.name",
                    "operator": "beginsWith",
                    "value": ["Sigur Rós/AC"]
                },
                {
                    "id": "9b6c2d3e-4f50-4172-8c8d-9e0f1a2b3c4d",
                    "model": "created_at",
                    "operator": "isNotBetween",
                    "value": ["2024-01-01", "2024-12-31"]
                }
            ]
        }
    ]))
    .expect("the rules are valid")
}

#[laravel::test(app = app::testing::php_final_fixture)]
async fn rust_reads_the_rows_php_wrote(_app: Application) -> laravel::Result<()> {
    let playlist = Playlist::query()
        .with((Playlist::users, Playlist::songs, Playlist::collaboration_tokens))
        .first_or_fail()
        .await?;
    assert_eq!(playlist.name, "Fixture Playlist");
    assert_eq!(playlist.description, "Shared with the fixture user");
    assert!(!playlist.is_smart());
    assert!(playlist.rules.is_none());
    let mut roles: Vec<_> = playlist.users.iter().map(|user| (user.user_id, user.role)).collect();
    roles.sort_by_key(|(user_id, _)| *user_id);
    assert_eq!(roles, [(1, PlaylistRole::Owner), (2, PlaylistRole::Collaborator)]);
    let mut positions: Vec<_> = playlist.songs.iter().map(|song| song.position).collect();
    positions.sort_unstable();
    assert_eq!(positions, [1, 2, 3]);
    assert_eq!(playlist.collaboration_tokens.len(), 1);
    assert_eq!(playlist.collaboration_tokens[0].token.len(), 36);

    let album_id = db::query!("SELECT id FROM albums ORDER BY id")
        .scalar::<String>()
        .await?;
    let mut favorites = Favorite::query().order_by(Favorite::id).get().await?;
    assert_eq!(favorites.len(), 3);
    let album_favorite = favorites.pop().expect("three favorites");
    assert_eq!(album_favorite.favoriteable_type, FavoriteableType::Album);
    assert_eq!(Some(album_favorite.favoriteable_id), album_id);
    assert!(
        favorites
            .iter()
            .all(|favorite| favorite.favoriteable_type == FavoriteableType::Playable)
    );

    // The relations to the library and account models line up with their keys on every engine.
    let entries = PlaylistSong::query()
        .with((PlaylistSong::song, PlaylistSong::user))
        .get()
        .await?;
    assert!(entries.iter().all(|entry| entry.song.id == entry.song_id));
    assert!(entries.iter().all(|entry| entry.user.email == "admin@koel.test"));
    let podcast = Podcast::query().with(Podcast::episodes).first_or_fail().await?;
    assert_eq!(podcast.episodes.len(), 1);

    let interaction = Interaction::query().first_or_fail().await?;
    assert_eq!(interaction.play_count, 1);
    assert!(interaction.last_played_at.is_some());
    let play = Play::query().first_or_fail().await?;
    assert_eq!(play.song_id, interaction.song_id);

    let podcast = Podcast::query().with(Podcast::subscriptions).first_or_fail().await?;
    assert_eq!(podcast.title, "Fixture Podcast");
    assert_eq!(
        *podcast.categories,
        [Category {
            text: "Technology".into(),
            sub_category: None
        }]
    );
    assert!(podcast.metadata.locked);
    assert_eq!(podcast.metadata.kind, Some(PodcastType::Episodic));
    assert_eq!(podcast.subscriptions.len(), 2);
    // The subscriptions' state is NULL, which PHP's cast reads as an empty state.
    assert!(
        podcast
            .subscriptions
            .iter()
            .all(|subscription| *subscription.state == PodcastState::default())
    );

    let station = RadioStation::query().first_or_fail().await?;
    assert_eq!(station.id.as_str().len(), 26);
    assert_eq!(station.id.as_str(), station.id.as_str().to_lowercase());
    assert!(station.is_public);
    assert_eq!(station.logo, None);
    assert_eq!(station.homepage_url.as_deref(), Some("https://radio.koel.test"));

    Ok(())
}

#[laravel::test(app = app::testing::php_final_fixture)]
async fn rust_writes_every_model_and_reads_it_back(_app: Application) -> laravel::Result<()> {
    let ids = Ids::load().await?;
    let written = write_every_model(&ids).await?;

    assert_eq!(written["playlists"][0]["rules"], json!(rule_groups()));
    assert_eq!(written["playlists"][0]["description"], "Written by Rust");
    assert_eq!(written["playlist_user"][0]["role"], "owner");
    assert_eq!(
        written["playlist_folders"][1]["parent_id"],
        written["playlist_folders"][0]["id"]
    );
    assert_eq!(written["favorites"][0]["favoriteable_type"], "album");
    assert_eq!(written["queue_states"][0]["song_ids"][0], json!(ids.songs.last()));
    assert_eq!(written["podcasts"][0]["metadata"]["type"], "episodic");
    assert_eq!(
        written["podcasts"][0]["categories"][0]["sub_category"]["text"],
        "Software How-To"
    );
    assert_eq!(written["podcast_user"][0]["state"]["progresses"]["episode-9"], 61.5);
    assert_eq!(written["radio_stations"][0]["id"].as_str().map(str::len), Some(26));
    assert_eq!(
        written["agent_conversation_messages"][0]["tool_results"][0]["result"],
        "ok"
    );
    // Rows written at the same instant have the same whole-second timestamps.
    let created_at = &written["playlists"][0]["created_at"];
    assert_eq!(&written["playlists"][0]["updated_at"], created_at);
    assert!(!created_at.as_str().expect("a timestamp").contains('.'), "{created_at}");

    // JSON columns hold what PHP's json_encode writes.
    let playlist_id = written["playlists"][0]["id"].as_str().expect("a playlist ID");
    let rules = db::query!("SELECT rules FROM playlists WHERE id = {playlist_id}")
        .scalar::<String>()
        .await?
        .expect("rules");
    assert!(rules.contains(r#""value":["Sigur R\u00f3s\/AC"]"#), "{rules}");
    let favorite_id = written["favorites"][0]["id"].as_i64().expect("a favorite ID");
    let favorite_type = db::query!("SELECT favoriteable_type FROM favorites WHERE id = {favorite_id}")
        .scalar::<String>()
        .await?;
    assert_eq!(favorite_type.as_deref(), Some("album"));
    let state = db::query!("SELECT state FROM podcast_user ORDER BY id DESC")
        .scalar::<String>()
        .await?;
    assert_eq!(
        state.as_deref(),
        Some(r#"{"current_episode":"episode-9","progresses":{"episode-9":61.5}}"#)
    );

    Ok(())
}

#[laravel::test(app = app::testing::php_final_fixture)]
async fn json_columns_read_the_way_phps_casts_do(_app: Application) -> laravel::Result<()> {
    let mut playlist = Playlist::query().first_or_fail().await?;
    let id = playlist.id.clone();
    let read_rules = async |rules: &str| -> laravel::Result<Option<Vec<SmartPlaylistRuleGroup>>> {
        db::query!("UPDATE playlists SET rules = {rules} WHERE id = {id}")
            .statement()
            .await?;

        Ok(Playlist::find_or_fail(id.clone()).await?.rules.into_inner())
    };

    // PHP's SmartPlaylistRulesCast reads NULL, and rules that fail SmartPlaylistRule::assertConfig,
    // as no rules.
    let group = r#"{"id":"7f4a0b1c-2d3e-4f50-8a6b-7c8d9e0f1a2b","rules":[RULE]}"#;
    for rule in [
        r#"{"model":"title","operator":"is","value":["a","b"]}"#,
        r#"{"model":"title","operator":"isBetween","value":["a"]}"#,
        r#"{"model":"length","operator":"is","value":["long"]}"#,
        r#"{"model":"created_at","operator":"is","value":["2024-13-01"]}"#,
        r#"{"model":"title","operator":"inLast","value":["7.5"]}"#,
        r#"{"model":"title","operator":"is","value":[1]}"#,
        r#"{"model":"bpm","operator":"is","value":["1"]}"#,
        r#"{"id":"rule-1","model":"title","operator":"is","value":["a"]}"#,
    ] {
        assert_eq!(
            read_rules(&format!("[{}]", group.replace("RULE", rule))).await?,
            None,
            "{rule}"
        );
    }
    assert_eq!(read_rules(r#"[{"id":"not-a-uuid","rules":[]}]"#).await?, None);
    assert_eq!(read_rules("not JSON").await?, None);

    // A rule without an ID gets one, and numeric strings count as numbers.
    let groups = read_rules(&format!(
        "[{}]",
        group.replace(
            "RULE",
            r#"{"model":"year","operator":"isGreaterThan","value":[" 1999"]}"#
        )
    ))
    .await?
    .expect("valid rules");
    assert_eq!(groups[0].rules[0].id.len(), 36);
    assert_eq!(groups[0].rules[0].model, SmartPlaylistModel::Year);

    // An empty list is a playlist with rules but no groups, which isn't smart.
    assert_eq!(read_rules("[]").await?, Some(vec![]));
    playlist.refresh().await?;
    assert!(!playlist.is_smart());

    // Podcast columns fall back to Poddle's defaults, and a podcast type it doesn't know is none.
    let metadata = r#"{"locked":true,"type":"weekly"}"#;
    db::query!("UPDATE podcasts SET categories = 'oops', metadata = {metadata}")
        .statement()
        .await?;
    let podcast = Podcast::query().first_or_fail().await?;
    assert!(podcast.categories.is_empty());
    assert!(podcast.metadata.locked);
    assert_eq!(podcast.metadata.kind, None);
    assert!(!podcast.metadata.complete);

    // PHP writes an empty progress list as `[]`.
    let empty = r#"{"current_episode":null,"progresses":[]}"#;
    db::query!("UPDATE podcast_user SET state = {empty}")
        .statement()
        .await?;
    let mut subscription = PodcastUser::query().first_or_fail().await?;
    assert_eq!(*subscription.state, PodcastState::default());
    let mut state = subscription.state.clone();
    state.current_episode = Some("episode-1".into());
    update!(subscription { state }).await?;
    let id = subscription.id;
    let stored = db::query!("SELECT state FROM podcast_user WHERE id = {id}")
        .scalar::<String>()
        .await?;
    assert_eq!(
        stored.as_deref(),
        Some(r#"{"current_episode":"episode-1","progresses":[]}"#)
    );

    Ok(())
}

#[laravel::test(app = app::testing::php_final_fixture)]
async fn a_collaboration_token_expires_after_a_week(_app: Application) -> laravel::Result<()> {
    let playlist = Playlist::query().first_or_fail().await?;
    let token = async |hours: i64| {
        create!(PlaylistCollaborationToken {
            playlist: &playlist,
            token: laravel::str::uuid().to_string(),
            created: app::models::now() - laravel::time::SignedDuration::from_hours(hours),
        })
        .await
    };

    assert!(!token(167).await?.expired());
    assert!(token(169).await?.expired());

    Ok(())
}

/// PHP writes a row of every model on a database of its own, Rust reads them, then Rust writes a
/// row of every model and PHP reads them. It runs only where PHP and the legacy checkout are.
#[laravel::test]
async fn php_and_rust_read_each_others_rows(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_models_activity") else {
        return Ok(());
    };
    let legacy = app::testing::legacy_php().expect("PHP and the legacy checkout");
    let legacy = legacy.to_str().expect("a UTF-8 path");
    let php = |args: &[&str]| -> Value {
        let output = shared.php(&legacy_script(), &[&[legacy], args].concat(), "");
        serde_json::from_str(&output).expect("models.php prints JSON")
    };

    let written = php(&["write-activity"]);
    let (written, keys) = shared
        .app()
        .scope(async || -> laravel::Result<(Value, Value)> {
            for (table, rows) in written["rows"].as_object().expect("rows by table") {
                for row in rows.as_array().expect("a list of rows") {
                    assert_eq!(
                        &read(table, &row[key_of(table)]).await?,
                        row,
                        "Rust reads PHP's {table}"
                    );
                }
            }

            let ids = Ids::load().await?;
            let written = write_every_model(&ids).await?;
            let keys: serde_json::Map<String, Value> = written
                .as_object()
                .expect("rows by table")
                .iter()
                .map(|(table, rows)| {
                    let keys = rows.as_array().expect("a list of rows").iter();
                    (table.clone(), keys.map(|row| row[key_of(table)].clone()).collect())
                })
                .collect();

            Ok((written, Value::Object(keys)))
        })
        .await?;

    let read = php(&["export", &keys.to_string()]);
    for (table, rows) in written.as_object().expect("rows by table") {
        assert_eq!(&read["rows"][table], rows, "PHP reads Rust's {table}");
    }

    let favorite = &written["favorites"][0]["id"];
    assert_eq!(read["checks"]["favoriteables"][favorite.to_string()], "Album");
    let playlist = &written["playlists"][0];
    let checks = &read["checks"]["playlists"][playlist["id"].as_str().expect("an ID")];
    assert_eq!(checks["is_smart"], true);
    assert_eq!(checks["owner"], "admin@koel.test");
    assert_eq!(checks["folders"], json!([written["playlist_folders"][1]["id"]]));
    assert_eq!(checks["songs"], json!([written["playlist_song"][0]["song_id"]]));
    let token = written["playlist_collaboration_tokens"][0]["id"].to_string();
    assert_eq!(read["checks"]["tokens"][token], false);

    Ok(())
}

/// The fixture rows Rust's writes point at.
struct Ids {
    admin: i64,
    user: i64,
    songs: Vec<UuidKey>,
    album: String,
}

impl Ids {
    async fn load() -> laravel::Result<Self> {
        let user = async |email: &str| -> laravel::Result<i64> {
            Ok(db::query!("SELECT id FROM users WHERE email = {email}")
                .scalar::<i64>()
                .await?
                .expect("the fixture user"))
        };
        let songs = db::query!("SELECT id FROM songs ORDER BY id")
            .select()
            .await?
            .iter()
            .map(|row| row.try_get::<String>("id").map(UuidKey::new))
            .collect::<laravel::Result<_>>()?;

        Ok(Self {
            admin: user("admin@koel.test").await?,
            user: user("user@koel.test").await?,
            songs,
            album: db::query!("SELECT id FROM albums ORDER BY id")
                .scalar::<String>()
                .await?
                .expect("the fixture album"),
        })
    }
}

/// Writes a row of every model, and returns each as Rust serializes it after reading it back,
/// by table.
async fn write_every_model(ids: &Ids) -> laravel::Result<Value> {
    let rules = JsonText(Some(rule_groups()));
    let playlist = create!(Playlist {
        name: "Rust smart playlist — ünïcode/slashes",
        description: "Written by Rust",
        rules,
        cover: "cover.webp",
        ..
    })
    .await?;
    let owner = create!(PlaylistUser {
        user_id: ids.admin,
        playlist: &playlist,
        role: PlaylistRole::Owner,
        position: 5,
    })
    .await?;
    let song = create!(PlaylistSong {
        playlist: &playlist,
        song_id: &ids.songs[0],
        user_id: ids.admin,
        position: 2,
    })
    .await?;
    let parent = create!(PlaylistFolder {
        name: "Rust folder",
        user_id: ids.admin,
        ..
    })
    .await?;
    let folder = create!(PlaylistFolder {
        name: "Rust subfolder",
        user_id: ids.admin,
        parent: &parent,
        ..
    })
    .await?;
    folder.playlists().attach(&playlist).await?;
    let token = create!(PlaylistCollaborationToken {
        playlist: &playlist,
        token: laravel::str::uuid().to_string(),
    })
    .await?;
    // A user favorites an album once; the fixture and PHP's rows may have it already.
    Favorite::query()
        .filter(Favorite::user_id.eq(ids.user) & Favorite::favoriteable_id.eq(&ids.album))
        .delete()
        .await?;
    let favorite = create!(Favorite {
        user_id: ids.user,
        favoriteable_id: &ids.album,
        favoriteable_type: FavoriteableType::Album,
        position: 4,
    })
    .await?;
    let rating = create!(Rating {
        user_id: ids.user,
        rateable_id: &ids.album,
        rateable_type: RateableType::Album,
        rating: 5,
    })
    .await?;
    let interaction = create!(Interaction {
        user_id: ids.user,
        song_id: &ids.songs[1],
        play_count: 3,
        last_played_at: app::models::now(),
    })
    .await?;
    let play = create!(Play {
        user_id: ids.user,
        song_id: &ids.songs[1],
        played_at: app::models::now(),
    })
    .await?;
    let queue = create!(QueueState {
        user_id: ids.admin,
        song_ids: JsonText(ids.songs.iter().rev().map(ToString::to_string).collect()),
        current_song_id: &ids.songs[1],
        playback_position: 17,
        changed_by: "Rust client/1.0",
    })
    .await?;
    let hidden = create!(HiddenSong {
        user_id: ids.admin,
        song_id: &ids.songs[2]
    })
    .await?;
    let metadata = JsonText(ChannelMetadata {
        locked: false,
        guid: Some("rust-guid".into()),
        author: Some("Rüst".into()),
        copyright: Some("© Rust".into()),
        txts: vec![Txt {
            content: "verify=rust".into(),
            purpose: None,
        }],
        fundings: vec![Funding {
            url: "https://rust.koel.test/fund".into(),
            text: "Fund Rust".into(),
        }],
        kind: Some(PodcastType::Episodic),
        complete: true,
    });
    let categories = JsonText(vec![Category {
        text: "Technology".into(),
        sub_category: Some(Box::new(Category {
            text: "Software How-To".into(),
            sub_category: None,
        })),
    }]);
    let podcast = create!(Podcast {
        url: "https://rust.koel.test/feed.xml",
        link: "https://rust.koel.test/",
        title: "Rust podcast",
        image: "https://rust.koel.test/cover.jpg",
        author: None::<String>,
        description: "Written by Rust",
        categories,
        explicit: true,
        language: "is",
        metadata,
        added_by: ids.admin,
        last_synced_at: app::models::now(),
        ..
    })
    .await?;
    let state = JsonText(PodcastState {
        current_episode: Some("episode-9".into()),
        progresses: [(
            "episode-9".to_owned(),
            serde_json::Number::from_f64(61.5).expect("a number"),
        )]
        .into(),
    });
    let subscription = create!(PodcastUser {
        user_id: ids.user,
        podcast: &podcast,
        state
    })
    .await?;
    let station = create!(RadioStation {
        user_id: ids.user,
        name: "Rust radio",
        url: "https://rust.koel.test/stream",
        description: "Ünïcode/radio",
        is_public: true,
        ..
    })
    .await?;
    let embed = create!(Embed {
        user_id: ids.admin,
        embeddable_id: playlist.id.to_string(),
        embeddable_type: EmbeddableType::Playlist,
        ..
    })
    .await?;
    let cache = create!(EncyclopediaCache {
        key: "laravelrust-album-info",
        value: r#"s:4:"Rust";"#,
        expiration: 2_000_000_000,
    })
    .await?;
    let conversation = create!(AgentConversation {
        user_id: ids.admin,
        title: "Rust conversation",
        ..
    })
    .await?;
    let message = create!(AgentConversationMessage {
        conversation: &conversation,
        user_id: ids.admin,
        agent: r"App\Ai\Agents\Koel",
        role: "user",
        content: "Play something/anything",
        attachments: JsonText(json!([])),
        tool_calls: JsonText(json!([])),
        tool_results: JsonText(json!([{"id": "call-1", "result": "ok"}])),
        usage: JsonText(json!({"prompt_tokens": 1})),
        // PHP's array cast reads `{}` as `[]`, so an empty object wouldn't come back the same.
        meta: JsonText(json!({"provider": "rust"})),
        ..
    })
    .await?;

    let mut rows = serde_json::Map::new();
    let mut add = async |table: &str, key: Value| -> laravel::Result<()> {
        let row = read(table, &key).await?;
        rows.entry(table)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .expect("a list of rows")
            .push(row);

        Ok(())
    };
    add("playlists", json!(playlist.id)).await?;
    add("playlist_user", json!(owner.id)).await?;
    add("playlist_song", json!(song.id)).await?;
    add("playlist_folders", json!(parent.id)).await?;
    add("playlist_folders", json!(folder.id)).await?;
    add("playlist_collaboration_tokens", json!(token.id)).await?;
    add("favorites", json!(favorite.id)).await?;
    add("ratings", json!(rating.id)).await?;
    add("interactions", json!(interaction.id)).await?;
    add("plays", json!(play.id)).await?;
    add("queue_states", json!(queue.id)).await?;
    add("hidden_songs", json!(hidden.id)).await?;
    add("podcasts", json!(podcast.id)).await?;
    add("podcast_user", json!(subscription.id)).await?;
    add("radio_stations", json!(station.id)).await?;
    add("embeds", json!(embed.id)).await?;
    add("encyclopedia_cache", json!(cache.key)).await?;
    add("agent_conversations", json!(conversation.id)).await?;
    add("agent_conversation_messages", json!(message.id)).await?;

    Ok(Value::Object(rows))
}

fn key_of(table: &str) -> &'static str {
    if table == "encyclopedia_cache" { "key" } else { "id" }
}

/// A row as Rust's model for the table reads it, serialized.
async fn read(table: &str, key: &Value) -> laravel::Result<Value> {
    let text = || key.as_str().expect("a text key").to_owned();
    let uuid = || UuidKey::new(text());
    let ulid = || UlidKey::new(text());
    let number = || key.as_i64().expect("an integer key");

    Ok(match table {
        "playlists" => json!(Playlist::find_or_fail(uuid()).await?),
        "playlist_user" => json!(PlaylistUser::find_or_fail(number()).await?),
        "playlist_song" => json!(PlaylistSong::find_or_fail(number()).await?),
        "playlist_folders" => json!(PlaylistFolder::find_or_fail(uuid()).await?),
        "playlist_collaboration_tokens" => json!(PlaylistCollaborationToken::find_or_fail(number()).await?),
        "favorites" => json!(Favorite::find_or_fail(number()).await?),
        "ratings" => json!(Rating::find_or_fail(number()).await?),
        "interactions" => json!(Interaction::find_or_fail(number()).await?),
        "plays" => json!(Play::find_or_fail(number()).await?),
        "queue_states" => json!(QueueState::find_or_fail(number()).await?),
        "hidden_songs" => json!(HiddenSong::find_or_fail(number()).await?),
        "podcasts" => json!(Podcast::find_or_fail(uuid()).await?),
        "podcast_user" => json!(PodcastUser::find_or_fail(number()).await?),
        "radio_stations" => json!(RadioStation::find_or_fail(ulid()).await?),
        "embeds" => json!(Embed::find_or_fail(ulid()).await?),
        "encyclopedia_cache" => json!(EncyclopediaCache::find_or_fail(text()).await?),
        "agent_conversations" => json!(AgentConversation::find_or_fail(uuid()).await?),
        "agent_conversation_messages" => json!(AgentConversationMessage::find_or_fail(uuid()).await?),
        _ => panic!("no model for `{table}`"),
    })
}

fn legacy_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/php/models.php")
}
