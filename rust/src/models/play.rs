use laravel::model::{BelongsTo, model};
use laravel::time::civil::DateTime;

use super::{Song, User, UuidKey};

/// One play of a song by a user.
#[model]
pub struct Play {
    pub id: i64,
    pub user_id: i64,
    pub song_id: UuidKey,
    pub played_at: DateTime,

    #[belongs_to]
    pub user: BelongsTo<User>,
    #[belongs_to]
    pub song: BelongsTo<Song>,
}
