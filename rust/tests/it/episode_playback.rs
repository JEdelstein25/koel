//! Playing podcast episodes: tests/Integration/Values/EpisodePlayableTest.php, the podcast case of
//! StreamerTest, and `GET play/{id}` for an episode (PodcastStreamerAdapter), against faked hosts
//! and a resolver that answers every host with a public address.

use std::net::IpAddr;
use std::sync::Arc;

use app::enums::Edition;
use app::models::{Podcast, Song, User};
use app::services::license::LicenseStatus;
use app::services::network::{Lookup, Network, Resolver};
use app::services::podcast_service;
use app::services::safe_http::SafeHttp;
use app::services::streamer::podcast::EpisodePlayable;
use app::services::token_manager;
use laravel::cache;
use laravel::http::Method;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;
use tempfile::TempDir;

const URL: &str = "https://example.com/episode.mp3";
const MP3: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/songs/blank.mp3");

struct PublicNetwork;

impl Resolver for PublicNetwork {
    fn lookup<'a>(&'a self, _host: &'a str) -> Lookup<'a> {
        Box::pin(async { Ok(vec!["93.184.215.14".parse::<IpAddr>().unwrap()]) })
    }
}

/// An application with its own artifacts directory, which the directory outlives.
fn with_artifacts() -> Application {
    let directory = Box::leak(Box::new(TempDir::new().unwrap()));
    let app = app::testing::configure()
        .with_env("ARTIFACTS_PATH", directory.path().to_string_lossy())
        .create();
    app.swap(Network::with_resolver(PublicNetwork));

    app
}

async fn episode_at(url: &str) -> laravel::Result<Song> {
    create!(Song::factory().as_episode() { path: url }).await
}

async fn safe_http() -> SafeHttp {
    SafeHttp::clone(&laravel::resolve::<SafeHttp>().await.unwrap())
}

#[laravel::test(app = with_artifacts)]
async fn create_and_retrieve(_app: Application) -> laravel::Result<()> {
    let http = client::fake().with(URL, "foo").prevent_stray_requests();
    let episode = episode_at(URL).await?;

    let playable = EpisodePlayable::get_for_episode(&episode, &safe_http().await).await?;
    http.assert_sent_count(1);
    assert_eq!(playable.checksum, "acbd18db4cc2f85cedef654fccc4a4d8");
    assert!(playable.path.ends_with(&format!("/episodes/{}.mp3", episode.id)));
    assert_eq!(
        cache::get::<EpisodePlayable>(&EpisodePlayable::cache_key(&episode)).await?,
        Some(playable.clone())
    );

    // No extra request while the copy is valid.
    let retrieved = EpisodePlayable::get_for_episode(&episode, &safe_http().await).await?;
    http.assert_sent_count(1);
    assert_eq!(retrieved, playable);
    assert!(retrieved.valid());

    std::fs::write(&playable.path, "bar")?;
    assert!(!retrieved.valid());

    // A changed file is hashed again, not downloaded again (PHP downloads only a missing file)...
    let rehashed = EpisodePlayable::get_for_episode(&episode, &safe_http().await).await?;
    http.assert_sent_count(1);
    assert_eq!(rehashed.checksum, "37b51d194a7513e45b56f6524f2d51f2");

    // ...and a missing one is downloaded again.
    std::fs::remove_file(&playable.path)?;
    let downloaded = EpisodePlayable::get_for_episode(&episode, &safe_http().await).await?;
    http.assert_sent_count(2);
    assert_eq!(downloaded.checksum, "acbd18db4cc2f85cedef654fccc4a4d8");
    Ok(())
}

#[laravel::test(app = with_artifacts)]
async fn refuse_to_fetch_an_unsafe_url(_app: Application) -> laravel::Result<()> {
    let http = client::fake();
    let episode = episode_at("http://169.254.169.254/latest/meta-data/iam/security-credentials/").await?;

    assert!(EpisodePlayable::get_for_episode(&episode, &safe_http().await).await.is_err());
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test(app = with_artifacts)]
async fn refuse_to_follow_a_redirect_to_an_unsafe_url(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(
            "https://public.example.com/episode.mp3",
            client::response()
                .status(302)
                .header("Location", "http://169.254.169.254/latest/meta-data/iam/security-credentials/"),
        )
        .with("http://169.254.169.254/*", "credentials-should-not-be-fetched");
    let episode = episode_at("https://public.example.com/episode.mp3").await?;

    assert!(EpisodePlayable::get_for_episode(&episode, &safe_http().await).await.is_err());
    http.assert_not_sent(|request| request.url().contains("169.254.169.254"));
    Ok(())
}

