//! `koel:release`: app/Console/Commands/ReleaseCommand.php, which bumps `.version`, commits, tags
//! the version and `latest`, pushes, and merges master into the release branch.
//!
//! It runs git in the repository root (the directory above the base path, which holds `.version`)
//! and pushes tags with force: never run it, or a test of it, against a real remote.

use std::fmt;
use std::path::PathBuf;
use std::sync::LazyLock;

use laravel::console::{Choice, Console, command, escape_markup};
use laravel::process::Process;
use regex::Regex;

use super::output::ArtisanOutput;

const MAIN_BRANCH: &str = "master";
const RELEASE_BRANCH: &str = "release";

/// Symfony's `Command::FAILURE`.
const FAILURE: u8 = 1;

/// Tag and release a new version of Koel.
#[command("koel:release")]
pub async fn release(
    /// The version to release, or "patch", "minor", "major" for auto-increment.
    version: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let branch = git(["branch", "--show-current"]).await?;
    let branch = branch.trim();

    if branch != MAIN_BRANCH {
        prompts_message(
            console,
            Some("red"),
            format!("You must be on the {MAIN_BRANCH} branch to release a new version (Current branch: '{branch}.')"),
        );

        return Ok(FAILURE);
    }

    if !git(["status", "--porcelain"]).await?.is_empty() {
        prompts_message(
            console,
            Some("red"),
            "Your working directly is not clean. Please commit or stash your changes before proceeding.",
        );

        return Ok(FAILURE);
    }

    run_ok_or_throw(["fetch"]).await?;

    let current = Version::strict(&tokio::fs::read_to_string(version_file()).await?)
        .ok_or_else(|| laravel::Error::msg("Invalid semantic version string provided"))?;
    prompts_message(console, None, format!("Current version: v{current}"));

    let release = match version.as_deref() {
        Some("patch") => current.increment_patch(),
        Some("minor") => current.increment_minor(),
        Some("major") => current.increment_major(),
        Some(other) => match Version::parse(other) {
            Some(version) => version,
            None => acquire_release_version_interactively(&current, console).await?,
        },
        None => acquire_release_version_interactively(&current, console).await?,
    };

    if let Err(error) = release_version(&release, console).await {
        prompts_message(console, Some("red"), error.to_string());
        prompts_message(
            console,
            Some("yellow"),
            "Something went wrong. Double-check the working directory and maybe try again.",
        );

        return Ok(FAILURE);
    }

    Ok(0)
}

async fn release_version(version: &Version, console: &mut Console) -> laravel::Result<()> {
    let version = format!("v{version}");
    prompts_message(console, Some("green"), format!("Releasing version {version}..."));

    tokio::fs::write(version_file(), &version).await?;

    let commit = format!("chore(release): bump version to {version}");
    let commands: [&[&str]; 11] = [
        &["add", "."],
        &["commit", "-m", &commit],
        &["push"],
        &["tag", &version],
        &["tag", "latest", "-f"],
        &["push", "origin", "--tags", "-f"],
        &["checkout", RELEASE_BRANCH],
        &["pull"],
        &["merge", RELEASE_BRANCH, MAIN_BRANCH],
        &["push"],
        &["checkout", MAIN_BRANCH],
    ];

    for args in commands {
        console.plain_line(format!("  Executing `git {}`", display_args(args)));
        run_ok_or_throw(args.iter().copied()).await?;
    }

    prompts_message(
        console,
        Some("green"),
        format!("Success! The new version {version} has been tagged."),
    );
    prompts_message(
        console,
        Some("green"),
        "Now go to https://github.com/koel/koel/releases and finish the draft release notes.",
    );

    Ok(())
}

async fn acquire_release_version_interactively(current: &Version, console: &mut Console) -> laravel::Result<Version> {
    let patch = current.increment_patch();
    let suggestions = [
        (patch.clone(), "Patch"),
        (current.increment_minor(), "Minor"),
        (current.increment_major(), "Major"),
    ];

    let mut options: Vec<Choice<String>> = suggestions
        .iter()
        .map(|(version, name)| Choice::new(format!("v{version}"), format!("{name} -> v{version}")))
        .collect();
    options.push(Choice::new("custom".to_owned(), "Custom"));

    let mut selected = console
        .choice("What are we releasing?", options)
        .default(format!("v{patch}"))
        .await?;

    if selected == "custom" {
        selected = console
            .ask("Enter the version you want to release")
            .placeholder(format!("v{patch}"))
            .required(true)
            .validate(|value: &String| match Version::parse(value) {
                Some(_) => Ok(()),
                None => Err("Invalid version format"),
            })
            .await?;
    }

    Version::parse(&selected).ok_or_else(|| laravel::Error::msg("Invalid semantic version string provided"))
}

