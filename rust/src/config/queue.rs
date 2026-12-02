//! config/queue.php, and whether the Rust scheduler runs.

use laravel::config::queue::{ConnectionConfig, DatabaseQueue, FailedJobs, Queue, RedisQueue, SqsQueue};
use laravel::config::{self, Env, Section};

/// The queue every Rust job joins on each connection. PHP's jobs use `DB_QUEUE`, `REDIS_QUEUE` or
/// `SQS_QUEUE` (`default`) in the same `jobs` table, Redis server or SQS account, so until the
/// PHP backend is gone (#11) Rust keeps to a queue of its own and ignores those keys. On SQS,
/// create this queue (with `SQS_SUFFIX`, if set) next to PHP's.
pub const RUST_QUEUE: &str = "koel-rust";

/// Reads `QUEUE_CONNECTION` (`database` when unset, as in PHP) and the connections of
/// config/queue.php. `sync` runs each job inline. `beanstalkd` has no Laravel Rust driver: a
/// job sent to it fails with a message that says so.
#[config::section]
fn queue(env: &Env) -> Queue {
    let mut queue = Queue::from_env(env);

    let database = DatabaseQueue::from_env(env);
    queue.add_connection("database", database.queue(RUST_QUEUE));
    queue.add_connection("redis", RedisQueue::from_env(env).queue(RUST_QUEUE));
    let mut sqs = SqsQueue::from_env(env).queue(RUST_QUEUE);
    sqs.region = sqs.region.or_else(|| Some("us-east-1".into()));
    queue.add_connection("sqs", sqs);
    queue.add_connection("beanstalkd", ConnectionConfig::custom("beanstalkd"));

    // PHP's `failed_jobs` columns aren't the ones the framework's store writes; the `database`
    // driver and `jobs::record_failed_job` write the rows instead.
    queue.failed = FailedJobs::Discard;

    queue
}

/// Whether `schedule:run` runs koel's daily tasks. It stays off until cutover (#11) so PHP's
/// cron entry keeps running them and they don't run twice.
#[derive(Clone, Debug, Section)]
pub struct Scheduler {
    #[env("RUST_SCHEDULER_ENABLED", default = false)]
    pub enabled: bool,
}
