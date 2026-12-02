//! `koel:init`, `koel:scheduler:install` and the public storage link (#200). Ports
//! tests/Feature/Commands/InitCommandTest.php and tests/Unit/Services/PublicStorageLinkerTest.php.
//!
//! Each test gets a repository root of its own in a temporary directory (the base path is its
//! `rust/`, so `public/` and `storage/` sit beside it, as in this repository) and an empty SQLite
//! file, whatever engine the suite runs on: `koel:init` migrates it from nothing. The crontab is
//! faked with `process::fake()`, and once through a fake `crontab` program for the binary itself.

use std::path::{Path, PathBuf};
use std::process::Command;

use app::models::{Setting, User};
use app::services::public_storage_linker;
use laravel::process::{self, Invocation};
use laravel::testing::prelude::*;
use regex::Regex;
use serde_json::json;

const KEY: &str = "base64:2fl+Ktvkfl+Fuz4Qp/A75G2RTiWVA/ZoKZvp6fiiM10=";

/// A repository root whose `rust/.env` holds a key, with an empty SQLite database beside it.
fn root() -> PathBuf {
    let root = tempfile::tempdir().unwrap().keep();
    std::fs::create_dir_all(root.join("rust")).unwrap();
    std::fs::create_dir_all(root.join("public")).unwrap();
    std::fs::create_dir_all(root.join("storage/app/public")).unwrap();
    std::fs::write(root.join("rust/.env"), format!("APP_KEY={KEY}\n")).unwrap();
    std::fs::write(root.join("koel.sqlite"), "").unwrap();

    root
}

fn app_in(root: &Path, envs: &[(&str, &str)]) -> Application {
    let database = root.join("koel.sqlite").to_string_lossy().into_owned();
    let base_path = root.join("rust").to_string_lossy().into_owned();

    // `.env` is read from the root, which has none, so a test can break the base path's.
    app::configure()
        .for_testing(root)
        .with_envs([
            ("APP_BASE_PATH", base_path.as_str()),
            ("APP_ENV", "testing"),
            ("APP_KEY", KEY),
            ("BROADCAST_CONNECTION", "null"),
            ("CACHE_DRIVER", "array"),
            ("QUEUE_CONNECTION", "sync"),
            ("DB_CONNECTION", "sqlite"),
            ("DB_DATABASE", database.as_str()),
            ("DB_URL", ""),
            ("DATABASE_URL", ""),
        ])
        .with_envs(envs.iter().copied())
        .create()
}

/// The terminal decides how many dots a task line has, and the clock its run time.
fn normalized(output: &str) -> String {
    let output = Regex::new(r" \.+( [0-9.]+(ms|s))? (DONE|FAIL)")
        .unwrap()
        .replace_all(output, " … $3");

    Regex::new(r"base64:\S+\.\.").unwrap().replace_all(&output, "base64:<key>..").into_owned()
}

/// PHP's output for a first install on an empty database (from `php artisan koel:init
/// --no-interaction --no-assets --no-scheduler`, with its announcement failing and koel's URL
/// where PHP names `php artisan`).
const FIRST_RUN: &str = "
                                                                                
                           KOEL INSTALLATION WIZARD.                            
                                                                                

   INFO  Remember, you can always install/upgrade manually using the guide at https://docs.koel.dev.  

   INFO  Running in no-interaction mode.  

  Clearing caches … DONE
  .env file exists -- skipping … DONE
  Retrieving app key … DONE
  Using app key: base64:<key>.. … DONE
  Migrating database … DONE
  Creating default admin account … DONE
  Seeding data … DONE
  Linking storage … DONE
  Removing legacy manifests … DONE
  Announcing the update to open tabs … DONE

   SUCCESS  All done!  

   INFO  🌟 A shiny Koel is now available at http://localhost.  

   INFO  🧑‍💻 Log in with email admin@koel.dev and password KoelIsCool.  

   INFO  📀 You can set up the storage with `BINARY koel:storage`.  

   INFO  🛟 Documentation can be found at https://docs.koel.dev.  

   INFO  🤗 Consider supporting Koel’s development: https://github.com/users/phanan/sponsorship.  

   INFO  🤘 Finally, thanks for using Koel. You rock!  

