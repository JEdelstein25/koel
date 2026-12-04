"""Section #9: the Subsonic and OpenSubsonic API, all 52 endpoints koel routes plus the ones it doesn't.

Cases are named <endpoint>/<variant>, so a task that moves one endpoint runs only its cases with
`verify/parity.py --corpus subsonic --only 'subsonic/getAlbum/*'` (add `--only 'subsonic/getAlbum.*'` for the
route without `.view`). Error and authentication cases are named after the endpoint they call; the endpoints
koel does not route are under `unrouted/`, and cross-cutting protocol cases under `protocol/`.
"""

import dataclasses
import json
import re
import xml.etree.ElementTree as ET
from typing import Any

from parity import BYTE_HEADERS, CORE_HEADERS, RUST_FRAMEWORK_HEADERS, Case, Response, fill, same_length, subsonic
from corpus.library import fold
from fixture_servers import FEEDS, RADIO
from corpus.playback import ON_S3, S3_ENV, SFTP_ENV, SFTP_PLAIN, same_query_names


def formats(endpoint, params=None, fs=("json", None), **kwargs):
    """The same request in several formats: json, xml (None) and jsonp."""
    return [subsonic(endpoint, params, f=f, **kwargs) for f in fs]


SEARCH_KINDS = ("artist", "album", "song")
# Songs of others the requester must not get, however the engines rank: other users' private songs
# and, with Plus, carol's song from another organization. Subsonic song items carry no
# is_public/owner_id, so the check goes by the seed's ids.
PRIVATE_SONGS_OF_OTHERS = {"admin": ["alice_private", "bob_private"], "alice": ["bob_private"],
                           "bob": ["alice_private"]}


def search_results_of(res: Response) -> dict[str, list[dict[str, Any]]]:
    """The searchResult payload of a search2/search3 body, read out of json, XML or jsonp."""
    body = res.decoded_body().decode("utf-8", "replace").strip()
    if body.startswith("<"):
        root = ET.fromstring(body)
        for element in root:
            return {child.tag: [item.attrib for item in child] for child in element}
        return {}
    if body.startswith("/**/"):
        body = re.fullmatch(r"/\*\*/\S+\((.*)\);\s*", body, re.S).group(1)
    data = json.loads(body)["subsonic-response"]
    return next((value for key, value in data.items() if key.startswith("searchResult")), {})


def whole_word_match(item: dict[str, Any], query: str) -> bool:
    """The item's title or name (an album's, an artist's, or a song's with its artist) has the query
    as a whole word, except through Unknown and Various Artists, which both engines leave out."""
    pattern = re.compile(r"(?<!\w)" + re.escape(query.casefold()) + r"(?!\w)")
    for field in ("title", "name", "artist"):
        value = item.get(field)
        if isinstance(value, str) and value not in ("Unknown Artist", "Various Artists") \
                and pattern.search(value.casefold()):
            return True
    return False


def mentions_query(item: dict[str, Any], query: str) -> bool:
    """The item mentions any word of the query, accents aside (MariaDB's collation matches loosely)."""
    text = fold(" ".join(v for v in item.values() if isinstance(v, str)))
    return any(fold(word) in text for word in query.split())


def search_case(endpoint: str, params: dict[str, Any], f: str | None = "json", name: str = "",
                **kwargs: Any) -> Case:
    """A search2/search3 case whose query reaches the search engine: compared by #226's rule
    instead of the body, since the engines rank (and match accents) differently. Every whole-word
    match of side A's must be in side B, B's extras must mention the query and obey the access
    rules, and when A fills a count B must fill it too."""
    query = str(params.get("query") or "")
    lists = {kind: params.get(f"{kind}Count", 20) for kind in SEARCH_KINDS}

    def check(a: Response, b: Response) -> list[str]:
        problems: list[str] = []
        results_a, results_b = search_results_of(a), search_results_of(b)
        for kind, cap in lists.items():
            items_a, items_b = results_a.get(kind) or [], results_b.get(kind) or []
            by_id_b = {item["id"]: item for item in items_b}
            if len(items_a) >= cap:
                # A hit the limit, so which matches it kept depends on its ranking: B must fill it too.
                if len(items_b) != len(items_a):
                    problems.append(f"{kind}: A returned the limit of {cap}, B returned {len(items_b)}")
            else:
                for item in items_a:
                    if whole_word_match(item, query) and item["id"] not in by_id_b:
                        problems.append(f"{kind}: B is missing {item['id']} ({item.get('title') or item.get('name')})"
                                        f", a whole-word match for {query!r}")
            ids_a = {item["id"] for item in items_a}
            for item in items_b:
                if item["id"] not in ids_a and not mentions_query(item, query):
                    problems.append(f"{kind}: B returned {item['id']} ({item.get('title') or item.get('name')})"
                                    f", which does not contain {query!r}")
            for item in items_a:
                other = by_id_b.get(item["id"])
                if other is not None:
                    diffs = sorted(key for key in set(item) | set(other) if item.get(key) != other.get(key))
                    if diffs:
                        problems.append(f"{kind}: {item['id']} differs in {', '.join(diffs)}")

        manifest = b.manifest
        if manifest.get("license") == "plus" and b.auth:
            forbidden = {manifest[f"song.{key}"] for key in PRIVATE_SONGS_OF_OTHERS.get(b.auth, [])}
            if b.auth != "carol":
                forbidden.add(manifest["song.carol"])
            for item in results_b.get("song") or []:
                if item["id"] in forbidden:
                    problems.append(f"song: B returned {item['id']}, a song of another user or organization")
        return problems

    return subsonic(endpoint, params, f=f, compare="status", check=check, name=name, **kwargs)


def search_formats(endpoint: str, params: dict[str, Any], fs: tuple[str | None, ...] = ("json", None, "jsonp"),
                   name: str = "", **kwargs: Any) -> list[Case]:
    """A search case in every format; a given name gains the format, as subsonic() names them."""
    return [search_case(endpoint, params, f=f, name=f"{name}/{f or 'xml'}" if name else "", **kwargs)
            for f in fs]


def write(endpoint, params, rows, name, **kwargs):
    """A write: restored snapshot per side, the named tables diffed after the request."""
    return subsonic(endpoint, params, name=f"{endpoint}/{name}", rows=rows, write=True, **kwargs)


def post_json(endpoint, params, rows, name, **kwargs):
    """A write as a POST with a JSON body, the auth, v, c and f staying in the query."""
    case = write(endpoint, {}, rows, name, **kwargs)
    return dataclasses.replace(case, method="POST", json=params)


def binary(endpoint, params, name, compare="bytes", **kwargs):
    """Audio, images and downloads: status, byte headers (incl. ETag, Content-Range), length and SHA-256."""
    return subsonic(endpoint, params, f=None, compare=compare, name=f"{endpoint}/{name}", **kwargs)


def unrouted(endpoint, params=None):
    """Endpoints real clients call that koel doesn't route (found by #13): PHP answers 200 with error 70."""
    return [subsonic(endpoint, params, f=f, name=f"unrouted/{endpoint}/{f or 'xml'}") for f in ("json", None)]


OFFLINE = {"USE_MUSICBRAINZ": "false"}
# Files each side has its own copy of, whose Last-Modified differs: koel's default cover (each side's checkout) and an
# SFTP song's local copy (made by the request).
OWN_COPY = {"compare_headers": [h for h in BYTE_HEADERS if h != "last-modified"],
                 "ignore_headers": RUST_FRAMEWORK_HEADERS + ["last-modified"]}
RADIO_OFF = {"RADIO_ENABLED": "false"}
PODCASTS_OFF = {"PODCASTS_ENABLED": "false"}
SYNC_QUEUE = {"QUEUE_CONNECTION": "sync"}
NO_DEBUG = {"APP_DEBUG": "false"}
SUBSCRIBE_ALICE = ("INSERT INTO podcast_user (user_id, podcast_id, created_at, updated_at) "
                   "VALUES ({{user.alice}}, '{{podcast.subscribed}}', '2026-01-01 00:00:00', '2026-01-01 00:00:00')")
SUBSCRIBE_ADMIN_TO_UNSUBSCRIBED = ("INSERT INTO podcast_user (user_id, podcast_id, created_at, updated_at) "
                                   "VALUES ({{user.admin}}, '{{podcast.unsubscribed}}', '2026-01-01 00:00:00', "
                                   "'2026-01-01 00:00:00')")
NEW_CHANNEL_ROWS = {"podcasts": ["id", "last_synced_at"], "podcast_user": ["podcast_id"],
                    "songs": ["id", "podcast_id", "mtime"]}
DELETE_CHANNEL_ROWS = {"podcast_user": [], "podcasts": ["id"], "songs": ["id", "mtime"]}
LAST_SUBSCRIBER = ("PHP's doubly registered DeletePodcastIfNoSubscribers answers code 70 after deleting the podcast; "
                   "Rust answers ok with the same rows (approved by Jesse, 2026-12-03; #26)")


def subsonic_ok(a, b) -> list[str]:
    """The approved answer: side B says ok, in json or XML, and leaves side A's rows."""
    body = b.body.decode(errors="replace")
    problems = [] if '"status":"ok"' in body or 'status="ok"' in body else [f"B is not ok: {body[:200]}"]
    return problems + ([] if a.rows == b.rows else ["B's rows differ from A's"])


EPISODE_FIELDS = [
    "UPDATE songs SET episode_metadata = '{\"link\": null, \"pub_date\": \"Tue, 08 Jan 2019 01:15:00 -0530\", "
    "\"description\": \"Ünïcode <b>notes</b>\"}', mime_type = 'audio/mpeg', file_size = 123456, length = 12.5 "
    "WHERE id = '{{episode.1}}'",
    f"UPDATE songs SET title = '', path = '{FEEDS}/episode-2.m4a?token=a.b', length = 12.49 "
    "WHERE id = '{{episode.2}}'",
    "UPDATE podcasts SET description = '', image = '' WHERE id = '{{podcast.subscribed}}'",
]
CORS_HEADERS = CORE_HEADERS + ["access-control-allow-origin", "access-control-allow-methods",
                               "access-control-allow-headers", "vary"]
# Scrobbles stamp the current second, whatever `time` says.
SCROBBLE_ROWS = {"interactions": ["last_played_at"], "plays": ["id", "played_at"]}
PLAYLIST_ROWS = {"playlists": ["id"], "playlist_user": ["playlist_id"], "playlist_song": ["playlist_id"]}
NEW_PLAYLIST = ["subsonic-response.playlist.id", "subsonic-response.playlist.created",
                "subsonic-response.playlist.changed"]


