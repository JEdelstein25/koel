//! The `database` queue driver over PHP's `jobs` and `failed_jobs` tables.
//!
//! Laravel Rust's own database driver stores times as timestamps and keeps failed jobs under
//! `job_id` and `error`. koel's tables are Laravel PHP's: `reserved_at`, `available_at` and
//! `created_at` hold Unix seconds, and `failed_jobs` has `uuid` and `exception`, the way PHP's
//! `database-uuids` failed job provider writes it. The schema stays as PHP made it, so this
//! driver speaks it. PHP and Rust share the table while both run, and tell their jobs apart by
//! queue name (`config::queue::RUST_QUEUE`).

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use laravel::config::queue::{ConnectionConfig, DatabaseQueue};
use laravel::container::Container;
use laravel::db::{AnyConnection, Builder, Condition, DatabaseManager, col, values};
use laravel::queue::{ConnectionDefinition, Driver, Failed, LEASE, QueueSizes, Reservation, ReservedJob};

/// How many available jobs one claim attempt looks at, so racing workers don't all fight over
/// the oldest job.
const CANDIDATES: u64 = 5;

pub struct Jobs {
    database: Arc<DatabaseManager>,
    connection: Option<String>,
    table: String,
    name: String,
}

impl Jobs {
    /// The factory registered for the `database` driver.
    pub async fn connect(app: Container, definition: ConnectionDefinition) -> laravel::Result<Self> {
        let ConnectionConfig::Database(DatabaseQueue { connection, table, .. }) = definition.config() else {
            return Err(laravel::Error::msg(format!(
                "queue connection `{}` isn't a database connection",
                definition.name()
            )));
        };

        Ok(Self {
            database: app.resolve::<DatabaseManager>().await?,
            connection: connection.clone(),
            table: table.clone(),
            name: definition.name().to_owned(),
        })
    }

    fn connection(&self) -> laravel::Result<AnyConnection> {
        match &self.connection {
            Some(name) => self.database.connection(name),
            None => self.database.default_connection(),
        }
    }

    fn table(&self) -> laravel::Result<Table> {
        let connection = self.connection()?;

        Ok(Table {
            jobs: connection.table(self.table.as_str()),
            failed: connection.table("failed_jobs"),
            connection: self.name.clone(),
        })
    }
}

impl Driver for Jobs {
    type Job = Reserved;

    async fn push(&self, queue: &str, payload: String, delay: Duration) -> laravel::Result<()> {
        let now = now();
        self.table()?
            .jobs
            .insert(values! {
                queue: queue,
                payload: payload,
                attempts: 0,
                available_at: now.saturating_add(seconds(delay)),
                created_at: now,
            })
            .await?;

        Ok(())
    }

    async fn reserve(&self, queues: &[String]) -> laravel::Result<Option<Reserved>> {
        let table = self.table()?;
        for queue in queues {
            if let Some(job) = table.reserve(queue).await? {
                return Ok(Some(job));
            }
        }

        Ok(None)
    }

    async fn clear(&self, queue: &str) -> laravel::Result<u64> {
        self.table()?.jobs.filter(col("queue").eq(queue)).delete().await
    }

    async fn sizes(&self, queue: &str) -> laravel::Result<Option<QueueSizes>> {
        let now = now();
        let jobs = self.table()?.jobs.filter(col("queue").eq(queue)).use_write_connection();
        let pending = jobs.clone().filter(available(now));
        let delayed = jobs
            .clone()
            .filter(col("reserved_at").is_null() & col("available_at").gt(now));
        let reserved = jobs.filter(col("reserved_at").gt(lease_start(now)));

        Ok(Some(QueueSizes {
            pending: pending.count().await?,
            delayed: delayed.count().await?,
            reserved: reserved.count().await?,
            oldest_pending: None,
            approximate: false,
        }))
    }
}

#[derive(Clone)]
struct Table {
    jobs: Builder,
    failed: Builder,
    connection: String,
}

impl Table {
    /// The job with `id` while it's on its `attempts`th attempt. Claiming a job moves it to the
    /// next attempt, so a lapsed reservation matches nothing.
    fn attempt(&self, id: i64, attempts: i64) -> Builder {
        self.jobs
            .clone()
            .filter(col("id").eq(id) & col("attempts").eq(attempts))
    }

