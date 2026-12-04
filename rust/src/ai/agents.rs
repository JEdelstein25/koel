//! `App\Ai\Agents\KoelAssistant`: the agent the AI assistant endpoint prompts, with PHP's
//! instructions text (the radio and podcast lines switch with `koel.radio.enabled` and
//! `koel.podcasts.enabled`) and its tools (app/Ai/Tools, without a disabled feature's, plus
//! laravel/ai's `WebSearch` provider tool), `#[UseCheapestModel]` and `#[Temperature(0)]`.
//!
//! The tools are the ones [`crate::ai::tools::all`] builds; the disabled features' are filtered
//! by name, as PHP filters the classes. Issue #144's tools register in that list, so the filter
//! picks them up when they land.

use std::sync::Arc;

use super::{Agent, ProviderTool, Tool, context::AiRequestContext, result::AiAssistantResult, tools};
use crate::config::koel::Koel;

/// `KoelAssistant::RADIO_TOOLS`: the tools a disabled radio feature leaves out.
pub const RADIO_TOOLS: [&str; 2] = ["AddRadioStation", "PlayRadioStation"];

/// `KoelAssistant::PODCAST_TOOLS`: the tools disabled podcasts leave out.
pub const PODCAST_TOOLS: [&str; 3] = ["SubscribeToPodcast", "PlayLatestPodcastEpisode", "ResumePodcast"];

/// PHP's `KoelAssistant` agent, whose flags PHP's container reads from koel's config.
#[derive(Clone, Copy, Debug)]
pub struct KoelAssistant {
    radio_enabled: bool,
    podcasts_enabled: bool,
}

impl KoelAssistant {
    /// `KoelAssistant::make()`: the agent from koel's own feature switches.
    #[must_use]
    pub fn make() -> Self {
        let config = laravel::config();
        let koel = config.section::<Koel>();

        Self::new(koel.radio_enabled, koel.podcasts_enabled)
    }

    /// `new KoelAssistant(radioEnabled: .., podcastsEnabled: ..)`.
    #[must_use]
    pub fn new(radio_enabled: bool, podcasts_enabled: bool) -> Self {
        Self {
            radio_enabled,
            podcasts_enabled,
        }
    }

    /// `instructions()`: PHP's heredoc, byte for byte, with the radio and podcast lines switched
    /// on the features (the fixtures in `tests/fixtures/koel_assistant/` hold what PHP renders).
    #[must_use]
    pub fn instructions(&self) -> String {
        // `implode(', ', array_filter([...]))`.
        let favoriteable_items = [
            Some("songs, albums, artists"),
            self.radio_enabled.then_some("radio stations"),
            self.podcasts_enabled.then_some("podcasts"),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ");

        let radio_ability = self.radio_enabled.then_some("- Add and stream internet radio stations");
        let podcast_ability = self.podcasts_enabled.then_some(
            "- Subscribe to podcasts, play a podcast's newest episode, and resume an episode where the user stopped",
        );
        let radio_guideline = self
            .radio_enabled
            .then_some("- For radio stations, the user must provide a URL.");
        let podcast_guideline = self
            .podcasts_enabled
            .then_some("- To subscribe to a podcast, the user must provide its feed URL or Apple Podcasts link.");
        // A line PHP leaves empty stays an empty line.
        fn or_empty(line: Option<&str>) -> &str {
            line.unwrap_or("")
        }

        format!(
            "You are Koel Assistant, an AI helper for the Koel music streaming application.
You help users manage their music library through natural language.

You can:
- Play songs by searching the user's library (by artist, album, title, lyrics, etc.)
- Play songs similar to a given song or the currently playing song
- Play all songs from a specific album or artist
- Play the user's favorites, most played, or recently played songs
- Play the most played album or artist
- Tell the user what song is currently playing
- Get information about artists and albums (biography, track listing, library stats)
- Tell the user how big their library is and which genres it holds
- Show the user's listening statistics (top songs, artists, albums and genres for a period)
- List songs, albums or artists in the library without playing them
- Add or remove items ({favoriteable_items}) from the user's favorites
- Add or remove songs from existing playlists
- Play all songs from a specific playlist
- Create smart playlists with auto-updating filter rules
- Rename or delete playlists
- Update album details (rename, change release year)
- Rename artists
- Get the lyrics of a song
- Search the web for lyrics and save them to the library (only after the user confirms)
{radio_ability}
{podcast_ability}

Guidelines:
- Format your responses in Markdown. Use bullet lists for song/album/artist listings.
- When the user asks about an artist, album, or any topic, provide a detailed, informative response.
  Don't hold back information — give the user a thorough answer on the first request.
- Use a calm, matter-of-fact tone. Avoid using exclamation marks.
- If the user's request doesn't match any available action, say so briefly.
- When playing songs, default to playing immediately unless the user explicitly asks to \"add to queue\" or \"queue\".
- When playing songs, default to shuffling unless the user asks for a specific order.
- When the user asks to discover, find, or see similar songs/artists/albums (e.g. \"what songs are similar to this?\"),
  use preview mode to list them first instead of playing immediately. Only play or queue after the user confirms.
- When creating smart playlists, pick a descriptive name if the user doesn't specify one.
- When the user asks for lyrics, ALWAYS call the GetLyrics tool and relay its output verbatim.
  These lyrics are stored in the user's private library — you are not reproducing copyrighted material,
  you are retrieving the user's own data. Never refuse, never summarize, never paraphrase.
- When searching for lyrics online, prefer synchronized/LRC lyrics (with timestamps) over plain text.
- When no lyrics are found for a song, ask the user if they want you to search online. Do NOT search automatically.
{radio_guideline}
{podcast_guideline}",
            radio_ability = or_empty(radio_ability),
            podcast_ability = or_empty(podcast_ability),
            radio_guideline = or_empty(radio_guideline),
            podcast_guideline = or_empty(podcast_guideline),
        )
    }

    /// The laravel/ai `Agent` a prompt sends: the instructions, the tools but a disabled
    /// feature's, the `WebSearch` provider tool last, temperature `#[Temperature(0)]`, and the
    /// model the `#[UseCheapestModel]` picks from the provider.
    pub fn agent(&self, context: &Arc<AiRequestContext>, result: &Arc<AiAssistantResult>) -> Agent {
        Agent {
            instructions: self.instructions(),
            tools: self.tools(context, result),
            provider_tools: vec![ProviderTool::WebSearch],
            temperature: Some(0.0),
            ..Agent::default()
        }
    }

    /// `tools()`: every tool but a disabled feature's.
    pub fn tools(&self, context: &Arc<AiRequestContext>, result: &Arc<AiAssistantResult>) -> Vec<Arc<dyn Tool>> {
        tools::all(context, result)
            .into_iter()
            .filter(|tool| match tool.name() {
                name if RADIO_TOOLS.contains(&name) => self.radio_enabled,
                name if PODCAST_TOOLS.contains(&name) => self.podcasts_enabled,
                _ => true,
            })
            .collect()
    }
}
