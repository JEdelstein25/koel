"""Section #7 (#98): podcasts and radio.

Every route of the section, as each role, against verify/fixture_servers.py: a feed server (tests/fixtures/podcast*.xml
and verify/fixtures/parity-podcast.xml, with and without CORS, plus a fake iTunes lookup) and an ICY radio server, on a
public address both backends reach without an exception in their SSRF guards. Subscribing, refreshing and syncing
episodes, rating and unsubscribing diff the podcast tables; station writes diff radio_stations; streaming a station
compares the audio with its metadata removed, and the now-playing title it leaves behind; playing an episode compares
the redirect to a CORS host and the audio koel downloads and streams from the others. Disabled podcasts and radio
answer 404.

Validation runs SafeUrl before the controller, which sends HEAD to the URL; for Apple Podcasts links that is
podcasts.apple.com itself, so those cases need internet (only the lookup is faked). The fixture feeds' enclosures on
example.com are checked with a DNS lookup, never fetched.
"""

import urllib.parse

from fixture_servers import FEEDS, ITUNES_FAILING_ID, RADIO
from parity import BYTE_HEADERS, RUST_FRAMEWORK_HEADERS, Case

# Tables the section writes -> columns compared only as null or set (created_at and updated_at always are).
PODCAST_ROWS = {
    "podcasts": ["id", "last_synced_at"],
    "podcast_user": ["podcast_id"],
    "songs": ["id", "podcast_id", "mtime"],  # episodes are songs rows
    "ratings": ["id"],
}
RADIO_ROWS = {"radio_stations": ["id", "logo"]}
TIMES = ["**.created_at", "**.updated_at"]
# A new podcast's ID and its episodes' IDs are generated; so are a new station's ID and logo file name.
NEW_PODCAST = ["id", "**.id", "**.podcast_id", "last_synced_at", "subscribed_at", "last_played_at"] + TIMES
NEW_STATION = ["id", "logo"] + TIMES
ITUNES_ENV = {"ITUNES_ENDPOINT": FEEDS}
OFF = {"PODCASTS_ENABLED": "false", "RADIO_ENABLED": "false"}
# Cases PHP answers with a 500 run as in production: its debug mode adds the exception and trace to the JSON.
NO_DEBUG = {"APP_DEBUG": "false"}
# Unsubscribing runs DeletePodcastIfNoSubscribers inline on both sides, as the legacy app's sync queue does.
UNSUBSCRIBE = {**NO_DEBUG, "QUEUE_CONNECTION": "sync"}
OFF_NO_DEBUG = {**OFF, **NO_DEBUG}
AUDIO = {"t": "{{audio.admin}}"}
# An episode koel streams is downloaded by each side, so its Last-Modified is the second of that download.
DOWNLOADED = [h for h in BYTE_HEADERS if h != "last-modified"]
# Rust sends a redirect's page with Content-Length, which PHP's server leaves out (RUST_FRAMEWORK_HEADERS).
REDIRECT = [h for h in BYTE_HEADERS if h != "content-length"]
BOOST = [r'(?s)\s*(<script id="browser-logger-active">.*?</script>\s*)?</head>']
PODCAST = "/api/podcasts/{{podcast.subscribed}}"
STATION = "/api/radio/stations/{{radio.admin_public}}"
PRIVATE_STATION = "/api/radio/stations/{{radio.alice_private}}"
# A 1×1 PNG, as the station form sends a logo.
LOGO = ("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5E"
        "rkJggg==")


def podcast_write(path: str, method: str = "POST", *, name: str, ignore: list[str] | None = None, **kwargs) -> Case:
    return Case(path, method=method, name=name, rows=PODCAST_ROWS, ignore=TIMES + (ignore or []), **kwargs)


def subscribe(url: str, name: str, **kwargs) -> Case:
    kwargs.setdefault("ignore", NEW_PODCAST)
    return podcast_write("/api/podcasts", json={"url": url}, name=f"subscribe/{name}", **kwargs)


def station_write(path: str, method: str = "POST", *, name: str, ignore: list[str] | None = None, **kwargs) -> Case:
    # Rust serves the station routes (#96), so --strict leaves out the headers only the frameworks differ in.
    return Case(path, method=method, name=name, rows=RADIO_ROWS, ignore=TIMES + (ignore or []),
                ignore_headers=RUST_FRAMEWORK_HEADERS, **kwargs)


