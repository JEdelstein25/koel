//! `koel:announce-update`, `koel:search:import` and `koel:release` (#199). Ports
//! tests/Feature/Commands/AnnounceUpdateCommandTest.php and ImportSearchableEntitiesCommandTest.php;
//! the release cases run in a temporary repository whose origin is a bare repository beside it,
//! never against this one.

use std::path::{Path, PathBuf};
use std::process::Command;

use laravel::broadcast;
use laravel::testing::prelude::*;
use serde_json::json;

/// An app whose repository root (the directory above the base path) is `root`.
fn app_in(root: &Path) -> Application {
    // Paths such as `rust/../public` resolve only when `rust` exists.
    std::fs::create_dir_all(root.join("rust")).unwrap();

    app::configure()
        .for_testing(root.join("rust"))
        .with_envs([("APP_ENV", "testing"), ("BROADCAST_CONNECTION", "null")])
        .create()
}

fn with_a_frontend_build() -> Application {
    let root = tempfile::tempdir().unwrap().keep();
    std::fs::create_dir_all(root.join("public/build")).unwrap();
    std::fs::write(root.join("public/build/build-id"), "1790000000\n").unwrap();

    app_in(&root)
}

fn without_a_frontend_build() -> Application {
    app_in(&tempfile::tempdir().unwrap().keep())
}

#[laravel::test(app = with_a_frontend_build)]
async fn broadcast_the_live_build(app: Application) {
    let broadcasts = broadcast::fake();

    app.command("koel:announce-update")
        .await
        .assert_successful()
        .assert_error_output_contains("Announced build 1790000000.");

    let records = broadcasts.broadcast_named("app.updated");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].channels, ["koel"]);
    assert_eq!(records[0].payload, json!({ "build": "1790000000" }));
}

#[laravel::test(app = without_a_frontend_build)]
async fn announce_nothing_without_a_build(app: Application) {
    let broadcasts = broadcast::fake();

    app.command("koel:announce-update")
        .await
        .assert_successful()
        .assert_error_output_contains("No front-end build found, nothing to announce.");

    assert!(broadcasts.broadcast_named("app.updated").is_empty());
}

#[laravel::test]
async fn import_all_searchable_entities(app: Application) {
    let result = app.command("koel:search:import").await;
    result.assert_successful();

    // PHP's order.
    let positions: Vec<usize> = ["Song", "Album", "Artist", "Playlist", "Podcast"]
        .iter()
        .map(|entity| {
            result
                .error_output()
                .find(&format!("`{entity}`: the `database` search engine"))
                .unwrap_or_else(|| panic!("{entity} missing"))
        })
        .collect();
    assert!(positions.is_sorted(), "{positions:?}");
}

/// A clone of a bare `origin` with `.version` at `version`, on master, and a release branch.
struct Repository {
    root: PathBuf,
    origin: PathBuf,
}

impl Repository {
    fn new(version: &str) -> Self {
        let dir = tempfile::tempdir().unwrap().keep();
        let origin = dir.join("origin.git");
        let root = dir.join("work");

        git(&dir, &["init", "--quiet", "--bare", "--initial-branch=master", "origin.git"]);
        git(&dir, &["clone", "--quiet", "origin.git", "work"]);
        for (key, value) in [
            ("user.name", "Koel Tests"),
            ("user.email", "tests@koel.test"),
            ("commit.gpgsign", "false"),
            ("tag.gpgsign", "false"),
        ] {
            git(&root, &["config", key, value]);
        }
        std::fs::write(root.join(".version"), version).unwrap();
        git(&root, &["checkout", "--quiet", "-b", "master"]);
        git(&root, &["add", "."]);
        git(&root, &["commit", "--quiet", "-m", "Initial commit"]);
        git(&root, &["push", "--quiet", "-u", "origin", "master"]);
        git(&root, &["push", "--quiet", "origin", "master:release"]);

        Self { root, origin }
    }

    fn app(&self) -> Application {
        app_in(&self.root)
    }

