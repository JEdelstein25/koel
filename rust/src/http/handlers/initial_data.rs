//! `FetchInitialDataController`: what the Vue app loads once it has signed in.

use laravel::http::Response;
use laravel::prelude::*;
use serde_json::{Map, Value, json};

use crate::config::koel::{Koel, Streaming};
use crate::helpers::{koel_version, php, static_url};
use crate::hooks::{self, Filter};
use crate::http::handlers::{playlist_folders, viewing};
use crate::http::resources;
use crate::media::storage;
use crate::models::{Organization, Permission, Setting, User};
use crate::repositories::{playlist_folders as folders, playlists, settings, themes};
use crate::services::integrations::{self, itunes, lastfm_service, ticketmaster, youtube};
use crate::services::license::LicenseService;
use crate::services::streamer::is_executable;
use crate::services::{
    application_information_service, library_summary_service, media_browser, queue_service, setting_service, spotify,
};

/// `GET api/data`, passed through `Filter::INITIAL_DATA_FETCHED` before it goes out.
pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let (viewer, context) = viewing(&user).await?;
    let edition = context.edition;
    let organization = Organization::find_or_fail(user.organization_id.clone()).await?;
    let ai_settings = setting_service::get_ai_settings(&organization).await?;
    let manages_settings = user.has_permission_to(Permission::ManageSettings).await?;
    let youtube_settings = json!({ "has_api_key": youtube::has_stored_api_key(&organization).await? });
    // PHP asks the license status whether it is valid, which is what makes the edition Plus.
    let license = LicenseService::status(true).await?.license().await?;
    let theme = match edition.is_plus() {
        true => themes::find_user_theme_by_id(&user.decoded_preferences()?.theme, user.id).await?,
        false => None,
    };

    let settings = if manages_settings {
        let mut settings: Map<String, Value> = settings::get_install_wide_as_key_value_array()
            .await?
            .into_iter()
            .collect();
        if edition.is_plus() {
            settings.insert("ai".into(), ai_settings.to_array_without_api_key());
        }
        settings.insert("youtube".into(), youtube_settings);
        Value::Object(settings)
    } else {
        json!([])
    };

    let mut playlist_resources = Vec::new();
    for playlist in playlists::get_all_accessible_by_user(&viewer).await? {
        playlist_resources.push(resources::playlist(&playlist, &user).await?);
    }

    let assignable_roles: Vec<Value> = user
        .assignable_roles(edition)
        .await?
        .into_iter()
        .map(|role| role.to_array(edition))
        .collect();

    let config = laravel::config();
    let koel = config.section::<Koel>();
    let ffmpeg_path = config.section::<Streaming>().ffmpeg_path.clone();

    let payload = json!({
        "settings": settings,
        "playlists": playlist_resources,
        "playlist_folders": folders::get_all_owned_by(user.id)
            .await?
            .iter()
            .map(playlist_folders::resource)
            .collect::<Vec<_>>(),
        "current_user": resources::user(&user, &user).await?,
        "assignable_roles": assignable_roles,
        "uses_musicbrainz": integrations::musicbrainz_enabled(),
        "uses_last_fm": lastfm_service::used(),
        "uses_spotify": spotify::enabled(),
        "uses_you_tube": youtube::enabled(&organization).await?,
        "uses_i_tunes": itunes::used(),
        "uses_ticketmaster": ticketmaster::used().await?,
        "allows_download": koel.allow_download,
        "uses_media_browser": media_browser::used(edition),
        "uses_ai": edition.is_plus() && ai_settings.is_usable(),
        "allows_embedding": koel.embed_enabled,
        "uses_podcasts": koel.podcasts_enabled,
        "uses_radio": koel.radio_enabled,
        "lyrics_services": koel.lyrics_services,
        // PHP's `extension_loaded('zip')`; the Vue app zips the songs itself (zipDownloadService.ts).
        "supports_batch_downloading": true,
        "media_path_set": Setting::get("media_path", None).await?.is_some_and(|path| php::truthy_value(&path)),
        "supports_transcoding": ffmpeg_path.as_deref().is_some_and(is_executable),
        "cdn_url": static_url(None),
        "current_version": koel_version(),
        "latest_version": if manages_settings {
            application_information_service::get_latest_version_number().await?
        } else {
            koel_version().to_owned()
        },
        "song_count": library_summary_service::get_song_count(&viewer).await?,
        "song_length": library_summary_service::get_total_song_length(&viewer).await?,
        "queue_state": resources::queue_state(&queue_service::get_queue_state(&user, &viewer).await?, &context),
        "koel_plus": {
            "active": edition.is_plus(),
            "short_key": license.as_ref().map(|license| short_key(&license.key.0)),
            "customer_name": license.as_ref().and_then(|license| license.decoded_meta()).map(|meta| meta.customer_name),
            "customer_email": license.as_ref().and_then(|license| license.decoded_meta()).map(|meta| meta.customer_email),
        },
        "storage_driver": koel.storage_driver,
        "supports_presigned_uploads": storage::configured()?.as_presigning().is_some(),
        "dir_separator": std::path::MAIN_SEPARATOR_STR,
        "current_theme": theme.as_ref().map(resources::theme),
    });

    Ok(crate::http::php_json(
        &hooks::apply_filters(Filter::INITIAL_DATA_FETCHED, payload, &()).await,
    ))
}

/// `License::$short_key`: `'****-' . Str::afterLast($key, '-')`.
fn short_key(key: &str) -> String {
    format!("****-{}", key.rsplit('-').next().unwrap_or(key))
}
