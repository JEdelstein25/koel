//! `GET api/songs/{song}/play-url` and `GET api/songs/{song}/download-url`: the fetchSongPlayUrl,
//! playLosslessFileAsIsWhenTheClientSupportsItsCodec and fetchSongDownloadUrl cases of
//! tests/Feature/SignedAudioUrlTest.php, plus `FetchSongPlayUrlRequest`'s 422s, the access check
//! in Plus, and the download route's absence when downloads are off.

use std::sync::Arc;

use app::enums::Edition;
use app::models::{Song, User};
use app::services::license::LicenseStatus;
use app::services::streamer::audio_url_signer::UrlSigner;
use app::services::token_manager;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::json;

/// A song route with a non-UUID ID, or a route Rust doesn't register, goes to PHP, which nothing
/// answers here.
fn configured() -> Application {
    app::testing::configure()
        .with_env("KOEL_LEGACY_URL", "http://127.0.0.1:9")
        .create()
}

fn downloads_off() -> Application {
    app::testing::configure()
        .with_envs([("KOEL_LEGACY_URL", "http://127.0.0.1:9"), ("ALLOW_DOWNLOAD", "false")])
        .create()
}

async fn get_as(app: &Application, path: String, user: &User) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    Ok(app.get(path).header("accept", "application/json").token(token).await)
}

/// The URL in a `{url}` response, after checking that the play and download routes accept it now.
fn signed_url(response: TestResponse) -> String {
    let url = response.assert_ok().json()["url"].as_str().expect("a url").to_owned();
    let now = laravel::now().timestamp().as_second();
    assert!(UrlSigner::current().check_url(&url, false, &["time"], now), "{url} is signed");
    url
}

#[laravel::test(app = configured)]
async fn fetch_song_play_url(app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let user = User::factory().create().await?;

    let url = signed_url(get_as(&app, format!("/api/songs/{}/play-url?transcode=1", song.id), &user).await?);
    assert!(url.contains(&format!("play/{}/1?", song.id)), "{url}");
    assert!(url.contains("signature="));

    // Without transcode=1 (or with 0), the plain play URL; the user is the one who asked.
    for query in ["", "?transcode=0"] {
        let url = signed_url(get_as(&app, format!("/api/songs/{}/play-url{query}", song.id), &user).await?);
        assert!(url.contains(&format!("play/{}?expires=", song.id)), "{url}");
        assert!(url.contains(&format!("&user={}&", user.public_id.as_deref().unwrap())), "{url}");
    }
    Ok(())
}

#[laravel::test(app = configured)]
async fn play_lossless_file_as_is_when_the_client_supports_its_codec(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner_id: user.id, mime_type: "audio/flac" }).await?;

    let url = signed_url(
        get_as(&app, format!("/api/songs/{}/play-url?lossless[]=flac&lossless[]=alac", song.id), &user).await?,
    );
    // Not the transcoding URL: the formats travel to the play route, which streams FLAC as is.
    assert!(url.contains(&format!("play/{}?expires=", song.id)), "{url}");
    assert!(url.contains("&lossless%5B0%5D=flac&lossless%5B1%5D=alac&"), "{url}");

    // transcode=1 wins over the formats.
    let url = signed_url(
        get_as(&app, format!("/api/songs/{}/play-url?transcode=1&lossless[]=flac", song.id), &user).await?,
    );
    assert!(url.contains(&format!("play/{}/1?", song.id)) && !url.contains("lossless"), "{url}");

    // PHP keeps the keys the client gave (`[]` appends after the largest), and trims values.
    let url = signed_url(
        get_as(
            &app,
            format!("/api/songs/{}/play-url?lossless[3]=wav&lossless[1]=%20aiff%20&lossless[]=flac", song.id),
            &user,
        )
        .await?,
    );
    assert!(url.contains("&lossless%5B3%5D=wav&lossless%5B1%5D=aiff&lossless%5B4%5D=flac&"), "{url}");
    Ok(())
}