#[laravel::test(app = with_artifacts)]
async fn fail_when_the_host_answers_with_an_error(_app: Application) -> laravel::Result<()> {
    let _http = client::fake().with(URL, client::response().status(404));
    let episode = episode_at(URL).await?;

    assert!(EpisodePlayable::get_for_episode(&episode, &safe_http().await).await.is_err());
    assert_eq!(cache::get::<EpisodePlayable>(&EpisodePlayable::cache_key(&episode)).await?, None);
    Ok(())
}

/// A user subscribed to the episode's podcast, and their audio token.
async fn subscriber(episode: &Song) -> laravel::Result<(User, String)> {
    let user = User::factory().create().await?;
    let podcast = Podcast::find(episode.podcast_id.clone().unwrap()).await?.unwrap();
    podcast_service::subscribe_user_to_podcast(&user, &podcast).await?;
    let token = token_manager::create_composite_token(&user).await?.audio_token;

    Ok((user, token))
}

#[laravel::test(app = with_artifacts)]
async fn redirect_to_a_host_that_allows_any_origin(app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(URL, client::response().header("Access-Control-Allow-Origin", "*"))
        .prevent_stray_requests();
    let episode = episode_at(URL).await?;
    let (_, token) = subscriber(&episode).await?;

    app.get(format!("/play/{}?t={token}", episode.id))
        .await
        .assert_status(302)
        .assert_header("location", URL);
    Ok(())
}

#[laravel::test(app = with_artifacts)]
async fn stream_a_downloaded_copy_from_other_hosts(app: Application) -> laravel::Result<()> {
    let audio = std::fs::read(MP3)?;
    let body = Arc::new(audio.clone());
    let http = client::fake()
        .with(URL, move |request: &client::Request| {
            if *request.method() == Method::GET {
                client::response().body(Vec::clone(&body))
            } else {
                client::response()
            }
        })
        .prevent_stray_requests();
    let episode = episode_at(URL).await?;
    let (_, token) = subscriber(&episode).await?;

    let response = app.get(format!("/play/{}?t={token}", episode.id)).await;
    response
        .assert_ok()
        .assert_header("content-type", "audio/mpeg")
        .assert_header(
            "content-disposition",
            format!("inline; filename={}.mp3", episode.id).as_str(),
        )
        .assert_header("accept-ranges", "bytes");
    assert_eq!(response.text(), String::from_utf8_lossy(&audio));

    let response = app
        .get(format!("/play/{}?t={token}", episode.id))
        .header("range", "bytes=100-199")
        .await;
    response
        .assert_status(206)
        .assert_header("content-range", format!("bytes 100-199/{}", audio.len()).as_str());
    assert_eq!(response.text(), String::from_utf8_lossy(&audio[100..200]));

    // Downloaded once, by the first play.
    let downloads = http.sent().iter().filter(|request| *request.method() == Method::GET).count();
    assert_eq!(downloads, 1);
    Ok(())
}

#[laravel::test(app = with_artifacts)]
async fn only_subscribers_play_an_episode_with_plus(app: Application) -> laravel::Result<()> {
    let _http = client::fake().with(URL, client::response().header("Access-Control-Allow-Origin", "*"));
    let episode = episode_at(URL).await?;
    let outsider = User::factory().create().await?;
    let token = token_manager::create_composite_token(&outsider).await?.audio_token;

    // Community lets everyone play every song.
    app.get(format!("/play/{}?t={token}", episode.id)).await.assert_status(302);

    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    app.get(format!("/play/{}?t={token}", episode.id)).await.assert_forbidden();

    let (_, token) = subscriber(&episode).await?;
    app.get(format!("/play/{}?t={token}", episode.id)).await.assert_status(302);
    Ok(())
}
