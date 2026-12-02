//! Port of tests/Feature/InitialDataTest.php and the `api/data` assertions of AiSettingTest,
//! KoelPlus/AiSettingTest, YouTubeSettingTest, DisableablePodcastsAndRadioTest,
//! KoelPlus/PlaylistCollaborationTest and AuthTest: `GET api/data`.

use std::sync::Arc;

use app::ai::Lab;
use app::enums::Edition;
use app::hooks::{self, DEFAULT_PRIORITY, Filter};
use app::models::{License, Organization, Playlist, PlaylistFolder, PlaylistRole, PlaylistUser, Setting, User};
use app::services::integrations::youtube;
use app::services::license::{CACHE_KEY, LicenseStatus, ResolvedStatus, Status};
use app::services::{setting_service, token_manager};
use laravel::cache;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

async fn data(app: &Application, user: &User) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    let response = app
        .get("/api/data")
        .token(token)
        .header("accept", "application/json")
        .await;
    response.assert_ok();
    Ok(response)
}

async fn turn_on_ai(organization: &Organization, lab: Lab, key: &str) -> laravel::Result<()> {
    setting_service::update_ai_settings(organization, true, lab, Some(key)).await
}

#[laravel::test]
async fn index(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let parent = create!(PlaylistFolder::factory() { user_id: user.id }).await?;
    let child = create!(PlaylistFolder::factory() { user_id: user.id, parent: &parent }).await?;

    let body = data(&app, &user).await?.json();

    let keys: Vec<&str> = body.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "settings", "playlists", "playlist_folders", "current_user", "assignable_roles", "uses_musicbrainz",
            "uses_last_fm", "uses_spotify", "uses_you_tube", "uses_i_tunes", "uses_ticketmaster",
            "allows_download", "uses_media_browser", "uses_ai", "allows_embedding", "uses_podcasts", "uses_radio",
            "lyrics_services", "supports_batch_downloading", "media_path_set", "supports_transcoding", "cdn_url",
            "current_version", "latest_version", "song_count", "song_length", "queue_state", "koel_plus",
            "storage_driver", "supports_presigned_uploads", "dir_separator", "current_theme",
        ]
    );
    // A user who can't manage settings gets none, and the running version as the latest.
    assert_eq!(body["settings"], json!([]));
    assert_eq!(body["latest_version"], body["current_version"]);
    assert_eq!(body["assignable_roles"], json!([]));
    assert_eq!(body["current_user"]["id"], json!(user.public_id));
    for key in ["songs", "current_song", "playback_position"] {
        assert!(body["queue_state"].get(key).is_some(), "queue_state.{key}");
    }
    assert_eq!(
        body["koel_plus"],
        json!({ "active": false, "short_key": null, "customer_name": null, "customer_email": null })
    );
    assert_eq!(body["supports_batch_downloading"], json!(true));
    assert_eq!(body["current_theme"], Value::Null);

    let folder = |id: &str| {
        body["playlist_folders"]
            .as_array()
            .unwrap()
            .iter()
            .find(|folder| folder["id"] == id)
            .cloned()
            .unwrap()
    };
    assert_eq!(folder(parent.id.as_str())["parent_id"], Value::Null);
    assert_eq!(folder(child.id.as_str())["parent_id"], json!(parent.id.as_str()));

    Ok(())
}

