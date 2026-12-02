use laravel::cache;
use laravel::prelude::*;
use laravel::process::Process;
use laravel::queue::{Queueable, job};

/// Runs one of koel's console commands, as app/Jobs/RunCommandJob.php does for the schedule. The
/// command runs in a process of its own, on this binary. Like PHP's `WithoutOverlapping` with
/// `dontRelease`, a run that finds the same command still running is dropped, and the lock lapses
/// after a day.
#[derive(Queueable)]
pub struct RunCommand {
    pub command: String,
}

#[job(name = "koel.run-command", timeout = 1.days())]
impl RunCommand {
    async fn handle(self) -> laravel::Result<()> {
        let lock = cache::lock(&format!("koel:run-command:{}", self.command), 1.days())?;
        lock.get(async || {
            let program = std::env::current_exe()?.to_string_lossy().into_owned();
            let arguments = std::iter::once(program).chain(self.command.split_whitespace().map(str::to_owned));
            Process::new(arguments).forever().run().await?.ensure_successful()?;

            Ok(())
        })
        .await?;

        Ok(())
    }
}
