//! Port of `app/Services/Integrations/MusicBrainzRateLimiter.php`.
//!
//! Keeps every process of this installation, web requests, queue workers and commands alike, to
//! one MusicBrainz request per second, the rate MusicBrainz allows per IP address
//! (<https://musicbrainz.org/doc/MusicBrainz_API/Rate_Limiting>).
//!
//! PHP kept the next free slot in its cache behind a cache lock. While both backends call
//! MusicBrainz, they must share that slot, and their caches share neither values nor locks (PHP's
//! file store and serialized values, Rust's JSON under another prefix). So both keep it in one
//! row of the `musicbrainz_rate_limit` table instead, as microseconds since the Unix epoch, and
//! take a slot with a conditional `UPDATE`, which every engine applies atomically: no mutex.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use laravel::config::queue::Queue;
use laravel::container::singleton;
use laravel::db;

const BACK_OFF: Duration = Duration::from_secs(30);
const INLINE_WAIT: Duration = Duration::from_secs(3);

tokio::task_local! {
    /// When the requests inside [`MusicBrainzRateLimiter::wait_for_request_slots_up_to`] stop
    /// waiting, in microseconds. Per task, as PHP's per-process property was.
    static SLOT_DEADLINE: i64;
}

/// How the limiter waits for a slot: [`laravel::task::sleep`], or in tests a fake that moves the
/// application's clock instead.
pub type Sleep = Arc<dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// PHP's `MusicBrainzBusyException`: no slot is free before the caller's deadline. Match it with
/// `error.is::<MusicBrainzBusy>()`.
#[derive(Debug)]
pub struct MusicBrainzBusy;

impl fmt::Display for MusicBrainzBusy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("No MusicBrainz request slot is free right now.")
    }
}

impl std::error::Error for MusicBrainzBusy {}

#[derive(Clone)]
pub struct MusicBrainzRateLimiter {
    queue_connection: String,
    request_interval: Duration,
    sleep: Sleep,
}

/// The application's limiter, for the default queue connection (`QUEUE_CONNECTION`).
#[singleton]
async fn musicbrainz_rate_limiter() -> laravel::Result<MusicBrainzRateLimiter> {
    Ok(MusicBrainzRateLimiter::new(
        laravel::config().section::<Queue>().default.clone(),
    ))
}

impl MusicBrainzRateLimiter {
    /// A limiter for processes on this queue connection, giving out one slot per second.
    pub fn new(queue_connection: impl Into<String>) -> Self {
        Self {
            queue_connection: queue_connection.into(),
            request_interval: Duration::from_secs(1),
            sleep: Arc::new(|duration| Box::pin(laravel::task::sleep(duration))),
        }
    }

    /// Give out one slot per `interval` instead of per second.
    #[must_use]
    pub fn request_interval(mut self, interval: Duration) -> Self {
        self.request_interval = interval;
        self
    }

    /// Wait for slots with `sleep` instead of [`laravel::task::sleep`].
    #[must_use]
    pub fn sleep_with(mut self, sleep: Sleep) -> Self {
        self.sleep = sleep;
        self
    }

    /// Whether a lookup that finds no free slot can be left to a queued job instead of the request.
    pub fn can_queue_lookups(&self) -> bool {
        self.queue_connection != "sync"
    }

    /// Lets the requests made inside `callback` wait for slots, all of them together for at most
    /// `wait`, so a job holding several lookups stays inside a worker's timeout.
    pub async fn wait_for_request_slots_up_to<F: Future>(&self, wait: Duration, callback: F) -> F::Output {
        SLOT_DEADLINE.scope(now() + micros(wait), callback).await
    }

    /// Takes the next free slot, waiting for it until the caller's deadline: the one
    /// [`wait_for_request_slots_up_to`](Self::wait_for_request_slots_up_to) set, or else 3 seconds
    /// on the `sync` queue, where nothing can take the lookup over, and none otherwise.
    ///
    /// # Errors
    ///
    /// Fails with [`MusicBrainzBusy`] when the next slot comes after the deadline, or when the
    /// database fails.
    pub async fn take_request_slot(&self) -> laravel::Result<()> {
        let deadline = SLOT_DEADLINE
            .try_with(|deadline| *deadline)
            .unwrap_or_else(|_| now() + micros(self.default_wait()));

        loop {
            let wait = self.try_take_request_slot().await?;

            if wait == 0 {
                return Ok(());
            }

            if now() + wait > deadline {
                return Err(MusicBrainzBusy.into());
            }

            (self.sleep)(Duration::from_micros(wait.unsigned_abs())).await;
        }
    }

    /// Holds every request back for 30 seconds after MusicBrainz refused one. Never shortens a
    /// back-off already under way.
    ///
    /// # Errors
    ///
    /// Fails when the database fails.
    pub async fn back_off(&self) -> laravel::Result<()> {
        let until = now() + micros(BACK_OFF);

        db::query!("UPDATE musicbrainz_rate_limit SET next_slot_at = {until} WHERE id = 1 AND next_slot_at < {until}")
            .update()
            .await?;

        Ok(())
    }

    fn default_wait(&self) -> Duration {
        if self.can_queue_lookups() {
            Duration::ZERO
        } else {
            INLINE_WAIT
        }
    }

    /// 0 when the slot was taken, otherwise how many microseconds to wait before asking again.
    async fn try_take_request_slot(&self) -> laravel::Result<i64> {
        let now = now();
        let next = now + micros(self.request_interval);

        let taken = db::query!(
            "UPDATE musicbrainz_rate_limit SET next_slot_at = {next} WHERE id = 1 AND next_slot_at <= {now}"
        )
        .update()
        .await?;

        if taken > 0 {
            return Ok(0);
        }

        let next_slot_at = db::query!("SELECT next_slot_at FROM musicbrainz_rate_limit WHERE id = 1")
            .scalar::<i64>()
            .await?
            .unwrap_or_default();

        // A slot that's already free here means the UPDATE wrote the value the row had, which
        // MySQL and MariaDB count as no row changed: only a zero interval does that.
        Ok((next_slot_at - now).max(0))
    }
}

fn now() -> i64 {
    laravel::now().timestamp().as_microsecond()
}

fn micros(duration: Duration) -> i64 {
    i64::try_from(duration.as_micros()).unwrap_or(i64::MAX)
}
