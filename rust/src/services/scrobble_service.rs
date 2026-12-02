//! Port of `App\Services\ScrobbleService`: hands a listen to every scrobbler the user connected,
//! Last.fm first, then ListenBrainz.

use crate::models::{Song, User};
use crate::services::integrations::{lastfm_service as lastfm, listenbrainz_service as listenbrainz};

/// The scrobblers PHP's `Scrobbler` contract covers, in PHP's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scrobbler {
    Lastfm,
    ListenBrainz,
}

impl Scrobbler {
    const ALL: [Self; 2] = [Self::Lastfm, Self::ListenBrainz];

    pub fn is_connected(self, user: &User) -> bool {
        match self {
            Self::Lastfm => lastfm::is_connected(user),
            Self::ListenBrainz => listenbrainz::is_connected(user),
        }
    }
}

pub async fn scrobble(song: &Song, user: &User, timestamp: i64) {
    for scrobbler in connected_scrobblers(user) {
        match scrobbler {
            Scrobbler::Lastfm => lastfm::scrobble(song, user, timestamp).await,
            Scrobbler::ListenBrainz => listenbrainz::scrobble(song, user, timestamp).await,
        }
    }
}

pub async fn update_now_playing(song: &Song, user: &User) {
    for scrobbler in connected_scrobblers(user) {
        match scrobbler {
            Scrobbler::Lastfm => lastfm::update_now_playing(song, user).await,
            Scrobbler::ListenBrainz => listenbrainz::update_now_playing(song, user).await,
        }
    }
}

pub fn has_connected_scrobbler(user: &User) -> bool {
    !connected_scrobblers(user).is_empty()
}

pub fn connected_scrobblers(user: &User) -> Vec<Scrobbler> {
    Scrobbler::ALL
        .into_iter()
        .filter(|scrobbler| scrobbler.is_connected(user))
        .collect()
}
