//! The smart playlist rule engine (app/Values/SmartPlaylist, SongRepository::getBySmartPlaylist and
//! getSmartPlaylistStats). Ports tests/Integration/Services/Playlist/SmartPlaylistServiceTest.php,
//! its KoelPlus variant and tests/Unit/Rules/ValidSmartPlaylistRulePayloadTest.php. Then, where
//! PHP is present, runs every rule model with every operator through PHP's SmartPlaylistService
//! and Rust on one database and compares the song ids, their order and the stats.

use std::path::PathBuf;

use app::enums::Edition;
use app::helpers::{TestableIdentifier, Uuid};
use app::models::*;
use app::queries::Viewer;
use app::repositories::songs::{self, SmartPlaylistStats};
use app::rules::ValidSmartPlaylistRulePayload;
use app::testing::SharedDatabase;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::time::civil::DateTime;
use laravel::validation::{Rule, Rules};
use serde_json::{Map, Value, json};

fn days_ago(days: i64) -> DateTime {
    now().checked_sub(days.days()).unwrap()
}

fn rule(model: &str, operator: &str, value: Value) -> Value {
    json!({"id": Uuid::generate(), "model": model, "operator": operator, "value": value})
}

/// One group per list of rules.
fn groups(groups: &[&[Value]]) -> Value {
    Value::Array(
        groups
            .iter()
            .map(|rules| json!({"id": Uuid::generate(), "rules": rules}))
            .collect(),
    )
}

fn single(model: &str, operator: &str, value: Value) -> Value {
    groups(&[&[rule(model, operator, value)]])
}

async fn smart_playlist(owner: &User, rules: Value) -> laravel::Result<Playlist> {
    let rules: Vec<SmartPlaylistRuleGroup> = serde_json::from_value(rules).expect("valid rules");

    create!(Playlist::factory().owned_by(owner) { rules: JsonText(Some(rules)) }).await
}

/// `assertMatchesAgainstRules`: the ids of the songs the rules give `owner`, sorted.
async fn matching(rules: Value, owner: &User, edition: Edition) -> laravel::Result<Vec<String>> {
    let playlist = smart_playlist(owner, rules).await?;
    let viewer = Viewer::new(owner, edition).await?;
    let mut ids: Vec<String> = songs::get_by_smart_playlist(&playlist, &viewer)
        .await?
        .iter()
        .map(|row| row.id.to_string())
        .collect();
    ids.sort();
    Ok(ids)
}

async fn community(rules: Value) -> laravel::Result<Vec<String>> {
    matching(rules, &User::factory().create().await?, Edition::Community).await
}

fn ids(songs: &[&Song]) -> Vec<String> {
    let mut ids: Vec<String> = songs.iter().map(|song| song.id.to_string()).collect();
    ids.sort();
    ids
}

async fn titled(title: &str) -> laravel::Result<Song> {
    create!(Song::factory() { raw_title: title }).await
}

#[laravel::test]
async fn title_operators(_app: Application) -> laravel::Result<()> {
    let something = titled("Foo Something").await?;
    let bar = titled("Bar Something").await?;
    let nothing = titled("Foo Nothing").await?;

    let cases = [
        ("is", "Foo Something", vec![&something]),
        ("isNot", "Bar Something", vec![&something, &nothing]),
        ("contains", "Some", vec![&something, &bar]),
        ("notContain", "Nothing", vec![&something, &bar]),
        ("beginsWith", "Foo", vec![&something, &nothing]),
        ("endsWith", "Something", vec![&something, &bar]),
    ];
    for (operator, value, expected) in cases {
        assert_eq!(
            community(single("title", operator, json!([value]))).await?,
            ids(&expected),
            "{operator}"
        );
    }

    Ok(())
}

