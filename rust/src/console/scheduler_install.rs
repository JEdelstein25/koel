//! `koel:scheduler:install`: app/Console/Commands/InstallSchedulerCommand.php. It adds a cron job
//! that runs this binary's `schedule:run` every minute, through the `crontab` command as
//! tiben/crontab-manager does, unless the crontab already runs koel's scheduler.

use std::path::PathBuf;

use laravel::console::{Console, command};
use laravel::process::Process;
use regex::Regex;

use super::output::ArtisanOutput;
use crate::config::queue::RUST_QUEUE;

/// Symfony's `Command::FAILURE`.
const FAILURE: u8 = 1;

/// Install the scheduler for Koel
#[command("koel:scheduler:install")]
pub async fn install_scheduler(console: &mut Console) -> laravel::Result<u8> {
    if cfg!(windows) {
        console.components_error("This command is only available on Linux systems.");

        return Ok(FAILURE);
    }

    console.components_info("Trying to install Koel scheduler…");

    if install().await? == Installation::AlreadyInstalled {
        console.components_info("Koel scheduler is already installed. Skipping…");
    } else {
        console.components_info("Koel scheduler installed successfully.");
    }

    queue_worker_note(console);

    Ok(0)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Installation {
    Installed,
    AlreadyInstalled,
}

/// Adds the scheduler's cron job unless one is there: [`job_line`] after the crontab's current
/// lines, which are kept as they are (crontab-manager drops comments between jobs).
///
/// # Errors
///
/// Fails when `crontab` can't read or write the crontab, as crontab-manager throws.
pub async fn install() -> laravel::Result<Installation> {
    let mut crontab = read_crontab().await?;

    if scheduler_installed(&crontab) {
        return Ok(Installation::AlreadyInstalled);
    }

    if !crontab.is_empty() && !crontab.ends_with('\n') {
        crontab.push('\n');
    }
    crontab.push_str(&job_line()?);
    crontab.push('\n');
    write_crontab(&crontab).await?;

    Ok(Installation::Installed)
}

/// `* * * * * cd <base path> && <this binary> schedule:run >> /dev/null 2>&1`, PHP's line with the
/// binary in place of `php artisan`.
///
/// # Errors
///
/// Fails when the binary's or the base path's location can't be read.
pub fn job_line() -> laravel::Result<String> {
    Ok(format!(
        "* * * * * cd {} && {} schedule:run >> /dev/null 2>&1",
        base_path()?.display(),
        binary()?.display()
    ))
}

/// `InstallSchedulerCommand::schedulerInstalled()`: whether the crontab runs koel's scheduler.
///
/// # Errors
///
/// Fails when `crontab` can't read the crontab, as crontab-manager throws.
pub async fn installed() -> laravel::Result<bool> {
    Ok(scheduler_installed(&read_crontab().await?))
}

/// Whether a cron job runs koel's scheduler: PHP's `artisan schedule:run`, so an install PHP set up
/// gets no second job, or `schedule:run` of a binary named like this one.
fn scheduler_installed(crontab: &str) -> bool {
    let name = binary()
        .ok()
        .and_then(|binary| binary.file_name().map(|name| name.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "koel".to_owned());
    let job =
        Regex::new(&format!(r"(^|[\s/])(artisan|{}) schedule:run", regex::escape(&name))).expect("a valid pattern");

    crontab
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .any(|line| job.is_match(line))
}

/// `crontab -l`, or nothing when the user has no crontab yet.
async fn read_crontab() -> laravel::Result<String> {
    let result = Process::new(["crontab", "-l"]).run().await?;

    if result.successful() {
        return Ok(result.output().into_owned());
    }

    // crontab-manager reads both streams (`2>&1`) and accepts "no crontab for <user>" on the first line.
    let output = format!("{}{}", result.output(), result.error_output());
    if output.lines().next().is_some_and(|line| {
        Regex::new("no crontab for .+$")
            .expect("a valid pattern")
            .is_match(line)
    }) {
        return Ok(String::new());
    }

    Err(laravel::Error::msg(format!(
        "Error when trying to read crontab : {}",
        output.lines().collect::<Vec<_>>().join(" ")
    )))
}

/// `crontab -` with the new contents on stdin.
async fn write_crontab(contents: &str) -> laravel::Result<()> {
    let result = Process::new(["crontab", "-"]).input(contents.to_owned()).run().await?;

    if result.successful() {
        return Ok(());
    }

    let output = format!("{}{}", result.output(), result.error_output());
    Err(laravel::Error::msg(format!(
        "Error when trying to write crontab : {}",
        output.lines().collect::<Vec<_>>().join(" ")
    )))
}

fn base_path() -> std::io::Result<PathBuf> {
    std::fs::canonicalize(&laravel::config().app.base_path)
}

fn binary() -> std::io::Result<PathBuf> {
    std::env::current_exe()
}

/// The Rust schedule queues its tasks, and the app its other jobs, on [`RUST_QUEUE`]: with any
/// queue connection but `sync`, they run only while a worker of this binary takes them, which PHP's
/// workers never do.
pub(super) fn queue_worker_note(console: &mut Console) {
    let connection = &laravel::config().queue.default;
    if connection == "sync" {
        return;
    }

    let binary = binary().map_or_else(|_| "koel".to_owned(), |binary| binary.display().to_string());
    console.components_info(format!(
        "Queued jobs run on the `{RUST_QUEUE}` queue of the `{connection}` connection: keep `{binary} queue:work` running, such as under systemd or Supervisor"
    ));
}