/// Laravel Prompts' `note` (no color), `info`, `error` and `warning`, which PHP's command prints
/// with: the message after a blank line, indented one space.
fn prompts_message(console: &mut Console, color: Option<&str>, message: impl AsRef<str>) {
    let message = escape_markup(message);
    console.blank_line();
    console.markup_line(match color {
        Some(color) => format!(" <fg={color}>{message}</>"),
        None => format!(" {message}"),
    });
}

/// The repository root's `.version`, PHP's `base_path('.version')`.
fn version_file() -> PathBuf {
    repository_root().join(".version")
}

/// PHP's base path: the directory above Laravel Rust's (`rust/`), where PHP's processes run.
fn repository_root() -> PathBuf {
    laravel::config().app.base_path.join("..")
}

async fn git<const N: usize>(args: [&str; N]) -> laravel::Result<String> {
    let mut command = vec!["git"];
    command.extend(args);

    Ok(Process::new(command)
        .path(repository_root())
        .run()
        .await?
        .output()
        .into_owned())
}

/// PHP's `runOkOrThrow`, with no time limit (`Process::forever()`).
async fn run_ok_or_throw<'a>(args: impl IntoIterator<Item = &'a str>) -> laravel::Result<()> {
    let mut command = vec!["git"];
    command.extend(args);

    Process::new(command)
        .path(repository_root())
        .forever()
        .run()
        .await?
        .ensure_successful()?;

    Ok(())
}

/// The arguments as PHP's command string wrote them: the commit message in single quotes.
fn display_args(args: &[&str]) -> String {
    args.iter()
        .map(|arg| {
            if arg.contains(' ') {
                format!("'{arg}'")
            } else {
                (*arg).to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// PHLAK\SemVer\Version, as much of it as the command uses.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    pre_release: Option<String>,
    build: Option<String>,
}

static STRICT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^v?(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z\-.]+))?(?:\+([0-9A-Za-z\-.]+)?)?$").unwrap());

static LOOSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^v?(\d+)(?:\.(\d+)(?:\.(\d+))?)?(?:-([0-9A-Za-z\-.]+))?(?:\+([0-9A-Za-z\-.]+)?)?$").unwrap()
});

impl Version {
    /// `new Version($string)`: all three numbers required. Like PCRE's `$`, one trailing newline
    /// is allowed.
    fn strict(version: &str) -> Option<Self> {
        Self::matching(&STRICT, version.strip_suffix('\n').unwrap_or(version))
    }

    /// `Version::parse`: the minor and patch numbers default to 0.
    fn parse(version: &str) -> Option<Self> {
        Self::matching(&LOOSE, version.strip_suffix('\n').unwrap_or(version))
    }

    fn matching(regex: &Regex, version: &str) -> Option<Self> {
        let captures = regex.captures(version)?;
        let number = |index: usize| captures.get(index).map_or(Some(0), |m| m.as_str().parse().ok());
        // PHP's `empty()`: an empty part or "0" is left out.
        let text = |index: usize| {
            captures
                .get(index)
                .map(|m| m.as_str().to_owned())
                .filter(|value| !value.is_empty() && value != "0")
        };

        Some(Self {
            major: number(1)?,
            minor: number(2)?,
            patch: number(3)?,
            pre_release: text(4),
            build: text(5),
        })
    }

    fn increment_major(&self) -> Self {
        Self::numbers(self.major + 1, 0, 0)
    }

    fn increment_minor(&self) -> Self {
        Self::numbers(self.major, self.minor + 1, 0)
    }

    /// Clears the pre-release and build, as `setPatch` does.
    fn increment_patch(&self) -> Self {
        Self::numbers(self.major, self.minor, self.patch + 1)
    }

    fn numbers(major: u64, minor: u64, patch: u64) -> Self {
        Self {
            major,
            minor,
            patch,
            pre_release: None,
            build: None,
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;

        if let Some(pre_release) = &self.pre_release {
            write!(f, "-{pre_release}")?;
        }

        if let Some(build) = &self.build {
            write!(f, "+{build}")?;
        }

        Ok(())
    }
}