# Section #9's library browsing (#17): every endpoint in each format and login, its errors, odd ids, and what each
# user may see.
BROWSING_ENDPOINTS = {
    "getMusicDirectory": "{{album.sigur}}",
    "getArtist": "{{artist.sigur}}",
    "getAlbum": "{{album.sigur}}",
    "getSong": "{{song.sigur}}",
}


def _with_query(case, change):
    """The case with its filled query changed by `change(manifest, query)`, such as an id in upper case."""
    return dataclasses.replace(case, query=lambda m, q=case.query: change(m, fill(q, m)))


def _upper_id(m, q):
    return {**q, "id": q["id"].upper()}


def _post(case, how):
    """The case as a POST that reads nothing back: `form` sends the query as a form, `json` as a JSON body."""
    query = case.query
    if how == "form":
        return dataclasses.replace(case, method="POST", write=False, form=query, query=None)
    auth = {k: v for k, v in query.items() if k in ("apiKey", "f", "callback", "v", "c")}
    return dataclasses.replace(case, method="POST", write=False, query=auth,
                               json={k: v for k, v in query.items() if k not in auth})


ARTICLE_NAMES = [
    ("sigur", "The Sigur Rós"), ("sakamoto", "los 坂本"), ("motor", "  The  Motörhead"), ("noyear", "Élan Vital"),
    ("bob_public", "ßtar Duo"), ("alice_public", "Theatre Band"), ("carol", "Les Rita"),
]

BROWSING = [
    *[subsonic(endpoint, {"id": id_}, via=via, f=f, name=f"{endpoint}/{via} auth/{f or 'xml'}")
      for endpoint, id_ in BROWSING_ENDPOINTS.items() for via in ("token", "password") for f in ("json", None, "jsonp")],
    *[subsonic(endpoint, via=via, f=f, name=f"{endpoint}/{via} auth/{f or 'xml'}")
      for endpoint in ("getArtists", "getIndexes", "getGenres")
      for via in ("token", "password") for f in ("json", None, "jsonp")],
    *[subsonic(endpoint, {"id": id_}, f="jsonp", name=f"{endpoint}/jsonp")
      for endpoint, id_ in BROWSING_ENDPOINTS.items() if endpoint != "getMusicDirectory"],
    subsonic("getMusicDirectory", {"id": "{{album.sigur}}"}, f="jsonp", name="getMusicDirectory/jsonp"),
    subsonic("getGenres", f="jsonp", name="getGenres/jsonp"),
    *[case
      for endpoint, id_ in BROWSING_ENDPOINTS.items()
      for case in [
          *[subsonic(endpoint, {"id": "does-not-exist"}, f=f, name=f"{endpoint}/unknown id/{f or 'xml'}")
            for f in ("json", None, "jsonp")],
          *[subsonic(endpoint, f=f, name=f"{endpoint}/missing id/{f or 'xml'}") for f in ("json", None, "jsonp")],
          *[subsonic(endpoint, {"id": value}, f=f, name=f"{endpoint}/{label}/{f or 'xml'}")
            for label, value in [("empty id", ""), ("blank id", "   "), ("id 0", "0")]
            for f in ("json", None)],
          *[subsonic(endpoint, {"id[]": id_}, f=f, name=f"{endpoint}/id as a list/{f or 'xml'}")
            for f in ("json", None, "jsonp")],
          subsonic(endpoint, {"id": f"  {id_}  "}, name=f"{endpoint}/padded id"),
          # MariaDB's collation finds the row in another case; PostgreSQL and SQLite don't.
          _with_query(subsonic(endpoint, {"id": id_}, name=f"{endpoint}/id in upper case"), _upper_id),
          _post(subsonic(endpoint, {"id": id_}, name=f"{endpoint}/post form"), "form"),
          _post(subsonic(endpoint, {"id": id_}, name=f"{endpoint}/post json"), "json"),
          _post(subsonic(endpoint, {"id": 5}, name=f"{endpoint}/post json number id"), "json"),
          _post(subsonic(endpoint, {"id": [id_]}, name=f"{endpoint}/post json list id"), "json"),
          _post(subsonic(endpoint, {"id": True}, name=f"{endpoint}/post json true id"), "json"),
          dataclasses.replace(subsonic(endpoint, {"id": id_}), path=f"/rest/{endpoint}",
                              name=f"{endpoint}.no-view/json"),
      ]],
    # What each user may see: other organizations, others' private songs, and the guest.
    *[subsonic(endpoint, user=user, f=f, name=f"{endpoint}/as {user}/{f or 'xml'}")
      for endpoint in ("getArtists", "getIndexes", "getGenres")
      for user in ("bob", "carol", "gina", "dave") for f in ("json", None)],
    subsonic("getArtist", {"id": "{{artist.carol}}"}, name="getArtist/artist of another organization"),
    subsonic("getArtist", {"id": "{{artist.carol}}"}, user="carol", name="getArtist/own organization"),
    subsonic("getArtist", {"id": "{{artist.alice_private}}"}, user="bob", name="getArtist/another user's artist"),
    subsonic("getArtist", {"id": "{{artist.alice_private}}"}, user="alice", name="getArtist/own private songs"),
    subsonic("getArtist", {"id": "{{artist.motor}}"}, name="getArtist/two albums and a compilation"),
    subsonic("getArtist", {"id": "{{artist.motor}}"}, f=None, name="getArtist/two albums and a compilation xml"),
    subsonic("getArtist", {"id": "{{artist.various}}"}, name="getArtist/various artists"),
    subsonic("getArtist", {"id": "{{artist.unknown}}"}, name="getArtist/unknown artist"),
    subsonic("getArtist", {"id": "{{artist.filler}}"}, name="getArtist/filler"),
    subsonic("getArtist", {"id": "{{album.sigur}}"}, name="getArtist/album id"),
    subsonic("getAlbum", {"id": "{{album.motor}}"}, name="getAlbum/rated"),
    subsonic("getAlbum", {"id": "{{album.sigur}}"}, name="getAlbum/favorite"),
    subsonic("getAlbum", {"id": "{{album.filler}}"}, name="getAlbum/discs and tracks without numbers"),
    subsonic("getAlbum", {"id": "{{album.filler}}"}, f=None, name="getAlbum/discs and tracks without numbers xml"),
    subsonic("getAlbum", {"id": "{{album.various}}"}, name="getAlbum/various artists"),
    subsonic("getAlbum", {"id": "{{album.scanned_cover}}"}, name="getAlbum/scanned cover"),
    subsonic("getAlbum", {"id": "{{album.no_cover}}"}, name="getAlbum/no cover"),
    subsonic("getAlbum", {"id": "{{album.carol}}"}, name="getAlbum/album of another organization"),
    subsonic("getAlbum", {"id": "{{album.alice_private}}"}, user="alice", name="getAlbum/own private songs"),
    subsonic("getAlbum", {"id": "{{album.alice_private}}"}, user="bob", name="getAlbum/another user's album"),
    subsonic("getAlbum", {"id": "{{artist.sigur}}"}, name="getAlbum/artist id"),
    subsonic("getAlbum", {"id": "{{album.sigur}}"}, user="dave", name="getAlbum/as dave"),
    subsonic("getSong", {"id": "{{song.various_motor}}"}, name="getSong/compilation song"),
    subsonic("getSong", {"id": "{{song.various_motor}}"}, f=None, name="getSong/compilation song xml"),
    subsonic("getSong", {"id": "{{song.motor}}"}, name="getSong/played without a track"),
    subsonic("getSong", {"id": "{{song.sigur}}"}, user="dave", name="getSong/favorite of dave"),
    subsonic("getSong", {"id": "{{song.carol}}"}, name="getSong/song of another organization"),
    subsonic("getSong", {"id": "{{song.alice_private}}"}, user="alice", name="getSong/own private song"),
    subsonic("getSong", {"id": "{{song.bob_public}}"}, user="alice", name="getSong/public song of another user"),
    subsonic("getSong", {"id": "{{song.noyear}}"}, name="getSong/hidden song"),
    subsonic("getSong", {"id": "{{episode.1}}"}, f=None, name="getSong/podcast episode xml"),
    subsonic("getSong", {"id": "{{album.sigur}}"}, name="getSong/album id"),
    subsonic("getMusicDirectory", {"id": "{{album.filler}}"}, name="getMusicDirectory/many songs"),
    subsonic("getMusicDirectory", {"id": "{{artist.motor}}"}, name="getMusicDirectory/artist with a compilation"),
    subsonic("getMusicDirectory", {"id": "{{artist.motor}}"}, f="jsonp", name="getMusicDirectory/artist jsonp"),
    subsonic("getMusicDirectory", {"id": "{{artist.unknown}}"}, name="getMusicDirectory/unknown artist"),
    subsonic("getMusicDirectory", {"id": "{{album.carol}}"}, name="getMusicDirectory/album of another organization"),
    subsonic("getMusicDirectory", {"id": "{{album.carol}}"}, user="carol", name="getMusicDirectory/own organization"),
    subsonic("getMusicDirectory", {"id": "{{artist.carol}}"}, name="getMusicDirectory/artist of another organization"),
    subsonic("getMusicDirectory", {"id": "{{album.bob_private}}"}, user="alice",
             name="getMusicDirectory/album with a private song"),
    subsonic("getMusicDirectory", {"id": "{{song.sigur}}"}, name="getMusicDirectory/song id"),
    *[subsonic("getMusicDirectory", {"id": "{{song.sigur}}"}, f=f, name=f"getMusicDirectory/song id/{f or 'xml'}")
      for f in (None, "jsonp")],
    # Index letters: articles, spacing, non-ASCII initials and letters that upper-case to two.
    *[subsonic(endpoint, f=f, name=f"{endpoint}/articles and initials/{f or 'xml'}", write=True,
               sql=[f"UPDATE artists SET name = '{name}' WHERE id = '{{{{artist.{key}}}}}'" for key, name in ARTICLE_NAMES])
      for endpoint in ("getArtists", "getIndexes") for f in ("json", None)],
    # An artist changed later moves lastModified.
    subsonic("getIndexes", name="getIndexes/artist updated later", write=True,
             sql=["UPDATE artists SET updated_at = '2030-01-02 03:04:05' WHERE id = '{{artist.motor}}'"]),
    # An artist image, an album cover only, neither; a "0" image counts as none.
    subsonic("getArtists", name="getArtists/images and covers", write=True,
             sql=["UPDATE artists SET image = '0' WHERE id = '{{artist.sigur}}'",
                  "UPDATE artists SET image = 'parity-artist.webp' WHERE id = '{{artist.motor}}'",
                  "UPDATE albums SET cover = '' WHERE artist_id = '{{artist.sakamoto}}'"]),
    subsonic("getArtist", {"id": "{{artist.sigur}}"}, name="getArtist/image 0", write=True,
             sql=["UPDATE artists SET image = '0' WHERE id = '{{artist.sigur}}'",
                  "UPDATE albums SET cover = '0' WHERE artist_id = '{{artist.sigur}}'"]),
    # Odd stored values: a song path without an extension or ending in a dot, track and disc 0, genre names that
    # sort differently, an MBID, and HTML entities in names.
    subsonic("getAlbum", {"id": "{{album.sigur}}"}, name="getAlbum/odd stored values", write=True,
             sql=["UPDATE songs SET path = '/music/no-extension', track = 0, disc = 0, mbid = 'e3c3d3ee-3333-4ccc-8ddd-2f2f2f2f2f2f' "
                  "WHERE id = '{{song.sigur}}'",
                  "UPDATE albums SET name = 'Ágætis &amp; byrjun', mbid = 'd2b2c2dd-2222-4bbb-8ccc-1e1e1e1e1e1e', year = NULL "
                  "WHERE id = '{{album.sigur}}'",
                  "UPDATE artists SET name = 'Sigur &amp; Rós', mbid = 'c1a1b1cc-1111-4aaa-8bbb-0d0d0d0d0d0d' "
                  "WHERE id = '{{artist.sigur}}'"]),
    subsonic("getSong", {"id": "{{song.sakamoto}}"}, name="getSong/path ending in a dot and several genres",
             write=True,
             sql=["UPDATE songs SET path = '/music/sakamoto.', length = 100.5 WHERE id = '{{song.sakamoto}}'",
                  "INSERT INTO genre_song (genre_id, song_id) SELECT id, '{{song.sakamoto}}' FROM genres "
                  "WHERE public_id = '{{genre.rock}}'"]),
    subsonic("getSong", {"id": "{{song.sakamoto}}"}, name="getSong/half second rounds up", write=True,
             sql=["UPDATE songs SET length = 2.5 WHERE id = '{{song.sakamoto}}'"]),
    subsonic("getArtist", {"id": "{{artist.motor}}"}, name="getArtist/album lengths round", write=True,
             sql=["UPDATE songs SET length = 0.5 WHERE album_id = '{{album.motor}}'"]),
]