#[laravel::test]
async fn album_artist_and_genre_is(_app: Application) -> laravel::Result<()> {
    let album = create!(Album::factory() { raw_name: "Foo Album" }).await?;
    let on_album = create!(Song::factory() { album: &album }).await?;
    let by_artist = create!(Song::factory() { artist_name: "Foo Artist" }).await?;
    let genre = create!(Genre::factory() { name: "Foo Genre" }).await?;
    let in_genre = Song::factory().create().await?;
    in_genre.genres().attach(&[genre.id]).await?;

    assert_eq!(
        community(single("album.name", "is", json!(["Foo Album"]))).await?,
        ids(&[&on_album])
    );
    assert_eq!(
        community(single("artist.name", "is", json!(["Foo Artist"]))).await?,
        ids(&[&by_artist])
    );
    assert_eq!(
        community(single("genre", "is", json!(["Foo Genre"]))).await?,
        ids(&[&in_genre])
    );
    // genreIsNot: songs without that genre, including songs without any.
    assert_eq!(
        community(single("genre", "isNot", json!(["Foo Genre"]))).await?,
        ids(&[&on_album, &by_artist])
    );

    Ok(())
}

#[laravel::test]
async fn year_and_length_comparisons(_app: Application) -> laravel::Result<()> {
    let song = async |year: i32, length: f64| create!(Song::factory() { year: year, length: length }).await;
    let y2030 = song(2030, 300.0).await?;
    let y2022 = song(2022, 200.0).await?;
    let y1991 = song(1991, 100.0).await?;
    let y1980 = song(1980, 100.0).await?;
    let y1978 = song(1978, 100.0).await?;

    assert_eq!(
        community(single("year", "isGreaterThan", json!([2021]))).await?,
        ids(&[&y2030, &y2022])
    );
    assert_eq!(
        community(single("year", "isLessThan", json!([1981]))).await?,
        ids(&[&y1980, &y1978])
    );
    assert_eq!(
        community(single("year", "isBetween", json!([1970, 1985]))).await?,
        ids(&[&y1980, &y1978])
    );
    assert_eq!(
        community(single("length", "isGreaterThan", json!([199]))).await?,
        ids(&[&y2030, &y2022])
    );
    assert_eq!(
        community(single("length", "isBetween", json!([199, 301]))).await?,
        ids(&[&y2030, &y2022])
    );
    assert_eq!(
        community(single("year", "isNot", json!([1991]))).await?.len(),
        4,
        "{y1991:?}"
    );

    Ok(())
}

#[laravel::test]
async fn play_count_and_last_played(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let play = async |song: &Song, count: i64, at: DateTime| {
        create!(Interaction::factory() { song: song, user: &user, play_count: count, last_played_at: at }).await
    };

    let often = Song::factory().create().await?;
    let sometimes = Song::factory().create().await?;
    play(&often, 1000, days_ago(2)).await?;
    play(&sometimes, 500, days_ago(4)).await?;
    let never = Song::factory().create().await?;
    let today = Song::factory().create().await?;
    play(&today, 1, now()).await?;

    let playlist_of = async |rules| matching(rules, &user, Edition::Community).await;

    assert_eq!(
        playlist_of(single("interactions.play_count", "isGreaterThan", json!([999]))).await?,
        ids(&[&often])
    );
    assert_eq!(
        playlist_of(single("interactions.last_played_at", "inLast", json!([3]))).await?,
        ids(&[&often, &today])
    );
    // lastPlayedNotInLast and countNeverPlayedSongsAsNotPlayedLately.
    assert_eq!(
        playlist_of(single("interactions.last_played_at", "notInLast", json!([3]))).await?,
        ids(&[&sometimes, &never])
    );
    let today_date = now().date().strftime("%Y-%m-%d").to_string();
    assert_eq!(
        playlist_of(single("interactions.last_played_at", "is", json!([today_date]))).await?,
        ids(&[&today])
    );

    Ok(())
}

#[laravel::test]
async fn date_added(_app: Application) -> laravel::Result<()> {
    let added = async |at: DateTime| create!(Song::factory() { created: at }).await;
    let yesterday = added(days_ago(1)).await?;
    let today = added(now().date().to_datetime(laravel::time::civil::Time::midnight())).await?;
    let four_days = added(days_ago(4)).await?;
    let five_days = added(days_ago(5)).await?;

    assert_eq!(
        community(single("created_at", "inLast", json!([3]))).await?,
        ids(&[&yesterday, &today])
    );
    assert_eq!(
        community(single("created_at", "notInLast", json!([3]))).await?,
        ids(&[&four_days, &five_days])
    );

    Ok(())
}

