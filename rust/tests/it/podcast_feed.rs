//! The podcast feed parser against phanan/poddle: tests/fixtures/podcast/expected holds what poddle
//! makes of each feed (generate.php there writes it in the legacy app), and the Rust parser must
//! write the same JSON byte for byte, as koel stores it in podcasts.categories, podcasts.metadata
//! and songs.episode_metadata.

use std::fs;
use std::path::{Path, PathBuf};

use app::helpers::php_date;
use app::models::JsonText;
use app::services::podcast_feed::{FeedError, PodcastFeed};
use app::values::EpisodeMetadata;
use laravel::db::Value;
use serde_json::Value as Json;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/podcast")
}

/// Each feed generate.php reads, by name: koel's own podcast fixtures, then feeds/*.xml.
fn feeds() -> Vec<(String, PathBuf)> {
    let koel = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures");
    let mut feeds: Vec<_> = ["podcast", "podcast-stale-pubdate", "podcast-with-unsafe-enclosures"]
        .into_iter()
        .map(|name| (name.to_owned(), koel.join(format!("{name}.xml"))))
        .collect();
    let mut own: Vec<_> = fs::read_dir(fixtures().join("feeds"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .map(|path| (path.file_stem().unwrap().to_string_lossy().into_owned(), path))
        .collect();
    own.sort();
    feeds.extend(own);

    feeds
}

fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

#[test]
fn feeds_parse_as_poddle_parses_them() {
    let feeds = feeds();
    assert!(feeds.len() >= 10, "the feed fixtures are missing");

    for (name, path) in feeds {
        let expected = fixtures().join("expected").join(&name);
        assert!(expected.is_dir(), "{name}: run generate.php for the new feed");
        let feed = PodcastFeed::from_bytes(&fs::read(&path).unwrap());

        match feed.channel() {
            Ok(channel) => {
                assert_eq!(
                    Some(format!("{}\n", channel.to_json())),
                    read(&expected.join("channel.json")),
                    "{name}: channel"
                );
                let stored_categories = JsonText(channel.categories.clone()).encode().unwrap();
                assert_eq!(
                    Some(format!("{stored_categories}\n")),
                    read(&expected.join("categories.json")),
                    "{name}: podcasts.categories"
                );
                let stored_metadata = JsonText(channel.metadata.clone()).encode().unwrap();
                assert_eq!(
                    Some(format!("{stored_metadata}\n")),
                    read(&expected.join("metadata.json")),
                    "{name}: podcasts.metadata"
                );
            }
            Err(error) => assert!(
                expected.join("channel.error").exists(),
                "{name}: the channel failed: {error}"
            ),
        }

        match feed.episodes(true) {
            Ok(episodes) => {
                let expected = read(&expected.join("episodes.jsonl"))
                    .unwrap_or_else(|| panic!("{name}: reading episodes failed in PHP"));
                let expected: Vec<&str> = expected.lines().collect();
                let actual: Vec<String> = episodes.iter().map(|episode| episode.to_json()).collect();
                assert_eq!(actual, expected, "{name}: episodes");

                for (episode, line) in episodes.iter().zip(expected) {
                    // songs.episode_metadata is the "metadata" member of the episode's JSON.
                    let metadata = &line[line.find(r#""metadata":"#).unwrap() + 11..line.len() - 1];
                    let metadata_ref: &EpisodeMetadata = &episode.metadata;
                    let Value::Text(Some(stored)) = <Value<'_> as From<&EpisodeMetadata>>::from(metadata_ref) else {
                        panic!("{name}: episode metadata isn't stored as text");
                    };
                    assert_eq!(stored, metadata, "{name}: songs.episode_metadata");
                }
            }
            Err(error) => assert!(
                expected.join("episodes.error").exists(),
                "{name}: reading episodes failed: {error}"
            ),
        }

        let php: Json = serde_json::from_str(&read(&expected.join("feed.json")).unwrap()).unwrap();
        for (key, element) in [("pub_date", "pubDate"), ("last_build_date", "lastBuildDate")] {
            let actual = match feed.channel_value(element) {
                Ok(value) => serde_json::json!({ "value": value }),
                Err(_) => serde_json::json!({ "error": php[key]["error"] }),
            };
            assert_eq!(actual, php[key], "{name}: rss.channel.{element}");
        }
        assert_eq!(
            feed.episodes(false).is_err(),
            php["strict_episodes_fail"],
            "{name}: getEpisodes() without ignoring invalid items"
        );
    }
}

#[test]
fn an_invalid_item_fails_reading_every_episode() {
    let feed = PodcastFeed::from_bytes(&fs::read(fixtures().join("feeds/podcasting-2.0.xml")).unwrap());

    assert_eq!(feed.episodes(false).unwrap_err(), FeedError::InvalidEpisode);
    assert_eq!(feed.episodes(true).unwrap().len(), 8);
}

#[test]
fn feed_dates_parse_as_php_parses_them() {
    let dates: Vec<Json> =
        serde_json::from_str(&read(&fixtures().join("expected/dates.json")).unwrap()).unwrap();
    assert!(dates.len() > 100);

    for date in dates {
        let input = date["input"].as_str().unwrap();
        assert_eq!(
            php_date::create_from_rfc2822(input).map(|date| date.to_rfc2822()).as_deref(),
            date["rfc2822"].as_str(),
            "DateTime::createFromFormat(DATE_RFC2822, {input:?})"
        );
        assert_eq!(
            php_date::parse(input).map(|timestamp| timestamp.as_second()),
            date["carbon"].as_i64(),
            "Carbon::parse({input:?})"
        );
    }
}
