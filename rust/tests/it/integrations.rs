//! The integration connectors (app/Http/Integrations) against fakes answering with the PHP test
//! fixtures in tests/fixtures/<service>/.

use app::http::integrations::{Connector, Throws};
use app::testing::{http_fixture, sent_path, sent_query};
use laravel::http::Method;
use laravel::http::client::{self, Error};
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn with_service_keys() -> Application {
    app::testing::configure()
        .with_envs([
            ("IPINFO_TOKEN", "ipinfo-token"),
            ("TICKETMASTER_API_KEY", "tm-key"),
            ("MUSICBRAINZ_USER_AGENT", "Koel Test/1.0 ( test@example.com )"),
            ("LISTENBRAINZ_API_ENDPOINT", "https://listenbrainz.example.com"),
        ])
        .create()
}

#[laravel::test(app = with_service_keys)]
async fn ipinfo_sends_the_token_and_reads_the_fixture(_app: Application) {
    let http = client::fake()
        .with("api.ipinfo.io/lite/*", http_fixture("ipinfo/lite-data.json"))
        .prevent_stray_requests();
    let ipinfo = Connector::ipinfo();

    let response = ipinfo
        .send(ipinfo.get("lite/{ip}").url_parameters([("ip", "172.16.31.10")]))
        .await
        .unwrap();

    assert_eq!(response.json::<Value>().unwrap()["country_code"], "DE");
    assert_eq!(response.header("content-type"), Some("application/json"));
    http.assert_sent_count(1);
    http.assert_sent(|request| {
        *request.method() == Method::GET
            && sent_path(request) == "https://api.ipinfo.io/lite/172.16.31.10"
            && sent_query(request) == [("token".to_owned(), "ipinfo-token".to_owned())].into()
            && request.has_header("accept", "application/json")
    });
}

/// Without `IPINFO_TOKEN`, PHP's `QueryAuthenticator` adds a `null` that `http_build_query` drops.
#[laravel::test]
async fn query_auth_without_a_value_adds_nothing(_app: Application) {
    let http = client::fake().with("*", http_fixture("ipinfo/lite-data.json"));
    let ipinfo = Connector::ipinfo();

    ipinfo.send(ipinfo.get("lite/1.2.3.4")).await.unwrap();

    http.assert_sent(|request| request.url() == "https://api.ipinfo.io/lite/1.2.3.4");
}

#[laravel::test(app = with_service_keys)]
async fn connectors_send_their_base_url_headers_and_auth(_app: Application) {
    let musicbrainz_agent = "Koel Test/1.0 ( test@example.com )";
    let koel_agent = app::helpers::koel_user_agent();
    // (connector, path, URL without query, query, User-Agent when the connector sets one)
    let cases = [
        (
            Connector::musicbrainz(),
            "/artist/abc",
            "https://musicbrainz.org/ws/2/artist/abc",
            None,
            Some(musicbrainz_agent),
        ),
        (
            Connector::cover_art_archive(),
            "release/abc",
            "https://coverartarchive.org/release/abc",
            None,
            Some(musicbrainz_agent),
        ),
        (
            Connector::wikipedia(),
            "page/summary/Sigur_Rós",
            "https://en.wikipedia.org/api/rest_v1/page/summary/Sigur_R%C3%B3s",
            None,
            Some(koel_agent.as_str()),
        ),
        (
            Connector::wikidata(),
            "Special:EntityData/Q1.json",
            "https://www.wikidata.org/wiki/Special:EntityData/Q1.json",
            None,
            Some(koel_agent.as_str()),
        ),
        (
            Connector::ticketmaster(),
            "attractions.json",
            "https://app.ticketmaster.com/discovery/v2/attractions.json",
            Some(("apikey", "tm-key")),
            None,
        ),
        (
            Connector::listenbrainz(),
            "1/submit-listens",
            "https://listenbrainz.example.com/1/submit-listens",
            None,
            None,
        ),
        (
            Connector::youtube("yt-key"),
            "search",
            "https://www.googleapis.com/youtube/v3/search",
            Some(("key", "yt-key")),
            None,
        ),
        (
            Connector::itunes(),
            "search",
            "https://itunes.apple.com/search",
            None,
            None,
        ),
    ];

    for (connector, path, url, query, user_agent) in cases {
        let http = client::fake().with("*", 200).prevent_stray_requests();

        connector.send(connector.get(path)).await.unwrap();

        let [request] = http.sent().try_into().unwrap();
        assert_eq!(sent_path(&request), url);
        assert_eq!(
            sent_query(&request),
            query
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect(),
            "{url}"
        );
        assert!(request.has_header("accept", "application/json"), "{url}");
        if let Some(user_agent) = user_agent {
            assert_eq!(request.header("user-agent"), Some(user_agent), "{url}");
        }
    }
}