#[laravel::test]
async fn include_the_whole_last_day_of_a_date_range(_app: Application) -> laravel::Result<()> {
    let at = |text: &str| DateTime::strptime("%Y-%m-%d %H:%M:%S", text).unwrap();
    let inside = create!(Song::factory() { created: at("2026-10-05 18:00:00") }).await?;
    create!(Song::factory() { created: at("2026-10-06 18:00:00") }).await?;

    assert_eq!(
        community(single("created_at", "isBetween", json!(["2026-10-01", "2026-10-05"]))).await?,
        ids(&[&inside])
    );

    Ok(())
}

#[laravel::test]
async fn keep_episodes_out_of_every_rule_group(_app: Application) -> laravel::Result<()> {
    let foo = titled("Foo").await?;
    let bar = titled("Bar").await?;
    create!(Song::factory().as_episode() { raw_title: "Bar" }).await?;

    let rules = groups(&[
        &[rule("title", "is", json!(["Foo"]))],
        &[rule("title", "is", json!(["Bar"]))],
    ]);
    assert_eq!(community(rules).await?, ids(&[&foo, &bar]));

    Ok(())
}

#[laravel::test]
async fn match_text_regardless_of_case(_app: Application) -> laravel::Result<()> {
    let foo = titled("Foo Something").await?;
    titled("Bar Something").await?;
    let bjork = create!(Song::factory() { artist_name: "Björk" }).await?;
    create!(Song::factory() { artist_name: "Beck" }).await?;

    assert_eq!(
        community(single("title", "is", json!(["foo something"]))).await?,
        ids(&[&foo])
    );
    // matchNonAsciiTextRegardlessOfAsciiCase
    for (operator, value) in [("is", "bJÖRK"), ("beginsWith", "bJÖ")] {
        assert_eq!(
            community(single("artist.name", operator, json!([value]))).await?,
            ids(&[&bjork]),
            "{operator}"
        );
    }

    Ok(())
}

#[laravel::test]
async fn rules_in_one_group_all_apply(_app: Application) -> laravel::Result<()> {
    let both = create!(Song::factory() { raw_title: "Foo", year: 2000 }).await?;
    create!(Song::factory() { raw_title: "Foo", year: 1990 }).await?;
    create!(Song::factory() { raw_title: "Bar", year: 2000 }).await?;

    let rules = groups(&[&[
        rule("title", "is", json!(["Foo"])),
        rule("year", "isGreaterThan", json!([1995])),
    ]]);
    assert_eq!(community(rules).await?, ids(&[&both]));

    Ok(())
}

/// The KoelPlus variant: other users' private songs stay out, and so do the viewer's hidden ones.
#[laravel::test]
async fn keep_other_users_private_and_hidden_songs_out(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let someone_else = User::factory().create().await?;
    let own = create!(Song::factory().private() { owner_id: user.id, raw_title: "Foo" }).await?;
    let public = create!(Song::factory().public() { owner_id: someone_else.id, raw_title: "Bar" }).await?;
    create!(Song::factory().private() { owner_id: someone_else.id, raw_title: "Bar" }).await?;
    let hidden = create!(Song::factory() { owner_id: user.id, raw_title: "Foo" }).await?;
    create!(HiddenSong {
        user_id: user.id,
        song_id: &hidden.id
    })
    .await?;

    let rules = groups(&[
        &[rule("title", "is", json!(["Foo"]))],
        &[rule("title", "is", json!(["Bar"]))],
    ]);
    assert_eq!(matching(rules, &user, Edition::Plus).await?, ids(&[&own, &public]));

    Ok(())
}