#[laravel::test]
async fn admins_get_the_settings_and_the_roles_they_assign(app: Application) -> laravel::Result<()> {
    let _github = client::fake()
        .with(
            "api.github.com/repos/koel/koel/tags",
            client::response().json(json!([{ "name": "v99.0.0" }, { "name": "v98.0.0" }])),
        )
        .prevent_stray_requests();
    let admin = User::factory().admin().create().await?;
    Setting::set("media_path", "/music", None).await?;

    let body = data(&app, &admin).await?.json();

    assert_eq!(body["settings"]["media_path"], json!("/music"));
    assert_eq!(body["settings"]["youtube"], json!({ "has_api_key": false }));
    assert_eq!(body["media_path_set"], json!(true));
    assert_eq!(body["latest_version"], json!("v99.0.0"));
    let roles: Vec<&str> = body["assignable_roles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|role| role["id"].as_str().unwrap())
        .collect();
    // Community has no manager or guest roles.
    assert_eq!(roles, ["user", "admin"]);

    Ok(())
}

// tests/Feature/AiSettingTest.php

#[laravel::test]
async fn keep_the_assistant_off_in_community_license_even_with_a_key(app: Application) -> laravel::Result<()> {
    let admin = User::factory().admin().create().await?;
    turn_on_ai(&Organization::default_organization().await?, Lab::OpenAi, "sk-test").await?;

    data(&app, &admin)
        .await?
        .assert_json_path("uses_ai", false)
        .assert_json_missing_path("settings.ai");

    Ok(())
}

// tests/Feature/KoelPlus/AiSettingTest.php

#[laravel::test]
async fn treat_a_key_that_cannot_be_decrypted_as_missing(app: Application) -> laravel::Result<()> {
    plus(&app);
    let admin = User::factory().admin().create().await?;
    let organization = Organization::default_organization().await?;
    Setting::set(
        "ai",
        json!({ "enabled": true, "provider": "openai", "api_key": "not-encrypted" }),
        Some(&organization),
    )
    .await?;

    data(&app, &admin).await?.assert_json_path("uses_ai", false);

    Ok(())
}

#[laravel::test]
async fn keep_the_ai_settings_from_anyone_but_an_admin(app: Application) -> laravel::Result<()> {
    plus(&app);
    let manager = User::factory().manager().create().await?;
    turn_on_ai(&Organization::default_organization().await?, Lab::OpenAi, "sk-test").await?;

    data(&app, &manager).await?.assert_json_missing_path("settings.ai");
    data(&app, &User::factory().create().await?)
        .await?
        .assert_json_missing_path("settings.ai");

    Ok(())
}

#[laravel::test]
async fn tell_an_admin_the_ai_settings_without_the_key(app: Application) -> laravel::Result<()> {
    plus(&app);
    let admin = User::factory().admin().create().await?;
    turn_on_ai(&Organization::default_organization().await?, Lab::Gemini, "gm-test").await?;

    data(&app, &admin)
        .await?
        .assert_json_path("settings.ai", json!({ "enabled": true, "provider": "gemini", "has_api_key": true }))
        .assert_json_path("uses_ai", true);

    Ok(())
}

#[laravel::test]
async fn offer_the_assistant_only_to_organizations_that_turned_it_on(app: Application) -> laravel::Result<()> {
    plus(&app);
    turn_on_ai(&Organization::default_organization().await?, Lab::OpenAi, "sk-test").await?;
    let elsewhere = Organization::factory().create().await?;
    let outsider = create!(User::factory() { organization_id: elsewhere.id.clone() }).await?;

    data(&app, &outsider).await?.assert_json_path("uses_ai", false);

    Ok(())
}

// tests/Feature/YouTubeSettingTest.php

#[laravel::test]
async fn tell_admins_whether_a_youtube_api_key_is_stored(app: Application) -> laravel::Result<()> {
    youtube::update_api_key(&Organization::default_organization().await?, Some("stored-key")).await?;

    data(&app, &User::factory().admin().create().await?)
        .await?
        .assert_json_path("settings.youtube.has_api_key", true)
        .assert_json_path("uses_you_tube", true);

    Ok(())
}

// tests/Feature/DisableablePodcastsAndRadioTest.php

fn without_podcasts() -> Application {
    app::testing::configure()
        .with_env("PODCASTS_ENABLED", "false")
        .with_env("RADIO_ENABLED", "true")
        .create()
}

#[laravel::test(app = without_podcasts)]
async fn announce_the_switches_in_the_initial_data(app: Application) -> laravel::Result<()> {
    data(&app, &User::factory().create().await?)
        .await?
        .assert_json_path("uses_podcasts", false)
        .assert_json_path("uses_radio", true);

    Ok(())
}

// tests/Feature/KoelPlus/PlaylistCollaborationTest.php

#[laravel::test]
async fn collaborators_see_shared_playlists_at_root_level_and_in_folders(app: Application) -> laravel::Result<()> {
    plus(&app);
    for in_folder in [false, true] {
        let playlist = Playlist::factory().create().await?;
        if in_folder {
            let folder = PlaylistFolder::factory().create().await?;
            app::services::playlist_folder_service::add_playlists_to_folder(&folder, &[playlist.id.to_string()]).await?;
        }
        let collaborator = User::factory().create().await?;
        create!(PlaylistUser {
            user_id: collaborator.id,
            playlist: &playlist,
            role: PlaylistRole::Collaborator,
        })
        .await?;

        data(&app, &collaborator)
            .await?
            .assert_json_path("playlists.0.id", json!(playlist.id.as_str()));
    }

    Ok(())
}

// tests/Feature/AuthTest.php

#[laravel::test]
async fn guests_are_redirected_or_refused(app: Application) -> laravel::Result<()> {
    app.get("/api/data")
        .header("accept", "text/html")
        .await
        .assert_redirect_to("/");
    app.get("/api/data")
        .header("accept", "application/json")
        .await
        .assert_unauthorized()
        .assert_json(json!({ "error": "Unauthenticated." }));

    Ok(())
}

// The license, theme and filter, which PHP's tests don't reach.

#[laravel::test]
async fn tell_the_plus_license_and_apply_the_current_theme(app: Application) -> laravel::Result<()> {
    let license = License::factory().create().await?;
    let status = ResolvedStatus { status: Status::Valid, license_id: Some(license.id) };
    cache::put(CACHE_KEY, status, 1.week()).await?;
    let meta = license.decoded_meta().unwrap();
    let key = license.key.0.clone();
    let user = User::factory().create().await?;
    let theme = create!(app::models::Theme::factory() { user_id: user.id }).await?;
    app::services::user_service::save_preference(&mut user.clone(), "theme", json!(theme.id.as_str())).await?;
    let user = User::find(user.id).await?.unwrap();

    let body = data(&app, &user).await?.json();

    assert_eq!(
        body["koel_plus"],
        json!({
            "active": true,
            "short_key": format!("****-{}", key.rsplit('-').next().unwrap()),
            "customer_name": meta.customer_name,
            "customer_email": meta.customer_email,
        })
    );
    assert_eq!(body["current_theme"]["id"], json!(theme.id.as_str()));
    assert_eq!(body["current_theme"]["is_custom"], json!(true));

    Ok(())
}

#[laravel::test]
async fn pass_the_payload_through_the_initial_data_filter(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    hooks::add_filter(Filter::INITIAL_DATA_FETCHED, DEFAULT_PRIORITY, |mut payload: Value, _: &()| {
        payload["song_count"] = json!(42);
        payload["plugin"] = json!("hello");
        payload
    })
    .await?;

    data(&app, &user)
        .await?
        .assert_json_path("song_count", 42)
        .assert_json_path("plugin", "hello");

    Ok(())
}
