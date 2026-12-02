//! `model:prune`: Laravel's PruneCommand (Illuminate\Database\Console\PruneCommand) for koel's two
//! prunable models, in the order PHP's model discovery finds them: `App\Models\Audit`
//! (MassPrunable, audits older than 90 days) and `App\Models\User` (Prunable, expired invitations
//! and, in the demo, inactive demo accounts).
//!
//! `--model` names classes as PHP spells them (a leading backslash allowed, as `class_exists`
//! allows it, and printed as given). Koel's other models are found but not prunable, as in PHP:
//! a prune reports nothing to prune for them, and `--pretend` fails on the first one with the
//! error PHP prints. Other names are dropped, as PHP drops classes that don't exist. `--path`
//! isn't supported: there are no PHP model files to look in.

use laravel::console::{Console, command};
use laravel::db::{self, col};
use laravel::stream::TryStreamExt;
use laravel::time::SignedDuration;

use super::output::ArtisanOutput;
use crate::config::koel::Koel;
use crate::models::{Audit, User, now};
use crate::services::user_service;

const AUDIT: &str = "App\\Models\\Audit";
const USER: &str = "App\\Models\\User";

/// The rest of app/Models' classes: models PHP finds, without `prunable()`.
const NOT_PRUNABLE: [&str; 27] = [
    "App\\Models\\Album",
    "App\\Models\\Artist",
    "App\\Models\\DuplicateUpload",
    "App\\Models\\Embed",
    "App\\Models\\Favorite",
    "App\\Models\\Folder",
    "App\\Models\\Genre",
    "App\\Models\\Interaction",
    "App\\Models\\License",
    "App\\Models\\Organization",
    "App\\Models\\Passkey",
    "App\\Models\\PersonalAccessToken",
    "App\\Models\\Play",
    "App\\Models\\Playlist",
    "App\\Models\\PlaylistCollaborationToken",
    "App\\Models\\PlaylistFolder",
    "App\\Models\\Podcast",
    "App\\Models\\PodcastUserPivot",
    "App\\Models\\QueueState",
    "App\\Models\\RadioStation",
    "App\\Models\\Rating",
    "App\\Models\\ScannedFile",
    "App\\Models\\Setting",
    "App\\Models\\Song",
    "App\\Models\\SongAnalysis",
    "App\\Models\\Theme",
    "App\\Models\\Transcode",
];

