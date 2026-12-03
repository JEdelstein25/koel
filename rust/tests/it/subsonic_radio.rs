//! Subsonic internet radio endpoints (#27): ports of tests/Feature/Subsonic/
//! GetInternetRadioStationsTest, CreateInternetRadioStationTest, UpdateInternetRadioStationTest and
//! DeleteInternetRadioStationTest. The audio content-type probe is faked over HTTP, as PHP's tests
//! fake `Http`, and every host resolves to a public address.

use std::net::IpAddr;

use app::models::{RadioStation, User};
use app::services::network::{Lookup, Network, Resolver};
use laravel::http::client;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;

/// app/Http/Responses/Subsonic/Resources/RadioStationResource::JSON_STRUCTURE.
const RESOURCE_KEYS: [&str; 3] = ["id", "name", "streamUrl"];

/// Answers every host with a public address, like the PHP tests' resolver.
struct PublicNetwork;

impl Resolver for PublicNetwork {
    fn lookup<'a>(&'a self, _host: &'a str) -> Lookup<'a> {
        Box::pin(async { Ok(vec!["93.184.215.14".parse::<IpAddr>().unwrap()]) })
    }
}

/// `Http::fake(['*' => Http::response('', 200, ['Content-Type' => 'audio/mpeg'])])`.
fn audio_everywhere(app: &Application) -> client::HttpFake {
    app.swap(Network::with_resolver(PublicNetwork));
    client::fake().with("*", client::response().header("Content-Type", "audio/mpeg"))
}

async fn get(app: &Application, endpoint: &str, user: &User, query: &str) -> TestResponse {
    let key = user.subsonic_api_key.as_deref().expect("new users get a key");
    app.get(format!("/rest/{endpoint}.view?f=json&apiKey={key}&{query}"))
        .await
}

fn payload(response: &TestResponse) -> Value {
    response.assert_ok();
    response.json()["subsonic-response"].clone()
}

fn assert_ok(response: &TestResponse) -> Value {
    let payload = payload(response);
    assert_eq!(payload["status"], "ok", "{payload}");
    payload
}

fn assert_error_code(response: &TestResponse, code: u16) {
    let payload = payload(response);
    assert_eq!(payload["status"], "failed", "{payload}");
    assert_eq!(payload["error"]["code"], code, "{payload}");
}

#[laravel::test]
async fn get_internet_radio_stations_returns_the_users_stations(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    create!(RadioStation::factory() {
        user: &user,
        name: "BBC 6",
        url: "https://stream.bbc/6",
        homepage_url: Some("https://www.bbc.co.uk/sounds/play/live:bbc_6music"),
        logo: None,
        description: None,
    })
    .await?;
    create!(RadioStation::factory() {
        user: &user,
        name: "KEXP",
        url: "https://kexp.org/stream",
        logo: None,
        description: None,
    })
    .await?;

    let payload = assert_ok(&get(&app, "getInternetRadioStations", &user, "").await);

    let stations = payload["internetRadioStations"]["internetRadioStation"]
        .as_array()
        .expect("a list of stations");
    assert_eq!(stations.len(), 2);
    for station in stations {
        for key in RESOURCE_KEYS {
            assert!(station.get(key).is_some(), "{key} missing from {station}");
        }
        assert!(!station["streamUrl"].as_str().unwrap().is_empty());
    }

    let by_name = |name: &str| {
        stations
            .iter()
            .find(|station| station["name"] == name)
            .unwrap_or_else(|| panic!("{name} missing from {stations:?}"))
            .clone()
    };
    assert_eq!(
        by_name("BBC 6")["homePageUrl"],
        "https://www.bbc.co.uk/sounds/play/live:bbc_6music"
    );
    assert!(by_name("KEXP").get("homePageUrl").is_none());

    Ok(())
}

#[laravel::test]
async fn get_internet_radio_stations_is_empty_without_stations(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let payload = assert_ok(&get(&app, "getInternetRadioStations", &user, "").await);

    let stations = payload["internetRadioStations"]["internetRadioStation"]
        .as_array()
        .expect("a list of stations");
    assert!(stations.is_empty(), "{payload}");

    Ok(())
}

#[laravel::test]
async fn create_internet_radio_station_creates_a_station(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let user = User::factory().create().await?;

    assert_ok(
        &get(
            &app,
            "createInternetRadioStation",
            &user,
            "name=NTS%20Live&streamUrl=https://stream-relay-geo.ntslive.net/stream&homepageUrl=https://www.nts.live",
        )
        .await,
    );

    let station = RadioStation::query()
        .filter(RadioStation::user_id.eq(user.id))
        .filter(RadioStation::name.eq("NTS Live"))
        .first_or_fail()
        .await?;
    assert_eq!(station.url, "https://stream-relay-geo.ntslive.net/stream");
    assert_eq!(station.homepage_url.as_deref(), Some("https://www.nts.live"));
    assert_eq!(station.description.as_deref(), Some(""));
    assert!(!station.is_public);
    assert!(station.logo.is_none());

    Ok(())
}

#[laravel::test]
async fn create_internet_radio_station_homepage_url_is_optional(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let user = User::factory().create().await?;

    assert_ok(
        &get(&app, "createInternetRadioStation", &user, "name=Plain%20Station&streamUrl=https://example.com/stream")
            .await,
    );

    let station = RadioStation::query()
        .filter(RadioStation::user_id.eq(user.id))
        .filter(RadioStation::name.eq("Plain Station"))
        .first_or_fail()
        .await?;
    assert!(station.homepage_url.is_none());

    Ok(())
}

