//! The schedule, and koel's console commands.

mod admin;
mod announce_update;
mod clean_up_duplicate_uploads;
mod doctor;
mod init;
mod library;
mod license;
mod model_prune;
pub mod output;
mod parity_scan_tags;
mod podcasts_sync;
mod release;
mod scan;
mod scheduler_install;
mod search_import;
mod song_previews;
mod storage;
mod subsonic_api_key;

use laravel::config::Config;
use laravel::schedule::{self, Schedule};

use crate::config::koel::Koel;
use crate::config::queue::Scheduler;
use crate::jobs::RunCommand;

/// The daily tasks of routes/console.php, when `RUST_SCHEDULER_ENABLED` is on: each queues a
/// `RunCommand` job, as PHP queues a `RunCommandJob`. A job whose command no section has ported
/// yet fails as an unknown command, which is one reason the scheduler stays off until cutover.
#[schedule::tasks]
fn schedule(schedule: &mut Schedule, config: &Config) {
    if !config.section::<Scheduler>().enabled {
        return;
    }

    run(schedule, "koel:scan").skip(skip_scan);
    run(schedule, "koel:prune");
    run(schedule, "koel:podcasts:sync").skip(skip_podcast_sync);
    run(schedule, "koel:clean-up-temp-files");
    run(schedule, "koel:clean-up-duplicate-uploads");
    run(schedule, "model:prune");
}

fn run<'a>(schedule: &'a mut Schedule, command: &str) -> &'a mut schedule::Task {
    schedule
        .job(RunCommand {
            command: command.to_owned(),
        })
        .name(command)
        .daily()
}

/// Scanning only reads a local media library.
pub async fn skip_scan() -> bool {
    laravel::config().section::<Koel>().storage_driver != "local"
}

pub async fn skip_podcast_sync() -> bool {
    !laravel::config().section::<Koel>().podcasts_enabled
}
