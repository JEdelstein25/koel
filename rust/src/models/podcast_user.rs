use indexmap::IndexMap;
use laravel::model::{BelongsTo, Changes, Draft, Hooks, model};
use laravel::time::civil::DateTime;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Number;

use super::{JsonText, Podcast, User, UuidKey};

/// A user's subscription to a podcast, with where they are in it (PHP's `PodcastUserPivot`).
#[model(table = "podcast_user", hooks)]
pub struct PodcastUser {
    pub id: i64,
    pub user_id: i64,
    pub podcast_id: UuidKey,
    pub state: JsonText<PodcastState>,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub podcast: BelongsTo<Podcast>,
    #[belongs_to]
    pub user: BelongsTo<User>,
}

/// The episode a subscriber is on, and how far into each episode they got, in seconds by
/// episode ID.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PodcastState {
    pub current_episode: Option<String>,
    #[serde(serialize_with = "php_map", deserialize_with = "map_or_list")]
    pub progresses: IndexMap<String, Number>,
}

/// An empty PHP array encodes as `[]`, and a keyed one as an object.
fn php_map<S: Serializer>(map: &IndexMap<String, Number>, serializer: S) -> Result<S::Ok, S::Error> {
    if map.is_empty() {
        serializer.collect_seq(std::iter::empty::<()>())
    } else {
        serializer.collect_map(map)
    }
}

/// Reads `[]` or a list, which PHP keys by position, as well as an object.
fn map_or_list<'de, D: Deserializer<'de>>(deserializer: D) -> Result<IndexMap<String, Number>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Progresses {
        Map(IndexMap<String, Number>),
        List(Vec<Number>),
    }

    Ok(match Progresses::deserialize(deserializer)? {
        Progresses::Map(map) => map,
        Progresses::List(list) => list
            .into_iter()
            .enumerate()
            .map(|(index, value)| (index.to_string(), value))
            .collect(),
    })
}

impl Hooks for PodcastUser {
    async fn creating(row: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(row, Self::created, Self::updated);
        super::writing::<Self>();

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(super::now());
        }
        super::writing::<Self>();

        Ok(())
    }
}