";

/// An app in a [`root`] of its own, for tests that need the app around them, such as to fake
/// processes; [`app_root`] finds the root.
fn isolated_app() -> Application {
    app_in(&root(), &[])
}

fn app_root() -> PathBuf {
    std::fs::canonicalize(laravel::config().app.base_path.join("..")).unwrap()
}

fn binary() -> String {
    std::env::current_exe().unwrap().display().to_string()
}

/// `failWhenEnvFileIsDirectory`.
#[laravel::test]
async fn fail_when_the_env_file_is_a_directory() {
    let root = root();
    std::fs::remove_file(root.join("rust/.env")).unwrap();
    std::fs::create_dir(root.join("rust/.env")).unwrap();
    let app = app_in(&root, &[]);

    let result = app.command("koel:init --no-interaction").await;

    result.assert_failed();
    let output = normalized(result.output());
    assert!(
        // Shown relative to the repository root, as Laravel's `EnsureRelativePaths` shows it.
        output.contains(
            "   ERROR  rust/.env is a directory. If you mount it with Docker, create the file on the host first.  \n\n   ERROR  Oops! Koel installation or upgrade didn't finish successfully.  "
        ),
        "{output}"
    );
    assert!(!output.contains("Migrating database"), "{output}");
}

/// A first run migrates the empty database, creates the default admin, who can sign in, links
/// storage and removes uncustomized legacy manifests; a second run changes nothing.
#[laravel::test]
async fn initialize_an_empty_database_and_rerun() -> laravel::Result<()> {
    let root = root();
    let placeholder = json!({ "name": "Koel", "start_url": "https://your.koel.host/" }).to_string();
    let customized = json!({ "name": "Koel", "start_url": "https://music.example.com/remote" }).to_string();
    std::fs::write(root.join("public/manifest.json"), &placeholder)?;
    std::fs::write(root.join("public/manifest-remote.json"), &customized)?;
    let app = app_in(&root, &[]);

    let result = app.command("koel:init --no-interaction --no-assets --no-scheduler").await;

    result.assert_successful();
    assert_eq!(
        normalized(result.output()),
        FIRST_RUN.replace("BINARY", &binary())
    );

    let (admins, media_path) = app
        .scope(async || (User::query().get().await.unwrap(), Setting::get("media_path", None).await.unwrap()))
        .await;
    assert_eq!(admins.len(), 1);
    assert_eq!(admins[0].email, User::FIRST_ADMIN_EMAIL);
    assert_eq!(media_path, Some(json!("")));

    let link = root.join("public/storage");
    assert_eq!(std::fs::read_link(&link)?, Path::new("../storage/app/public"));
    assert!(!root.join("public/manifest.json").exists());
    assert_eq!(std::fs::read_to_string(root.join("public/manifest-remote.json"))?, customized);

    app.post("/api/me")
        .json(json!({ "email": User::FIRST_ADMIN_EMAIL, "password": User::FIRST_ADMIN_PASSWORD }))
        .await
        .assert_ok()
        .assert_json_path_where("token", |token: String| !token.is_empty());

    let again = app.command("koel:init --no-interaction --no-assets --no-scheduler").await;

    again.assert_successful();
    let output = normalized(again.output());
    assert!(output.contains("  Migrating database … DONE\n  Data already seeded -- skipping … DONE\n"), "{output}");
    assert!(!output.contains("Log in with"), "{output}");
    assert_eq!(app.scope(async || User::query().count().await.unwrap()).await, 1);
    assert_eq!(std::fs::read_link(&link)?, Path::new("../storage/app/public"));

    Ok(())
}