    async fn reserve(&self, queue: &str) -> laravel::Result<Option<Reserved>> {
        loop {
            let now = now();
            let candidates: Vec<(i64, i64)> = self
                .jobs
                .clone()
                .select(["id", "attempts"])
                .filter(col("queue").eq(queue) & available(now))
                .order_by("id")
                .limit(CANDIDATES)
                .use_write_connection()
                .get()
                .await?;
            if candidates.is_empty() {
                return Ok(None);
            }

            for (id, attempts) in candidates {
                if let Some(reserved) = self.claim(id, attempts, now).await? {
                    return Ok(Some(reserved));
                }
            }
        }
    }

    async fn claim(&self, id: i64, attempts: i64, now: i64) -> laravel::Result<Option<Reserved>> {
        let claimed = self
            .attempt(id, attempts)
            .filter(available(now))
            .update(values! { attempts: col("attempts") + 1, reserved_at: now })
            .await?;
        if claimed == 0 {
            return Ok(None);
        }

        let row = self
            .attempt(id, attempts + 1)
            .select(["queue", "payload"])
            .use_write_connection()
            .first::<(String, String)>()
            .await?;

        Ok(row.map(|(queue, payload)| Reserved {
            table: self.clone(),
            id,
            queue,
            payload,
            attempts: u32::try_from(attempts + 1).unwrap_or(u32::MAX),
        }))
    }
}

pub struct Reserved {
    table: Table,
    id: i64,
    queue: String,
    payload: String,
    attempts: u32,
}

impl Reserved {
    fn reservation(&self) -> Builder {
        self.table.attempt(self.id, i64::from(self.attempts))
    }

    /// The job's ID from its payload, which PHP's `failed_jobs.uuid` keeps.
    fn job_id(&self) -> String {
        serde_json::from_str::<serde_json::Value>(&self.payload)
            .ok()
            .and_then(|payload| payload.get("id")?.as_str().map(str::to_owned))
            .unwrap_or_else(|| laravel::str::uuid().to_string())
    }
}

impl ReservedJob for Reserved {
    fn queue(&self) -> &str {
        &self.queue
    }

    fn payload(&self) -> &str {
        &self.payload
    }

    fn attempts(&self) -> u32 {
        self.attempts
    }

    async fn renew(&self) -> laravel::Result<Reservation> {
        let renewed = self
            .reservation()
            .filter(!col("reserved_at").is_null())
            .update(values! { reserved_at: now() })
            .await?;

        Ok(held_if(renewed > 0))
    }

    async fn delete(&self) -> laravel::Result<Reservation> {
        Ok(held_if(self.reservation().delete().await? > 0))
    }

    async fn release(&self, delay: Duration) -> laravel::Result<Reservation> {
        let released = self
            .reservation()
            .update(values! {
                reserved_at: None::<i64>,
                available_at: now().saturating_add(seconds(delay)),
            })
            .await?;

        Ok(held_if(released > 0))
    }

    /// Removes the job and keeps it in `failed_jobs` the way PHP's `database-uuids` provider does,
    /// so the framework's failed job store, which expects other columns, isn't used.
    async fn fail(&self, error: &laravel::Error) -> laravel::Result<Failed> {
        if self.delete().await? == Reservation::Lost {
            return Ok(Failed::Lost);
        }
        super::record_failure(
            &self.table.failed,
            &self.job_id(),
            &self.table.connection,
            &self.queue,
            &self.payload,
            &error.to_string(),
        )
        .await?;

        Ok(Failed::Kept)
    }
}

/// Whether a worker can take a job now: past its delay and unreserved, or its reservation lapsed.
fn available(now: i64) -> Condition {
    (col("reserved_at").is_null() & col("available_at").le(now)) | col("reserved_at").le(lease_start(now))
}

fn lease_start(now: i64) -> i64 {
    now.saturating_sub(seconds(LEASE))
}

fn held_if(held: bool) -> Reservation {
    if held { Reservation::Held } else { Reservation::Lost }
}

fn seconds(duration: Duration) -> i64 {
    i64::try_from(duration.as_secs()).unwrap_or(i64::MAX)
}

/// The current Unix time in seconds, which PHP's queue columns hold.
fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, seconds)
}
