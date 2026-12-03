//! `AiAssistantResult`: the action a tool chose, for `AiController` to serialize after the prompt.

use std::sync::Mutex;

use serde_json::Value;

use crate::models::{Album, Artist, FavoriteableType, Playlist, RadioStation};
use crate::queries::InUserContext;
use crate::repositories::songs::SongRow;

/// The models a favorite outcome carries, one list per `FavoriteableType`.
#[derive(Clone, Debug)]
pub enum FavoriteEntities {
    Songs(Vec<SongRow>),
    Albums(Vec<Album>),
    Artists(Vec<Artist>),
    Stations(Vec<InUserContext<RadioStation>>),
}

/// One of the outcomes the serializers turn into the response's `data`, in PHP's
/// `AiAssistantResult::$action` and `$data` pairs. The variants two actions share carry the
/// action the tool set, as PHP stores it.
#[derive(Clone, Debug, Default)]
pub enum Outcome {
    /// Nothing yet, or an action no serializer knows (`AiController` answers `action: null`).
    #[default]
    None,
    /// `play_songs`.
    PlaySongs { songs: Vec<SongRow>, queue: bool },
    /// `suggest_songs`.
    SuggestSongs { songs: Vec<SongRow>, list: String },
    /// `show_lyrics`.
    ShowLyrics { lyrics: String },
    /// `update_lyrics`.
    UpdateLyrics {
        lyrics: String,
        /// The song whose lyrics were saved, when the tool found one.
        song: Option<SongRow>,
    },
    /// `update_album`.
    UpdateAlbum { album: Album },
    /// `update_artist`.
    UpdateArtist { artist: Artist },
    /// `play_episode`.
    PlayEpisode { episode: SongRow, position: i64 },
    /// `add_to_playlist` or `remove_from_playlist`.
    PlaylistSongs {
        action: &'static str,
        songs: Vec<SongRow>,
        playlist: Playlist,
    },
    /// `create_smart_playlist`.
    SmartPlaylist { playlist: Playlist },
    /// `play_radio_station` or `add_radio_station`.
    RadioStation {
        action: &'static str,
        station: InUserContext<RadioStation>,
    },
    /// `add_to_favorites` or `remove_from_favorites`.
    Favorite {
        action: &'static str,
        kind: FavoriteableType,
        entities: FavoriteEntities,
    },
}

impl Outcome {
    /// The action name the response carries, `None` for no outcome or an unknown action.
    pub fn action(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::PlaySongs { .. } => Some("play_songs"),
            Self::SuggestSongs { .. } => Some("suggest_songs"),
            Self::ShowLyrics { .. } => Some("show_lyrics"),
            Self::UpdateLyrics { .. } => Some("update_lyrics"),
            Self::UpdateAlbum { .. } => Some("update_album"),
            Self::UpdateArtist { .. } => Some("update_artist"),
            Self::PlayEpisode { .. } => Some("play_episode"),
            Self::PlaylistSongs { action, .. } | Self::RadioStation { action, .. } | Self::Favorite { action, .. } => {
                Some(*action)
            }
            Self::SmartPlaylist { .. } => Some("create_smart_playlist"),
        }
    }
}

/// A thread-safe `AiAssistantResult`: the tools run on the agent's task and the controller reads
/// the outcome after the prompt.
#[derive(Default)]
pub struct AiAssistantResult(Mutex<Outcome>);

impl AiAssistantResult {
    pub fn new() -> Self {
        Self(Mutex::new(Outcome::None))
    }

    /// The last tool's outcome, which PHP's single `$result` keeps overwriting.
    pub fn set(&self, outcome: Outcome) {
        *self.0.lock().expect("the result is not poisoned") = outcome;
    }

    /// A snapshot of the outcome after the prompt.
    pub fn outcome(&self) -> Outcome {
        self.0.lock().expect("the result is not poisoned").clone()
    }

    /// The serialized `data` for the outcome, `[]` when there is none or the action is unknown.
    pub async fn serialize(&self, user: &crate::models::User) -> laravel::Result<Value> {
        super::serializers::serialize(self, user).await
    }
}