CASES = [
    # ------------------------------------------------------------------ protocol: formats, auth, errors
    *formats("ping", fs=("json", None, "jsonp")),
    subsonic("ping", via="token", name="ping/token auth"),
    subsonic("ping", via="token", f=None, name="ping/token auth xml"),
    subsonic("ping", via="password", name="ping/password auth"),
    subsonic("ping", user=None, name="ping/missing credentials"),
    subsonic("ping", user=None, f=None, name="ping/missing credentials xml"),
    subsonic("ping", user=None, f="jsonp", name="ping/missing credentials jsonp"),
    subsonic("ping", {"apiKey": "wrong"}, user=None, name="ping/wrong api key"),
    subsonic("ping", {"u": "{{user.admin.email}}", "p": "wrong"}, user=None, name="ping/wrong password"),
    subsonic("ping", {"u": "{{user.admin.email}}", "t": "0" * 32, "s": "paritysalt"}, user=None,
             name="ping/wrong token"),
    subsonic("ping", {"u": "nobody@parity.test", "t": "0" * 32, "s": "paritysalt"}, user=None,
             name="ping/unknown user"),
    subsonic("ping", {"u": "{{user.admin.email}}"}, name="ping/api key and username"),
    subsonic("ping", {"u": "{{user.alice.email}}", "p": "{{subsonic.alice}}"}, user=None, name="ping/alice password"),
    # Username sign-ins (#15): every endpoint Rust serves, with a token and a password, in each format...
    *[subsonic(endpoint, via=via, f=f, name=f"{endpoint}/{via} auth/{f or 'xml'}")
      for endpoint in ("ping", "getLicense", "getMusicFolders", "getOpenSubsonicExtensions", "getNowPlaying")
      for via in ("token", "password") for f in ("json", None, "jsonp")],
    # ...and the paths through TokenAuthenticator, PasswordAuthenticator and SubsonicCredentials.
    *[subsonic("ping", params, user=None, f=f, name=f"ping/{name}/{f or 'xml'}")
      for name, params in [
          ("uppercase token", {"u": "{{user.alice.email}}", "t": "{{subsonic_token_upper.alice}}", "s": "paritysalt"}),
          ("token without salt", {"u": "{{user.alice.email}}", "t": "{{subsonic_token.alice}}"}),
          ("token with salt 0", {"u": "{{user.alice.email}}", "t": "{{subsonic_token.alice}}", "s": "0"}),
          ("token with another salt", {"u": "{{user.alice.email}}", "t": "{{subsonic_token.alice}}", "s": "PARITYSALT"}),
          ("token of another user", {"u": "{{user.bob.email}}", "t": "{{subsonic_token.alice}}", "s": "paritysalt"}),
          ("hex password", {"u": "{{user.alice.email}}", "p": "enc:{{subsonic_hex.alice}}"}),
          ("bad hex password", {"u": "{{user.alice.email}}", "p": "enc:nothex"}),
          ("odd hex password", {"u": "{{user.alice.email}}", "p": "enc:abc"}),
          ("hex password 0", {"u": "{{user.alice.email}}", "p": "enc:30"}),
          ("unknown user password", {"u": "nobody@parity.test", "p": "{{subsonic.alice}}"}),
          ("username 0", {"u": "0", "p": "{{subsonic.alice}}"}),
          ("username only", {"u": "{{user.alice.email}}"}),
          ("password without username", {"p": "{{subsonic.alice}}"}),
          ("token over password", {"u": "{{user.alice.email}}", "t": "{{subsonic_token.alice}}", "s": "paritysalt",
                                   "p": "wrong"}),
          ("wrong token with right password", {"u": "{{user.alice.email}}", "t": "0" * 32, "s": "paritysalt",
                                               "p": "{{subsonic.alice}}"}),
          ("wrong api key with right token", {"apiKey": "wrong", "u": "{{user.alice.email}}",
                                              "t": "{{subsonic_token.alice}}", "s": "paritysalt"}),
          ("api key over wrong password", {"apiKey": "{{subsonic.alice}}", "u": "nobody@parity.test", "p": "x"}),
      ]
      for f in ("json", None, "jsonp")],
    *[subsonic("ping", via=via, user="alice", name=f"ping/{via} auth pending deletion", write=True,
               sql=["UPDATE users SET deletion_requested_at = '2026-01-01 00:00:00' WHERE email = '{{user.alice.email}}'"])
      for via in ("token", "password")],
    dataclasses.replace(subsonic("ping", via="token", name="ping/token auth post form"), method="POST", write=False,
                        form=subsonic("ping", via="token").query, query=None),
    subsonic("ping", {"callback": ""}, f="jsonp", name="ping/jsonp without callback"),
    subsonic("ping", {"f": "nonsense"}, f=None, name="ping/unknown format"),
    dataclasses.replace(subsonic("ping"), path="/rest/ping", name="ping.no-view/json"),
    dataclasses.replace(subsonic("ping"), method="POST", write=False, name="ping/post query"),
    dataclasses.replace(subsonic("ping", name="ping/post form"), method="POST", write=False,
                        form=subsonic("ping").query, query=None),
    dataclasses.replace(subsonic("ping", name="protocol/cors preflight"), method="OPTIONS",
                        headers={"Origin": "https://client.example", "Access-Control-Request-Method": "GET"},
                        compare_headers=CORS_HEADERS),
    subsonic("ping", name="protocol/cors origin", headers={"Origin": "https://client.example"},
             compare_headers=CORS_HEADERS),
    subsonic("noSuchEndpoint", name="unknown endpoint"),
    subsonic("noSuchEndpoint", f=None, name="protocol/unknown endpoint xml"),
    subsonic("noSuchEndpoint", user=None, name="protocol/unknown endpoint without credentials"),

    # ------------------------------------------------- endpoints real clients call that koel doesn't route
    *unrouted("getTopSongs", {"artist": "Sigur Rós", "count": 10}),
    *unrouted("getSimilarSongs2", {"id": "{{artist.sigur}}"}),
    *unrouted("getSimilarSongs", {"id": "{{song.sigur}}"}),
    *unrouted("getBookmarks"),
    *unrouted("tokenInfo"),
    *unrouted("jukeboxControl", {"action": "get"}),
    subsonic("getBookmarks", user=None, name="unrouted/getBookmarks/without credentials"),

    # ------------------------------------------------------------------------------ system and user
    *formats("getLicense"),
    *formats("getMusicFolders"),
    *formats("getOpenSubsonicExtensions"),
    *formats("getNowPlaying"),
    *formats("getUser", {"username": "{{user.admin.email}}"}, fs=("json", None, "jsonp")),
    subsonic("getUser", {"username": "{{user.alice.email}}"}, name="getUser/another user as admin"),
    subsonic("getUser", {"username": "{{user.alice.email}}"}, user="bob", name="getUser/another user as manager"),
    subsonic("getUser", {"username": "{{user.gina.email}}"}, user="gina", name="getUser/self as guest"),
    # Not the user's own email byte for byte, so it takes the manage check; the lookup follows the collation...
    subsonic("getUser", {"username": "ADMIN@koel.dev"}, name="getUser/own email in other case"),
    *[subsonic("getUser", {"username": "{{user.admin.email}}"}, user="alice", f=f,
               name=f"getUser/another user as user/{f or 'xml'}") for f in ("json", None, "jsonp")],
    *[subsonic("getUser", {"username": "{{user.carol.email}}"}, f=f,
               name=f"getUser/user of another organization/{f or 'xml'}") for f in ("json", None, "jsonp")],
    subsonic("getUser", {"username": "{{user.alice.email}}"}, user="alice", via="token", name="getUser/token login"),
    subsonic("getUser", {"username": "{{user.admin.email}}"}, user="alice", via="password",
             name="getUser/another user with a password login"),
    subsonic("getUser", {"username": "nobody@parity.test"}, name="getUser/unknown user"),
    *[subsonic("getUser", f=f, name=f"getUser/missing username/{f or 'xml'}") for f in ("json", None, "jsonp")],
    subsonic("getUser", {"username": ""}, name="getUser/empty username"),
    subsonic("getUser", {"username[]": "{{user.admin.email}}"}, name="getUser/username as a list"),
    binary("getAvatar", {"username": "{{user.alice.email}}"}, "custom avatar"),
    binary("getAvatar", {"username": "{{user.alice.email}}"}, "own avatar", user="alice"),
    binary("getAvatar", {"username": "{{user.alice.email}}"}, "token login", via="token"),
    binary("getAvatar", {"username": "{{user.alice.email}}"}, "custom avatar with a range",
           headers={"Range": "bytes=0-1"}),
    *[subsonic("getAvatar", {"username": "{{user.admin.email}}"}, f=f, name=f"getAvatar/no avatar/{f or 'xml'}")
      for f in ("json", None, "jsonp")],
    *[subsonic("getAvatar", {"username": "{{user.alice.email}}"}, f=f, name=f"getAvatar/missing file/{f or 'xml'}",
               sql=["UPDATE users SET avatar = 'parity-missing-avatar.png' WHERE email = 'alice@parity.test'"])
      for f in ("json", None)],
    subsonic("getAvatar", {"username": "{{user.carol.email}}"}, name="getAvatar/user of another organization"),
    *[subsonic("getAvatar", {"username": "nobody@parity.test"}, f=f, name=f"getAvatar/unknown user/{f or 'xml'}")
      for f in ("json", None)],
    *[subsonic("getAvatar", f=f, name=f"getAvatar/missing username/{f or 'xml'}") for f in ("json", None)],

    # ------------------------------------------------------------------------------------ browsing
    *formats("getArtists", fs=("json", None, "jsonp")),
    subsonic("getArtists", user="alice", name="getArtists/as alice"),
    *formats("getIndexes", fs=("json", None, "jsonp")),
    subsonic("getIndexes", user="carol", name="getIndexes/as carol"),
    *formats("getMusicDirectory", {"id": "{{album.sigur}}"}),
    subsonic("getMusicDirectory", {"id": "{{artist.sakamoto}}"}, name="getMusicDirectory/artist"),
    subsonic("getMusicDirectory", {"id": "{{artist.sakamoto}}"}, f=None, name="getMusicDirectory/artist xml"),
    subsonic("getMusicDirectory", {"id": "{{album.compilation}}"}, name="getMusicDirectory/compilation"),
    subsonic("getMusicDirectory", {"id": "does-not-exist"}, name="getMusicDirectory/unknown id"),
    *formats("getArtist", {"id": "{{artist.sigur}}"}),
    subsonic("getArtist", {"id": "{{artist.bob_private}}"}, user="alice", name="getArtist/as alice"),
    subsonic("getArtist", {"id": "does-not-exist"}, name="getArtist/unknown id"),
    subsonic("getArtist", name="getArtist/missing id"),
    *formats("getAlbum", {"id": "{{album.sakamoto}}"}),
    subsonic("getAlbum", {"id": "{{album.compilation}}"}, name="getAlbum/compilation"),
    subsonic("getAlbum", {"id": "{{album.bob_private}}"}, user="alice", name="getAlbum/album with a private song"),
    subsonic("getAlbum", {"id": "does-not-exist"}, name="getAlbum/unknown id"),
    subsonic("getAlbum", {"id": "does-not-exist"}, f=None, name="getAlbum/unknown id xml"),
    subsonic("getAlbum", name="getAlbum/missing id"),
    *formats("getSong", {"id": "{{song.sigur}}"}),
    subsonic("getSong", {"id": "{{song.file.full}}"}, name="getSong/scanned file"),
    subsonic("getSong", {"id": "{{song.noyear}}"}, name="getSong/no year no track no genre"),
    subsonic("getSong", {"id": "{{song.bob_private}}"}, user="alice", name="getSong/private song of another user"),
    subsonic("getSong", {"id": "{{episode.1}}"}, name="getSong/podcast episode"),
    subsonic("getSong", {"id": "does-not-exist"}, name="getSong/unknown id"),
    *formats("getGenres"),
    subsonic("getGenres", user="alice", name="getGenres/as alice"),
    *BROWSING,
    *formats("getSongsByGenre", {"genre": "Rock"}),
    subsonic("getSongsByGenre", {"genre": "Jazz", "count": 1, "offset": 1}, name="getSongsByGenre/count and offset"),
    subsonic("getSongsByGenre", {"genre": "Rock"}, user="alice", name="getSongsByGenre/as alice"),
    subsonic("getSongsByGenre", {"genre": "Polka"}, name="getSongsByGenre/unknown genre"),
    subsonic("getSongsByGenre", name="getSongsByGenre/missing genre"),

    # -------------------------------------------------------------------------------- album lists
    *(subsonic(ep, {"type": t, "size": 50}, name=f"{ep}/{t}")
      for ep in ("getAlbumList", "getAlbumList2")
      for t in ("newest", "frequent", "starred", "recent", "highest", "alphabeticalByName", "alphabeticalByArtist")),
    *(subsonic(ep, {"type": "alphabeticalByName"}, f=None, name=f"{ep}/xml") for ep in ("getAlbumList", "getAlbumList2")),
    *(subsonic(ep, {"type": "byYear", "fromYear": 1980, "toYear": 2000}, name=f"{ep}/byYear")
      for ep in ("getAlbumList", "getAlbumList2")),
    *(subsonic(ep, {"type": "byYear", "fromYear": 2020, "toYear": 1990}, name=f"{ep}/byYear reversed")
      for ep in ("getAlbumList", "getAlbumList2")),
    *(subsonic(ep, {"type": "byGenre", "genre": "Jazz"}, name=f"{ep}/byGenre")
      for ep in ("getAlbumList", "getAlbumList2")),
    *(subsonic(ep, {"type": "random", "size": 3}, compare="status", name=f"{ep}/random",
               check=same_length(f"subsonic-response.{ep[3].lower()}{ep[4:]}.album"))
      for ep in ("getAlbumList", "getAlbumList2")),
    subsonic("getAlbumList2", {"type": "alphabeticalByName", "size": 2, "offset": 3}, name="getAlbumList2/size and offset"),
    subsonic("getAlbumList2", {"type": "newest"}, user="alice", name="getAlbumList2/as alice"),
    subsonic("getAlbumList2", {"type": "byYear"}, name="getAlbumList2/byYear without years"),
    subsonic("getAlbumList2", {"type": "nonsense"}, name="getAlbumList2/unknown type"),
    subsonic("getAlbumList", name="getAlbumList/missing type"),
    subsonic("getAlbumList2", {"type": "newest", "size": 501}, name="getAlbumList2/size too large"),

    # ----------------------------------------------------------------------------- random songs
    subsonic("getRandomSongs", {"size": 3}, compare="status", check=same_length("subsonic-response.randomSongs.song")),
    subsonic("getRandomSongs", {"size": 3}, f=None, compare="status", name="getRandomSongs/xml"),
    subsonic("getRandomSongs", {"size": 50, "genre": "Rock"}, compare="json",
             unordered=["subsonic-response.randomSongs.song"], name="getRandomSongs/genre"),
    subsonic("getRandomSongs", {"size": 50, "fromYear": 1980, "toYear": 1999},
             unordered=["subsonic-response.randomSongs.song"], name="getRandomSongs/years"),
    subsonic("getRandomSongs", {"genre": "Polka"}, name="getRandomSongs/unknown genre"),
    subsonic("getRandomSongs", {"size": 0}, name="getRandomSongs/size zero"),

    # ----------------------------------------------------------------------------------- search
    # A non-blank query's results depend on the search engine (PHP's TNTSearch against Rust's
    # database engine, #226): those cases compare by #226's rule instead of the body, in every
    # format. A blank query ('', "", '', or absent) enumerates the library without the engine,
    # so it compares exactly, as do the validation errors.
    *search_formats("search3", {"query": "Sigur"}),
    search_case("search3", {"query": "坂本"}, name="search3/non-ascii"),
    *search_formats("search3", {"query": ""}, name="search3/blank query"),
    search_case("search3", {"query": "Alice", "artistCount": 0, "albumCount": 1, "songCount": 1, "songOffset": 1},
                name="search3/counts and offsets"),
    search_case("search3", {"query": "Bob"}, user="alice", name="search3/as alice"),
    subsonic("search3", {"query": "Sigur", "songCount": 501}, name="search3/count too large"),
    subsonic("search2", {"query": "Sigur", "songCount": 501}, name="search2/count too large"),
    *search_formats("search2", {"query": "Motör"}),
    *search_formats("search2", {"query": ""}, name="search2/blank query"),
    subsonic("search3", {"query": "Sigur", "artistOffset": -1}, name="search3/negative artist offset"),
    subsonic("search3", {"query": "Sigur", "albumOffset": -1}, name="search3/negative album offset"),
    subsonic("search3", {"query": "Sigur", "songOffset": -1}, name="search3/negative song offset"),
    subsonic("search3", {"query": "Sigur", "songCount": "abc"}, name="search3/count not a number"),
    subsonic("search3", {"query": "Sigur", "songCount": ""}, name="search3/count empty"),
    subsonic("search3", {"query": "Sigur", "songCount": "1.5"}, name="search3/count not an integer"),
    subsonic("search3", {"query": "Sigur", "songOffset": 500}, name="search3/offset past the library"),
    Case(path="/rest/search3.view", method="POST", auth=None, name="search3/count too large as a number",
         query={"v": "1.16.1", "c": "parity", "f": "json", "apiKey": "{{subsonic.admin}}"},
         json={"query": "Sigur", "songCount": 501}, ignore_headers=RUST_FRAMEWORK_HEADERS),

    # ----------------------------------------------------------------------------------- starred
    *formats("getStarred", fs=("json", None, "jsonp")),
    *formats("getStarred2", fs=("json", None, "jsonp")),
    subsonic("getStarred2", user="alice", name="getStarred2/as alice"),

    # ------------------------------------------------------------------------------------ lyrics
    *formats("getLyricsBySongId", {"id": "{{song.sigur}}"}),
    subsonic("getLyricsBySongId", {"id": "{{song.motor}}"}, name="getLyricsBySongId/no lyrics"),
    subsonic("getLyricsBySongId", {"id": "does-not-exist"}, name="getLyricsBySongId/unknown id"),
    subsonic("getLyricsBySongId", {"id": "{{song.sigur}}"}, f="jsonp", name="getLyricsBySongId/jsonp"),
    *formats("getLyrics", {"artist": "Sigur Rós", "title": "Svefn-g-englar"}),
    subsonic("getLyrics", {"artist": "Motörhead", "title": "Ace of Spades"}, name="getLyrics/no lyrics"),
    subsonic("getLyrics", {"artist": "Nobody", "title": "Nothing"}, name="getLyrics/unknown song"),
    subsonic("getLyrics", name="getLyrics/no parameters"),
    subsonic("getLyrics", {"artist": "Sigur Rós", "title": "Svefn-g-englar"}, f="jsonp", name="getLyrics/jsonp"),

    # ------------- metadata: koel calls MusicBrainz by default, so these run with it off and get empty info
    *(c for ep in ("getArtistInfo", "getArtistInfo2")
      for c in formats(ep, {"id": "{{artist.sigur}}"}, env=OFFLINE)),
    *(subsonic(ep, {"id": "does-not-exist"}, env=OFFLINE, name=f"{ep}/unknown id")
      for ep in ("getArtistInfo", "getArtistInfo2")),
    *(subsonic(ep, {"id": "{{artist.sigur}}"}, f="jsonp", env=OFFLINE, name=f"{ep}/jsonp")
      for ep in ("getArtistInfo", "getArtistInfo2")),
    *(c for ep in ("getAlbumInfo", "getAlbumInfo2")
      for c in formats(ep, {"id": "{{album.sigur}}"}, env=OFFLINE)),
    *(subsonic(ep, {"id": "does-not-exist"}, env=OFFLINE, name=f"{ep}/unknown id")
      for ep in ("getAlbumInfo", "getAlbumInfo2")),
    *(subsonic(ep, {"id": "{{album.sigur}}"}, f="jsonp", env=OFFLINE, name=f"{ep}/jsonp")
      for ep in ("getAlbumInfo", "getAlbumInfo2")),

    # ---------------------------------------------------------------------------------- playlists
    *formats("getPlaylists"),
    subsonic("getPlaylists", user="alice", name="getPlaylists/as alice"),
    *formats("getPlaylist", {"id": "{{playlist.regular}}"}),
    subsonic("getPlaylist", {"id": "{{playlist.smart}}"}, name="getPlaylist/smart"),
    subsonic("getPlaylist", {"id": "{{playlist.alice_shared}}"}, name="getPlaylist/collaborator"),
    subsonic("getPlaylist", {"id": "{{playlist.regular}}"}, user="bob", name="getPlaylist/of another user"),
    subsonic("getPlaylist", {"id": "does-not-exist"}, name="getPlaylist/unknown id"),
    write("createPlaylist", {"name": "Parity New", "songId": ["{{song.sigur}}", "{{song.motor}}"]}, PLAYLIST_ROWS,
          "new", ignore=NEW_PLAYLIST),
    write("createPlaylist", {"playlistId": "{{playlist.regular}}", "songId": "{{song.bob_public}}"}, PLAYLIST_ROWS,
          "replace songs"),
    write("createPlaylist", {"name": "Parity Private", "songId": "{{song.bob_private}}"}, PLAYLIST_ROWS,
          "inaccessible song", user="alice", ignore=NEW_PLAYLIST),
    write("createPlaylist", {}, PLAYLIST_ROWS, "missing name"),
    write("updatePlaylist", {"playlistId": "{{playlist.regular}}", "name": "Renamed", "comment": "New comment"},
          PLAYLIST_ROWS, "rename"),
    write("updatePlaylist", {"playlistId": "{{playlist.regular}}", "songIdToAdd": ["{{song.noyear}}"],
                             "songIndexToRemove": [0, 2]}, PLAYLIST_ROWS, "add and remove songs"),
    write("updatePlaylist", {"playlistId": "{{playlist.smart}}", "songIdToAdd": "{{song.sigur}}"}, PLAYLIST_ROWS,
          "smart playlist"),
    write("updatePlaylist", {"playlistId": "{{playlist.alice_shared}}", "name": "Not mine"}, PLAYLIST_ROWS,
          "rename as collaborator"),
    write("updatePlaylist", {"playlistId": "{{playlist.alice_shared}}", "songIdToAdd": "{{song.sigur}}"},
          PLAYLIST_ROWS, "add as collaborator"),
    write("updatePlaylist", {"playlistId": "{{playlist.regular}}", "name": "x"}, PLAYLIST_ROWS, "of another user",
          user="bob"),
    write("deletePlaylist", {"id": "{{playlist.regular}}"}, PLAYLIST_ROWS, "own"),
    write("deletePlaylist", {"id": "{{playlist.alice_shared}}"}, PLAYLIST_ROWS, "as collaborator"),
    write("deletePlaylist", {"id": "does-not-exist"}, PLAYLIST_ROWS, "unknown id"),

    # ------------------------------------------------------------------------ stars, ratings, plays
    write("star", {"id": "{{song.motor}}"}, {"favorites": ["id"]}, "song"),
    write("star", {"albumId": "{{album.motor}}", "artistId": ["{{artist.sakamoto}}", "{{artist.motor}}"]},
          {"favorites": ["id"]}, "album and artists"),
    write("star", {"id": "{{song.bob_private}}"}, {"favorites": ["id"]}, "private song of another user",
          user="alice"),
    write("star", {"id": "does-not-exist"}, {"favorites": ["id"]}, "unknown id"),
    write("unstar", {"id": "{{song.sigur}}", "albumId": "{{album.sigur}}"}, {"favorites": []}, "song and album"),
    write("unstar", {"id": "{{song.motor}}"}, {"favorites": []}, "not starred"),
    write("setRating", {"id": "{{song.motor}}", "rating": 4}, {"ratings": ["id"]}, "song"),
    write("setRating", {"id": "{{album.sigur}}", "rating": 2}, {"ratings": ["id"]}, "album"),
    write("setRating", {"id": "{{artist.sakamoto}}", "rating": 5}, {"ratings": ["id"]}, "artist"),
    write("setRating", {"id": "{{song.sigur}}", "rating": 0}, {"ratings": ["id"]}, "remove"),
    write("setRating", {"id": "{{song.sigur}}", "rating": 6}, {"ratings": ["id"]}, "out of range"),
    write("setRating", {"id": "does-not-exist", "rating": 3}, {"ratings": ["id"]}, "unknown id"),

    # star's odd inputs: an empty call and id, the raw values of repeated keys (an empty one is
    # kept and ignored), a bracket item turned to null (code 10), and a nested array whose
    # values are the items.
    write("star", {}, {}, "empty call"),
    write("star", {"id": ""}, {}, "empty id"),
    write("star", {"id": ["{{song.motor}}", ""]}, {"favorites": ["id"]}, "repeated id with an empty one"),
    write("star", {"id[]": ["{{song.sigur}}", ""]}, {}, "bracket item null"),
    write("star", {"id[a]": "{{song.motor}}"}, {"favorites": ["id"]}, "nested id"),
    post_json("star", {"id": {"a": "{{song.motor}}"}}, {"favorites": ["id"]}, "object id"),
    post_json("star", {"id": 123}, {}, "number id"),
    post_json("star", {"id": ["{{song.sigur}}", None]}, {}, "null item"),
    post_json("star", {"id": True}, {}, "boolean id"),

    # setRating's rating, as the form request's `numeric->integer->between(0,5)` sees each form:
    # `+4` passes, `04`, `5.0` and `1e2` don't (Laravel's integer is FILTER_VALIDATE_INT), a
    # whole JSON float passes, a fractional one, a boolean and a list don't.
    write("setRating", {"id": "{{song.motor}}", "rating": "4"}, {"ratings": ["id"]}, "text rating"),
    write("setRating", {"id": "{{song.motor}}", "rating": "+4"}, {"ratings": ["id"]}, "plus rating"),
    write("setRating", {"id": "{{song.motor}}", "rating": "04"}, {}, "leading zero rating"),
    write("setRating", {"id": "{{song.motor}}", "rating": "5.0"}, {}, "decimal rating"),
    write("setRating", {"id": "{{song.motor}}", "rating": "1e2"}, {}, "exponent rating"),
    write("setRating", {"id": "{{song.motor}}", "rating": -1}, {}, "negative rating"),
    post_json("setRating", {"id": "{{song.motor}}", "rating": 4.0}, {"ratings": ["id"]}, "whole float rating"),
    post_json("setRating", {"id": "{{song.motor}}", "rating": 4.5}, {}, "fractional rating"),
    post_json("setRating", {"id": "{{song.motor}}", "rating": True}, {}, "boolean rating"),
    post_json("setRating", {"id": "{{song.motor}}", "rating": [4]}, {}, "list rating"),
    write("setRating", {"id": "{{song.motor}}"}, {}, "missing rating"),
    write("setRating", {"rating": 4}, {}, "missing id"),
    write("scrobble", {"id": ["{{song.sigur}}", "{{song.bob_public}}"]}, SCROBBLE_ROWS,
          "submission"),
    write("scrobble", {"id": "{{song.motor}}", "submission": "false"}, SCROBBLE_ROWS,
          "now playing"),
    write("scrobble", {"id": "{{song.motor}}", "time": 1764547200000}, SCROBBLE_ROWS,
          "with time"),
    write("scrobble", {}, {"interactions": []}, "missing id"),
    *[write("scrobble", {"id": "{{song.motor}}"}, SCROBBLE_ROWS, f"submission {f or 'xml'}", f=f)
      for f in (None, "jsonp")],
    *[subsonic("scrobble", {}, f=f, name=f"scrobble/missing id/{f or 'xml'}") for f in (None, "jsonp")],
    subsonic("scrobble", {"id": ""}, name="scrobble/empty id"),
    subsonic("scrobble", {"id": "   "}, name="scrobble/blank id"),
    subsonic("scrobble", {"id": "does-not-exist"}, name="scrobble/unknown id"),
    # In Community PHP still fetches another user's private song (`Song::query(user:)` doesn't hide
    # it) and counts its play; in Plus it is left out of `getMany`, so nothing is written. No error
    # either way, and `last_played_at` is now, so it is masked.
    write("scrobble", {"id": "{{song.bob_private}}"}, SCROBBLE_ROWS,
          "private song of another user", user="alice"),
    write("scrobble", {"id": ["{{song.bob_private}}", "{{song.sigur}}"]}, SCROBBLE_ROWS,
          "invisible among visible", user="alice"),
    write("scrobble", {"id": "{{song.motor}}"}, SCROBBLE_ROWS, "as token auth", via="token"),
    write("scrobble", {"id": "{{song.motor}}"}, SCROBBLE_ROWS, "as password auth", via="password"),
    write("scrobble", {"id": "{{song.motor}}"}, SCROBBLE_ROWS, "post form", method="POST",
          form={"id": "{{song.motor}}"}),
    # A JSON body: numbers and booleans fail `id.*` string into code 10, an object's values are the
    # ids, and every `submission` but true is false, so no play count.
    subsonic("scrobble", method="POST", json={"id": 5}, name="scrobble/post json number id",
             write=True, rows={"interactions": []}),
    subsonic("scrobble", method="POST", json={"id": True}, name="scrobble/post json true id",
             write=True, rows={"interactions": []}),
    subsonic("scrobble", method="POST", json={"id": ["{{song.motor}}", None]},
             name="scrobble/post json list with null", write=True, rows={"interactions": []}),
    subsonic("scrobble", method="POST", json={"id": {"a": "{{song.motor}}"}}, name="scrobble/post json object id",
             write=True, rows=SCROBBLE_ROWS),
    write("scrobble", {"id": "{{song.motor}}", "submission": "banana"}, {"interactions": []},
          "submission banana"),
    write("scrobble", {"id": "{{song.motor}}", "submission": "0"}, {"interactions": []},
          "submission 0"),
    subsonic("scrobble", method="POST", json={"id": "{{song.motor}}", "submission": False},
             name="scrobble/post json submission false", write=True, rows={"interactions": []}),
    # `time`: falsy (0) is now, negative and padded pass, a float or exponent fails into code 10.
    write("scrobble", {"id": "{{song.motor}}", "time": 0}, SCROBBLE_ROWS, "time 0"),
    write("scrobble", {"id": "{{song.motor}}", "time": -123}, SCROBBLE_ROWS, "negative time"),
    write("scrobble", {"id": "{{song.motor}}", "time": " 123 "}, SCROBBLE_ROWS, "padded time"),
    write("scrobble", {"id": "{{song.motor}}", "time": "+123"}, SCROBBLE_ROWS, "plus time"),
    subsonic("scrobble", {"id": "{{song.motor}}", "time": "1e5"}, name="scrobble/exponent time",
             write=True, rows={"interactions": []}),
    subsonic("scrobble", method="POST", json={"id": "{{song.motor}}", "time": 1.5},
             name="scrobble/post json float time", write=True, rows={"interactions": []}),

    # ----------------------------------------------------------------------------------- play queue
    *formats("getPlayQueue"),
    subsonic("getPlayQueue", f="jsonp", name="getPlayQueue/jsonp"),
    subsonic("getPlayQueue", user="alice", name="getPlayQueue/empty"),
    subsonic("getPlayQueue", user="gina", name="getPlayQueue/guest"),
    # `current` falls back to the first entry; `changedBy` to koel, also for a blank name.
    subsonic("getPlayQueue", name="getPlayQueue/current falls back", write=True,
             sql=["UPDATE queue_states SET current_song_id = NULL"]),
    subsonic("getPlayQueue", name="getPlayQueue/blank changedBy", write=True,
             sql=["UPDATE queue_states SET changed_by = ''"]),
    subsonic("getPlayQueue", name="getPlayQueue/no position", write=True,
             sql=["UPDATE queue_states SET playback_position = 0"]),
    subsonic("getPlayQueue", f=None, name="getPlayQueue/first entry xml", write=True,
             sql=["UPDATE queue_states SET current_song_id = NULL"]),
    write("savePlayQueue", {"id": ["{{song.sakamoto}}", "{{song.sigur}}"], "current": "{{song.sigur}}",
                            "position": 12345}, {"queue_states": ["id"]}, "save"),
    write("savePlayQueue", {}, {"queue_states": ["id"]}, "clear"),
    write("savePlayQueue", {"id": "{{song.motor}}", "position": -1}, {"queue_states": ["id"]},
          "negative position"),
    *[write("savePlayQueue", {"id": "{{song.motor}}"}, {"queue_states": ["id"]}, f"save {f or 'xml'}", f=f)
      for f in (None, "jsonp")],
    *[subsonic("savePlayQueue", {"position": -1}, f=f, name=f"savePlayQueue/error {f or 'xml'}")
      for f in (None, "jsonp")],
    write("savePlayQueue", {"id": "{{song.motor}}"}, {"queue_states": ["id"]}, "post form",
          method="POST", form={"id": "{{song.motor}}"}),
    # A JSON body: a number clears the queue (asStringList), an object is stored as it came, and
    # texts pass where the query's strings would.
    write("savePlayQueue", {"id": 5}, {"queue_states": ["id"]}, "post json number id",
          method="POST", json={"id": 5}),
    write("savePlayQueue", {"id": {"a": "{{song.sigur}}"}}, {"queue_states": ["id"]}, "json object id",
          method="POST", json={"id": {"a": "{{song.sigur}}"}}),
    write("savePlayQueue", {"id": {}}, {"queue_states": ["id"]}, "json empty object id",
          method="POST", json={"id": {}}),
    write("savePlayQueue", {"id": "{{song.motor}}", "position": 7500}, {"queue_states": ["id"]},
          "json position ms", method="POST", json={"id": "{{song.motor}}", "position": 7500}),
    subsonic("savePlayQueue", {"id": "{{song.motor}}", "c": 5}, name="savePlayQueue/number client",
             write=True, rows={"queue_states": ["id"]}),
    subsonic("savePlayQueue", {"id": "{{song.motor}}", "current": 5}, name="savePlayQueue/number current",
             write=True, rows={"queue_states": ["id"]}),
    # `position` is read as PHP reads it: `(int) (.. ?? 0)`, `min:0` on the text before that.
    write("savePlayQueue", {"id": "{{song.motor}}", "position": " 123 "}, {"queue_states": ["id"]},
          "padded position"),
    # A huge `position` is PHP's PDO integer overflow on both MariaDB and PostgreSQL, so APP_DEBUG=false
    # makes the 500 the non-debug error page (its debug pages never match byte for byte).
    write("savePlayQueue", {"id": "{{song.motor}}", "position": 4294967296000}, {"queue_states": ["id"]},
          "huge position", env=NO_DEBUG),
    write("savePlayQueue", {"id": "{{song.motor}}", "position": "1.5"}, {"queue_states": ["id"]},
          "fractional position"),
    write("savePlayQueue", {"id": "{{song.motor}}", "position": "abc"}, {"queue_states": ["id"]},
          "text position"),
    # `c` counts characters, not columns: 256 ASCII fail, 128 wide characters pass, blanks trim.
    write("savePlayQueue", {"id": "{{song.motor}}", "c": "x" * 256}, {"queue_states": ["id"]},
          "long client"),
    write("savePlayQueue", {"id": "{{song.motor}}", "c": "宽" * 128}, {"queue_states": ["id"]},
          "wide client"),
    write("savePlayQueue", {"id": "{{song.motor}}", "c": " Feishin "}, {"queue_states": ["id"]},
          "padded client"),
    write("savePlayQueue", {"id": "{{song.motor}}", "c": ""}, {"queue_states": ["id"]},
          "empty client"),
    # A current song the user can't see, or "0", is no current song, not an error.
    write("savePlayQueue", {"id": "{{song.motor}}", "current": "does-not-exist"},
          {"queue_states": ["id"]}, "unknown current"),
    write("savePlayQueue", {"id": "{{song.motor}}", "current": "0"}, {"queue_states": ["id"]},
          "current 0"),
    write("savePlayQueue", {"id": "{{song.motor}}", "current": "{{song.bob_private}}"},
          {"queue_states": ["id"]}, "private current", user="alice"),

    # ------------------------------------------------------------------------ streaming and downloads
    binary("stream", {"id": "{{song.file.full}}"}, "whole file"),
    *[binary("stream", {"id": "{{song.file.full}}"}, f"{via} auth", via=via) for via in ("token", "password")],
    binary("stream", {"id": "{{song.file.full}}"}, "post", method="POST"),
    binary("stream", {"id": "{{song.file.full}}"}, "head", method="HEAD"),
    binary("stream", {"id": "{{song.file.full}}"}, "range", headers={"Range": "bytes=0-1"}),
    binary("stream", {"id": "{{song.file.full}}"}, "open range", headers={"Range": "bytes=100-"}),
    binary("stream", {"id": "{{song.file.full}}"}, "suffix range", headers={"Range": "bytes=-100"}),
    binary("stream", {"id": "{{song.file.full}}"}, "unsatisfiable range", headers={"Range": "bytes=99999999-"}),
    binary("stream", {"id": "{{song.file.full}}"}, "bounded unsatisfiable range",
           headers={"Range": "bytes=99999999-99999999"}),
    binary("stream", {"id": "{{song.file.full}}", "format": "raw", "maxBitRate": 64}, "raw format"),
    binary("stream", {"id": "{{song.file.full}}", "maxBitRate": 0}, "max bit rate 0"),
    binary("stream", {"id": "{{song.file.full}}", "maxBitRate": " 0 ", "timeOffset": "1.5"}, "padded numbers"),
    binary("stream", {"id": "{{song.file.full-vorbis-comments}}"}, "flac"),
    binary("stream", {"id": "{{song.file.full-vorbis-comments}}", "format": "raw"}, "flac raw"),
    subsonic("stream", {"id": "{{song.file.full}}", "maxBitRate": 64}, f=None, compare="probe", write=True,
             name="stream/transcode"),
    subsonic("stream", {"id": "{{song.file.full}}", "maxBitRate": 64, "timeOffset": 1}, f=None, compare="probe",
             write=True, name="stream/transcode with offset"),
    subsonic("stream", {"id": "{{song.file.full}}", "maxBitRate": "1e2", "format": "mp3"}, f=None,
             name="stream/exponent bit rate"),
    subsonic("stream", {"id": "{{song.file.full-vorbis-comments}}", "maxBitRate": 96, "format": "mp3"}, f=None,
             compare="probe", write=True, name="stream/transcode flac"),
    binary("stream", {"id": "{{episode.1}}"}, "episode"),
    binary("stream", {"id": "{{song.bob_private}}"}, "private song of another user", user="alice"),
    binary("stream", {"id": "{{song.carol}}"}, "song of another organization", user="alice"),
    binary("stream", {"id": "{{song.bob_private}}"}, "private song of another user with Plus", user="alice",
           plus=True),
    # A song on S3 redirects to its presigned URL (Plus; nothing is fetched), one on SFTP streams a local copy.
    binary("stream", {"id": "{{song.file.full}}"}, "S3 song", plus=True, sql=ON_S3, env=S3_ENV, location="path",
           scrub=[r"\?X-Amz-[^'\"<\s]*&amp;[^'\"<\s]*"], check=same_query_names),
    binary("stream", {"id": "{{song.file.full}}"}, "S3 song in Community", plus=False, sql=ON_S3,
           env={**S3_ENV, "APP_DEBUG": "false"}, compare="status"),
    binary("stream", {"id": "{{song.file.full}}"}, "SFTP song", plus=True, env=SFTP_ENV,
           sql=[f"UPDATE songs SET storage = 'sftp', path = 'sftp://{SFTP_PLAIN}' WHERE id = '{{{{song.file.full}}}}'"],
           **OWN_COPY),
    binary("download", {"id": "{{song.file.full}}"}, "song"),
    *[binary("download", {"id": "{{song.file.full}}"}, f"{via} auth", via=via) for via in ("token", "password")],
    binary("download", {"id": "{{song.file.full}}"}, "post", method="POST"),
    binary("download", {"id": "{{song.file.full}}"}, "range", headers={"Range": "bytes=0-1"}),
    binary("download", {"id": "{{song.file.full}}"}, "unsatisfiable range", headers={"Range": "bytes=99999999-99999999"}),
    binary("download", {"id": "{{episode.1}}"}, "episode"),
    # PHP answers 500 with its debug page here (the seeded song has no file); compare only the status.
    binary("download", {"id": "{{song.bob_private}}"}, "private song of another user", user="alice",
           compare="status"),
    binary("download", {"id": "{{song.bob_private}}"}, "private song of another user with Plus", user="alice",
           plus=True),
    binary("download", {"id": "{{song.file.full}}"}, "S3 song", plus=True, sql=ON_S3, env=S3_ENV, location="path",
           scrub=[r"\?X-Amz-[^'\"<\s]*&amp;[^'\"<\s]*"], check=same_query_names),
    # Community refuses the storage: no downloadable, so code 70.
    binary("download", {"id": "{{song.file.full}}"}, "S3 song in Community", plus=False, sql=ON_S3, env=S3_ENV),
    binary("download", {"id": "{{song.file.full}}"}, "SFTP song", plus=True, env=SFTP_ENV,
           sql=[f"UPDATE songs SET storage = 'sftp', path = 'sftp://{SFTP_PLAIN}' WHERE id = '{{{{song.file.full}}}}'"],
           **OWN_COPY),
    # Errors, in each format: unknown and missing ids, StreamRequest's rules (any failure is code 10), downloads
    # turned off (checked after validation, before the lookup).
    *[subsonic(endpoint, params, f=f, name=f"{endpoint}/{name}/{f or 'xml'}", **kwargs)
      for endpoint, name, params, kwargs in [
          ("stream", "unknown id", {"id": "does-not-exist"}, {}),
          ("stream", "missing id", {}, {}),
          ("stream", "empty id", {"id": ""}, {}),
          ("stream", "id list", {"id[]": "{{song.file.full}}"}, {}),
          ("stream", "negative max bit rate", {"id": "{{song.file.full}}", "maxBitRate": -1}, {}),
          ("stream", "fractional max bit rate", {"id": "{{song.file.full}}", "maxBitRate": "64.5"}, {}),
          ("stream", "text max bit rate", {"id": "{{song.file.full}}", "maxBitRate": "high"}, {}),
          ("stream", "empty max bit rate", {"id": "{{song.file.full}}", "maxBitRate": ""}, {}),
          ("stream", "leading zero max bit rate", {"id": "{{song.file.full}}", "maxBitRate": "064"}, {}),
          ("stream", "negative time offset", {"id": "{{song.file.full}}", "timeOffset": "-0.5"}, {}),
          ("stream", "text time offset", {"id": "{{song.file.full}}", "timeOffset": "soon"}, {}),
          ("stream", "empty format", {"id": "{{song.file.full}}", "format": ""}, {}),
          ("stream", "format list", {"id": "{{song.file.full}}", "format[]": "raw"}, {}),
          ("stream", "private song of another user with Plus", {"id": "{{song.bob_private}}"},
           {"user": "alice", "plus": True}),
          ("download", "unknown id", {"id": "does-not-exist"}, {}),
          ("download", "missing id", {}, {}),
          ("download", "downloads disabled", {"id": "{{song.file.full}}"}, {"env": {"ALLOW_DOWNLOAD": "false"}}),
          ("download", "downloads disabled unknown id", {"id": "does-not-exist"},
           {"env": {"ALLOW_DOWNLOAD": "false"}}),
          ("download", "downloads disabled missing id", {}, {"env": {"ALLOW_DOWNLOAD": "false"}}),
          ("getCoverArt", "unknown id", {"id": "does-not-exist"}, {}),
          ("getCoverArt", "missing id", {}, {}),
          ("getCoverArt", "id list", {"id": ["{{album.scanned_cover}}", "{{album.compilation}}"]}, {}),
          ("getCoverArt", "playlist of another user", {"id": "{{playlist.regular}}"}, {"user": "bob"}),
          ("getCoverArt", "song id", {"id": "{{song.sigur}}"}, {}),
          ("getCoverArt", "album of another organization with Plus", {"id": "{{album.carol}}"},
           {"user": "alice", "plus": True}),
      ] for f in ("json", None, "jsonp")],
    binary("download", {"id": "{{song.file.full}}"}, "downloads disabled", env={"ALLOW_DOWNLOAD": "false"}),

    # ---------------------------------------------------- cover art, including the missing art clients ask for
    binary("getCoverArt", {"id": "{{album.scanned_cover}}"}, "album"),
    *[binary("getCoverArt", {"id": "{{album.scanned_cover}}"}, f"album/{via} auth", via=via)
      for via in ("token", "password")],
    binary("getCoverArt", {"id": "{{album.scanned_cover}}"}, "album post", method="POST"),
    binary("getCoverArt", {"id": "{{album.scanned_cover}}"}, "album head", method="HEAD"),
    binary("getCoverArt", {"id": "{{album.scanned_cover}}", "size": 300}, "album with size"),
    binary("getCoverArt", {"id": "{{album.scanned_cover}}"}, "album not modified",
           headers={"If-None-Match": '"{{cover.scanned}}"'}),
    binary("getCoverArt", {"id": "{{album.scanned_cover}}"}, "album not modified weak",
           headers={"If-None-Match": 'W/"{{cover.scanned}}"'}),
    binary("getCoverArt", {"id": "{{album.scanned_cover}}"}, "album not modified in a list",
           headers={"If-None-Match": '"old" , "{{cover.scanned}}"'}),
    binary("getCoverArt", {"id": "{{album.scanned_cover}}"}, "album not modified any", headers={"If-None-Match": "*"}),
    binary("getCoverArt", {"id": "{{album.scanned_cover}}"}, "album not modified head", method="HEAD",
           headers={"If-None-Match": '"{{cover.scanned}}"'}),
    # isNotModified answers only GET and HEAD.
    binary("getCoverArt", {"id": "{{album.scanned_cover}}"}, "album post with etag", method="POST",
           headers={"If-None-Match": '"{{cover.scanned}}"'}),
    binary("getCoverArt", {"id": "{{album.scanned_cover}}"}, "album unquoted etag",
           headers={"If-None-Match": "{{cover.scanned}}"}),
    binary("getCoverArt", {"id": "{{album.scanned_cover}}"}, "album stale etag", headers={"If-None-Match": '"old"'}),
    binary("getCoverArt", {"id": "{{album.scanned_cover}}"}, "album with Plus", plus=True),
    binary("getCoverArt", {"id": "{{album.bob_private}}"}, "album of another user", user="alice", **OWN_COPY),
    binary("getCoverArt", {"id": "{{album.bob_private}}"}, "album of another user with Plus", user="alice", plus=True,
           **OWN_COPY),
    binary("getCoverArt", {"id": "{{album.compilation}}"}, "compilation", **OWN_COPY),
    binary("getCoverArt", {"id": "{{album.compilation}}"}, "default cover range", headers={"Range": "bytes=0-1"},
           **OWN_COPY),
    binary("getCoverArt", {"id": "{{album.compilation}}"}, "default cover unsatisfiable range",
           headers={"Range": "bytes=99999999-99999999"}, **OWN_COPY),
    binary("getCoverArt", {"id": "{{album.no_cover}}"}, "album without cover", **OWN_COPY),
    binary("getCoverArt", {"id": "{{album.sigur}}"}, "album cover file missing", **OWN_COPY),
    binary("getCoverArt", {"id": "{{artist.sigur}}"}, "artist image file missing", **OWN_COPY),
    binary("getCoverArt", {"id": "{{artist.unknown}}"}, "artist with album cover"),
    binary("getCoverArt", {"id": "{{artist.unknown}}"}, "artist with album cover as alice", user="alice"),
    binary("getCoverArt", {"id": "{{artist.motor}}"}, "artist with two albums", **OWN_COPY),
    binary("getCoverArt", {"id": "{{podcast.subscribed}}"}, "podcast"),
    binary("getCoverArt", {"id": "{{podcast.unsubscribed}}"}, "unsubscribed podcast"),
    binary("getCoverArt", {"id": "{{podcast.subscribed}}"}, "podcast without image",
           sql=["UPDATE podcasts SET image = '' WHERE id = '{{podcast.subscribed}}'"], **OWN_COPY),
    binary("getCoverArt", {"id": "{{playlist.regular}}"}, "playlist"),
    binary("getCoverArt", {"id": "{{playlist.alice_shared}}"}, "collaborative playlist as collaborator", user="bob"),
    binary("getCoverArt", {"id": "{{playlist.smart}}"}, "playlist without cover", **OWN_COPY),
    binary("getCoverArt", {"id": "al-{{album.compilation}}"}, "prefixed id"),
    binary("getCoverArt", {"id": "does-not-exist", "size": 300}, "unknown id"),
    subsonic("getCoverArt", {"id": "does-not-exist"}, name="getCoverArt/unknown id json"),
    binary("getCoverArt", {}, "missing id"),

    # ---------------------------------------------------------------------------------- podcasts (#26)
    *formats("getPodcasts", fs=("json", None, "jsonp")),
    subsonic("getPodcasts", {"includeEpisodes": "false"}, name="getPodcasts/without episodes"),
    subsonic("getPodcasts", {"includeEpisodes": "false"}, f=None, name="getPodcasts/without episodes xml"),
    *[subsonic("getPodcasts", {"includeEpisodes": value}, name=f"getPodcasts/includeEpisodes {label}")
      for label, value in [("0", "0"), ("no", "no"), ("YES", "YES"), ("on", " on "), ("empty", ""), ("list", ["1", "1"]),
                           ("other text", "maybe")]],
    subsonic("getPodcasts", {"id": "{{podcast.subscribed}}"}, name="getPodcasts/by id"),
    subsonic("getPodcasts", {"id": "{{podcast.subscribed}}"}, f=None, name="getPodcasts/by id xml"),
    subsonic("getPodcasts", {"id": "{{podcast.unsubscribed}}"}, name="getPodcasts/unsubscribed id"),
    subsonic("getPodcasts", {"id": "does-not-exist"}, name="getPodcasts/unknown id"),
    subsonic("getPodcasts", {"id": "0"}, name="getPodcasts/id 0"),
    subsonic("getPodcasts", {"id": ""}, name="getPodcasts/empty id"),
    *[subsonic("getPodcasts", {"id": ["{{podcast.subscribed}}", "{{podcast.unsubscribed}}"]}, f=f,
               name=f"getPodcasts/id list/{f or 'xml'}") for f in ("json", None, "jsonp")],
    subsonic("getPodcasts", {"id[a]": "x"}, name="getPodcasts/nested id"),
    subsonic("getPodcasts", user="alice", name="getPodcasts/as alice"),
    subsonic("getPodcasts", user="carol", name="getPodcasts/as another organization"),
    # Episode fields from the row: a pub date in its own offset, sizes, a type, a suffix from a URL with a query,
    # an untitled episode (its file name), a rounded length; then metadata the cast can't read, and a channel
    # without a description or image.
    *[subsonic("getPodcasts", f=f, name=f"getPodcasts/episode fields/{f or 'xml'}", write=True, sql=EPISODE_FIELDS)
      for f in ("json", None, "jsonp")],
    subsonic("getNewestPodcasts", name="getNewestPodcasts/episode fields", write=True, sql=EPISODE_FIELDS),
    subsonic("getPodcasts", name="getPodcasts/unreadable episode metadata", write=True,
             sql=["UPDATE songs SET episode_metadata = '{\"pub_date\": \"yesterday\", \"description\": \"x\"}' "
                  "WHERE id = '{{episode.1}}'",
                  "UPDATE songs SET episode_metadata = 'not json' WHERE id = '{{episode.2}}'"]),
    *formats("getNewestPodcasts", {"count": 1}, fs=("json", None, "jsonp")),
    subsonic("getNewestPodcasts", name="getNewestPodcasts/default count"),
    *[subsonic("getNewestPodcasts", {"count": value}, name=f"getNewestPodcasts/count {label}")
      for label, value in [("zero", 0), ("empty", ""), ("negative", "-1"), ("text", "abc"), ("float", "1.9"),
                           ("exponent", "1e1"), ("leading digits", "1abc"), ("huge", "99999999999999999999"),
                           ("list", ["5", "0"])]],
    subsonic("getNewestPodcasts", {"count[a]": "0"}, name="getNewestPodcasts/count nested"),
    *[subsonic("getNewestPodcasts", {"count": 0}, f=f, name=f"getNewestPodcasts/count zero/{f or 'xml'}")
      for f in (None, "jsonp")],
    subsonic("getNewestPodcasts", user="alice", name="getNewestPodcasts/as alice"),
    dataclasses.replace(subsonic("getNewestPodcasts", name="getNewestPodcasts/json body"), method="POST",
                        json={"count": True}, write=False),
    dataclasses.replace(subsonic("getNewestPodcasts", name="getNewestPodcasts/json body empty object"), method="POST",
                        json={"count": {}}, write=False),
    dataclasses.replace(subsonic("getPodcasts", name="getPodcasts/json body"), method="POST",
                        json={"includeEpisodes": False}, write=False),
    write("refreshPodcasts", {}, {"podcasts": ["last_synced_at"], "songs": ["id", "mtime"]}, "syncs feeds"),
    write("refreshPodcasts", {}, {"podcasts": ["last_synced_at"], "songs": ["id", "mtime"]}, "syncs feeds xml", f=None),
    # A feed that fails is logged and skipped; the next podcast still refreshes.
    write("refreshPodcasts", {}, {"podcasts": ["last_synced_at"], "songs": ["id", "mtime"]}, "one feed fails",
          sql=[f"UPDATE podcasts SET url = '{FEEDS}/missing.xml' WHERE id = '{{{{podcast.subscribed}}}}'",
               SUBSCRIBE_ADMIN_TO_UNSUBSCRIBED]),
    write("refreshPodcasts", {}, {"podcasts": ["last_synced_at"]}, "as alice", user="alice"),
    write("createPodcastChannel", {"url": f"{FEEDS}/podcast.xml"}, NEW_CHANNEL_ROWS, "new feed"),
    write("createPodcastChannel", {"url": f"{FEEDS}/podcast.xml"}, NEW_CHANNEL_ROWS, "new feed xml", f=None),
    write("createPodcastChannel", {"url": f"{FEEDS}/other.xml"}, NEW_CHANNEL_ROWS, "existing podcast"),
    write("createPodcastChannel", {"url": f"{FEEDS}/parity.xml"}, NEW_CHANNEL_ROWS, "already subscribed",
          env=NO_DEBUG),
    write("createPodcastChannel", {"url": f"{FEEDS}/missing.xml"}, NEW_CHANNEL_ROWS, "missing feed", env=NO_DEBUG),
    write("createPodcastChannel", {"url": "http://127.0.0.1:8401/new.xml"}, {"podcasts": ["id"]}, "private address"),
    *[write("createPodcastChannel", params, {"podcasts": ["id"]}, name, f=f)
      for name, params, f in [
          ("invalid url", {"url": "not a url"}, "json"),
          ("invalid url xml", {"url": "not a url"}, None),
          ("invalid url jsonp", {"url": "not a url"}, "jsonp"),
          ("missing url", {}, "json"),
          ("empty url", {"url": ""}, "json"),
          ("ftp url", {"url": "ftp://example.com/feed.xml"}, "json"),
          ("url with a space", {"url": f"{FEEDS}/pod cast.xml"}, "json"),
          ("url list", {"url": [f"{FEEDS}/podcast.xml", f"{FEEDS}/other.xml"]}, "json"),
      ]],
    # Unsubscribing the last subscriber deletes the podcast on both sides (the sync queue runs the listener in the
    # request). PHP's DeletePodcastIfNoSubscribers is registered twice (EventServiceProvider and event discovery, see
    # `php artisan event:list`), and its second run can't load the deleted podcast, so PHP answers code 70; Rust runs
    # it once and answers ok.
    *[write("deletePodcastChannel", {"id": "{{podcast.subscribed}}"}, DELETE_CHANNEL_ROWS, name, f=f, env=SYNC_QUEUE,
            known_diff=LAST_SUBSCRIBER, approved=subsonic_ok)
      for name, f in [("subscribed", "json"), ("subscribed xml", None)]],
    write("deletePodcastChannel", {"id": "{{podcast.subscribed}}"}, DELETE_CHANNEL_ROWS, "with another subscriber",
          env=SYNC_QUEUE, sql=[SUBSCRIBE_ALICE]),
    write("deletePodcastChannel", {"id": "{{podcast.subscribed}}"}, DELETE_CHANNEL_ROWS,
          "with another subscriber jsonp", f="jsonp", env=SYNC_QUEUE, sql=[SUBSCRIBE_ALICE]),
    write("deletePodcastChannel", {"id": "{{podcast.unsubscribed}}"}, {"podcast_user": [], "podcasts": ["id"]}, "not subscribed"),
    write("deletePodcastChannel", {"id": "does-not-exist"}, {"podcast_user": [], "podcasts": ["id"]}, "unknown id"),
    write("deletePodcastChannel", {"id": "does-not-exist"}, {"podcast_user": [], "podcasts": ["id"]}, "unknown id xml",
          f=None),
    write("deletePodcastChannel", {}, {"podcast_user": [], "podcasts": ["id"]}, "missing id"),
    write("deletePodcastChannel", {"id": ["{{podcast.subscribed}}", "{{podcast.subscribed}}"]},
          {"podcast_user": [], "podcasts": ["id"]}, "id list"),
    write("deletePodcastChannel", {"id": "{{podcast.subscribed}}"}, {"podcast_user": [], "podcasts": ["id"]},
          "as alice", user="alice"),

    # ------------------------------------------------------------------------------------- radio
    *formats("getInternetRadioStations"),
    subsonic("getInternetRadioStations", user="alice", name="getInternetRadioStations/as alice"),
    write("createInternetRadioStation", {"streamUrl": "http://127.0.0.1:8402/new", "name": "New FM"},
          {"radio_stations": ["id"]}, "private address"),
    write("createInternetRadioStation", {"streamUrl": f"{RADIO}/new", "name": "New FM",
                                         "homepageUrl": RADIO}, {"radio_stations": ["id"]}, "success"),
    write("createInternetRadioStation", {"streamUrl": f"{RADIO}/new", "name": "New FM"},
          {"radio_stations": ["id"]}, "success xml", f=None),
    write("createInternetRadioStation", {"streamUrl": f"{RADIO}/new"}, {"radio_stations": ["id"]},
          "missing name"),
    write("updateInternetRadioStation", {"id": "{{radio.admin_public}}", "streamUrl": "http://127.0.0.1:8402/x",
                                         "name": "Renamed FM"}, {"radio_stations": ["id"]}, "private address"),
    write("updateInternetRadioStation", {"id": "{{radio.admin_public}}", "streamUrl": f"{RADIO}/renamed",
                                         "name": "Renamed FM"}, {"radio_stations": ["id"]}, "success"),
    write("updateInternetRadioStation", {"id": "{{radio.admin_public}}", "streamUrl": f"{RADIO}/renamed",
                                         "name": "Renamed FM"}, {"radio_stations": ["id"]}, "success xml", f=None),
    write("updateInternetRadioStation", {"id": "{{radio.admin_public}}"}, {"radio_stations": ["id"]},
          "missing fields"),
    write("deleteInternetRadioStation", {"id": "{{radio.admin_public}}"}, {"radio_stations": ["id"]}, "own"),
    write("deleteInternetRadioStation", {"id": "{{radio.admin_public}}"}, {"radio_stations": ["id"]},
          "own xml", f=None),
    write("deleteInternetRadioStation", {"id": "{{radio.alice_private}}"}, {"radio_stations": ["id"]},
          "private station of another user"),
    write("deleteInternetRadioStation", {"id": "{{radio.admin_public}}"}, {"radio_stations": ["id"]},
          "as another user", user="bob"),
    write("deleteInternetRadioStation", {"id": "does-not-exist"}, {"radio_stations": ["id"]}, "unknown id"),

    # ----------------------------------------------- radio and podcasts disabled (both apps restart with the env)
    *(subsonic(ep, params, env=RADIO_OFF, name=f"{ep}/radio disabled") for ep, params in [
        ("getInternetRadioStations", {}),
        ("createInternetRadioStation", {"streamUrl": f"{RADIO}/new", "name": "New FM"}),
        ("updateInternetRadioStation", {"id": "{{radio.admin_public}}"}),
        ("deleteInternetRadioStation", {"id": "{{radio.admin_public}}"}),
    ]),
    subsonic("getInternetRadioStations", f=None, env=RADIO_OFF, name="getInternetRadioStations/radio disabled xml"),
    *(subsonic(ep, params, env=PODCASTS_OFF, name=f"{ep}/podcasts disabled") for ep, params in [
        ("getPodcasts", {}),
        ("getNewestPodcasts", {}),
        ("refreshPodcasts", {}),
        ("createPodcastChannel", {"url": f"{FEEDS}/podcast.xml"}),
        ("deletePodcastChannel", {"id": "{{podcast.subscribed}}"}),
    ]),
    subsonic("getPodcasts", f=None, env=PODCASTS_OFF, name="getPodcasts/podcasts disabled xml"),
]
