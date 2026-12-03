//! app/Services/QueueService.php: the user's play queue, which the Vue app and Subsonic clients
//! (`savePlayQueue`) save so another device or session can pick it up.

use laravel::db::{self, values};
use laravel::model::{create, update};
use laravel::time::civil::DateTime;

use crate::http::handlers::hidden_songs::{bindings, children, flatten, php_text};
use crate::models::{JsonText, QueueState, Song, User, UuidKey};
use crate::queries::Viewer;
use crate::repositories::order_by_array;
use crate::repositories::songs::{self, SongRow};
use serde_json::Value;

/// `App\Values\QueueState`: the queued songs the user may see, in their stored order.
pub struct QueueStateView {
    pub songs: Vec<SongRow>,
    pub current_song: Option<SongRow>,
    pub playback_position: i64,
    pub changed_by: Option<String>,
    pub changed_at: Option<DateTime>,
}

/// The user's queue, created empty when they have none. As in PHP, a stored value that isn't a
/// list or an object (such as MariaDB's `''`) fails, and so do items `array_flip` refuses.
pub async fn get_queue_state(user: &User, viewer: &Viewer) -> laravel::Result<QueueStateView> {
    let state = match find(user).await? {
        Some(state) => state,
        None => {
            create!(QueueState {
                user_id: user.id,
                song_ids: JsonText(Value::Array(vec![])),
                ..
            })
            .await?
        }
    };

    let current_song = match &state.current_song_id {
        Some(id) => songs::find_one(&id.to_string(), viewer).await?,
        None => None,
    };

    // `getMany(ids: $state->song_ids, preserveOrder: true)`.
    let items: Vec<Value> = match &*state.song_ids {
        Value::Array(items) => items.clone(),
        Value::Object(fields) => fields.values().cloned().collect(),
        _ => {
            return Err(laravel::Error::msg(
                "SongRepository::getMany(): Argument #1 ($ids) must be of type array",
            ));
        }
    };
    let (_, ids) = where_in(&items)?;
    let rows = songs::get_many_bound(&ids, viewer).await?;
    // `orderByArray`: `array_flip` of the distinct items, which takes only text and integers.
    if items
        .iter()
        .any(|item| !item.is_string() && !item.is_i64() && !item.is_u64())
    {
        return Err(laravel::Error::msg(
            "array_flip(): Can only flip string and integer values",
        ));
    }
    let order: Vec<String> = items.iter().map(php_text).collect();

    Ok(QueueStateView {
        songs: order_by_array(rows, &order, |row| row.id.to_string()),
        current_song,
        playback_position: state.playback_position,
        changed_by: state.changed_by,
        changed_at: state.updated,
    })
}

/// Replaces the queued songs with the list (or object) the request sent, which PHP's `array` cast
/// stores as `json_encode` writes the decoded array: an object whose keys are 0, 1, 2… is a list.
pub async fn update_queue_state(user: &User, songs: Value) -> laravel::Result<()> {
    let songs = match songs {
        Value::Object(fields) if fields.keys().enumerate().all(|(index, key)| *key == index.to_string()) => {
            Value::Array(fields.into_iter().map(|(_, item)| item).collect())
        }
        songs => songs,
    };

    match find(user).await? {
        Some(mut state) => {
            update!(state {
                song_ids: JsonText(songs)
            })
            .await?
        }
        None => {
            create!(QueueState {
                user_id: user.id,
                song_ids: JsonText(songs),
                ..
            })
            .await?;
        }
    }

    Ok(())
}

/// Sets the song playing and how far into it.
pub async fn update_playback_status(user: &User, song: &Song, position: i64) -> laravel::Result<()> {
    match find(user).await? {
        Some(mut state) => {
            update!(state {
                current_song_id: Some(song.id.clone()),
                playback_position: position,
            })
            .await?
        }
        None => {
            // Without `song_ids`, as PHP inserts it: MariaDB outside strict mode stores `''`,
            // which later fails to load as a queue (as it does in PHP); the others refuse it.
            let now = crate::models::now();
            db::table("queue_states")
                .insert(values! {
                    user_id: user.id,
                    current_song_id: song.id.to_string(),
                    playback_position: position,
                    updated_at: now,
                    created_at: now,
                })
                .await?;
        }
    }

    Ok(())
}

/// Subsonic's `savePlayQueue`: the whole queue at once, with the client that saved it. PHP stores
/// the `id` array as it came, so an object's keys are kept (`{"a": "..."}`).
pub async fn save_play_queue(
    user: &User,
    song_ids: Value,
    current_song: Option<&Song>,
    position: i64,
    client_name: Option<String>,
) -> laravel::Result<()> {
    let current_song_id: Option<UuidKey> = current_song.map(|song| song.id.clone());

    match find(user).await? {
        Some(mut state) => {
            update!(state {
                song_ids: JsonText(song_ids),
                current_song_id: current_song_id,
                playback_position: position,
                changed_by: client_name,
            })
            .await?
        }
        None => {
            create!(QueueState {
                user_id: user.id,
                song_ids: JsonText(song_ids),
                current_song_id: current_song_id,
                playback_position: position,
                changed_by: client_name,
                ..
            })
            .await?;
        }
    }

    Ok(())
}

async fn find(user: &User) -> laravel::Result<Option<QueueState>> {
    QueueState::query()
        .filter(QueueState::user_id.eq(user.id))
        .first()
        .await
}

/// The ids `whereIn` binds for the distinct items of a PHP array (`array_unique`, which keeps the
/// first of each), with how many there are, which `AllPlayablesAreAccessibleBy` expects to find.
/// Integers and booleans bind as integers (`hidden_songs::binding`). `array_unique` compares the
/// items as text, which fails on a list item (a 500), except in a list of one, which it returns as
/// it is; `whereIn` then accepts a list item only if it holds exactly one value.
pub fn where_in(items: &[Value]) -> laravel::Result<(usize, Vec<db::Value<'static>>)> {
    let distinct: Vec<&Value> = match items {
        [] => vec![],
        [only] => {
            if let Some(inner) = children(only)
                && inner.len() != 1
            {
                return Err(laravel::Error::msg(
                    "Nested arrays may not be passed to whereIn method.",
                ));
            }
            return Ok((1, bindings(&flatten(only))?));
        }
        many => {
            if many.iter().any(|item| children(item).is_some()) {
                return Err(laravel::Error::msg("Array to string conversion"));
            }
            let mut seen: Vec<String> = Vec::new();
            many.iter()
                .filter(|item| {
                    let text = php_text(item);
                    let first = !seen.contains(&text);
                    seen.push(text);
                    first
                })
                .collect()
        }
    };

    Ok((distinct.len(), bindings(&distinct)?))
}