#[laravel::test]
async fn stats_and_get_by_playlist(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let viewer = Viewer::new(&user, Edition::Community).await?;
    create!(Song::factory() { raw_title: "Foo", length: 100.5 }).await?;
    create!(Song::factory() { raw_title: "Foo", length: 20.25 }).await?;
    titled("Bar").await?;

    let playlist = smart_playlist(&user, single("title", "is", json!(["Foo"]))).await?;
    assert_eq!(
        songs::get_smart_playlist_stats(&playlist, &viewer).await?,
        SmartPlaylistStats {
            count: 2,
            length: 120.75
        }
    );
    let rows = songs::get_by_playlist(&playlist, &viewer).await?;
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.collaborator.is_none() && row.added_at.is_none())
    );

    let empty = smart_playlist(&user, single("title", "is", json!(["Nothing"]))).await?;
    assert_eq!(
        songs::get_smart_playlist_stats(&empty, &viewer).await?,
        SmartPlaylistStats { count: 0, length: 0.0 }
    );

    let standard = Playlist::factory().owned_by(&user).create().await?;
    assert!(songs::get_by_smart_playlist(&standard, &viewer).await.is_err());
    assert!(songs::get_smart_playlist_stats(&standard, &viewer).await.is_err());
    assert!(songs::get_by_playlist(&standard, &viewer).await?.is_empty());

    Ok(())
}

fn payload(model: &str, operator: &str, value: Value) -> Value {
    json!([{
        "id": "2a4548cd-c67f-44d4-8fec-34ff75c8a026",
        "rules": [{"id": "45368b8f-fec8-4b72-b826-6b295af0da65", "model": model, "operator": operator, "value": value}],
    }])
}

async fn validates(rules: Value) -> bool {
    let mut input = Map::new();
    input.insert("rules".into(), rules);
    Rules::new()
        .field("rules", [Rule::custom(ValidSmartPlaylistRulePayload)])
        .validate(&input)
        .await
        .is_ok()
}

#[laravel::test]
async fn validates_the_rule_payload(_app: Application) {
    let group = "2a4548cd-c67f-44d4-8fec-34ff75c8a026";
    let invalid = [
        ("invalid format", json!("foo")),
        ("invalid model", payload("foo", "contains", json!(["bar"]))),
        ("invalid operator", payload("artist.name", "<script>", json!(["bar"]))),
        ("values are not an array", payload("artist.name", "is", json!("bar"))),
        ("values are empty", payload("artist.name", "is", json!([]))),
        (
            "values item account exceeds 2",
            payload("artist.name", "is", json!(["bar", "baz", "qux"])),
        ),
        (
            "day count is not a number",
            payload("created_at", "inLast", json!(["last week"])),
        ),
        (
            "date is not a Y-m-d date",
            payload("created_at", "is", json!(["10/05/2026"])),
        ),
        (
            "number is not numeric",
            payload("year", "isGreaterThan", json!(["abc"])),
        ),
        ("range has one value", payload("year", "isBetween", json!([2000]))),
        // PHP reads a group or rule only from an array with keys.
        ("group is a list", json!([[group, []]])),
        (
            "rule is a list",
            json!([{"id": group, "rules": [["x", "title", "is", ["a"]]]}]),
        ),
        ("rules is a string", json!([{"id": group, "rules": "title"}])),
    ];
    for (name, rules) in invalid {
        assert!(!validates(rules).await, "{name}");
    }

    let valid = [
        ("one rule", payload("artist.name", "is", json!(["bar"]))),
        (
            "multiple rules",
            json!([{"id": group, "rules": [
                {"id": "45368b8f-fec8-4b72-b826-6b295af0da65", "model": "artist.name", "operator": "is", "value": ["bar"]},
                {"id": group, "model": "interactions.play_count", "operator": "isGreaterThan", "value": [50]},
            ]}]),
        ),
        (
            "multiple groups",
            json!([
                {"id": "54989bb8-9e4f-4f6e-a28f-320834f9435e", "rules": [
                    {"id": "59e95d10-e297-4f33-b2d8-de55e64a02fa", "model": "artist.name", "operator": "is", "value": ["bar"]},
                    {"id": "fefa409c-5539-4612-949f-47f71d06c828", "model": "interactions.play_count", "operator": "isGreaterThan", "value": [50]},
                ]},
                {"id": "45b23131-ece6-4461-8c1b-4d865f06a395", "rules": [
                    {"id": "e3e2f1cc-bde1-43fc-9fb2-96ea7d64412c", "model": "album.name", "operator": "contains", "value": ["bar"]},
                    {"id": "39bba5c4-e9cb-4b72-a241-6b7c6cc14c3c", "model": "interactions.play_count", "operator": "isBetween", "value": [10, 100]},
                ]},
            ]),
        ),
        // Arr::wrap(null) is no groups, and a group may leave out its rules or have none.
        ("no groups", json!([])),
        (
            "a group without rules",
            json!([{"id": group}, {"id": group, "rules": null}]),
        ),
    ];
    for (name, rules) in valid {
        assert!(validates(rules).await, "{name}");
    }

    // A rule keeps a falsy id as PHP does, and gets a new one only without any.
    let read = |id: Value| {
        serde_json::from_value::<Vec<SmartPlaylistRuleGroup>>(json!([{"id": group, "rules": [
            {"id": id, "model": "title", "operator": "is", "value": ["a"]}
        ]}]))
        .map(|groups| groups[0].rules[0].id.clone())
    };
    assert_eq!(read(json!("")).unwrap(), "");
    assert_eq!(read(json!(0)).unwrap(), "0");
    assert_eq!(read(Value::Null).unwrap().len(), 36);
    assert!(read(json!(5)).is_err());
}