/// Without a media path setting, a run without interaction takes `MEDIA_PATH` when it's a
/// readable directory and warns otherwise.
#[laravel::test]
async fn set_the_media_path_from_the_environment() -> laravel::Result<()> {
    let media = tempfile::tempdir()?;
    let root = root();
    let missing = root.join("nowhere").display().to_string();
    let app = app_in(&root, &[("MEDIA_PATH", missing.as_str())]);

    // Shown relative to the repository root, as Laravel's `EnsureRelativePaths` shows it.
    let output = app.command("koel:init -n --no-assets --no-scheduler").await;
    output
        .assert_successful()
        .assert_output_contains("   WARN  The path nowhere does not exist or not readable. Skipping.  ");

    let path = format!("{}/", media.path().display());
    let app = app_in(&root, &[("MEDIA_PATH", path.as_str())]);
    let output = app.command("koel:init -n --no-assets --no-scheduler").await;

    output.assert_successful();
    assert!(!output.output().contains("You can set up the storage"));
    let expected = std::fs::canonicalize(media.path())?.display().to_string();
    let media_path = app.scope(async || Setting::get("media_path", None).await.unwrap()).await;
    assert_eq!(media_path, Some(json!(expected)));

    Ok(())
}

/// The front-end assets are built with pnpm in the repository root unless `--no-assets`, and a
/// failed build fails the install.
#[laravel::test(app = isolated_app)]
async fn compile_the_front_end_assets(app: Application) {
    let root = app_root();
    let processes = process::fake()
        .with("pnpm install --color", "")
        .with("pnpm run --color build", process::result().exit_code(1))
        .prevent_stray_processes();

    let result = app.command("koel:init -n --no-scheduler").await;

    result.assert_failed();
    let output = normalized(result.output());
    assert!(
        output.contains("  Installing npm dependencies … DONE\n  Compiling frontend assets … FAIL\n"),
        "{output}"
    );
    assert!(output.contains("   ERROR  Oops! Koel installation or upgrade didn't finish successfully.  "));
    processes.assert_ran_where(|process: &Invocation| process.path() == root.join("rust/.."));
}

fn crontab_fake(existing: &'static str) -> process::ProcessFake {
    let listing = if existing.is_empty() {
        process::result().error_output("no crontab for koel\n").exit_code(1)
    } else {
        process::result().output(existing)
    };

    process::fake()
        .with("crontab -l", listing)
        .with("crontab -", "")
        .prevent_stray_processes()
}

fn written_crontab(processes: &process::ProcessFake) -> Option<String> {
    processes
        .ran()
        .iter()
        .find(|process| process.command() == "crontab -")
        .and_then(|process| process.input().map(|input| String::from_utf8(input.to_vec()).unwrap()))
}

fn job_line(root: &Path) -> String {
    format!(
        "* * * * * cd {} && {} schedule:run >> /dev/null 2>&1",
        std::fs::canonicalize(root.join("rust")).unwrap().display(),
        binary()
    )
}

#[laravel::test(app = isolated_app)]
async fn install_the_scheduler_after_the_existing_jobs(app: Application) {
    let root = app_root();
    let processes = crontab_fake("MAILTO=ops@example.com\n# backups\n0 3 * * * /usr/local/bin/backup");

    app.command("koel:scheduler:install")
        .await
        .assert_successful()
        .assert_output_contains("   INFO  Trying to install Koel scheduler….  ")
        .assert_output_contains("   INFO  Koel scheduler installed successfully.  ");

    assert_eq!(
        written_crontab(&processes).as_deref(),
        Some(format!("MAILTO=ops@example.com\n# backups\n0 3 * * * /usr/local/bin/backup\n{}\n", job_line(&root)).as_str())
    );
}

#[laravel::test(app = isolated_app)]
async fn install_the_scheduler_into_an_empty_crontab_from_init(app: Application) {
    let root = app_root();
    let processes = crontab_fake("");

    let result = app.command("koel:init -n --no-assets").await;

    result.assert_successful();
    assert!(normalized(result.output()).contains("  Removing legacy manifests … DONE\n  Installing Koel scheduler … DONE\n"));
    assert_eq!(written_crontab(&processes), Some(format!("{}\n", job_line(&root))));
}