#[laravel::test]
async fn create_internet_radio_station_rejects_bad_input_with_code_10(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let user = User::factory().create().await?;

    for query in [
        "name=Missing",                                        // no streamUrl
        "name=Internal&streamUrl=http://127.0.0.1/stream",     // SafeUrl
        "streamUrl=https://example.com/stream",                // no name
        "name=Odd&streamUrl[]=https://example.com/stream",     // a list
        "name=Not%20A%20Url&streamUrl=not-a-real-url",         // the url rule
    ] {
        assert_error_code(&get(&app, "createInternetRadioStation", &user, query).await, 10);
    }
    assert_eq!(RadioStation::query().count().await?, 0);

    Ok(())
}

/// A URL whose response is not audio: `HasAudioContentType` rejects it.
#[laravel::test]
async fn create_internet_radio_station_rejects_a_non_audio_stream_url_with_code_10(
    app: Application,
) -> laravel::Result<()> {
    app.swap(Network::with_resolver(PublicNetwork));
    let _http = client::fake().with("*", client::response().header("Content-Type", "text/html"));
    let user = User::factory().create().await?;

    assert_error_code(
        &get(&app, "createInternetRadioStation", &user, "name=Page&streamUrl=https://example.com/page").await,
        10,
    );
    assert_eq!(RadioStation::query().count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn update_internet_radio_station_updates_an_owned_station(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let user = User::factory().create().await?;
    let station = create!(RadioStation::factory() {
        user: &user,
        name: "Old Name",
        url: "https://old.example.com/stream",
        homepage_url: Some("https://old.example.com"),
    })
    .await?;

    assert_ok(
        &get(
            &app,
            "updateInternetRadioStation",
            &user,
            &format!(
                "id={}&name=New%20Name&streamUrl=https://new.example.com/stream&homepageUrl=https://new.example.com",
                station.id
            ),
        )
        .await,
    );

    let station = RadioStation::find(station.id.clone()).await?.expect("the station");
    assert_eq!(station.name, "New Name");
    assert_eq!(station.url, "https://new.example.com/stream");
    assert_eq!(station.homepage_url.as_deref(), Some("https://new.example.com"));

    Ok(())
}

#[laravel::test]
async fn update_internet_radio_station_preserves_homepage_url_when_omitted(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let user = User::factory().create().await?;
    let station = create!(RadioStation::factory() {
        user: &user,
        homepage_url: Some("https://keep.example.com"),
    })
    .await?;

    assert_ok(
        &get(
            &app,
            "updateInternetRadioStation",
            &user,
            &format!("id={}&name=Updated%20Name&streamUrl=https://updated.example.com/stream", station.id),
        )
        .await,
    );

    let station = RadioStation::find(station.id.clone()).await?.expect("the station");
    assert_eq!(station.homepage_url.as_deref(), Some("https://keep.example.com"));

    Ok(())
}

#[laravel::test]
async fn update_internet_radio_station_unknown_id_returns_code_70(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let user = User::factory().create().await?;

    assert_error_code(
        &get(
            &app,
            "updateInternetRadioStation",
            &user,
            "id=does-not-exist&name=Nope&streamUrl=https://nope.example.com",
        )
        .await,
        70,
    );

    Ok(())
}

#[laravel::test]
async fn update_internet_radio_station_rejects_bad_input_with_code_10(app: Application) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let user = User::factory().create().await?;
    let station = create!(RadioStation::factory() { user: &user }).await?;
    let before = station.name.clone();

    for query in [
        format!("id={}&name=Internal&streamUrl=http://127.0.0.1/stream", station.id), // SafeUrl
        format!("id={}", station.id),                                  // missing fields
        "name=Nope&streamUrl=https://example.com/stream".to_owned(),   // missing id
        format!("id[]={}&name=Nope&streamUrl=https://example.com/stream", station.id), // a list id
    ] {
        assert_error_code(&get(&app, "updateInternetRadioStation", &user, &query).await, 10);
    }

    let station = RadioStation::find(station.id.clone()).await?.expect("the station");
    assert_eq!(station.name, before, "the station is unchanged");

    Ok(())
}

#[laravel::test]
async fn update_internet_radio_station_of_another_user_without_permission_returns_code_50(
    app: Application,
) -> laravel::Result<()> {
    let _http = audio_everywhere(&app);
    let user = User::factory().create().await?;
    let stranger = User::factory().create().await?;
    let station = create!(RadioStation::factory() {
        user: &stranger,
        is_public: true,
    })
    .await?;

    assert_error_code(
        &get(
            &app,
            "updateInternetRadioStation",
            &user,
            &format!("id={}&name=Nope&streamUrl=https://example.com/stream", station.id),
        )
        .await,
        50,
    );

    let station = RadioStation::find(station.id.clone()).await?.expect("the station");
    assert_ne!(station.name, "Nope");

    Ok(())
}

#[laravel::test]
async fn delete_internet_radio_station_deletes_an_owned_station(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let station = create!(RadioStation::factory() { user: &user }).await?;

    assert_ok(&get(&app, "deleteInternetRadioStation", &user, &format!("id={}", station.id)).await);

    assert_eq!(RadioStation::query().count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn delete_internet_radio_station_unknown_id_returns_code_70(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    assert_error_code(&get(&app, "deleteInternetRadioStation", &user, "id=does-not-exist").await, 70);
    assert_error_code(&get(&app, "deleteInternetRadioStation", &user, "").await, 10);

    Ok(())
}

#[laravel::test]
async fn delete_internet_radio_station_of_another_users_private_station_returns_code_70(
    app: Application,
) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let stranger = User::factory().create().await?;
    let station = create!(RadioStation::factory() { user: &stranger }).await?;

    assert_error_code(&get(&app, "deleteInternetRadioStation", &user, &format!("id={}", station.id)).await, 70);

    assert_eq!(RadioStation::query().count().await?, 1);

    Ok(())
}