/// Every model with every operator, values of the kind each takes, plus combinations. Dates are
/// relative to `today`, the seed's date.
fn comparison_rules(today: &str, user_id: i64) -> Vec<(String, Value)> {
    let mut playlists = Vec::new();
    let operators = [
        "is",
        "isNot",
        "contains",
        "notContain",
        "isBetween",
        "isGreaterThan",
        "isLessThan",
        "beginsWith",
        "endsWith",
        "inLast",
        "notInLast",
        "isNotBetween",
    ];
    let text = |model: &str, operator: &str| -> Vec<Value> {
        let single = |value: &str| vec![json!([value])];
        match (model, operator) {
            (_, "inLast" | "notInLast") => vec![json!([3])],
            (_, "isBetween" | "isNotBetween") => vec![json!(["b", "m"])],
            ("title", "is" | "isNot") => vec![json!(["foo SOMETHING"]), json!(["ÜNÏCODE ärger"])],
            ("title", "contains" | "notContain") => vec![json!(["Some"]), json!(["100%"]), json!(["r_s"])],
            ("title", _) => single("foo"),
            ("album.name", _) => vec![json!(["ágætis BYRJUN"]), json!(["Foo"])],
            ("artist.name", "is" | "isNot") => vec![json!(["bJÖRK"]), json!(["SIGUR rós"])],
            ("artist.name", _) => vec![json!(["bJÖ"]), json!(["ck"])],
            (_, _) => vec![json!(["Rock"]), json!(["ja"])],
        }
    };
    let numeric = |model: &str, operator: &str| -> Vec<Value> {
        let (low, high, one) = match model {
            "year" => (1980, 2000, 1999),
            "length" => (150, 250, 200),
            _ => (1, 10, 5),
        };
        match operator {
            "inLast" | "notInLast" => vec![json!([3])],
            "isBetween" | "isNotBetween" => vec![json!([low, high]), json!([low.to_string(), high.to_string()])],
            "contains" | "notContain" | "beginsWith" | "endsWith" => vec![json!(["9"]), json!([1])],
            // A number sent as text is bound as text, which SQLite compares as text with the
            // play count's COALESCE.
            _ => vec![json!([one]), json!([one.to_string()]), json!([f64::from(one) + 0.5])],
        }
    };
    let date = |operator: &str| -> Vec<Value> {
        match operator {
            "inLast" | "notInLast" => vec![json!([3]), json!(["2"])],
            "isBetween" | "isNotBetween" => vec![json!(["2026-10-01", "2026-10-05"]), json!([today, today])],
            _ => vec![json!(["2026-10-05"]), json!([today])],
        }
    };

    let models = [
        "title",
        "album.name",
        "artist.name",
        "genre",
        "year",
        "length",
        "interactions.play_count",
        "created_at",
        "updated_at",
        "interactions.last_played_at",
    ];
    for model in models {
        for operator in operators {
            let values = match model {
                "title" | "album.name" | "artist.name" | "genre" => text(model, operator),
                "created_at" | "updated_at" | "interactions.last_played_at" => date(operator),
                _ => numeric(model, operator),
            };
            for (index, value) in values.into_iter().enumerate() {
                playlists.push((format!("{model}.{operator}.{index}"), single(model, operator, value)));
            }
        }
    }

    for operator in ["is", "isNot"] {
        playlists.push((
            format!("interactions.user_id.{operator}"),
            single("interactions.user_id", operator, json!([user_id.to_string()])),
        ));
    }
    playlists.push((
        "groups.or_and".into(),
        groups(&[
            &[
                rule("title", "contains", json!(["foo"])),
                rule("year", "isNot", json!([2020])),
            ],
            &[
                rule("genre", "isNot", json!(["Rock"])),
                rule("length", "isLessThan", json!([150])),
            ],
        ]),
    ));
    // A group without rules adds nothing; with nothing else, every song matches.
    playlists.push((
        "groups.empty_and_title".into(),
        json!([{"id": Uuid::generate(), "rules": []}, single("title", "is", json!(["Foo"]))[0]]),
    ));
    playlists.push((
        "groups.only_empty".into(),
        json!([{"id": Uuid::generate(), "rules": []}]),
    ));

    playlists
}