    /// Checks that origin's master, release, the version tag and `latest` are the release commit.
    fn assert_released(&self, version: &str) {
        let origin = &self.origin;
        assert_eq!(git(origin, &["log", "-1", "--format=%s", "master"]), format!("chore(release): bump version to {version}"));
        assert_eq!(git(origin, &["show", "master:.version"]), version);

        let head = git(origin, &["rev-parse", "master"]);
        assert_eq!(git(origin, &["rev-parse", &format!("{version}^{{commit}}")]), head);
        assert_eq!(git(origin, &["rev-parse", "latest^{commit}"]), head);
        assert_eq!(git(origin, &["rev-parse", "release"]), head);

        assert_eq!(std::fs::read_to_string(self.root.join(".version")).unwrap(), version);
        assert_eq!(git(&self.root, &["branch", "--show-current"]), "master");
        assert_eq!(git(&self.root, &["status", "--porcelain"]), "");
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));

    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[laravel::test(app = without_a_frontend_build)]
async fn release_bumps_patch_minor_and_major(_app: Application) {
    let repository = Repository::new("v1.2.3-beta.1+build.5");
    let app = repository.app();

    for (bump, version) in [("patch", "v1.2.4"), ("minor", "v1.3.0"), ("major", "v2.0.0")] {
        app.command(&format!("koel:release {bump}"))
            .await
            .assert_successful()
            .assert_error_output_contains(&format!("Success! The new version {version} has been tagged."));
        repository.assert_released(version);
    }

    // The earlier tags stay where they were, and only `latest` moved.
    assert_eq!(
        git(&repository.origin, &["tag", "--list"]),
        "latest\nv1.2.4\nv1.3.0\nv2.0.0"
    );
    assert_eq!(
        git(&repository.origin, &["log", "-1", "--format=%s", "v1.3.0"]),
        "chore(release): bump version to v1.3.0"
    );
}

#[laravel::test(app = without_a_frontend_build)]
async fn release_an_explicit_version_parsed_as_semver_does(_app: Application) {
    let repository = Repository::new("v10.0.0\n");
    let app = repository.app();

    // Version::parse fills in the missing numbers and adds the prefix.
    app.command("koel:release 10.1").await.assert_successful();
    repository.assert_released("v10.1.0");

    app.command("koel:release v11.0.0-rc.1").await.assert_successful();
    repository.assert_released("v11.0.0-rc.1");
}

#[laravel::test(app = without_a_frontend_build)]
async fn release_asks_for_the_version_without_one(_app: Application) {
    let repository = Repository::new("v1.0.0");
    let app = repository.app();

    app.command("koel:release")
        .expects_choice("What are we releasing?", "v1.1.0".to_owned())
        .await
        .assert_successful();
    repository.assert_released("v1.1.0");

    // An argument that isn't a version asks too; "custom" asks for one.
    app.command("koel:release not-a-version")
        .expects_choice("What are we releasing?", "custom".to_owned())
        .expects_question("Enter the version you want to release", "3.0.0-beta.2")
        .await
        .assert_successful();
    repository.assert_released("v3.0.0-beta.2");
}

#[laravel::test(app = without_a_frontend_build)]
async fn release_refuses_a_dirty_tree_or_another_branch(_app: Application) {
    let repository = Repository::new("v1.0.0");
    let app = repository.app();
    let before = git(&repository.origin, &["rev-parse", "master"]);

    std::fs::write(repository.root.join("notes.txt"), "draft").unwrap();
    app.command("koel:release patch")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("Your working directly is not clean.");
    std::fs::remove_file(repository.root.join("notes.txt")).unwrap();

    git(&repository.root, &["checkout", "--quiet", "-b", "feature"]);
    app.command("koel:release patch")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("You must be on the master branch to release a new version (Current branch: 'feature.')");

    assert_eq!(git(&repository.origin, &["rev-parse", "master"]), before);
    assert_eq!(git(&repository.origin, &["tag", "--list"]), "");
    assert_eq!(std::fs::read_to_string(repository.root.join(".version")).unwrap(), "v1.0.0");
}
