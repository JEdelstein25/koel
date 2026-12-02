//! Checks the helpers against what the PHP functions return for the same input, recorded in
//! tests/fixtures/helpers/php-values.json by tests/fixtures/helpers/generate.php. The cases
//! include every input of PHP's tests/Unit/HelperTest.php and tests/Unit/Helpers/*.

use app::helpers::encoding::{bom, tag_fixer};
use app::helpers::{self, lucene_query, mbid_reader, query_string_parser, sort_title, synced_lyrics_converter};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("../fixtures/helpers/php-values.json")).expect("the fixture is JSON")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(value: &Value) -> Vec<u8> {
    let value = value.as_str().expect("a hex string");

    (0..value.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&value[at..at + 2], 16).expect("hex digits"))
        .collect()
}

/// The arguments and PHP's output of each call that differs, with what Rust returned.
fn mismatches(calls: &[Value], call: impl Fn(&str, &[Value]) -> Value) -> Vec<String> {
    calls
        .iter()
        .filter_map(|expected| {
            let function = expected["fn"].as_str().expect("a function name");
            let args = expected["args"].as_array().expect("a list of arguments");
            let actual = call(function, args);

            (actual != expected["out"])
                .then(|| format!("{function}({args:?}): PHP {} but Rust {actual}", expected["out"]))
        })
        .collect()
}

#[laravel::test]
async fn helpers_that_read_the_configuration_match_php() {
    let mut failures = Vec::new();

    for case in fixture()["env_cases"].as_array().expect("a list of cases") {
        let base = tempfile::tempdir().unwrap();
        let env = case["env"]
            .as_object()
            .expect("variables")
            .iter()
            .map(|(key, value)| (key.clone(), value.as_str().expect("a string value").to_owned()))
            .collect::<Vec<_>>();
        let application = app::configure().for_testing(base.path()).with_envs(env).create();
        let calls = case["calls"].as_array().expect("a list of calls");

        let case_failures = application
            .scope(async || {
                let base = laravel::config().app.base_path.to_string_lossy().into_owned();
                // PHP's public directory is in its base path; Rust's is the repository's, its base path's sibling...
                let public = helpers::public_path().to_string_lossy().into_owned();
                let with_base = |path: std::path::PathBuf| {
                    path.to_string_lossy()
                        .replacen(&public, "{base}/public", 1)
                        .replacen(&base, "{base}", 1)
                };

                mismatches(calls, |function, args| {
                    let text = |index: usize| args[index].as_str();

                    match function {
                        "static_url" => json!(helpers::static_url(text(0))),
                        "base_url" => json!(helpers::base_url()),
                        "app_url" => json!(helpers::app_url(text(0).unwrap())),
                        "client_url" => json!(helpers::client_url(text(0).unwrap())),
                        "image_storage_path" => {
                            json!(helpers::image_storage_path(text(0), false).unwrap().map(with_base))
                        }
                        "image_storage_url" => json!(helpers::image_storage_url(text(0))),
                        "artifact_path" => json!(with_base(helpers::artifact_path(text(0), false).unwrap())),
                        "koel_user_agent" => json!(helpers::koel_user_agent()),
                        "gravatar" => json!(helpers::gravatar(
                            text(0).unwrap(),
                            u32::try_from(args[1].as_u64().unwrap()).unwrap()
                        )),
                        "avatar_or_gravatar" => json!(helpers::avatar_or_gravatar(text(0), text(1).unwrap())),
                        "mailer_configured" => json!(helpers::mailer_configured()),
                        _ => panic!("no Rust counterpart for {function}"),
                    }
                })
            })
            .await;

        failures.extend(
            case_failures
                .into_iter()
                .map(|failure| format!("{}: {failure}", case["env"])),
        );
    }

    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[laravel::test]
fn helpers_that_only_read_their_input_match_php() {
    let fixture = fixture();
    let failures = mismatches(fixture["pure"].as_array().unwrap(), |function, args| {
        let text = |index: usize| args[index].as_str();

        match function {
            "simple_hash" => json!(helpers::simple_hash(text(0))),
            "cache_key" => {
                let parts = args[0].as_array().unwrap().iter().map(|part| match part {
                    Value::String(part) => part.clone(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                });
                let parts = parts.collect::<Vec<_>>();
                let parts = parts
                    .iter()
                    .map(|part| part as &dyn std::fmt::Display)
                    .collect::<Vec<_>>();

                json!(helpers::cache_key(&parts))
            }
            "lucene_phrase" => json!(lucene_query::phrase(text(0).unwrap())),
            "sort_title_from_title" => json!(sort_title::from_title(text(0).unwrap())),
            "sort_title_clean" => json!(sort_title::clean(text(0).unwrap())),
            "query_string_parse" => Value::Object(
                query_string_parser::parse(text(0).unwrap())
                    .into_iter()
                    .map(|(key, values)| (key, json!(values)))
                    .collect(),
            ),
            "html_entity_decode" => json!(helpers::html_entity_decode(text(0).unwrap())),
            "mbid" => json!({
                "recording": mbid_reader::recording_mbid(&args[0], &args[1]),
                "album": mbid_reader::album_mbid(&args[1]),
                "artist": mbid_reader::artist_mbid(&args[1]),
                "album_artist": mbid_reader::album_artist_mbid(&args[1]),
            }),
            "sylt" => json!(synced_lyrics_converter::from_sylt_frames(&args[0])),
            "bom_strip" => json!(hex(&bom::strip(&unhex(&args[0])))),
            "tag_fixer_fix" => json!(hex(&tag_fixer::fix(&unhex(&args[0])))),
            "is_image" => {
                let file = tempfile::NamedTempFile::new().unwrap();
                std::fs::write(file.path(), unhex(&args[0])).unwrap();

                json!(helpers::is_image(file.path()))
            }
            "collect_accepted_audio_extensions" => json!(helpers::collect_accepted_audio_extensions()),
            _ => panic!("no Rust counterpart for {function}"),
        }
    });

    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