/// The songs the comparison runs on: text in several cases and scripts, NULL years, dates on and
/// around day boundaries, genres, the owner's plays at several times, a hidden song, an episode,
/// and private songs of another user.
async fn seed_library(owner: &User, other: &User) -> laravel::Result<()> {
    let at = |text: &str| DateTime::strptime("%Y-%m-%d %H:%M:%S", text).unwrap();
    let rock = create!(Genre::factory() { name: "Rock" }).await?;
    let jazz = create!(Genre::factory() { name: "Jazz" }).await?;
    let agaetis = create!(Album::factory() { raw_name: "Ágætis byrjun" }).await?;
    let foo_album = create!(Album::factory() { raw_name: "Foo Album" }).await?;

    let titles = [
        "Foo Something",
        "foo something",
        "Bar Something",
        "Foo Nothing",
        "Ünïcode Ärger",
        "100% Pure",
        "Under_Score",
        "Björk Song",
        "Mmm",
        "Zebra",
    ];
    let years = [
        None,
        Some(1978),
        Some(1980),
        Some(1999),
        Some(2000),
        Some(2020),
        Some(2030),
    ];
    let created = [
        at("2026-10-05 18:00:00"),
        at("2026-10-06 00:00:00"),
        at("2026-10-01 00:00:00"),
        days_ago(1),
        days_ago(2),
        days_ago(4),
        now(),
    ];
    let artists = ["Björk", "Beck", "Sigur Rós", "Foo Fighters"];

    for (index, title) in titles.iter().enumerate() {
        for copy in 0..2 {
            let n = index * 2 + copy;
            let album = if n % 3 == 0 { &agaetis } else { &foo_album };
            let song = create!(Song::factory() {
                raw_title: *title,
                album: album,
                artist_name: artists[n % artists.len()],
                year: years[n % years.len()],
                length: 100.0 + 25.0 * (n % 8) as f64 + 0.5,
                created: created[n % created.len()],
                updated: created[(n + 3) % created.len()],
                owner_id: if n % 5 == 4 { other.id } else { owner.id },
                is_public: n % 10 != 9,
            })
            .await?;
            match n % 4 {
                0 => song.genres().attach(&[rock.id]).await?,
                1 => song.genres().attach(&[jazz.id]).await?,
                2 => song.genres().attach(&[rock.id, jazz.id]).await?,
                _ => {}
            }
            if n % 3 != 2 {
                let last_played = [
                    days_ago(2).checked_sub(1.hours()).unwrap(),
                    days_ago(4),
                    days_ago(7),
                    now().checked_sub(1.hours()).unwrap(),
                ][n % 4];
                create!(Interaction::factory() {
                    song: &song,
                    user: owner,
                    play_count: [0, 1, 5, 9, 1000][n % 5],
                    last_played_at: last_played,
                })
                .await?;
            }
            if n == 7 {
                create!(HiddenSong {
                    user_id: owner.id,
                    song_id: &song.id
                })
                .await?;
            }
        }
    }
    create!(Song::factory().as_episode() { raw_title: "Foo Something" }).await?;

    Ok(())
}

