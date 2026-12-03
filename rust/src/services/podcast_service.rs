//! Port of app/Services/Podcast/PodcastService.php: subscribing to a feed or an Apple Podcasts
//! link, refreshing a podcast and syncing its episodes, a subscriber's playback progress,
//! unsubscribing, and finding a CORS-friendly URL for an episode.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::LazyLock;

use laravel::db::{self, values};
use laravel::http::Method;
use laravel::http::client::reqwest::Url;
use laravel::model::{create, update};
use laravel::time::Timestamp;
use laravel::time::civil::DateTime;
use laravel::time::tz::Offset;
use regex::Regex;

use super::integrations::itunes;
use super::network::Network;
use super::podcast_feed::{Episode, PodcastFeed};
use super::safe_http::SafeHttp;
use crate::helpers::{HTTP_USER_AGENT, TestableIdentifier, Uuid, php, php_date, sort_title};
use crate::jobs::DeletePodcastIfNoSubscribers;
use crate::models::{JsonText, Podcast, PodcastState, PodcastUser, Song, User, UuidKey, now};
use crate::repositories::{podcasts, songs};

/// Episodes go into `songs` this many at a time.
const INSERT_CHUNK: usize = 500;

/// A podcast synced this recently is fresh, whatever its feed says.
const FRESH_FOR_SECONDS: i64 = 12 * 3600;

static APPLE_PODCASTS_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/id(\d+)").expect("the Apple Podcasts ID pattern is valid"));

/// The exceptions PodcastService throws for callers to tell apart. Match them with
/// `error.downcast_ref::<PodcastError>()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PodcastError {
    /// `FailedToParsePodcastFeedException`: a new feed couldn't be fetched, parsed or stored.
    /// `reason` is the error behind it.
    FailedToParseFeed { url: String, reason: String },
    /// `UserAlreadySubscribedToPodcastException`.
    AlreadySubscribed { user_id: i64, podcast_id: String },
    /// `ApplePodcastsFeedNotFoundException`: an Apple Podcasts link without an ID, or whose
    /// podcast has no public feed.
    ApplePodcastsFeedNotFound { url: String },
}

impl fmt::Display for PodcastError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FailedToParseFeed { url, .. } => write!(f, "Failed to parse the podcast feed at {url}."),
            Self::AlreadySubscribed { user_id, podcast_id } => {
                write!(f, "User {user_id} has already subscribed to podcast {podcast_id}")
            }
            Self::ApplePodcastsFeedNotFound { url } => {
                write!(f, "Couldn't find a public feed for the Apple Podcasts link {url}.")
            }
        }
    }
}

impl std::error::Error for PodcastError {}

/// `addPodcast`: subscribes the user to the podcast at `url`, a feed or an Apple Podcasts link.
/// A podcast koel already has is refreshed first when obsolete (a failed refresh is only
/// reported); a new one is created with its episodes and the subscription in one transaction.
///
/// # Errors
///
/// [`PodcastError::AlreadySubscribed`] when the user already subscribes,
/// [`PodcastError::ApplePodcastsFeedNotFound`] for an Apple Podcasts link without a public feed,
/// the iTunes lookup's own error, and [`PodcastError::FailedToParseFeed`] for anything else that
/// fails with a new feed.
pub async fn add_podcast(url: &str, user: &User) -> laravel::Result<Podcast> {
    Ok(add_podcast_created(url, user).await?.0)
}

/// [`add_podcast`], and whether the podcast is new (PHP's `wasRecentlyCreated`, which makes the
/// API answer `201`).
///
/// # Errors
///
/// As [`add_podcast`].
pub async fn add_podcast_created(url: &str, user: &User) -> laravel::Result<(Podcast, bool)> {
    let url = resolve_feed_url(url).await?;

    if let Some(podcast) = podcasts::find_one_by_url(&url).await? {
        if is_podcast_obsolete(&podcast).await
            && let Err(error) = refresh_podcast(podcast.clone()).await
        {
            laravel::report(error);
        }

        subscribe_user_to_podcast(user, &podcast).await?;

        let podcast = Podcast::find(podcast.id)
            .await?
            .ok_or_else(|| laravel::Error::msg("the podcast is gone"))?;

        return Ok((podcast, false));
    }

    let created = async {
        let feed = fetch_feed(&url).await?;
        let channel = feed.channel()?;

        db::transaction(async |_| {
            let podcast = create!(Podcast {
                url: url.clone(),
                title: channel.title.clone(),
                description: channel.description.clone(),
                author: channel.metadata.author.clone(),
                link: channel.link.clone(),
                language: channel.language.clone(),
                explicit: channel.explicit,
                image: channel.image.clone(),
                categories: JsonText(channel.categories.clone()),
                metadata: JsonText(channel.metadata.clone()),
                added_by: Some(user.id),
                last_synced_at: now(),
            })
            .await?;

            synchronize_episodes(&podcast, &feed.episodes(true)?).await?;
            subscribe_user_to_podcast(user, &podcast).await?;

            Ok(podcast)
        })
        .await
    };

    match created.await {
        Ok(podcast) => Ok((podcast, true)),
        Err(error) if error.downcast_ref::<PodcastError>().is_some() => Err(error),
        Err(error) => {
            let reason = error.to_string();
            tracing::error!(error = %reason, "failed to add the podcast at {url}");

            Err(PodcastError::FailedToParseFeed { url, reason }.into())
        }
    }
}

