//! Port of tests/Integration/Geolocation/IPinfoServiceTest.php,
//! tests/Integration/Services/Integrations/TicketmasterServiceTest.php, tests/Feature/ArtistEventTest.php
//! and tests/Feature/KoelPlus/ArtistEventTest.php, against the PHP fixtures, plus the parsing and
//! failure rules of `TicketmasterEvent` and the client IP behind a trusted proxy.

use std::collections::BTreeMap;
use std::sync::Arc;

use app::enums::Edition;
use app::helpers::cache_key;
use app::models::{Artist, User};
use app::services::geolocation;
use app::services::integrations::ticketmaster::{self, EventDates, TicketmasterEvent, TicketmasterVenue};
use app::services::license::LicenseStatus;
use app::services::token_manager;
use app::testing::{http_fixture, sent_path, sent_query};
use laravel::cache;
use laravel::http::client::{self, Request};
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::json;

const ATTRACTIONS: &str = "app.ticketmaster.com/discovery/v2/attractions.json*";
const EVENTS: &str = "app.ticketmaster.com/discovery/v2/events.json*";
const IPINFO: &str = "api.ipinfo.io/lite/*";

fn configured() -> Application {
    app::testing::configure()
        .with_env("TICKETMASTER_API_KEY", "tm-key")
        .with_env("IPINFO_TOKEN", "ipinfo-token")
        .create()
}

fn without_ipinfo() -> Application {
    app::testing::configure()
        .with_env("TICKETMASTER_API_KEY", "tm-key")
        .with_env("IPINFO_TOKEN", "")
        .with_env("TICKETMASTER_DEFAULT_COUNTRY_CODE", "GB")
        .create()
}

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

fn query(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())).collect()
}

async fn slayer() -> laravel::Result<Artist> {
    create!(Artist::factory() { raw_name: "Slayer" }).await
}

fn event(name: &str) -> TicketmasterEvent {
    TicketmasterEvent {
        id: "1234567890".into(),
        name: name.into(),
        url: "https://www.ticketmaster.com/event/1234567890".into(),
        image: "https://www.ticketmaster.com/image/1234567890".into(),
        dates: EventDates {
            start: Some("Sat, 5 Apr 2025, 19:30".into()),
            end: None,
        },
        venue: TicketmasterVenue {
            name: "Sample Venue".into(),
            url: "https://www.ticketmaster.com/venue/1234567890".into(),
            city: "Sample City".into(),
            country: String::new(),
        },
    }
}

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

// IPinfoServiceTest

#[laravel::test(app = configured)]
async fn get_country_code_from_ip(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(IPINFO, http_fixture("ipinfo/lite-data.json"))
        .prevent_stray_requests();

    assert_eq!(
        geolocation::country_code_from_ip("172.16.31.10").await?.as_deref(),
        Some("DE")
    );

    let [request] = http.sent().try_into().unwrap();
    assert_eq!(sent_path(&request), "https://api.ipinfo.io/lite/172.16.31.10");
    assert_eq!(sent_query(&request), query(&[("token", "ipinfo-token")]));
    // Remembered: a second lookup sends nothing.
    geolocation::country_code_from_ip("172.16.31.10").await?;
    http.assert_sent_count(1);

    Ok(())
}

#[laravel::test(app = configured)]
async fn get_country_code_from_cache(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    cache::put(&cache_key(&[&"IP to country code", &"172.16.31.10"]), "VN", 1.day()).await?;

    assert_eq!(
        geolocation::country_code_from_ip("172.16.31.10").await?.as_deref(),
        Some("VN")
    );
    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = without_ipinfo)]
async fn no_country_code_without_a_token(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    assert_eq!(geolocation::country_code_from_ip("172.16.31.10").await?, None);
    http.assert_nothing_sent();

    Ok(())
}

// TicketmasterServiceTest

