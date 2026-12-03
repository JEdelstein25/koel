//! `AiRequestContext`: who the assistant acts for, what is playing, and what is streaming.

use crate::models::User;
use crate::queries::Viewer;
use crate::services::license;

/// app/Ai/AiRequestContext.php: the user the tools act for, the song that is playing, and the
/// radio station that is streaming. `AiController` builds one per prompt from the request's
/// `current_song_id` and `current_radio_station_id`.
#[derive(Clone)]
pub struct AiRequestContext {
    pub user: User,
    pub current_song_id: Option<String>,
    pub current_radio_station_id: Option<String>,
}

impl AiRequestContext {
    pub fn new(user: User) -> Self {
        Self {
            user,
            current_song_id: None,
            current_radio_station_id: None,
        }
    }

    /// The user with `currentSongId` and `currentRadioStationId`.
    pub fn with_current_song(mut self, id: impl Into<String>) -> Self {
        self.current_song_id = Some(id.into());
        self
    }

    pub fn with_current_radio_station(mut self, id: impl Into<String>) -> Self {
        self.current_radio_station_id = Some(id.into());
        self
    }

    /// The library viewer of the context's user, which every repository query takes.
    pub async fn viewer(&self) -> laravel::Result<Viewer> {
        Viewer::new(&self.user, license::edition().await?).await
    }
}