def signed_path(res) -> str:
    """The path and query of a signed stream URL, sent to the side that signed it."""
    url = urllib.parse.urlsplit(res.json()["url"])
    return f"{url.path}?{url.query}"


CASES = [
    # Podcasts: listing and reading
    Case("/api/podcasts", name="podcasts"),
    Case("/api/podcasts", query={"favorites_only": "1"}, name="podcasts/favorites only"),
    Case("/api/podcasts", auth="alice", name="podcasts as alice"),
    Case("/api/podcasts", auth=None, name="podcasts as a guest"),
    Case("/api/podcasts", query={"favorites_only": "yes"}, name="podcasts/favorites only as yes"),
    Case("/api/podcasts?favorites_only[]=1", name="podcasts/favorites only as a list"),
    Case(PODCAST, name="podcast"),
    Case(PODCAST, auth="alice", name="podcast as alice", env=NO_DEBUG),
    Case(PODCAST, auth="carol", name="podcast as another organization", env=NO_DEBUG),
    # PHP's policy gives admins no pass: an admin who doesn't subscribe gets 403.
    Case("/api/podcasts/{{podcast.unsubscribed}}", name="unsubscribed podcast", env=NO_DEBUG),
    Case("/api/podcasts/00000000-0000-0000-0000-000000000000", name="unknown podcast", env=NO_DEBUG),
    Case("/api/podcasts/not-a-uuid", name="unknown podcast/not a uuid", env=NO_DEBUG),
    Case("/api/podcasts/00000000-0000-0000-0000-000000000000", headers={"Accept": "text/html"},
         name="unknown podcast/as a browser", env=NO_DEBUG),
    Case("/api/podcasts", method="PUT", name="podcasts/other methods/PUT", env=NO_DEBUG),
    Case(PODCAST, method="DELETE", name="podcast/other methods/DELETE", env=NO_DEBUG),
    Case(f"{PODCAST}/subscriptions", name="podcast/other methods/GET subscriptions", env=NO_DEBUG),
    Case(f"{PODCAST}/episodes", name="episodes", ignore=TIMES),
    Case(f"{PODCAST}/episodes", auth="alice", name="episodes as alice", ignore=TIMES, env=NO_DEBUG),
    Case("/api/podcasts/{{podcast.unsubscribed}}/episodes", name="episodes of an unsubscribed podcast",
         env=NO_DEBUG),
    Case("/api/podcasts/00000000-0000-0000-0000-000000000000/episodes", name="episodes of an unknown podcast",
         env=NO_DEBUG),
    Case(f"{PODCAST}/episodes", auth=None, name="episodes as a guest"),
    # A refresh syncs the feed: episode 1 exists, 3 (behind a redirect) and 5 are new, 4's private enclosure is skipped.
    podcast_write(f"{PODCAST}/episodes", method="GET", query={"refresh": "1"}, name="episodes/refresh",
                  ignore=["**.id", "**.created_at", "**.updated_at"]),

    # Subscribing
    subscribe(f"{FEEDS}/podcast.xml", "new feed"),
    subscribe(f"{FEEDS}/cors/podcast-stale-pubdate.xml", "new feed with CORS"),
    subscribe(f"{FEEDS}/podcast-with-unsafe-enclosures.xml", "feed with unsafe enclosures"),
    subscribe(f"{FEEDS}/other.xml", "existing podcast"),
    subscribe(f"{FEEDS}/parity.xml", "already subscribed", env=NO_DEBUG),
    subscribe(f"{FEEDS}/other.xml", "existing podcast as alice", auth="alice"),
    subscribe(f"{FEEDS}/podcast.xml", "as a guest role", auth="gina", env=NO_DEBUG),
    # Validation runs before the policy.
    subscribe("not a url", "as a guest role with an invalid url", auth="gina"),
    subscribe(f"{FEEDS}/podcast.xml", "as a guest", auth=None),
    subscribe(f"{FEEDS}/not-a-feed.html", "not a feed", env=NO_DEBUG),
    subscribe(f"{FEEDS}/missing.xml", "missing feed", env=NO_DEBUG),
    subscribe(f"{FEEDS}/redirect/podcast.xml", "redirected feed"),
    subscribe("http://127.0.0.1:8401/podcast.xml", "private address"),
    subscribe("http://10.0.0.1/feed.xml", "private network"),
    subscribe("ftp://example.com/feed.xml", "ftp"),
    subscribe("not a url", "invalid url"),
    podcast_write("/api/podcasts", json={}, name="subscribe/missing url"),
    podcast_write("/api/podcasts", json={"url": "  "}, name="subscribe/blank url"),
    podcast_write("/api/podcasts", json={"url": None}, name="subscribe/null url"),
    podcast_write("/api/podcasts", json={"url": [f"{FEEDS}/podcast.xml"]}, name="subscribe/url as a list"),
    podcast_write("/api/podcasts", json={"url": {"href": f"{FEEDS}/podcast.xml"}}, name="subscribe/url as an object"),
    podcast_write("/api/podcasts", json={"url": 123}, name="subscribe/url as a number"),
    podcast_write("/api/podcasts", json={"url": True}, name="subscribe/url as true"),
    podcast_write("/api/podcasts", json={"url": []}, name="subscribe/url as an empty list"),
    subscribe("http://", "url without a host"),
    subscribe("gopher://example.com/feed.xml", "another protocol"),
    podcast_write("/api/podcasts", form={"url": f"{FEEDS}/podcast.xml"}, name="subscribe/form body",
                  ignore=NEW_PODCAST),
    subscribe("https://podcasts.apple.com/us/podcast/parity/id1000001", "apple podcasts link", env=ITUNES_ENV),
    subscribe("https://podcasts.apple.com/us/podcast/parity/id1000002", "apple podcasts link without a feed",
              env=ITUNES_ENV),
    subscribe("https://podcasts.apple.com/us/podcast/parity/id9999999", "apple podcasts link unknown",
              env=ITUNES_ENV),
    subscribe("https://podcasts.apple.com/us/podcast/parity", "apple podcasts link without an id", env=ITUNES_ENV),
    subscribe(f"https://podcasts.apple.com/us/podcast/parity/id{ITUNES_FAILING_ID}", "apple podcasts lookup fails",
              env={**ITUNES_ENV, "APP_DEBUG": "false"}),

    # Rating. Rust serves the route (#93), so --strict leaves out the headers only the frameworks differ in.
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": 4}, name="rate",
                  ignore_headers=RUST_FRAMEWORK_HEADERS),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": 0}, name="rate/zero",
                  ignore_headers=RUST_FRAMEWORK_HEADERS),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": "5"}, name="rate/numeric text",
                  ignore_headers=RUST_FRAMEWORK_HEADERS),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": 6}, name="rate/too high",
                  ignore_headers=RUST_FRAMEWORK_HEADERS),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": 2.5}, name="rate/not an integer",
                  ignore_headers=RUST_FRAMEWORK_HEADERS),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={}, name="rate/missing",
                  ignore_headers=RUST_FRAMEWORK_HEADERS),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": 3}, auth="alice", name="rate as alice",
                  env=NO_DEBUG, ignore_headers=RUST_FRAMEWORK_HEADERS),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": 3}, auth="carol",
                  name="rate as another organization", env=NO_DEBUG, ignore_headers=RUST_FRAMEWORK_HEADERS),
    podcast_write("/api/podcasts/{{podcast.unsubscribed}}/rating", method="PUT", json={"rating": 3},
                  name="rate an unsubscribed podcast", env=NO_DEBUG, ignore_headers=RUST_FRAMEWORK_HEADERS),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": 3}, auth=None, name="rate as a guest",
                  ignore_headers=RUST_FRAMEWORK_HEADERS),

    # Unsubscribing. When the last subscriber leaves, PHP deletes the podcast and then answers 404: its
    # DeletePodcastIfNoSubscribers listener is registered twice (EventServiceProvider and event discovery), and the
    # second run, on the sync queue, cannot load the podcast the first one deleted.
    podcast_write(f"{PODCAST}/subscriptions", method="DELETE", name="unsubscribe the last subscriber", env=UNSUBSCRIBE),
    podcast_write(f"{PODCAST}/subscriptions", method="DELETE", name="unsubscribe with another subscriber",
                  steps=[Case("/api/podcasts", method="POST", json={"url": f"{FEEDS}/parity.xml"}, auth="alice",
                              expect=200)], env=UNSUBSCRIBE),
    podcast_write(f"{PODCAST}/subscriptions", method="DELETE", auth="alice", name="unsubscribe as alice",
                  env=UNSUBSCRIBE),
    podcast_write("/api/podcasts/{{podcast.unsubscribed}}/subscriptions", method="DELETE",
                  name="unsubscribe when not subscribed", env=UNSUBSCRIBE),
    podcast_write("/api/podcasts/00000000-0000-0000-0000-000000000000/subscriptions", method="DELETE",
                  name="unsubscribe from an unknown podcast", env=UNSUBSCRIBE),
    podcast_write(f"{PODCAST}/subscriptions", method="DELETE", auth=None, name="unsubscribe as a guest"),

    # Playing an episode: koel redirects to a host that allows CORS, else downloads the file and streams it.
    Case("/play/{{episode.1}}", query=AUDIO, compare="bytes", compare_headers=REDIRECT,
         name="play/episode on a CORS host"),
    Case("/play/{{episode.2}}", query=AUDIO, compare="bytes", compare_headers=DOWNLOADED, write=True,
         name="play/episode koel streams"),
    Case("/play/{{episode.2}}", query=AUDIO, headers={"Range": "bytes=100-199"}, compare="bytes",
         compare_headers=DOWNLOADED, write=True, name="play/episode koel streams, range"),
    Case("/play/{{episode.1}}", auth=None, compare="status", name="play/episode without a token"),
    # Only subscribers may play an episode, with Plus (alice isn't subscribed); Community lets everyone play it.
    # (Plus answers koel's 403 page, which Laravel Boost, a dev dependency, injects a script into on PHP's side.)
    Case("/play/{{episode.1}}", query={"t": "{{audio.alice}}"}, auth=None, scrub=BOOST, env=NO_DEBUG,
         name="play/episode as a non-subscriber"),
    Case("/play/{{episode.2}}", query={"t": "{{audio.alice}}"}, auth=None, compare="status", write=True, env=NO_DEBUG,
         name="play/episode koel streams, as a non-subscriber"),
    # The redirect goes to where the CORS host's redirects end.
    Case("/play/{{episode.1}}", query=AUDIO, compare="bytes", compare_headers=REDIRECT,
         name="play/episode on a CORS host behind a redirect",
         sql=[f"UPDATE songs SET path = '{FEEDS}/cors/redirect/episode-1.mp3' WHERE id = '{{{{episode.1}}}}'"]),
    # A host answering 404 fails the download (PHP's RequestException) after writing its body to the file.
    Case("/play/{{episode.2}}", query=AUDIO, compare="status", env=NO_DEBUG,
         name="play/episode whose host answers 404",
         sql=[f"UPDATE songs SET path = '{FEEDS}/missing-episode' WHERE id = '{{{{episode.2}}}}'"]),

    # Downloading an episode (#40): always koel's own copy, even from a CORS host, as an attachment.
    *[Case("/download/songs", query={"songs[]": f"{{{{episode.{n}}}}}", **AUDIO}, headers=headers, compare="bytes",
           compare_headers=DOWNLOADED, write=True, name=f"download/episode {name}")
      for name, n, headers in [
          ("on a CORS host", 1, {}),
          ("koel streams", 2, {}),
          ("range", 2, {"Range": "bytes=100-199"}),
      ]],
    # Only subscribers may download an episode, with Plus; Community lets everyone.
    Case("/download/songs", query={"songs[]": "{{episode.2}}", "t": "{{audio.alice}}"}, auth=None, compare="status",
         write=True, env=NO_DEBUG, name="download/episode as a non-subscriber"),
    Case("/download/songs", query={"songs[]": "{{episode.2}}", **AUDIO}, compare="status", env=NO_DEBUG,
         name="download/episode whose host answers 404",
         sql=[f"UPDATE songs SET path = '{FEEDS}/missing-episode' WHERE id = '{{{{episode.2}}}}'"]),

    # Radio stations: listing
    Case("/api/radio/stations", name="stations", ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case("/api/radio/stations", auth="alice", name="stations as alice", ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case("/api/radio/stations", auth="carol", name="stations as another organization",
         ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case("/api/radio/stations", auth=None, name="stations as a guest", ignore_headers=RUST_FRAMEWORK_HEADERS),
    # GET /api/radio/stations/{station} is registered by apiResource but the controller has no show action, so PHP
    # answers 500 (its debug page has a trace, so only the status is compared). #96 decides what Rust does there.
    Case(STATION, compare="status", name="station show (500 in PHP)", env=NO_DEBUG),

    # Creating stations: the URL must be public, reachable and audio (HEAD, else GET with ICY headers).
    station_write("/api/radio/stations", json={"name": "New FM", "url": f"{RADIO}/new", "description": "Néw",
                                               "is_public": True, "homepage_url": "https://example.com"},
                  name="station create", ignore=NEW_STATION),
    station_write("/api/radio/stations", json={"name": "Logo FM", "url": f"{RADIO}/logo", "logo": LOGO,
                                               "is_public": False},
                  name="station create with a logo", ignore=NEW_STATION),
    station_write("/api/radio/stations", json={"name": "No HEAD FM", "url": f"{RADIO}/no-head",
                                               "is_public": False},
                  name="station create without HEAD support", ignore=NEW_STATION),
    station_write("/api/radio/stations", json={"name": "Alice FM", "url": f"{RADIO}/stream", "is_public": False},
                  auth="alice",
                  name="station create as alice with admin's url", ignore=NEW_STATION),
    station_write("/api/radio/stations", json={"name": "Dup FM", "url": f"{RADIO}/stream"},
                  name="station create duplicate url"),
    station_write("/api/radio/stations", json={"name": "Web FM", "url": f"{RADIO}/html"},
                  name="station create web page"),
    station_write("/api/radio/stations", json={"name": "Gone FM", "url": f"{RADIO}/missing"},
                  name="station create missing stream"),
    station_write("/api/radio/stations", json={"name": "Local FM", "url": "http://127.0.0.1:8402/stream"},
                  name="station create private address"),
    station_write("/api/radio/stations", json={"url": f"{RADIO}/new"}, name="station create without a name"),
    station_write("/api/radio/stations", json={"name": "x" * 192, "url": f"{RADIO}/new"},
                  name="station create name too long"),
    station_write("/api/radio/stations", json={"name": "Bad", "url": f"{RADIO}/new", "logo": "data:nope"},
                  name="station create bad logo"),
    station_write("/api/radio/stations", json={"name": "Bad", "url": f"{RADIO}/new", "homepage_url": "nope"},
                  name="station create bad homepage"),
    # The Vue app always sends is_public; without it PHP's DTO gets null for a bool and answers 500.
    station_write("/api/radio/stations", json={"name": "Public?", "url": f"{RADIO}/new"},
                  name="station create without is_public (500 in PHP)", env=NO_DEBUG),
    station_write("/api/radio/stations", json={"name": "Guest FM", "url": f"{RADIO}/new", "is_public": False},
                  auth="gina", env=NO_DEBUG,
                  name="station create as a guest role", ignore=NEW_STATION),
    station_write("/api/radio/stations", json={"name": "x", "url": f"{RADIO}/new"}, auth=None,
                  name="station create as a guest"),

    # Updating and deleting
    station_write(STATION, method="PUT", json={"name": "Parity FM 2", "url": f"{RADIO}/stream",
                                               "description": "Updated", "is_public": False},
                  name="station update"),
    station_write(STATION, method="PATCH", json={"name": "Moved FM", "url": f"{RADIO}/plain", "logo": LOGO},
                  name="station update url and logo", ignore=["logo"]),
    station_write(STATION, method="PUT", json={"name": "Web FM", "url": f"{RADIO}/html"},
                  name="station update to a web page"),
    station_write(STATION, method="PUT", json={"url": f"{RADIO}/stream"}, name="station update without a name"),
    station_write(PRIVATE_STATION, method="PUT", json={"name": "Taken", "url": f"{RADIO}/alice"},
                  name="station update someone else's"),
    station_write(STATION, method="PUT", json={"name": "Taken", "url": f"{RADIO}/stream"}, auth="alice",
                  name="station update as alice", env=NO_DEBUG),
    station_write(STATION, method="DELETE", name="station delete"),
    station_write(PRIVATE_STATION, method="DELETE", auth="alice", name="station delete own as alice"),
    station_write(PRIVATE_STATION, method="DELETE", name="station delete someone else's"),
    station_write(STATION, method="DELETE", auth=None, name="station delete as a guest"),
    station_write("/api/radio/stations/01ARZ3NDEKTSV4RRFFQ69G5FAV", method="DELETE", name="station delete unknown",
                  env=NO_DEBUG),
    # Rust serves these routes (#96): odd inputs answer as PHP's form requests, DTOs and bindings do. Error cases
    # run without PHP's debug trace.
    station_write("/api/radio/stations", form={"name": "Form FM", "url": f"{RADIO}/form", "is_public": "1"},
                  name="station create form body", ignore=NEW_STATION),
    station_write("/api/radio/stations", json={"name": "Zero FM", "url": f"{RADIO}/zero", "is_public": 0,
                                               "logo": None, "homepage_url": "ftp://example.com/radio"},
                  name="station create odd/is_public 0 and an ftp homepage", ignore=NEW_STATION),
    station_write("/api/radio/stations", json={"name": "One FM", "url": f"{RADIO}/one", "is_public": "1",
                                               "description": None},
                  name="station create odd/is_public as text", ignore=NEW_STATION),
    station_write("/api/radio/stations", json={"name": "True FM", "url": f"{RADIO}/true", "is_public": "true"},
                  name="station create odd/is_public true as text"),
    station_write("/api/radio/stations", json={"name": "Null FM", "url": f"{RADIO}/null", "is_public": None},
                  name="station create odd/is_public null (500 in PHP)", env=NO_DEBUG),
    station_write("/api/radio/stations", json={"name": 42, "url": f"{RADIO}/n", "is_public": [1],
                                               "description": ["x"], "homepage_url": 7},
                  name="station create odd/wrong types"),
    station_write("/api/radio/stations", json={"name": ["a"], "url": [f"{RADIO}/n"], "is_public": True},
                  name="station create odd/lists"),
    station_write("/api/radio/stations", json={"name": "   ", "url": "   ", "is_public": True},
                  name="station create odd/blank"),
    station_write("/api/radio/stations", json={"name": "Ftp FM", "url": "ftp://11.0.0.1/stream", "is_public": True},
                  name="station create odd/ftp url"),
    station_write("/api/radio/stations", json={"name": "Nope FM", "url": "11.0.0.1:8402/stream", "is_public": True},
                  name="station create odd/url without a scheme"),
    station_write("/api/radio/stations", json={"name": "Case FM", "url": f"{RADIO.upper()}/STREAM",
                                               "is_public": True},
                  name="station create odd/url in another case", ignore=NEW_STATION),
    station_write("/api/radio/stations", json={"name": "Num FM", "url": f"{RADIO}/num", "logo": 12345678,
                                               "is_public": True},
                  name="station create odd/logo as a number", ignore=NEW_STATION, env=NO_DEBUG),
    station_write("/api/radio/stations", json={"name": "Bob FM", "url": f"{RADIO}/bob", "is_public": True},
                  auth="bob", name="station create as a manager", ignore=NEW_STATION),
    station_write(STATION, method="PUT", json={"name": "Kept FM", "url": f"{RADIO}/stream"},
                  name="station update odd/without is_public or description"),
    station_write(STATION, method="PUT", json={"name": "Null FM", "url": f"{RADIO}/stream", "is_public": None},
                  name="station update odd/is_public null"),
    station_write(STATION, method="PUT", json={"name": "Logo FM", "url": f"{RADIO}/stream", "logo": None},
                  name="station update odd/null logo removes it"),
    station_write(STATION, method="PUT", json={"name": "Logo FM", "url": f"{RADIO}/stream", "logo": ""},
                  name="station update odd/empty logo removes it"),
    station_write(STATION, method="PUT", json={"name": "Logo FM", "url": f"{RADIO}/stream", "logo": 12345678},
                  name="station update odd/logo as a number"),
    station_write(STATION, method="PUT", json={"name": "Taken", "url": f"{RADIO}/alice"},
                  auth="alice", name="station update odd/url of another user's station as alice", env=NO_DEBUG),
    station_write(PRIVATE_STATION, method="PUT", json={"name": "Mine", "url": f"{RADIO}/alice", "is_public": "0"},
                  auth="alice", name="station update own as alice", ignore=["logo"]),
    station_write(PRIVATE_STATION, method="PUT", json={"name": "Taken", "url": f"{RADIO}/stream"},
                  auth="bob", name="station update as a manager"),
    station_write(STATION, method="PUT", json={"name": "Taken", "url": f"{RADIO}/stream"}, auth="carol",
                  name="station update as another organization's admin", env=NO_DEBUG),
    station_write(STATION, method="PUT", json={"name": "x", "url": f"{RADIO}/stream"}, auth=None,
                  name="station update as a guest"),
    station_write("/api/radio/stations/01ARZ3NDEKTSV4RRFFQ69G5FAV", method="PATCH", json={"name": "x"},
                  name="station update unknown", env=NO_DEBUG),
    station_write("/api/radio/stations/{{radio.admin_public}}x", method="PUT", json={"name": "x"},
                  name="station update odd/id with a suffix", env=NO_DEBUG),
    station_write(STATION, method="DELETE", auth="carol", name="station delete as another organization's admin",
                  env=NO_DEBUG),
    station_write(STATION, method="DELETE", auth="bob", name="station delete as a manager"),
    # Demo mode refuses the writes (403) except to admins, after the station's binding (404).
    station_write("/api/radio/stations", json={"name": "Demo FM", "url": f"{RADIO}/demo", "is_public": True},
                  auth="alice", name="station demo/create as alice", env={**NO_DEBUG, "KOEL_DEMO": "true"}),
    station_write("/api/radio/stations", json={"name": "Demo FM", "url": f"{RADIO}/demo", "is_public": True},
                  name="station demo/create as admin", env={**NO_DEBUG, "KOEL_DEMO": "true"}, ignore=NEW_STATION),
    station_write(PRIVATE_STATION, method="PUT", json={"name": "x"}, auth="alice",
                  name="station demo/update as alice", env={**NO_DEBUG, "KOEL_DEMO": "true"}),
    station_write(PRIVATE_STATION, method="DELETE", auth="alice", name="station demo/delete as alice",
                  env={**NO_DEBUG, "KOEL_DEMO": "true"}),
    station_write("/api/radio/stations/01ARZ3NDEKTSV4RRFFQ69G5FAV", method="DELETE", auth="alice",
                  name="station demo/delete unknown", env={**NO_DEBUG, "KOEL_DEMO": "true"}),
    station_write(STATION, method="DELETE", name="station demo/delete as admin", env={**NO_DEBUG, "KOEL_DEMO": "true"}),
    # The methods PHP keeps on these paths.
    Case("/api/radio/stations", method="PUT", json={}, name="station other methods/put on the list", env=NO_DEBUG),
    Case("/api/radio/stations", method="DELETE", name="station other methods/delete the list", env=NO_DEBUG),
    Case(STATION, method="POST", json={}, name="station other methods/post on a station", env=NO_DEBUG),
    Case("/api/radio/stations", method="OPTIONS", auth=None, name="station other methods/preflight",
         headers={"Origin": "http://example.com", "Access-Control-Request-Method": "POST"}),

    # Now playing, stream URLs and the stream itself
    Case(f"{STATION}/now-playing", name="now playing before streaming", ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case(f"{PRIVATE_STATION}/now-playing", name="now playing someone else's private station",
         ignore_headers=RUST_FRAMEWORK_HEADERS, env=NO_DEBUG),
    Case(f"{STATION}/now-playing", auth=None, name="now playing as a guest", ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case(f"{STATION}/stream-url", name="stream url", scrub=[r"expires=\d+", r"signature=\w+"],
         ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case(f"{PRIVATE_STATION}/stream-url", auth="alice", name="stream url as alice",
         scrub=[r"expires=\d+", r"signature=\w+"], ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case(f"{PRIVATE_STATION}/stream-url", name="stream url of someone else's private station",
         ignore_headers=RUST_FRAMEWORK_HEADERS, env=NO_DEBUG),
    Case("/radio/stream/{{radio.admin_public}}", query=AUDIO, compare="bytes", write=True, name="stream"),
    Case("/radio/stream/{{radio.alice_private}}", query={"t": "{{audio.alice}}"}, auth="alice", compare="bytes",
         write=True,
         name="stream alice's private station"),
    Case("/radio/stream/{{radio.alice_private}}", query=AUDIO, compare="status", write=True,
         name="stream someone else's private station"),
    Case("/radio/stream/{{radio.admin_public}}", auth=None, compare="status", name="stream without a token"),
    Case("{{stream}}", auth=None, compare="bytes", write=True, name="stream through a signed url",
         steps=[Case(f"{STATION}/stream-url", save={"stream": signed_path}, expect=200,
                     ignore_headers=RUST_FRAMEWORK_HEADERS)]),
    # Streaming parses the ICY metadata and keeps the last title for now-playing; a plain stream leaves none.
    Case(f"{STATION}/now-playing", name="now playing after streaming", ignore=["updated_at"],
         ignore_headers=RUST_FRAMEWORK_HEADERS,
         steps=[Case("/radio/stream/{{radio.admin_public}}", query=AUDIO, expect=200)], write=True),
    Case(f"{STATION}/now-playing", name="now playing after a plain stream", write=True,
         ignore_headers=RUST_FRAMEWORK_HEADERS,
         steps=[Case(STATION, method="PUT", json={"name": "Plain FM", "url": f"{RADIO}/plain"}, expect=200),
                Case("/radio/stream/{{radio.admin_public}}", query=AUDIO, expect=200)]),

    # Podcasts and radio turned off
    Case("/api/podcasts", env=OFF_NO_DEBUG, name="disabled/podcasts"),
    Case(f"{PODCAST}/episodes", env=OFF_NO_DEBUG, name="disabled/episodes"),
    Case("/api/podcasts", method="POST", json={"url": f"{FEEDS}/podcast.xml"}, env=OFF_NO_DEBUG, rows=PODCAST_ROWS,
         name="disabled/subscribe"),
    Case(PODCAST, env=OFF_NO_DEBUG, name="disabled/podcast"),
    Case(PODCAST, env=OFF_NO_DEBUG, headers={"Accept": "text/html"}, name="disabled/podcast as a browser"),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": 3}, env=OFF_NO_DEBUG, name="disabled/rate",
                  ignore_headers=RUST_FRAMEWORK_HEADERS),
    # PHP binds the podcast before `podcasts.enabled` runs.
    Case("/api/podcasts/00000000-0000-0000-0000-000000000000", env=OFF_NO_DEBUG, name="disabled/unknown podcast"),
    Case(f"{PODCAST}/subscriptions", method="DELETE", env={**OFF_NO_DEBUG, "QUEUE_CONNECTION": "sync"},
         rows=PODCAST_ROWS, name="disabled/unsubscribe"),
    Case("/api/radio/stations", env={**OFF, **NO_DEBUG}, name="disabled/stations",
         ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case("/api/radio/stations", env={**OFF, **NO_DEBUG}, name="disabled/stations as a browser",
         headers={"Accept": "text/html"}, scrub=BOOST, ignore_headers=RUST_FRAMEWORK_HEADERS),
    station_write("/api/radio/stations", json={"name": "Off FM", "url": f"{RADIO}/off", "is_public": True},
                  env={**OFF, **NO_DEBUG}, name="disabled/stations create"),
    station_write(STATION, method="PUT", json={"name": "Off FM", "url": f"{RADIO}/stream"},
                  env={**OFF, **NO_DEBUG}, name="disabled/stations update"),
    station_write("/api/radio/stations/01ARZ3NDEKTSV4RRFFQ69G5FAV", method="DELETE",
                  env={**OFF, **NO_DEBUG}, name="disabled/stations delete unknown"),
    Case(f"{STATION}/now-playing", env={**OFF, **NO_DEBUG}, name="disabled/now playing",
         ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case("/radio/stream/{{radio.admin_public}}", query=AUDIO, env=OFF, compare="status", name="disabled/stream"),
]