#[laravel::test(app = configured)]
async fn search_event_for_artist(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(ATTRACTIONS, http_fixture("ticketmaster/attraction-search.json"))
        .with(EVENTS, http_fixture("ticketmaster/event-search.json"))
        .with(IPINFO, http_fixture("ipinfo/lite-data.json"))
        .prevent_stray_requests();

    let result = ticketmaster::search_events_for_artist(&slayer().await?, "84.124.22.13").await?;

    assert_eq!(result.events.len(), 2);
    assert!(result.nearby);
    // `TicketmasterEvent::fromArray()`'s fields and Carbon's date formats.
    assert_eq!(
        result.events[1].resource(),
        json!({
            "id": "vv1kFZbIuZG7BbTP",
            "name": "Slayer",
            "url": "https://www.ticketmaster.com/slayer-hershey-pennsylvania-09-20-2025/event/0200628340E98FE5",
            "image": "https://s1.ticketm.net/dam/a/b31/36956980-f95a-406a-a9d3-a1130f5ceb31_922471_RETINA_PORTRAIT_16_9.jpg",
            "dates": { "start": "Sat, 20 Sep 2025, 16:00", "end": null },
            "venue": {
                "name": "Hersheypark Stadium",
                "url": result.events[1].venue.url,
                "city": "Hershey",
                "country": "United States Of America",
            },
            "type": "live-events",
        })
    );
    assert_eq!(result.events[0].dates.start.as_deref(), Some("Thu, 18 Sep 2025"));
    assert_eq!(result.events[0].dates.end.as_deref(), Some("Sun, 21 Sep 2025"));

    let sent = http.sent();
    let to = |path: &str| sent.iter().find(|request| sent_path(request).ends_with(path)).unwrap();
    assert_eq!(
        sent_path(to("ipinfo.io/lite/84.124.22.13")),
        "https://api.ipinfo.io/lite/84.124.22.13"
    );
    assert_eq!(sent_query(to("ipinfo.io/lite/84.124.22.13"))["token"], "ipinfo-token");
    assert_eq!(
        sent_query(to("attractions.json")),
        query(&[
            ("keyword", "Slayer"),
            ("size", "5"),
            ("classificationName[0]", "Music"),
            ("apikey", "tm-key"),
        ])
    );
    assert_eq!(
        sent_query(to("events.json")),
        query(&[
            ("attractionId", "slayer-id-1234567890"),
            ("countryCode", "DE"),
            ("classificationName[0]", "Music"),
            ("apikey", "tm-key"),
        ])
    );

    Ok(())
}

#[laravel::test(app = configured)]
async fn search_events_worldwide_when_there_are_none_nearby(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(ATTRACTIONS, http_fixture("ticketmaster/attraction-search.json"))
        .with(EVENTS, |request: &Request| {
            if sent_query(request).contains_key("countryCode") {
                client::response().json(json!({ "page": { "totalElements": 0 } }))
            } else {
                http_fixture("ticketmaster/event-search.json")
            }
        })
        .with(IPINFO, http_fixture("ipinfo/lite-data.json"))
        .prevent_stray_requests();

    let result = ticketmaster::search_events_for_artist(&slayer().await?, "84.124.22.13").await?;

    assert_eq!(result.events.len(), 2);
    assert!(!result.nearby);
    // The attraction is looked up once and remembered.
    http.assert_sent_count(4);

    Ok(())
}

#[laravel::test(app = configured)]
async fn search_events_cached(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    let events = vec![event("Coolio")];
    cache::put(&cache_key(&[&"Ticketmaster events", &"Coolio", &"BR"]), &events, 1.day()).await?;
    cache::put(&cache_key(&[&"IP to country code", &"84.124.22.13"]), "BR", 1.day()).await?;
    let coolio = create!(Artist::factory() { raw_name: "Coolio" }).await?;

    let result = ticketmaster::search_events_for_artist(&coolio, "84.124.22.13").await?;

    assert_eq!(result.events, events);
    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = configured)]
async fn skip_non_standard_artists(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();

    for name in [Artist::VARIOUS_NAME, Artist::UNKNOWN_NAME] {
        let artist = create!(Artist::factory() { raw_name: name }).await?;
        let result = ticketmaster::search_events_for_artist(&artist, "84.124.22.13").await?;
        assert!(result.events.is_empty(), "{name}");
        assert!(result.nearby, "{name}");
    }
    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = configured)]