/// PHP's `artisan schedule:run` job, or this binary's, counts as installed, so upgrading an
/// install PHP set up doesn't add a second job.
#[laravel::test(app = isolated_app)]
async fn skip_installing_the_scheduler_when_a_job_runs_it(app: Application) {
    let root = app_root();
    let php = "* * * * * cd /var/www/koel && php artisan schedule:run >> /dev/null 2>&1\n";
    let ours = format!("{}\n", job_line(&root)).leak();

    for existing in [php, ours] {
        let processes = crontab_fake(existing);

        app.command("koel:scheduler:install")
            .await
            .assert_successful()
            .assert_output_contains("   INFO  Koel scheduler is already installed. Skipping….  ");

        processes.assert_not_ran("crontab -");
    }

    // A commented-out job doesn't count.
    let processes = crontab_fake("# * * * * * cd /var/www/koel && php artisan schedule:run\n");
    app.command("koel:scheduler:install").await.assert_successful();
    processes.assert_ran("crontab -");
}

/// A crontab that can't be read fails the command, and fails `koel:init` as PHP's does: the
/// command's exception ends the install before the announcement, with the error blocks.
#[laravel::test(app = isolated_app)]
async fn fail_on_a_crontab_that_cannot_be_read(app: Application) {
    let _processes = process::fake()
        .with("crontab -l", process::result().error_output("crontab: permission denied\n").exit_code(1))
        .prevent_stray_processes();

    app.command("koel:scheduler:install").await.assert_failed();

    let result = app.command("koel:init -n --no-assets").await;
    result.assert_failed();
    let output = normalized(result.output());
    assert!(
        output.ends_with(
            "  Removing legacy manifests … DONE
  Installing Koel scheduler … FAIL

   ERROR  Oops! Koel installation or upgrade didn't finish successfully.  

   ERROR  Please check the error log at storage/logs/laravel.log and try again.  

   ERROR  For further troubleshooting, visit https://docs.koel.dev/troubleshooting.  

   ERROR  😥 Sorry for this. You deserve better.  

"
        ),
        "{output}"
    );
    assert!(!output.contains("Announcing"), "{output}");
}

/// The binary on a repository with no `.env` yet: it copies `.env.example`, writes a key,
/// continues in a process that reads them, and installs the scheduler through `crontab`.
#[test]
fn install_from_scratch_with_the_binary() {
    let root = root();
    std::fs::remove_file(root.join("rust/.env")).unwrap();
    let database = root.join("koel.sqlite");
    std::fs::write(
        root.join("rust/.env.example"),
        format!(
            "APP_NAME=Koel\nAPP_ENV=production\nAPP_KEY=\n\nDB_CONNECTION=sqlite-e2e\nDB_DATABASE={}\n\nCACHE_DRIVER=array\nBROADCAST_CONNECTION=log\nQUEUE_CONNECTION=sync\n",
            database.display()
        ),
    )
    .unwrap();

    // A `crontab` that keeps the crontab in a file.
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let crontab = root.join("crontab.txt");
    std::fs::write(
        bin.join("crontab"),
        format!(
            "#!/bin/sh\nif [ \"$1\" = -l ]; then [ -f {0} ] && exec cat {0}; echo \"no crontab for koel\" >&2; exit 1; fi\ncat > {0}\n",
            crontab.display()
        ),
    )
    .unwrap();
    Command::new("chmod").arg("+x").arg(bin.join("crontab")).status().unwrap();

    let run = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_koel"));
        for (key, _) in std::env::vars() {
            if key.starts_with("DB_") || key.starts_with("APP_") || key == "DATABASE_URL" || key == "KOEL_INIT_RESUMED" {
                command.env_remove(key);
            }
        }
        let output = command
            .args(["koel:init", "--no-interaction", "--no-assets"])
            .current_dir(root.join("rust"))
            .env("APP_BASE_PATH", root.join("rust"))
            .env("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()))
            .env("COLUMNS", "80")
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(output.status.success(), "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));

        normalized(&stdout)
    };

    let first = run();
    for line in [
        "  Copying .env file … DONE\n  Generating app key … DONE\n  Using app key: base64:<key>.. … DONE\n  Migrating database … DONE\n  Creating default admin account … DONE\n  Seeding data … DONE\n",
        "  Installing Koel scheduler … DONE\n",
        "   INFO  🧑‍💻 Log in with email admin@koel.dev and password KoelIsCool.  ",
    ] {
        assert!(first.contains(line), "{line:?} missing from\n{first}");
    }
    assert_eq!(first.matches("KOEL INSTALLATION WIZARD").count(), 1, "{first}");

    let env = std::fs::read_to_string(root.join("rust/.env")).unwrap();
    // Quoted, as Laravel's `Env::writeVariable` quotes values with symbols.
    let key = env.lines().find_map(|line| line.strip_prefix("APP_KEY=\"base64:")).unwrap();
    let decoded = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, key.trim_end_matches('"')).unwrap();
    assert_eq!(decoded.len(), 32);

    let job = format!(
        "* * * * * cd {} && {} schedule:run >> /dev/null 2>&1\n",
        std::fs::canonicalize(root.join("rust")).unwrap().display(),
        std::fs::canonicalize(env!("CARGO_BIN_EXE_koel")).unwrap().display()
    );
    assert_eq!(std::fs::read_to_string(&crontab).unwrap(), job);

    let second = run();
    assert!(second.contains("  .env file exists -- skipping … DONE\n  Retrieving app key … DONE\n"), "{second}");
    assert!(second.contains("  Data already seeded -- skipping … DONE\n"), "{second}");
    assert!(!second.contains("Log in with"), "{second}");
    assert_eq!(std::fs::read_to_string(root.join("rust/.env")).unwrap(), env);
    assert_eq!(std::fs::read_to_string(&crontab).unwrap(), job);
}