/// `resolveFeedUrl`: an Apple Podcasts link (`podcasts.apple.com/…/id123`) becomes its feed's URL
/// through the iTunes lookup; other URLs pass through as they are.
async fn resolve_feed_url(url: &str) -> laravel::Result<String> {
    let Some(parsed) = Url::parse(url).ok() else {
        return Ok(url.to_owned());
    };

    if !matches!(parsed.host_str(), Some("podcasts.apple.com" | "itunes.apple.com")) {
        return Ok(url.to_owned());
    }

    let not_found = || PodcastError::ApplePodcastsFeedNotFound { url: url.to_owned() };
    let id = APPLE_PODCASTS_ID
        .captures(parsed.path())
        .map(|captures| captures[1].to_owned())
        .ok_or_else(not_found)?;

    Ok(itunes::get_podcast_feed_url(&id).await?.ok_or_else(not_found)?)
}

/// `createParser`: fetches the feed through [`SafeHttp`], whatever the status, as PHP does.
async fn fetch_feed(url: &str) -> laravel::Result<PodcastFeed> {
    let response = laravel::resolve::<SafeHttp>().await?.get(url).await?;

    Ok(PodcastFeed::from_bytes(response.bytes()))
}

/// `refreshPodcast`: syncs new episodes and the channel's details, unless the feed's newer date
/// of `pubDate` and `lastBuildDate` is before the last sync. Returns the podcast as stored.
///
/// # Errors
///
/// Fails when the feed can't be fetched or parsed, or the rows can't be written.
pub async fn refresh_podcast(mut podcast: Podcast) -> laravel::Result<Podcast> {
    let feed = fetch_feed(&podcast.url).await?;
    let channel = feed.channel()?;

    // Some feeds keep a stale pubDate but update lastBuildDate, so the newer of the two decides.
    let pub_date = parse_feed_date(feed.channel_value("pubDate")?);
    let last_build_date = parse_feed_date(feed.channel_value("lastBuildDate")?);
    let feed_date = pub_date.max(last_build_date);

    if feed_date.is_some_and(|date| date < in_utc(podcast.last_synced_at)) {
        return Ok(podcast);
    }

    synchronize_episodes(&podcast, &feed.episodes(true)?).await?;

    update!(podcast {
        title: channel.title,
        description: channel.description,
        author: channel.metadata.author.clone(),
        link: channel.link,
        language: channel.language,
        explicit: channel.explicit,
        image: channel.image,
        categories: JsonText(channel.categories),
        metadata: JsonText(channel.metadata),
        last_synced_at: now(),
    })
    .await?;

    Podcast::find(podcast.id)
        .await?
        .ok_or_else(|| laravel::Error::msg("the podcast is gone"))
}

/// `parseFeedDate`: `Carbon::parse`, or none for an empty value or one it can't read.
fn parse_feed_date(date: Option<String>) -> Option<Timestamp> {
    date.filter(|date| php::truthy(date))
        .and_then(|date| php_date::parse(&date))
}

/// A stored time, which koel keeps in UTC, as an instant.
fn in_utc(time: DateTime) -> Timestamp {
    Offset::UTC
        .to_timestamp(time)
        .expect("a stored time is a valid UTC time")
}