async fn match_the_attraction_by_its_whole_name_ignoring_case(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(
            ATTRACTIONS,
            json!({ "_embedded": { "attractions": [
                { "id": "tribute", "name": "Slayer Tribute" },
                { "id": "the-one", "name": "SLAYER" },
                { "id": "later", "name": "slayer" },
            ] } }),
        )
        .with(EVENTS, http_fixture("ticketmaster/event-search.json"))
        .with(IPINFO, http_fixture("ipinfo/lite-data.json"))
        .prevent_stray_requests();

    ticketmaster::search_events_for_artist(&slayer().await?, "84.124.22.13").await?;

    http.assert_sent(|request| {
        sent_path(request).ends_with("events.json") && sent_query(request)["attractionId"] == "the-one"
    });

    Ok(())
}

#[laravel::test(app = configured)]
async fn no_events_when_no_attraction_matches_which_is_remembered_a_day(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(
            ATTRACTIONS,
            json!({ "_embedded": { "attractions": [{ "id": "tribute", "name": "Slayer Tribute" }] } }),
        )
        .with(IPINFO, http_fixture("ipinfo/lite-data.json"))
        .prevent_stray_requests();
    let artist = slayer().await?;

    let result = ticketmaster::search_events_for_artist(&artist, "84.124.22.13").await?;
    assert!(result.events.is_empty());
    assert!(!result.nearby);
    // Nearby, then anywhere: two attraction searches, no event search.
    http.assert_sent_count(3);

    ticketmaster::search_events_for_artist(&artist, "84.124.22.13").await?;
    http.assert_sent_count(3);

    Ok(())
}

#[laravel::test(app = configured)]
async fn ticketmaster_failures_find_nothing_and_are_not_remembered(_app: Application) -> laravel::Result<()> {
    let artist = slayer().await?;
    let _http = client::fake()
        .with(ATTRACTIONS, http_fixture("ticketmaster/attraction-search.json"))
        .with(EVENTS, 500)
        .with(IPINFO, http_fixture("ipinfo/lite-data.json"))
        .prevent_stray_requests();
    let result = ticketmaster::search_events_for_artist(&artist, "84.124.22.13").await?;
    assert!(result.events.is_empty());
    assert!(!result.nearby);

    let _http = client::fake()
        .with(EVENTS, http_fixture("ticketmaster/event-search.json"))
        .prevent_stray_requests();
    let result = ticketmaster::search_events_for_artist(&artist, "84.124.22.13").await?;
    assert_eq!(result.events.len(), 2);
    assert!(result.nearby);

    Ok(())
}

#[laravel::test(app = configured)]
async fn an_event_carbon_cannot_read_fails_the_whole_search(_app: Application) -> laravel::Result<()> {
    // `Y-m-d H:i:s` needs the seconds.
    let _http = client::fake()
        .with(ATTRACTIONS, http_fixture("ticketmaster/attraction-search.json"))
        .with(
            EVENTS,
            json!({ "_embedded": { "events": [
                { "id": "ok", "dates": { "start": { "localDate": "2025-09-18" } } },
                { "id": "bad", "dates": { "start": { "localDate": "2025-09-18", "localTime": "16:00" } } },
            ] } }),
        )
        .with(IPINFO, http_fixture("ipinfo/lite-data.json"))
        .prevent_stray_requests();

    let result = ticketmaster::search_events_for_artist(&slayer().await?, "84.124.22.13").await?;

    assert!(result.events.is_empty());

    Ok(())
}

#[laravel::test(app = configured)]
async fn an_ipinfo_failure_fails_the_search(_app: Application) -> laravel::Result<()> {
    let _http = client::fake().with(IPINFO, 503).prevent_stray_requests();

    assert!(
        ticketmaster::search_events_for_artist(&slayer().await?, "84.124.22.13")
            .await
            .is_err()
    );

    Ok(())
}