#[laravel::test(app = configured)]
async fn fetch_song_download_url(app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;

    let url = signed_url(get_as(&app, format!("/api/songs/{}/download-url", song.id), &User::factory().create().await?).await?);
    assert!(url.contains("download/songs?"), "{url}");
    assert!(url.contains(&format!("&songs%5B0%5D={}&", song.id)), "{url}");
    assert!(url.contains("signature="));
    Ok(())
}

#[laravel::test(app = downloads_off)]
async fn the_download_url_route_exists_only_when_downloads_are_allowed(app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let user = User::factory().create().await?;

    // PHP doesn't register it either, so the request goes on to PHP (nothing answers here).
    get_as(&app, format!("/api/songs/{}/download-url", song.id), &user).await?.assert_status(502);
    signed_url(get_as(&app, format!("/api/songs/{}/play-url", song.id), &user).await?);
    Ok(())
}

#[laravel::test(app = configured)]
async fn the_play_url_query_is_validated_as_php_does(app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let user = User::factory().create().await?;
    let get = async |query: &str| get_as(&app, format!("/api/songs/{}/play-url?{query}", song.id), &user).await;

    get("transcode=x&lossless=y").await?.assert_status(422).assert_exact_json(json!({
        "message": "The transcode field must be true or false. (and 1 more error)",
        "errors": {
            "transcode": ["The transcode field must be true or false."],
            "lossless": ["The lossless must be an array."],
        },
    }));
    get("lossless[]=mp3&lossless[]=flac&lossless[x]=FLAC&lossless[y][0]=flac")
        .await?
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The selected lossless.0 is invalid. (and 2 more errors)",
            "errors": {
                "lossless.0": ["The selected lossless.0 is invalid."],
                "lossless.x": ["The selected lossless.x is invalid."],
                "lossless.y": ["The selected lossless.y is invalid."],
            },
        }));
    // Blank values are null after ConvertEmptyStringsToNull, which the rules refuse; a later plain
    // `lossless` replaces the array.
    for (query, field) in [
        ("transcode=", "transcode"),
        ("transcode=true", "transcode"),
        ("transcode[]=1", "transcode"),
        ("lossless=", "lossless"),
        ("lossless[]=", "lossless.0"),
        ("lossless[]=flac&lossless=wav", "lossless"),
    ] {
        let response = get(query).await?;
        assert_eq!(response.status(), 422, "{query}");
        assert_eq!(response.json()["errors"].as_object().unwrap().keys().collect::<Vec<_>>(), [field], "{query}");
    }

    // An unknown song is a 404 before the query is validated.
    get_as(&app, "/api/songs/01a2366f-0000-7000-8000-000000000000/play-url?transcode=x".into(), &user)
        .await?
        .assert_not_found()
        .assert_exact_json(json!({
            "message": "No query results for model [App\\Models\\Song] 01a2366f-0000-7000-8000-000000000000",
        }));
    Ok(())
}

#[laravel::test(app = configured)]
async fn plus_users_get_no_urls_for_songs_they_cannot_access(app: Application) -> laravel::Result<()> {
    let alice = User::factory().create().await?;
    let owner = User::factory().create().await?;
    let private = create!(Song::factory() { is_public: false, owner_id: owner.id }).await?;

    // Community: every song is accessible.
    for route in ["play-url", "download-url"] {
        signed_url(get_as(&app, format!("/api/songs/{}/{route}", private.id), &alice).await?);
    }

    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    for route in ["play-url", "download-url"] {
        get_as(&app, format!("/api/songs/{}/{route}", private.id), &alice).await?.assert_forbidden();
    }
    for route in ["play-url", "download-url"] {
        signed_url(get_as(&app, format!("/api/songs/{}/{route}", private.id), &owner).await?);
    }
    Ok(())
}

#[laravel::test(app = configured)]
async fn guests_and_non_uuid_ids_get_php_answers(app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;

    for route in ["play-url", "download-url"] {
        app.get(format!("/api/songs/{}/{route}", song.id))
            .header("accept", "application/json")
            .await
            .assert_unauthorized();
        // PHP's routes match only lowercase UUIDs, so PHP answers the rest.
        app.get(format!("/api/songs/{}/{route}", song.id.to_string().to_uppercase()))
            .header("accept", "application/json")
            .await
            .assert_status(502);
    }
    Ok(())
}