/// Without `MUSICBRAINZ_USER_AGENT`, MusicBrainz gets `koel_user_agent()`.
#[laravel::test]
async fn musicbrainz_falls_back_to_the_koel_user_agent(_app: Application) {
    let http = client::fake().with("*", 200);
    let musicbrainz = Connector::musicbrainz();

    musicbrainz.send(musicbrainz.get("artist")).await.unwrap();

    http.assert_sent(|request| request.header("user-agent") == Some(&app::helpers::koel_user_agent()));
}

#[laravel::test]
async fn requests_carry_their_query_and_bodies(_app: Application) {
    let http = client::fake().with("*", 200);
    let listenbrainz = Connector::listenbrainz();
    let lastfm = Connector::lastfm();

    listenbrainz
        .send(
            listenbrainz
                .post("1/submit-listens")
                .json(json!({ "listen_type": "single" })),
        )
        .await
        .unwrap();
    lastfm
        .send(
            lastfm
                .post("/")
                .form([("method", "track.scrobble"), ("artist", "Sigur Rós")]),
        )
        .await
        .unwrap();
    lastfm
        .send(
            lastfm
                .get("/")
                .query([("method", "artist.getInfo"), ("format", "json")]),
        )
        .await
        .unwrap();

    http.assert_sent(|request| {
        *request.method() == Method::POST
            && request.url() == "https://api.listenbrainz.org/1/submit-listens"
            && request.data() == json!({ "listen_type": "single" })
    });
    http.assert_sent(|request| {
        *request.method() == Method::POST
            && request.url() == "https://ws.audioscrobbler.com/2.0/"
            && request.data() == json!({ "method": "track.scrobble", "artist": "Sigur Rós" })
    });
    http.assert_sent(|request| {
        *request.method() == Method::GET
            && sent_query(request)
                == [("format", "json"), ("method", "artist.getInfo")]
                    .map(|(name, value)| (name.to_owned(), value.to_owned()))
                    .into()
    });
}

/// `OnlyThrowsOnServerErrorsAndRateLimits` (MusicBrainz, Wikidata, Wikipedia) next to Saloon's
/// `AlwaysThrowOnErrors` (IPinfo, iTunes, Ticketmaster) and its default (Last.fm, YouTube, ...).
#[laravel::test]
async fn failed_statuses_follow_each_connectors_policy(_app: Application) {
    for (status, never, on_errors, on_server_errors) in [
        (200, false, false, false),
        (301, false, false, false),
        (404, false, true, false),
        (422, false, true, false),
        (428, false, true, false),
        (429, false, true, true),
        (500, false, true, true),
        (503, false, true, true),
    ] {
        let _http = client::fake().with("*", http_fixture("wikipedia/artist-page-summary.json").status(status));

        for (connector, throws, expected) in [
            (Connector::lastfm(), Throws::Never, never),
            (Connector::ipinfo(), Throws::OnErrors, on_errors),
            (
                Connector::wikipedia(),
                Throws::OnServerErrorsAndRateLimits,
                on_server_errors,
            ),
        ] {
            let result = connector.send(connector.get("x")).await;

            match result {
                Err(Error::Status(response)) => {
                    assert!(expected, "{throws:?} threw on {status}");
                    assert_eq!(response.status(), status);
                }
                Ok(response) => {
                    assert!(!expected, "{throws:?} didn't throw on {status}");
                    assert_eq!(response.status(), status);
                    assert_eq!(response.json::<Value>().unwrap()["title"], "Skid Row (American band)");
                }
                Err(error) => panic!("{throws:?} on {status}: unexpected {error}"),
            }
        }
    }
}

#[laravel::test]
async fn a_failed_connection_is_an_error_under_every_policy(_app: Application) {
    let _http = client::fake().with("*", client::failed_connection());
    let wikipedia = Connector::wikipedia();

    assert!(matches!(
        wikipedia.send(wikipedia.get("x")).await,
        Err(Error::Connection(_))
    ));
}