/// `synchronizeEpisodes`: inserts the episodes whose GUID the podcast doesn't have yet, skipping
/// those whose enclosure isn't on a public host (checked once per scheme and host). The rows go
/// in without model hooks, as PHP's `insert()` does, so the search index is synced after commit.
async fn synchronize_episodes(podcast: &Podcast, episodes: &[Episode]) -> laravel::Result<()> {
    let network = laravel::resolve::<Network>().await?;
    let mut seen: HashSet<String> = songs::get_episode_guids_by_podcast(&podcast.id.to_string())
        .await?
        .into_iter()
        .flatten()
        .collect();
    let mut safe_by_origin: HashMap<String, bool> = HashMap::new();
    let mut rows = Vec::new();
    let mut ids = Vec::new();

    for episode in episodes {
        if seen.contains(&episode.guid.value) {
            continue;
        }

        let enclosure = &episode.enclosure.url;
        let origin = Url::parse(enclosure).map_or_else(
            |_| enclosure.clone(),
            |url| format!("{}://{}", url.scheme(), url.host_str().unwrap_or_default()),
        );
        let safe = match safe_by_origin.get(&origin) {
            Some(&safe) => safe,
            None => {
                let safe = network.is_safe_url(enclosure).await;
                safe_by_origin.insert(origin, safe);
                safe
            }
        };

        if !safe {
            tracing::warn!(
                "Skipping podcast episode \"{}\" with unsafe enclosure URL: {enclosure}",
                episode.title
            );
            continue;
        }

        seen.insert(episode.guid.value.clone());

        let published = episode
            .metadata
            .pub_date
            .as_deref()
            .and_then(php_date::create_from_rfc2822)
            .map_or_else(now, |date| Offset::UTC.to_datetime(date.timestamp()));
        let id = Uuid::generate();

        rows.push(values! {
            id: id.clone(),
            podcast_id: podcast.id.to_string(),
            title: episode.title.clone(),
            title_sort: sort_title::from_title(&episode.title),
            lyrics: "",
            path: enclosure.clone(),
            created_at: published,
            updated_at: published,
            episode_metadata: &episode.metadata,
            episode_guid: episode.guid.value.clone(),
            length: episode.metadata.duration.unwrap_or(0) as f64,
            mtime: Timestamp::now().as_second(),
            is_public: true,
        });
        ids.push(id);
    }

    if rows.is_empty() {
        return Ok(());
    }

    db::transaction(async |_| {
        let mut rows = rows.into_iter();
        for chunk in ids.chunks(INSERT_CHUNK) {
            db::table("songs")
                .insert(rows.by_ref().take(chunk.len()).collect::<Vec<_>>())
                .await?;

            let chunk: Vec<UuidKey> = chunk.iter().cloned().map(UuidKey::new).collect();
            db::after_commit(async move || laravel::search::sync(Song::query().filter(Song::id.is_in(chunk))).await)
                .await?;
        }

        Ok(())
    })
    .await
}

/// Whether the user subscribes to the podcast (`$user->subscribedToPodcast($podcast)`).
pub async fn subscribed(user: &User, podcast_id: &str) -> laravel::Result<bool> {
    PodcastUser::query()
        .filter(PodcastUser::user_id.eq(user.id) & PodcastUser::podcast_id.eq(UuidKey::new(podcast_id)))
        .exists()
        .await
}

/// `subscribeUserToPodcast`: a subscription with no playback state yet.
///
/// # Errors
///
/// [`PodcastError::AlreadySubscribed`] when the user already subscribes.
pub async fn subscribe_user_to_podcast(user: &User, podcast: &Podcast) -> laravel::Result<()> {
    let podcast_id = podcast.id.to_string();

    if subscribed(user, &podcast_id).await? {
        return Err(PodcastError::AlreadySubscribed {
            user_id: user.id,
            podcast_id,
        }
        .into());
    }

    // `attach` leaves `state` NULL, which the model would write as an empty state.
    let now = now();
    db::table("podcast_user")
        .insert(values! {
            user_id: user.id,
            podcast_id: podcast_id,
            state: None::<String>,
            created_at: now,
            updated_at: now,
        })
        .await?;

    Ok(())
}

/// `updateEpisodeProgress`: makes the episode the subscriber's current one, `position` seconds in.
///
/// # Errors
///
/// Fails when the episode isn't one of a podcast the user subscribes to (PHP's failed assertion).
pub async fn update_episode_progress(user: &User, episode: &Song, position: i64) -> laravel::Result<()> {
    let podcast_id = episode.podcast_id.as_ref().map(ToString::to_string).unwrap_or_default();
    let mut subscription = PodcastUser::query()
        .filter(PodcastUser::user_id.eq(user.id) & PodcastUser::podcast_id.eq(UuidKey::new(podcast_id)))
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("Expected a value to be true. Got: false"))?;

    let mut state: PodcastState = subscription.state.0.clone();
    let episode_id = episode.id.to_string();
    state.current_episode = Some(episode_id.clone());
    state.progresses.insert(episode_id, position.into());

    update!(subscription { state: JsonText(state) }).await?;

    Ok(())
}