fn legacy_script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/smart_playlists/legacy.php")
}

fn outcome(result: laravel::Result<Value>) -> Value {
    result.unwrap_or_else(|_| json!("error"))
}

/// The acceptance check: every rule fixture through PHP's SmartPlaylistService and Rust on one
/// database (the PHP fixture dump plus the seed), for two users in both editions.
#[laravel::test]
async fn php_and_rust_return_the_same_songs_and_stats(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_smart_playlists_compare") else {
        return Ok(());
    };

    let (seed, rust) = shared
        .app()
        .scope(async || {
            let owner = User::factory().create().await?;
            let other = User::factory().create().await?;
            seed_library(&owner, &other).await?;

            let today = now().date().strftime("%Y-%m-%d").to_string();
            let mut playlists = Map::new();
            let mut loaded = Vec::new();
            for (name, rules) in comparison_rules(&today, owner.id) {
                let playlist = smart_playlist(&owner, rules).await?;
                playlists.insert(name.clone(), json!(playlist.id.to_string()));
                loaded.push((name, playlist));
            }

            let mut views = Map::new();
            for user in [&owner, &other] {
                let mut editions = Map::new();
                for (edition, name) in [(Edition::Plus, "plus"), (Edition::Community, "community")] {
                    let viewer = Viewer::new(user, edition).await?;
                    let mut results = Map::new();
                    for (playlist_name, playlist) in &loaded {
                        let ids = songs::get_by_smart_playlist(playlist, &viewer)
                            .await
                            .map(|rows| Value::Array(rows.iter().map(|row| json!(row.id.to_string())).collect()));
                        let stats = songs::get_smart_playlist_stats(playlist, &viewer)
                            .await
                            .map(|stats| json!({"count": stats.count, "length": stats.length}));
                        results.insert(
                            playlist_name.clone(),
                            json!({"ids": outcome(ids), "stats": outcome(stats)}),
                        );
                    }
                    editions.insert(name.into(), Value::Object(results));
                }
                views.insert(user.email.clone(), Value::Object(editions));
            }

            let seed = json!({"emails": [&owner.email, &other.email], "playlists": playlists});
            Ok::<_, laravel::Error>((seed, Value::Object(views)))
        })
        .await?;

    let output = shared.php(&legacy_script(), &[], &seed.to_string());
    let php: Value = serde_json::from_str(&output)
        .map_err(|error| laravel::Error::msg(format!("{error} in what legacy.php printed: {output:.3000}")))?;

    let mut compared = 0;
    let mut non_empty = 0;
    let mut differences = Vec::new();
    for email in seed["emails"].as_array().unwrap() {
        let email = email.as_str().unwrap();
        for edition in ["plus", "community"] {
            let (rust, php) = (&rust[email][edition], &php[email][edition]);
            assert_eq!(rust.as_object().unwrap().len(), php.as_object().unwrap().len());
            for (name, expected) in php.as_object().unwrap() {
                compared += 1;
                if expected["ids"].as_array().is_some_and(|ids| !ids.is_empty()) {
                    non_empty += 1;
                }
                if &rust[name] != expected {
                    differences.push(format!(
                        "{name} for {email} in {edition}:\n  Rust {}\n  PHP  {expected}",
                        rust[name]
                    ));
                }
            }
        }
    }

    assert!(
        differences.is_empty(),
        "{} of {compared} differ:\n{}",
        differences.len(),
        differences.join("\n")
    );
    // The fixtures select something: most playlists match some songs and none match all of them.
    assert!(non_empty * 2 > compared, "{non_empty} of {compared} match songs");

    Ok(())
}