#[laravel::test(app = without_ipinfo)]
async fn search_the_default_country_without_ipinfo(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(ATTRACTIONS, http_fixture("ticketmaster/attraction-search.json"))
        .with(EVENTS, http_fixture("ticketmaster/event-search.json"))
        .prevent_stray_requests();

    let result = ticketmaster::search_events_for_artist(&slayer().await?, "84.124.22.13").await?;

    assert_eq!(result.events.len(), 2);
    assert!(result.nearby);
    http.assert_sent(|request| sent_query(request).get("countryCode").map(String::as_str) == Some("GB"));
    http.assert_not_sent(|request| sent_path(request).contains("ipinfo"));

    Ok(())
}

#[laravel::test(app = configured)]
async fn used_needs_plus_and_a_key(app: Application) -> laravel::Result<()> {
    assert!(!ticketmaster::used().await?);
    plus(&app);
    assert!(ticketmaster::used().await?);

    Ok(())
}

// ArtistEventTest and KoelPlus/ArtistEventTest

#[laravel::test(app = configured)]
async fn disabled_in_community_edition(app: Application) -> laravel::Result<()> {
    let artist = Artist::factory().create().await?;
    let user = User::factory().create().await?;

    app.get(format!("/api/artists/{}/events", artist.id))
        .token(token(&user).await?)
        .header("accept", "application/json")
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test(app = configured)]
async fn get_events(app: Application) -> laravel::Result<()> {
    plus(&app);
    let _http = client::fake()
        .with(ATTRACTIONS, http_fixture("ticketmaster/attraction-search.json"))
        .with(EVENTS, http_fixture("ticketmaster/event-search.json"))
        .with(IPINFO, http_fixture("ipinfo/lite-data.json"))
        .prevent_stray_requests();
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { raw_name: "Slayer", user: &user }).await?;

    let response = app
        .get(format!("/api/artists/{}/events", artist.id))
        .token(token(&user).await?)
        .header("accept", "application/json")
        .await;

    response.assert_ok().assert_json_path("nearby", true);
    let body = response.json();
    let events = body["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    let keys: Vec<&str> = events[0].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["id", "name", "url", "image", "dates", "venue", "type"]);

    Ok(())
}

#[laravel::test(app = configured)]
async fn get_events_from_cache(app: Application) -> laravel::Result<()> {
    plus(&app);
    let http = client::fake().prevent_stray_requests();
    cache::put(
        &cache_key(&[&"Ticketmaster events", &"Slayer", &"DE"]),
        vec![event("Slayer")],
        1.day(),
    )
    .await?;
    cache::put(&cache_key(&[&"IP to country code", &"127.0.0.1"]), "DE", 1.day()).await?;
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { raw_name: "Slayer", user: &user }).await?;

    app.get(format!("/api/artists/{}/events", artist.id))
        .token(token(&user).await?)
        .header("accept", "application/json")
        .await
        .assert_ok()
        .assert_json(json!({ "events": [event("Slayer").resource()], "nearby": true }));
    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = configured)]
async fn locate_the_client_behind_a_trusted_proxy(app: Application) -> laravel::Result<()> {
    plus(&app);
    let http = client::fake()
        .with(ATTRACTIONS, http_fixture("ticketmaster/attraction-search.json"))
        .with(EVENTS, http_fixture("ticketmaster/event-search.json"))
        .with(IPINFO, http_fixture("ipinfo/lite-data.json"))
        .prevent_stray_requests();
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { raw_name: "Slayer", user: &user }).await?;

    app.get(format!("/api/artists/{}/events", artist.id))
        .token(token(&user).await?)
        .header("accept", "application/json")
        .header("x-forwarded-for", "84.124.22.13")
        .await
        .assert_ok();

    http.assert_sent(|request| sent_path(request) == "https://api.ipinfo.io/lite/84.124.22.13");

    Ok(())
}

#[laravel::test(app = configured)]
async fn unknown_artist_is_the_binding_404_even_on_community(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get("/api/artists/01HZZZZZZZZZZZZZZZZZZZZZZZ/events")
        .token(token(&user).await?)
        .header("accept", "application/json")
        .await
        .assert_not_found()
        .assert_json_path("message", "No query results for model [App\\Models\\Artist] 01HZZZZZZZZZZZZZZZZZZZZZZZ");

    Ok(())
}