fn linker_paths() -> (PathBuf, PathBuf) {
    let root = app_root();

    (root.join("public/storage"), root.join("storage/app/public"))
}

fn resolves_to(link: &Path, target: &Path) -> bool {
    std::fs::canonicalize(link).ok() == std::fs::canonicalize(target).ok()
}

#[laravel::test(app = isolated_app)]
async fn link_storage_creates_a_relative_link_when_missing() {
    let (link, target) = linker_paths();

    assert!(public_storage_linker::link());

    assert!(link.is_symlink());
    assert!(resolves_to(&link, &target));
    assert_eq!(std::fs::read_link(&link).unwrap(), Path::new("../storage/app/public"));
}

#[laravel::test(app = isolated_app)]
async fn link_storage_recreates_a_link_resolving_elsewhere() {
    let (link, target) = linker_paths();
    let elsewhere = link.parent().unwrap().join("../somewhere-else");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &link).unwrap();

    assert!(public_storage_linker::link());

    assert!(resolves_to(&link, &target));
}

#[laravel::test(app = isolated_app)]
async fn link_storage_recreates_a_dangling_link() {
    let (link, target) = linker_paths();
    std::os::unix::fs::symlink(link.parent().unwrap().join("../gone"), &link).unwrap();

    assert!(public_storage_linker::link());

    assert!(resolves_to(&link, &target));
}

#[laravel::test(app = isolated_app)]
async fn link_storage_leaves_an_up_to_date_link_untouched() {
    let (link, target) = linker_paths();

    for existing in [target.clone(), PathBuf::from("../storage/app/public")] {
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&existing, &link).unwrap();
        let before = std::fs::symlink_metadata(&link).unwrap().modified().unwrap();

        assert!(public_storage_linker::link());

        assert_eq!(std::fs::read_link(&link).unwrap(), existing);
        assert_eq!(std::fs::symlink_metadata(&link).unwrap().modified().unwrap(), before);
    }
}

/// `returnsFalseWhenLinkingThrows`: here the link can't be made because `public` is gone.
#[laravel::test(app = isolated_app)]
async fn link_storage_returns_false_when_linking_fails() {
    let (link, _) = linker_paths();
    std::fs::remove_dir(link.parent().unwrap()).unwrap();

    assert!(!public_storage_linker::link());
}
