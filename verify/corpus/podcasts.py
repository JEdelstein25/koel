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
from parity import BYTE_HEADERS, Case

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
    return Case(path, method=method, name=name, rows=RADIO_ROWS, ignore=TIMES + (ignore or []), **kwargs)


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
    Case(PODCAST, name="podcast"),
    Case(PODCAST, auth="alice", name="podcast as alice"),
    Case(PODCAST, auth="carol", name="podcast as another organization"),
    Case("/api/podcasts/{{podcast.unsubscribed}}", name="unsubscribed podcast"),
    Case("/api/podcasts/00000000-0000-0000-0000-000000000000", name="unknown podcast"),
    Case(f"{PODCAST}/episodes", name="episodes", ignore=TIMES),
    Case(f"{PODCAST}/episodes", auth="alice", name="episodes as alice", ignore=TIMES),
    Case("/api/podcasts/{{podcast.unsubscribed}}/episodes", name="episodes of an unsubscribed podcast"),
    # A refresh syncs the feed: episode 1 exists, 3 (behind a redirect) and 5 are new, 4's private enclosure is skipped.
    podcast_write(f"{PODCAST}/episodes", method="GET", query={"refresh": "1"}, name="episodes/refresh",
                  ignore=["**.id", "**.created_at", "**.updated_at"]),

    # Subscribing
    subscribe(f"{FEEDS}/podcast.xml", "new feed"),
    subscribe(f"{FEEDS}/cors/podcast-stale-pubdate.xml", "new feed with CORS"),
    subscribe(f"{FEEDS}/podcast-with-unsafe-enclosures.xml", "feed with unsafe enclosures"),
    subscribe(f"{FEEDS}/other.xml", "existing podcast"),
    subscribe(f"{FEEDS}/parity.xml", "already subscribed"),
    subscribe(f"{FEEDS}/other.xml", "existing podcast as alice", auth="alice"),
    subscribe(f"{FEEDS}/podcast.xml", "as a guest role", auth="gina"),
    subscribe(f"{FEEDS}/podcast.xml", "as a guest", auth=None),
    subscribe(f"{FEEDS}/not-a-feed.html", "not a feed", env=NO_DEBUG),
    subscribe(f"{FEEDS}/missing.xml", "missing feed", env=NO_DEBUG),
    subscribe(f"{FEEDS}/redirect/podcast.xml", "redirected feed"),
    subscribe("http://127.0.0.1:8401/podcast.xml", "private address"),
    subscribe("http://10.0.0.1/feed.xml", "private network"),
    subscribe("ftp://example.com/feed.xml", "ftp"),
    subscribe("not a url", "invalid url"),
    podcast_write("/api/podcasts", json={}, name="subscribe/missing url"),
    subscribe("https://podcasts.apple.com/us/podcast/parity/id1000001", "apple podcasts link", env=ITUNES_ENV),
    subscribe("https://podcasts.apple.com/us/podcast/parity/id1000002", "apple podcasts link without a feed",
              env=ITUNES_ENV),
    subscribe("https://podcasts.apple.com/us/podcast/parity/id9999999", "apple podcasts link unknown",
              env=ITUNES_ENV),
    subscribe("https://podcasts.apple.com/us/podcast/parity", "apple podcasts link without an id", env=ITUNES_ENV),
    subscribe(f"https://podcasts.apple.com/us/podcast/parity/id{ITUNES_FAILING_ID}", "apple podcasts lookup fails",
              env={**ITUNES_ENV, "APP_DEBUG": "false"}),

    # Rating
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": 4}, name="rate"),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": 0}, name="rate/zero"),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": "5"}, name="rate/numeric text"),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": 6}, name="rate/too high"),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": 2.5}, name="rate/not an integer"),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={}, name="rate/missing"),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": 3}, auth="alice", name="rate as alice"),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": 3}, auth="carol",
                  name="rate as another organization"),
    podcast_write("/api/podcasts/{{podcast.unsubscribed}}/rating", method="PUT", json={"rating": 3},
                  name="rate an unsubscribed podcast"),
    podcast_write(f"{PODCAST}/rating", method="PUT", json={"rating": 3}, auth=None, name="rate as a guest"),

    # Unsubscribing. When the last subscriber leaves, PHP deletes the podcast and then answers 404: its
    # DeletePodcastIfNoSubscribers listener is registered twice (EventServiceProvider and event discovery), and the
    # second run, on the sync queue, cannot load the podcast the first one deleted.
    podcast_write(f"{PODCAST}/subscriptions", method="DELETE", name="unsubscribe the last subscriber"),
    podcast_write(f"{PODCAST}/subscriptions", method="DELETE", name="unsubscribe with another subscriber",
                  steps=[Case("/api/podcasts", method="POST", json={"url": f"{FEEDS}/parity.xml"}, auth="alice",
                              expect=200)]),
    podcast_write(f"{PODCAST}/subscriptions", method="DELETE", auth="alice", name="unsubscribe as alice"),
    podcast_write("/api/podcasts/{{podcast.unsubscribed}}/subscriptions", method="DELETE",
                  name="unsubscribe when not subscribed"),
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
    Case("/api/radio/stations", name="stations"),
    Case("/api/radio/stations", auth="alice", name="stations as alice"),
    Case("/api/radio/stations", auth="carol", name="stations as another organization"),
    Case("/api/radio/stations", auth=None, name="stations as a guest"),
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
                  auth="gina",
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
                  name="station update as alice"),
    station_write(STATION, method="DELETE", name="station delete"),
    station_write(PRIVATE_STATION, method="DELETE", auth="alice", name="station delete own as alice"),
    station_write(PRIVATE_STATION, method="DELETE", name="station delete someone else's"),
    station_write(STATION, method="DELETE", auth=None, name="station delete as a guest"),
    station_write("/api/radio/stations/01ARZ3NDEKTSV4RRFFQ69G5FAV", method="DELETE", name="station delete unknown"),

    # Now playing, stream URLs and the stream itself
    Case(f"{STATION}/now-playing", name="now playing before streaming"),
    Case(f"{PRIVATE_STATION}/now-playing", name="now playing someone else's private station"),
    Case(f"{STATION}/now-playing", auth=None, name="now playing as a guest"),
    Case(f"{STATION}/stream-url", name="stream url", scrub=[r"expires=\d+", r"signature=\w+"]),
    Case(f"{PRIVATE_STATION}/stream-url", auth="alice", name="stream url as alice",
         scrub=[r"expires=\d+", r"signature=\w+"]),
    Case(f"{PRIVATE_STATION}/stream-url", name="stream url of someone else's private station"),
    Case("/radio/stream/{{radio.admin_public}}", query=AUDIO, compare="bytes", write=True, name="stream"),
    Case("/radio/stream/{{radio.alice_private}}", query={"t": "{{audio.alice}}"}, auth="alice", compare="bytes",
         write=True,
         name="stream alice's private station"),
    Case("/radio/stream/{{radio.alice_private}}", query=AUDIO, compare="status", write=True,
         name="stream someone else's private station"),
    Case("/radio/stream/{{radio.admin_public}}", auth=None, compare="status", name="stream without a token"),
    Case("{{stream}}", auth=None, compare="bytes", write=True, name="stream through a signed url",
         steps=[Case(f"{STATION}/stream-url", save={"stream": signed_path}, expect=200)]),
    # Streaming parses the ICY metadata and keeps the last title for now-playing; a plain stream leaves none.
    Case(f"{STATION}/now-playing", name="now playing after streaming", ignore=["updated_at"],
         steps=[Case("/radio/stream/{{radio.admin_public}}", query=AUDIO, expect=200)], write=True),
    Case(f"{STATION}/now-playing", name="now playing after a plain stream", write=True,
         steps=[Case(STATION, method="PUT", json={"name": "Plain FM", "url": f"{RADIO}/plain"}, expect=200),
                Case("/radio/stream/{{radio.admin_public}}", query=AUDIO, expect=200)]),

    # Podcasts and radio turned off
    Case("/api/podcasts", env=OFF, name="disabled/podcasts"),
    Case(f"{PODCAST}/episodes", env=OFF, name="disabled/episodes"),
    Case("/api/podcasts", method="POST", json={"url": f"{FEEDS}/podcast.xml"}, env=OFF, rows=PODCAST_ROWS,
         name="disabled/subscribe"),
    Case("/api/radio/stations", env=OFF, name="disabled/stations"),
    Case(f"{STATION}/now-playing", env=OFF, name="disabled/now playing"),
    Case("/radio/stream/{{radio.admin_public}}", query=AUDIO, env=OFF, compare="status", name="disabled/stream"),
]