/// What `php artisan model:prune --pretend` prints for a model without `prunable()`: Collision's
/// report of the BadMethodCallException, on stdout as artisan writes it when not on a terminal.
const UNDEFINED_PRUNABLE: &str = "
   BadMethodCallException 

  Call to undefined method {class}::prunable()

  at vendor/laravel/framework/src/Illuminate/Support/Traits/ForwardsCalls.php:67
     63▕      * @throws \\BadMethodCallException
     64▕      */
     65▕     protected static function throwBadMethodCallException($method)
     66▕     {
  ➜  67▕         throw new BadMethodCallException(sprintf(
     68▕             'Call to undefined method %s::%s()', static::class, $method
     69▕         ));
     70▕     }
     71▕ }

      \x1b[2m+19 vendor frames \x1b[22m

  20  artisan:16
      Illuminate\\Foundation\\Application::handleCommand()

";

/// Symfony's `Command::FAILURE`, artisan's exit code for an uncaught exception.
const FAILURE: u8 = 1;

/// Prune models that are no longer needed
#[command("model:prune")]
pub async fn prune_models(
    /// Class names of the models to be pruned
    #[arg(long)]
    model: Vec<String>,
    /// Class names of the models to be excluded from pruning
    #[arg(long)]
    except: Vec<String>,
    /// The number of models to retrieve per chunk of models to be deleted
    #[arg(long, default_value_t = 1000)]
    chunk: u64,
    /// Display the number of prunable records found instead of deleting them
    #[arg(long)]
    pretend: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    if !model.is_empty() && !except.is_empty() {
        return Err(laravel::Error::msg(
            "The --model and --except options cannot be combined.",
        ));
    }

    let models: Vec<String> = if model.is_empty() {
        [AUDIT, USER]
            .into_iter()
            .filter(|name| !except.iter().any(|excepted| excepted == name))
            .map(str::to_owned)
            .collect()
    } else {
        model.into_iter().filter(|name| class(name).is_some()).collect()
    };

    if models.is_empty() {
        console.components_info("No prunable models found.");

        return Ok(0);
    }

    let mut pruning: Vec<String> = Vec::new();
    for name in &models {
        let total = match (class(name), pretend) {
            (Some(AUDIT), true) => Audit::query().filter(Audit::is_prunable()).count().await?,
            (Some(USER), true) => User::query().filter(user_is_prunable()).count().await?,
            (Some(AUDIT), false) => prune_audits(name, chunk, &mut pruning, console).await?,
            (Some(USER), false) => prune_users(name, chunk, &mut pruning, console).await?,
            (class, true) => {
                let class = class.unwrap_or(name);
                for line in UNDEFINED_PRUNABLE.replace("{class}", class).lines() {
                    if line.is_empty() {
                        console.blank_line();
                    } else {
                        console.raw_line(line);
                    }
                }

                return Ok(FAILURE);
            }
            (_, false) => 0,
        };

        if total == 0 {
            console.components_info(format!("No prunable [{name}] records found."));
        } else if pretend {
            console.components_info(format!("{total} [{name}] records will be pruned."));
        }
    }

    Ok(0)
}

/// The class `name` names, as PHP's `class_exists` finds it.
fn class(name: &str) -> Option<&'static str> {
    [AUDIT, USER]
        .into_iter()
        .chain(NOT_PRUNABLE)
        .find(|class| name.strip_prefix('\\').unwrap_or(name) == *class)
}

/// The listener PruneCommand registers for `ModelsPruned`: a heading the first time a model reports,
/// then its running total.
fn models_pruned(name: &str, total: u64, pruning: &mut Vec<String>, console: &mut Console) {
    if !pruning.iter().any(|pruned| pruned == name) {
        pruning.push(name.to_owned());
        console.blank_line();
        console.components_info(format!("Pruning [{name}] records."));
    }

    console.components_two_column_detail(name, format!("{total} records"));
}

/// MassPrunable's `pruneAll`: deletes up to `chunk` matching audits at a time, without model
/// events, until none are left.
async fn prune_audits(
    name: &str,
    chunk: u64,
    pruning: &mut Vec<String>,
    console: &mut Console,
) -> laravel::Result<u64> {
    let mut total = 0;
    loop {
        let ids: Vec<i64> = Audit::query()
            .filter(Audit::is_prunable())
            .limit(chunk)
            .pluck(Audit::id)
            .await?;
        let count = if ids.is_empty() {
            0
        } else {
            db::table("audits").filter(col("id").is_in(ids)).delete().await?
        };
        if count == 0 {
            return Ok(total);
        }

        total += count;
        models_pruned(name, total, pruning, console);
    }
}

/// Prunable's `pruneAll`: deletes the matching users one by one, `chunk` at a time by id, with
/// the whole cleanup a model delete runs; a failed deletion is reported and skipped.
async fn prune_users(name: &str, chunk: u64, pruning: &mut Vec<String>, console: &mut Console) -> laravel::Result<u64> {
    let mut total = 0;
    let mut pages = User::query().filter(user_is_prunable()).chunk_by_id(chunk);
    while let Some(users) = pages.try_next().await? {
        for user in users {
            match user_service::delete_user(user).await {
                Ok(()) => total += 1,
                Err(error) => laravel::report(error),
            }
        }

        models_pruned(name, total, pruning, console);
    }

    Ok(total)
}

/// `User::prunable()`: an invitation that expired, or, when koel runs as the demo, a demo account
/// at least a week old that played nothing in the last week.
fn user_is_prunable() -> db::Condition {
    let week_ago = now() - SignedDuration::from_hours(24 * 7);
    let invitation_expired = col("users.invitation_token").is_not_null()
        & col("users.invited_at").lt(now() - SignedDuration::from_hours(24 * User::INVITATION_LIFETIME_DAYS));

    if !laravel::config().section::<Koel>().demo {
        return invitation_expired;
    }

    // `like` as PHP sends it: Laravel Rust's `like` is `ilike` on PostgreSQL, where PHP's isn't.
    let pattern = format!("%@{}", User::DEMO_USER_DOMAIN);
    let inactive_demo = col("users.created_at").le(week_ago)
        & db::raw!("users.email LIKE {pattern}")
        & !db::exists(
            db::table("interactions")
                .filter(col("interactions.user_id").eq(col("users.id")))
                .filter(col("interactions.last_played_at").ge(week_ago)),
        );

    invitation_expired | inactive_demo
}