/// Removes the user's subscription to the podcast, then queues the deletion of the podcast if
/// nobody subscribes to it any more, as PHP's `UserUnsubscribedFromPodcast` listener does.
pub async fn unsubscribe_user_from_podcast(user: &User, podcast: &Podcast) -> laravel::Result<()> {
    PodcastUser::query()
        .filter(PodcastUser::user_id.eq(user.id) & PodcastUser::podcast_id.eq(podcast.id.clone()))
        .delete()
        .await?;

    DeletePodcastIfNoSubscribers {
        podcast_id: podcast.id.clone(),
    }
    .dispatch()
    .await?;

    Ok(())
}

/// Unsubscribes the user from every podcast they subscribe to, as when the user is deleted.
pub async fn unsubscribe_user_from_all_podcasts(user: &User) -> laravel::Result<()> {
    let podcast_ids: Vec<_> = PodcastUser::query()
        .filter(PodcastUser::user_id.eq(user.id))
        .get()
        .await?
        .into_iter()
        .map(|subscription| subscription.podcast_id)
        .collect();
    if podcast_ids.is_empty() {
        return Ok(());
    }
    let podcasts = Podcast::query().filter(Podcast::id.is_in(podcast_ids)).get().await?;

    for podcast in &podcasts {
        unsubscribe_user_from_podcast(user, podcast).await?;
    }

    Ok(())
}

/// `isPodcastObsolete`: a podcast synced within 12 hours is fresh. Otherwise it's obsolete when
/// its URL isn't safe, the HEAD request fails, or `Last-Modified` is missing, unreadable or after
/// the last sync.
pub async fn is_podcast_obsolete(podcast: &Podcast) -> bool {
    let synced = in_utc(podcast.last_synced_at);
    if (Timestamp::now().as_second() - synced.as_second()).abs() < FRESH_FOR_SECONDS {
        return false;
    }

    let modified_since_sync = async {
        if !laravel::resolve::<Network>().await?.is_safe_url(&podcast.url).await {
            return Ok(true);
        }

        let response = laravel::resolve::<SafeHttp>().await?.head(&podcast.url).await?;
        let Some(last_modified) = response.header("last-modified").filter(|value| !value.is_empty()) else {
            return Ok(true);
        };

        // `Carbon::createFromFormat(Carbon::RFC1123, ..)`, the same format as DATE_RFC2822.
        let last_modified = php_date::create_from_rfc2822(last_modified)
            .ok_or_else(|| laravel::Error::msg(format!("Unexpected Last-Modified: {last_modified}")))?;

        laravel::Result::Ok(last_modified.timestamp() > synced)
    };

    modified_since_sync.await.unwrap_or_else(|error: laravel::Error| {
        tracing::warn!("Failed to check Last-Modified for podcast {}: {error}", podcast.url);
        true
    })
}

/// `getStreamableUrl`: the URL an episode at `url` plays from in a browser, after redirects, when
/// the server answers with `Access-Control-Allow-Origin: *` (to OPTIONS, or HEAD when OPTIONS
/// gets a 4xx); otherwise none.
pub async fn get_streamable_url(url: &str) -> Option<String> {
    let network = laravel::resolve::<Network>().await.ok()?;
    if !network.is_safe_url(url).await {
        return None;
    }

    let http = laravel::resolve::<SafeHttp>()
        .await
        .ok()?
        .with_headers([("User-Agent", HTTP_USER_AGENT), ("Origin", "*")]);
    let mut response = http.send(Method::OPTIONS, url).await.ok()?;

    // Some servers refuse OPTIONS.
    if response.status().is_client_error() {
        response = http.send(Method::HEAD, url).await.ok()?;
    }

    let allowed = response
        .headers()
        .get_all("access-control-allow-origin")
        .iter()
        .any(|value| value.as_bytes() == b"*");
    if !allowed {
        return None;
    }

    // PHP returns the last redirect's target, or the URL as given when there was none.
    let redirected = Url::parse(url).ok().as_ref().map(Url::as_str) != Some(response.url());

    Some(if redirected { response.url() } else { url }.to_owned())
}

/// How many users subscribe to the podcast (`$podcast->subscribers()->count()`).
pub async fn subscriber_count(podcast: &Podcast) -> laravel::Result<u64> {
    PodcastUser::query()
        .filter(PodcastUser::podcast_id.eq(podcast.id.clone()))
        .count()
        .await
}

/// Deletes the podcast. Its episodes and subscriptions go with it through the database's cascades.
pub async fn delete_podcast(podcast: Podcast) -> laravel::Result<()> {
    podcast.delete().await?;

    Ok(())
}
