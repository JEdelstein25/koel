"""Section #3: library browsing, editing and search (#211).

Every library route of the section: song, album, artist and genre lists in every sort column and both
directions, offset and cursor pages (a second page crosses NULL years and tracks), the media browser (Plus
only), the overview and initial data, statistics, the write routes with their rows, and search.

Random picks are compared as sets when the endpoint returns every candidate (limits above the seed's
size), otherwise by shape plus the access rules. Search follows #226: for a fixed list of queries, side B
must return every item of side A whose title or name is the query or holds it as a whole word, in any
order; B's other items must contain a query word and obey the access rules; items on both sides must be
identical.
"""

from __future__ import annotations

import re
import unicodedata
from typing import Any

from parity import RUST_FRAMEWORK_HEADERS, Case, Response

# SongBuilder::SORT_COLUMNS_NORMALIZE_MAP keys, plus `favorite` and a two-column sort.
SONG_SORTS = ["title", "songs.title", "track", "length", "created_at", "year", "artist_name", "album_name",
              "podcast_title", "podcast_author", "genre", "rating", "favorite", "album_name,track"]
ALBUM_SORTS = ["name", "year", "created_at", "artist_name", "length", "rating", "favorite"]
ARTIST_SORTS = ["name", "created_at", "rating", "favorite"]
ORDERS = ["asc", "desc"]
NO_DEBUG = {"APP_DEBUG": "false"}
UNKNOWN = "00000000-0000-0000-0000-000000000000"


# ------------------------------------------------------------------------------------------------ checks

def items_at(res: Response, path: str) -> list[dict[str, Any]]:
    value = res.json()
    for key in [k for k in path.split(".") if k]:
        value = value.get(key) if isinstance(value, dict) else None
    if not isinstance(value, list):
        raise ValueError(f"no list at {path or 'the root'}")
    return value


def access_problems(res: Response, items: list[dict[str, Any]], side: str) -> list[str]:
    """Songs the requesting user must not get: with Plus, others' private songs and other organizations'
    songs; on lists that exclude hidden songs, songs the user hid."""
    m, problems = res.manifest, []
    if m.get("license") != "plus" or not res.auth:
        return problems
    me = m.get(f"user.{res.auth}.public_id")
    other_org = {m["song.carol"]} if res.auth != "carol" else set()
    for item in items:
        if item.get("type") != "songs":
            continue
        if item["id"] in other_org:
            problems.append(f"{side}: song {item['id']} of another organization")
        elif item.get("is_public") is False and item.get("owner_id") != me:
            problems.append(f"{side}: private song {item['id']} of another user")
    return problems


def b_status(status: int):
    """For an approved difference: side B answers with this status."""
    def check(a: Response, b: Response) -> list[str]:
        return [] if b.status == status else [f"B answered {b.status}, approved {status}"]
    return check


def b_song_list():
    """For an approved difference: side B answers 200 with a list of songs that obey the access rules."""
    def check(a: Response, b: Response) -> list[str]:
        if b.status != 200 or not isinstance(b.json(), list):
            return [f"B answered {b.status}, approved 200 with a list of songs"]
        return access_problems(b, items_at(b, ""), "B")
    return check


# Approved differences decided on section #3 (https://koel-rust-migration--amp.onamp.dev/issues/3).
BAD_SORT_422 = ("Rust answers 422 for a sort column outside SongBuilder::VALID_SORT_COLUMNS, such as disc, and on "
                "genre song lists (whose PHP request has no rules) for an order other than asc or desc and a sort "
                "or cursor that isn't text; PHP fails Assert::oneOf or a string type and answers 500 with a trace "
                "(#3 decision)")
QUEUE_SORTS_ACCEPTED = ("Rust's queue/fetch accepts every sort GET /api/songs accepts, including favorite and "
                        "comma-separated columns; PHP's FetchSongsForQueueRequest answers 422, which breaks "
                        "playing All Songs sorted by Favorite (#3 decision)")


def accessible(path: str = "", hidden: bool = False):
    """Every song in the list obeys the access rules on both sides (and no hidden songs unless allowed)."""
    def check(a: Response, b: Response) -> list[str]:
        problems = []
        for side, res in (("A", a), ("B", b)):
            items = items_at(res, path)
            problems += access_problems(res, items, side)
            if not hidden:
                problems += [f"{side}: hidden song {i['id']}" for i in items if i.get("hidden") is True]
        return problems
    return check


# The overview's keys that hold songs (episodes included).
OVERVIEW_SONG_KEYS = ["most_played_songs", "recently_played_songs", "least_played_songs", "random_songs",
                      "similar_songs", "recently_added_songs", "recently_added_episodes"]


def overview_access():
    """Every song in every song list of the overview obeys the access rules on both sides."""
    def check(a: Response, b: Response) -> list[str]:
        problems = []
        for side, res in (("A", a), ("B", b)):
            body = res.json()
            for key in OVERVIEW_SONG_KEYS:
                items = body.get(key) or []
                problems += [f"{side} {key}: {problem}" for problem in access_problems(res, items, side)]
                problems += [f"{side} {key}: hidden song {i['id']}" for i in items if i.get("hidden") is True]
        return problems
    return check


def fold(text: str) -> str:
    """Case- and accent-insensitive form, used only to accept B's extra items (MariaDB's collation matches
    accents loosely)."""
    return "".join(c for c in unicodedata.normalize("NFKD", text.casefold()) if not unicodedata.combining(c))


NAME_FIELDS = {"songs": ["title", "artist_name"], "albums": ["name", "artist_name"], "artists": ["name"],
               "podcasts": ["title"], "radio_stations": ["name"], "episodes": ["title"]}
UNINDEXED_NAMES = {"Unknown Artist", "Various Artists"}  # Song and Album::toSearchableArray skip these


def whole_word_match(item: dict[str, Any], query: str) -> bool:
    pattern = re.compile(r"(?<!\w)" + re.escape(query.casefold()) + r"(?!\w)")
    for field in NAME_FIELDS.get(item.get("type", ""), ["title", "name"]):
        value = item.get(field)
        if isinstance(value, str) and value not in UNINDEXED_NAMES and pattern.search(value.casefold()):
            return True
    return False


def mentions(item: dict[str, Any], query: str) -> bool:
    text = fold(" ".join(v for v in item.values() if isinstance(v, str)))
    return any(fold(word) in text for word in query.split())


def search_rule(query: str, lists: dict[str, int], ignore: tuple[str, ...] = ()):
    """#226 for the lists of a search response (JSON path -> the endpoint's result limit)."""
    def check(a: Response, b: Response) -> list[str]:
        problems: list[str] = []
        for path, cap in lists.items():
            where = path or "results"
            items_a, items_b = items_at(a, path), items_at(b, path)
            by_id_b = {i["id"]: i for i in items_b}
            if len(items_a) >= cap:
                # A hit the limit, so which matches it kept depends on its ranking: B must fill the limit too.
                if len(items_b) != len(items_a):
                    problems.append(f"{where}: A returned the limit of {cap}, B returned {len(items_b)}")
            else:
                for item in items_a:
                    if whole_word_match(item, query) and item["id"] not in by_id_b:
                        problems.append(f"{where}: B is missing {item['id']} ({item.get('title') or item.get('name')})"
                                        f", a whole-word match for {query!r}")
            ids_a = {i["id"] for i in items_a}
            for item in items_b:
                if item["id"] not in ids_a and not mentions(item, query):
                    problems.append(f"{where}: B returned {item['id']} ({item.get('title') or item.get('name')}),"
                                    f" which does not contain {query!r}")
            problems += access_problems(b, items_b, "B")
            for item in items_a:
                other = by_id_b.get(item["id"])
                if other is not None:
                    diffs = sorted(k for k in set(item) | set(other)
                                   if k not in ignore and item.get(k) != other.get(k))
                    if diffs:
                        problems.append(f"{where}: {item['id']} differs in {', '.join(diffs)}")
        return problems
    return check


def search(path: str, query: str, lists: dict[str, int], *, auth: str = "admin", name: str = "",
           ignore: tuple[str, ...] = (), **query_params: Any) -> Case:
    return Case(path, query={"q": query, **query_params}, auth=auth, compare="status",
                check=search_rule(query, lists, ignore), name=name or f"{path[5:]}/{query}" + (
                    f" as {auth}" if auth != "admin" else ""))


EXCERPT = {"songs": 6, "albums": 6, "artists": 6, "podcasts": 6, "radio_stations": 6}  # DEFAULT_EXCERPT_RESULT_LIMIT
# album_cover on artists is the cover of the most played album, picked arbitrarily among unplayed ones.
ARTIST_COVER = ("album_cover",)


# ------------------------------------------------------------------------------------------------- cases

def song_lists() -> list[Case]:
    cases = []
    for sort in SONG_SORTS:
        for order in ORDERS:
            q = {"sort": sort, "order": order}
            cases += [
                Case("/api/songs", query=q, name=f"songs/offset/{sort}/{order}"),
                Case("/api/songs", query={**q, "page": 2}, name=f"songs/offset-page2/{sort}/{order}"),
                Case("/api/songs", query={**q, "cursor": ""}, name=f"songs/cursor/{sort}/{order}"),
                Case("/api/songs", query={**q, "cursor": ""}, follow="meta.next_cursor",
                     name=f"songs/cursor-page2/{sort}/{order}"),
                Case("/api/queue/fetch", query={**q, "limit": 500}, name=f"queue/fetch/{sort}/{order}",
                     **({"known_diff": QUEUE_SORTS_ACCEPTED, "approved": b_song_list()}
                        if sort == "favorite" or "," in sort else {})),
            ]
    return cases


# ------------------------------------------------------------------------------------------------ song edits and visibility

SONG_ROWS = {"songs": [], "albums": [], "artists": [], "genres": [], "genre_song": []}
# An edit that makes an album, artist or genre: each side gives it fresh random IDs.
NEW_ROWS = {"songs": ["album_id", "artist_id"], "albums": ["id", "artist_id"], "artists": ["id"],
            "genres": ["id", "public_id"], "genre_song": ["genre_id"]}
NEW_IGNORE = ["**.album_id", "**.artist_id", "**.album_artist_id", "albums.*.id", "artists.*.id", "albums.*.artist_id",
              "albums.*.created_at", "artists.*.created_at", "**.album_cover", "**.album_small_cover",
              "removed.genre_ids"]


def ids(*keys: str) -> list[str]:
    return [f"{{{{song.{key}}}}}" for key in keys]


def song_edit(name: str, songs: Any, data: Any, *, new: bool = False, **kw: Any) -> Case:
    kw.setdefault("rows", NEW_ROWS if new else SONG_ROWS)
    if new:
        kw["ignore"] = NEW_IGNORE + kw.get("ignore", [])
    if kw.get("expect", 200) >= 400 and kw.get("expect") != 422:
        kw.setdefault("env", NO_DEBUG)
    body: dict[str, Any] = {}
    if songs is not MISSING:
        body["songs"] = songs
    if data is not MISSING:
        body["data"] = data
    return Case("/api/songs", method="PUT", json=body, name=f"edit/{name}", **kw)


MISSING = object()
# Jazz then has sakamoto's song alone, so clearing its genre removes the genre.
JAZZ_ONLY_ON_SAKAMOTO = "DELETE FROM genre_song WHERE song_id IN ('{{song.bob_public}}', '{{song.bob_private}}')"

SONG_EDITS = [
    song_edit("a song title", ids("motor"), {"title": "Ace of Spades (Live)"}),
    song_edit("a song, every field, onto an existing album, leaving its album empty", ids("motor"),
              {"title": "Svefn (Live)", "artist_name": "Sigur Rós", "album_name": "Ágætis byrjun", "track": 7,
               "disc": 2, "year": 2000, "lyrics": "Line one\nLine two", "genre": "Rock, Jazz,  Rock ,"}),
    song_edit("songs onto a new album and artist", ids("sigur", "sakamoto"),
              {"album_name": "Parity Moved", "artist_name": "Parity Mover", "year": 2024, "genre": "Ambient"}, new=True),
    song_edit("the only song of an artist to a new artist, leaving the artist and album empty", ids("noyear"),
              {"artist_name": "Year Band Renamed"}, new=True),
    song_edit("a song with its fields cleared", ids("sigur"),
              {"title": "", "artist_name": "", "album_name": "", "lyrics": "", "track": None, "disc": None,
               "year": None, "genre": ""}),
    song_edit("a song with only a title keeps its lyrics as read, disc and year", ids("sigur"), {"title": "Svefn"}),
    song_edit("a song whose genre was the last one's", ids("sakamoto"), {"genre": ""}, sql=[JAZZ_ONLY_ON_SAKAMOTO]),
    song_edit("a song into a new genre", ids("motor"), {"genre": "Speed Metal"}, new=True),
    song_edit("songs without a track keep theirs, and take disc and year 0", ids("sigur", "sakamoto"),
              {"lyrics": "Shared lyrics", "genre": "Jazz"}),
    song_edit("songs with a track", ids("sigur", "sakamoto", "motor_remorse"), {"track": 9, "disc": 3, "year": 1990}),
    song_edit("songs with the same id twice", ids("motor", "motor"), {"title": "Twice"}),
    song_edit("a compilation song keeps its album artist", ids("various_sigur"), {"track": 5}),
    song_edit("a compilation song's artist changed keeps its album artist", ids("various_motor"),
              {"artist_name": "Sigur Rós"}),
    song_edit("a compilation song with its album artist cleared", ids("various_sigur"), {"album_artist_name": ""},
              new=True),
    song_edit("a compilation song with its album artist null", ids("various_sigur"), {"album_artist_name": None},
              new=True),
    song_edit("a song with an explicit album artist", ids("motor"), {"album_artist_name": "Sigur Rós"}, new=True),
    song_edit("compilation songs together", ids("various_sigur", "various_motor"), {"genre": "Metal"}, new=True),
    song_edit("a vinyl track renumbered loses its label", ids("sigur"), {"track": 5},
              sql=["UPDATE songs SET track_label = 'A2' WHERE id = '{{song.sigur}}'"]),
    song_edit("a vinyl track keeps its label when its number stays", ids("sigur"), {"track": 1, "year": 1998},
              sql=["UPDATE songs SET track_label = 'A2' WHERE id = '{{song.sigur}}'"]),
    song_edit("a song title with HTML entities", ids("motor"), {"title": "Ace &amp; Spades &eacute;"}),
    song_edit("a song with a tagged sort title keeps it", ids("motor"), {"title": "The Spades"},
              sql=["UPDATE songs SET title_sort = 'Custom Sort' WHERE id = '{{song.motor}}'"]),
    song_edit("a song without a title takes its file name", ids("motor"), {"lyrics": "x"},
              sql=["UPDATE songs SET title = '' WHERE id = '{{song.motor}}'"]),
    song_edit("a song with lyrics in markup", ids("sigur"), {"title": "Svefn"},
              sql=["UPDATE songs SET lyrics = 'One<br>Two <b>bold</b>' WHERE id = '{{song.sigur}}'"]),
    song_edit("songs keep lyrics in markup as read", ids("sigur", "sakamoto"), {"track": 4},
              sql=["UPDATE songs SET lyrics = 'One<br/>Two' WHERE id = '{{song.sigur}}'"]),
    song_edit("a song with numbers and booleans as text fields", ids("motor"),
              {"title": 123, "album_name": 1.5, "artist_name": True, "track": "7abc", "disc": True, "year": "1999.9",
               "lyrics": 42}, new=True),
    song_edit("a song with numbers as text", ids("motor"), {"track": " 12 ", "disc": "2", "year": "1e3"}),
    song_edit("a song with a list as title 500", ids("motor"), {"title": ["x"]}, expect=500),
    song_edit("a song with a list as album artist 500", ids("motor"), {"album_artist_name": ["x"]}, expect=500),
    song_edit("a song with data as a list", ids("motor"), ["Ace"]),
    song_edit("a song with songs as an object", {"a": "{{song.motor}}"}, {"title": "Object"}),
    song_edit("a song with a form body", MISSING, MISSING, rows=SONG_ROWS),
    # Ownership: Community lets those who manage songs edit any; Plus only the owner.
    song_edit("own song as a user", ids("alice_private"), {"title": "Alice Edited", "album_name": "Alice Other"},
              auth="alice", new=True, env=NO_DEBUG),
    song_edit("another user's private song as admin", ids("alice_private"), {"title": "Admin Edited"}, env=NO_DEBUG),
    song_edit("another user's public song as manager", ids("motor"), {"title": "Bob Edited"}, auth="bob",
              env=NO_DEBUG),
    song_edit("song of another user 403", ids("bob_public"), {"title": "x"}, auth="alice", expect=403),
    song_edit("own and another user's songs 403", ids("alice_private", "bob_public"), {"title": "x"}, auth="alice",
              expect=403),
    song_edit("own song moved to another user's artist", ids("alice_private"), {"artist_name": "Bob Duo"},
              auth="alice", new=True, env=NO_DEBUG),
    song_edit("song as a guest 401", ids("motor"), {"title": "x"}, auth=None, expect=401),
    song_edit("song without data 422", ids("motor"), MISSING, expect=422),
    song_edit("song with empty data 422", ids("motor"), {}, expect=422),
    song_edit("song with data as text 422", ids("motor"), "title", expect=422),
    song_edit("without songs 422", MISSING, {"title": "x"}, expect=422),
    song_edit("with songs as text 422", "{{song.motor}}", {"title": "x"}, expect=422),
    song_edit("with an unknown song 422", [UNKNOWN], {"title": "x"}, expect=422),
    song_edit("with a known and an unknown song 422", ids("motor") + [UNKNOWN], {"title": "x"}, expect=422),
    song_edit("with an episode 422", ["{{episode.1}}"], {"title": "x"}, expect=422),
    song_edit("without anything 422", MISSING, MISSING, expect=422),
    song_edit("with nested song lists 500", [ids("motor"), ids("sigur")], {"title": "x"}, expect=500),
]
# The form-body case sends a form instead of JSON.
SONG_EDITS[[c.name for c in SONG_EDITS].index("edit/a song with a form body")] = Case(
    "/api/songs", method="PUT", form={"songs[]": "{{song.motor}}", "data[title]": "Form Title", "data[track]": "3"},
    name="edit/a song with a form body", rows=SONG_ROWS)


def visibility(route: str, name: str, songs: Any, auth: str = "admin", **kw: Any) -> Case:
    kw.setdefault("rows", {"songs": []})
    # Community answers 404 (#[RequiresPlus]), which PHP's debug mode fills with a trace.
    kw.setdefault("env", NO_DEBUG)
    body = {} if songs is MISSING else {"songs": songs}
    return Case(f"/api/songs/{route}", method="PUT", auth=auth, json=body, name=f"visibility/{name}", **kw)


VISIBILITY = [
    visibility("publicize", "publicize", ids("alice_private"), auth="alice"),
    visibility("publicize", "publicize several, one already public", ids("bob_private", "bob_public"), auth="bob"),
    visibility("privatize", "privatize", ids("bob_public"), auth="bob"),
    visibility("privatize", "privatize several", ids("bob_public", "bob_private"), auth="bob"),
    visibility("privatize", "privatize keeps songs in collaborative playlists public",
               ids("alice_public", "alice_private"), auth="alice"),
    visibility("privatize", "privatize only songs in collaborative playlists", ids("alice_public"), auth="alice"),
    visibility("privatize", "privatize song of another user 403", ids("bob_public"), auth="alice"),
    visibility("publicize", "publicize song of another user as admin 403", ids("alice_private")),
    visibility("publicize", "publicize own and another user's songs 403", ids("alice_private", "bob_private"),
               auth="alice"),
    visibility("publicize", "publicize an episode 403", ["{{episode.1}}"]),
    visibility("publicize", "publicize as a guest 401", ids("alice_private"), auth=None, expect=401),
    visibility("publicize", "publicize without songs", MISSING),
    visibility("privatize", "privatize with songs as text", "{{song.motor}}"),
    visibility("privatize", "privatize with an unknown song", [UNKNOWN]),
    visibility("publicize", "publicize with songs as an object", {"x": "{{song.motor}}"}),
    Case("/api/songs/publicize", method="GET", env=NO_DEBUG, name="visibility/publicize GET"),
    Case("/api/songs/privatize", method="POST", json={"songs": ids("motor")}, env=NO_DEBUG,
         name="visibility/privatize POST", rows={"songs": []}),
]


# ------------------------------------------------------------------------------------------------ song deletion (#219)

# What a deletion changes: the songs and what cascades from them, the albums, artists and genres it prunes, and the
# rows that point at songs without a foreign key (favorites and ratings stay, as in PHP).
DELETE_ROWS = {"songs": [], "albums": [], "artists": [], "genres": [], "genre_song": [], "transcodes": [],
               "interactions": [], "plays": [], "playlist_song": [], "hidden_songs": [], "favorites": [],
               "ratings": [], "folders": []}


def song_delete(name: str, songs: Any, auth: str | None = "admin", **kw: Any) -> Case:
    kw.setdefault("rows", DELETE_ROWS)
    # 403s and 500s carry PHP's trace in debug mode.
    kw.setdefault("env", NO_DEBUG)
    body = {} if songs is MISSING else {"songs": songs}
    return Case("/api/songs", method="DELETE", auth=auth, json=body, name=f"delete/{name}", **kw)


DELETES = [
    song_delete("songs", ids("motor", "noyear")),
    song_delete("a song in a playlist, with plays, favorites and a rating", ids("sigur")),
    song_delete("the last song of an album whose artist has another", ids("motor")),
    song_delete("both songs of an artist's albums", ids("motor", "motor_remorse")),
    song_delete("a compilation song", ids("various_sigur")),
    song_delete("every compilation song, removing Various Artists", ids("various_sigur", "various_motor")),
    song_delete("the last song of a genre", ids("sakamoto"), sql=[JAZZ_ONLY_ON_SAKAMOTO]),
    song_delete("a scanned song with a transcode", ["{{song.file.full}}"]),
    song_delete("the same song twice", ids("motor", "motor")),
    song_delete("own private song", ids("alice_private"), auth="alice"),
    song_delete("own songs as a manager", ids("bob_public", "bob_private"), auth="bob"),
    song_delete("song of another user", ids("bob_public"), auth="alice"),
    song_delete("private song of another user as admin", ids("alice_private")),
    song_delete("own and another user's songs", ids("alice_private", "bob_private"), auth="alice"),
    song_delete("song of another organization", ids("carol")),
    song_delete("as another organization's admin", ids("motor"), auth="carol"),
    song_delete("as a guest user", ids("motor"), auth="gina"),
    song_delete("unauthenticated 401", ids("motor"), auth=None),
    song_delete("an episode 422", ["{{episode.1}}"]),
    song_delete("an unknown song 422", [UNKNOWN]),
    song_delete("a known and an unknown song 422", [*ids("motor"), UNKNOWN]),
    song_delete("without songs 422", MISSING),
    song_delete("with an empty list 422", []),
    song_delete("with null 422", None),
    song_delete("with songs as text 422", "{{song.motor}}"),
    song_delete("with songs as an object", {"x": "{{song.motor}}", "y": "{{song.noyear}}"}),
    song_delete("with a list of one list", [ids("motor")]),
    song_delete("with two lists 500", [ids("motor"), ids("noyear")]),
    song_delete("with a number", [1]),
    song_delete("with true", [True]),
    Case("/api/songs", method="DELETE", form={"songs[]": "{{song.motor}}"}, env=NO_DEBUG, rows=DELETE_ROWS,
         name="delete/a form body"),
]


# ------------------------------------------------------------------------------------------------ album and artist edits

# A 2×2 PNG, as the edit forms send a cover or an image.
PNG = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEUlEQVR4nGP4z8DA8B+MgBgAHfAD/dPQfSYAAAAASUVORK5CYII="
# A stored image's random name (each side stores its own).
IMAGE_NAME = r"[0-9a-z]{26}(_thumb)?\.avif"
FAVORITE = ("INSERT INTO favorites (user_id, favoriteable_id, favoriteable_type, created_at, position) "
            "VALUES ({{{{user.{user}}}}}, '{{{{{model}}}}}', '{kind}', '2026-12-01 00:00:00', 9)")
RATING = ("INSERT INTO ratings (user_id, rateable_id, rateable_type, rating, created_at, updated_at) "
          "VALUES ({{{{user.{user}}}}}, '{{{{{model}}}}}', '{kind}', {rating}, '2026-12-01 00:00:00', '2026-12-01 00:00:00')")


def favorite(user: str, model: str) -> str:
    return FAVORITE.format(user=user, model=model, kind=model.split(".")[0])


def rating(user: str, model: str, value: int) -> str:
    return RATING.format(user=user, model=model, kind=model.split(".")[0], rating=value)


ALBUM_ROWS = {"albums": [], "songs": [], "favorites": [], "ratings": []}
ARTIST_ROWS = {"artists": [], "albums": [], "songs": [], "favorites": [], "ratings": []}


def album_edit(album: str, name: str, json: Any, method: str = "PUT", **kw: Any) -> Case:
    kw.setdefault("rows", ALBUM_ROWS)
    if kw.get("expect", 200) >= 400 and kw.get("expect") not in (409, 422):
        kw.setdefault("env", NO_DEBUG)
    return Case(f"/api/albums/{{{{album.{album}}}}}", method=method, json=json, name=f"edit/{name}", images=True,
                scrub=[IMAGE_NAME], **kw)


def artist_edit(artist: str, name: str, json: Any, method: str = "PUT", **kw: Any) -> Case:
    kw.setdefault("rows", ARTIST_ROWS)
    if kw.get("expect", 200) >= 400 and kw.get("expect") not in (409, 422):
        kw.setdefault("env", NO_DEBUG)
    # An artist's album_cover is picked arbitrarily among unplayed albums; only a merge renders it.
    return Case(f"/api/artists/{{{{artist.{artist}}}}}", method=method, json=json, name=f"edit/{name}", images=True,
                scrub=[IMAGE_NAME], ignore=["album_cover"], **kw)


# The seeded covers and images are names without files; these give motor's album and artist a stored one.
STORED_COVER = "UPDATE albums SET cover = '{{cover.scanned}}' WHERE id = '{{album.motor}}'"
STORED_IMAGE = "UPDATE artists SET image = '{{cover.scanned}}' WHERE id = '{{artist.motor}}'"
# Another album of motor's artist with motor's album's favorites and ratings, some by the same users.
MERGE_ACTIVITY = [favorite("admin", "album.motor"), favorite("admin", "album.motor_remorse"),
                  favorite("bob", "album.motor"), rating("admin", "album.motor_remorse", 5),
                  rating("bob", "album.motor", 4)]

ALBUM_EDITS = [
    album_edit("motor", "an album", {"name": "Ace of Spades (Remastered)", "year": 1996}),
    album_edit("motor", "album with PATCH", {"name": "Ace of Spades", "year": "1981"}, method="PATCH"),
    album_edit("motor", "album without a year clears it", {"name": "Ace of Spades"}),
    album_edit("motor", "album with year 0 clears it", {"name": "Ace of Spades", "year": 0}),
    album_edit("motor", "album, only the case of its name", {"name": "ACE OF SPADES", "year": 1980}),
    album_edit("sakamoto", "album with a non-ASCII name", {"name": "音楽図鑑 (2015 Remaster)", "year": 1984}),
    album_edit("motor", "album cover upload", {"name": "Ace of Spades", "cover": PNG}),
    album_edit("motor", "album cover replaced", {"name": "Ace of Spades", "cover": PNG}, sql=[STORED_COVER]),
    album_edit("motor", "album cover removed", {"name": "Ace of Spades", "cover": ""}, sql=[STORED_COVER]),
    album_edit("motor", "album cover null removes it", {"name": "Ace of Spades", "cover": None}, sql=[STORED_COVER]),
    album_edit("motor", "album cover kept", {"name": "Ace of Spades"}, sql=[STORED_COVER]),
    album_edit("motor", "album cover that isn't an image is kept", {"name": "Ace of Spades", "cover": "aGVsbG8="},
               sql=[STORED_COVER]),
    album_edit("motor", "album description", {"name": "Ace of Spades",
               "description": '<h2>Recording</h2><p onclick="x()">Done in <b>a week</b>.</p><script>x()</script>'}),
    album_edit("motor", "album description removed", {"name": "Ace of Spades", "description": ""},
               sql=["UPDATE albums SET description = '<p>Mine</p>' WHERE id = '{{album.motor}}'"]),
    album_edit("motor", "album description kept", {"name": "Ace of Spades"},
               sql=["UPDATE albums SET description = '<p>Mine</p>' WHERE id = '{{album.motor}}'"]),
    album_edit("motor", "album name conflict 409", {"name": "No Remorse"}, expect=409),
    album_edit("motor", "album name conflict in another case 409", {"name": "no remorse", "merge": False},
               expect=409),
    album_edit("motor", "album merge", {"name": "No Remorse", "merge": True}, sql=MERGE_ACTIVITY),
    album_edit("motor", "album merge, merge as 1", {"name": "NO REMORSE", "merge": 1}, sql=[STORED_COVER]),
    # The namesake is an Unknown Album, which nobody may edit, so the two can't merge.
    album_edit("noyear", "album conflict with an album that can't be merged 422",
               {"name": "unknown album", "merge": True}, expect=422,
               sql=["UPDATE albums SET artist_id = '{{artist.unknown}}' WHERE id = '{{album.noyear}}'"]),
    # Plus: alice owns the album but not bob's namesake; Community: she may not edit albums.
    album_edit("alice_private", "album conflict with another user's album", {"name": "Bob Album", "merge": True},
               auth="alice", env=NO_DEBUG,
               sql=["UPDATE albums SET artist_id = '{{artist.alice_private}}' WHERE id = '{{album.bob_public}}'"]),
    album_edit("alice_private", "album of one's own", {"name": "Alice Renamed", "year": 2021}, auth="alice",
               env=NO_DEBUG),
    album_edit("alice_private", "album of another user as admin", {"name": "x"}, env=NO_DEBUG),
    album_edit("compilation", "unknown album 403", {"name": "x"}, expect=403),
    album_edit("bob_public", "album of another user 403", {"name": "x"}, auth="alice", expect=403),
    album_edit("motor", "album as a guest 401", {"name": "x"}, auth=None, expect=401),
    album_edit("motor", "album without a name 422", {"year": 1980}, expect=422),
    album_edit("motor", "album with a blank name 422", {"name": "  "}, expect=422),
    album_edit("motor", "album with a year that isn't a number 422", {"name": "x", "year": "soon"}, expect=422),
    album_edit("motor", "album with a fractional year 422", {"name": "x", "year": 1980.5}, expect=422),
    album_edit("motor", "album with a cover that isn't base64 422", {"name": "x", "cover": "data:nope"},
               expect=422),
    album_edit("motor", "album with a too long description 422", {"name": "x", "description": "x" * 16001},
               expect=422),
    album_edit("motor", "album with merge not a boolean 422", {"name": "x", "merge": "yes"}, expect=422),
    album_edit("motor", "album with merge null 422", {"name": "x", "merge": None}, expect=422),
    album_edit("motor", "album with a null name 422", {"name": None}, expect=422),
    album_edit("motor", "album with a name in spaces and a year as text", {"name": "  Ace  ", "year": " 1981 "}),
    album_edit("motor", "album with merge \"0\" on a conflict 409", {"name": "No Remorse", "merge": "0"}, expect=409),
    album_edit("motor", "album, invalid as a user who may not edit 422", {"year": 1980}, auth="alice", expect=422),
    Case(f"/api/albums/{UNKNOWN}", method="PUT", json={"name": "x"}, env=NO_DEBUG, name="edit/unknown album 404"),
    Case(f"/api/albums/{UNKNOWN}", method="PUT", json={}, env=NO_DEBUG, name="edit/unknown album, invalid 404"),
    Case("/api/albums/{{album.motor}}", method="PUT", form={"name": "Ace of Spades (Form)", "year": "1980"},
         name="edit/album with a form body", rows={"albums": []}),
    Case("/api/albums/{{album.motor}}", method="DELETE", env=NO_DEBUG, name="edit/album DELETE", rows={"albums": []}),
]

# A namesake of noyear's album among Koel's albums (Koel's Unknown Album, renamed), and activity on both
# artists and albums.
NAMESAKE = ["UPDATE albums SET name = 'UNDATED' WHERE id = '{{album.compilation}}'"]
ARTIST_MERGE_ACTIVITY = [favorite("admin", "artist.noyear"), favorite("bob", "artist.noyear"),
                         favorite("bob", "album.noyear"), rating("admin", "artist.noyear", 2),
                         rating("admin", "album.noyear", 4)]

ARTIST_EDITS = [
    artist_edit("motor", "an artist", {"name": "Motörhead (UK)"}),
    artist_edit("motor", "artist with PATCH", {"name": "Motorhead"}, method="PATCH"),
    artist_edit("motor", "artist, only the case of its name", {"name": "MOTÖRHEAD"}),
    artist_edit("motor", "artist image upload", {"name": "Motörhead", "image": PNG}),
    artist_edit("motor", "artist image replaced", {"name": "Motörhead", "image": PNG}, sql=[STORED_IMAGE]),
    artist_edit("motor", "artist image removed", {"name": "Motörhead", "image": ""}, sql=[STORED_IMAGE]),
    artist_edit("motor", "artist image kept", {"name": "Motörhead"}, sql=[STORED_IMAGE]),
    artist_edit("motor", "artist description", {"name": "Motörhead",
                "description": "<p>Formed in <strong>1975</strong>.</p><script>alert(1)</script><img src=x>"}),
    artist_edit("motor", "artist description of only markup clears it",
                {"name": "Motörhead", "description": "<p> </p><img src=x>"},
                sql=["UPDATE artists SET description = '<p>Mine</p>' WHERE id = '{{artist.motor}}'"]),
    artist_edit("noyear", "artist name conflict 409", {"name": "Koel"}, expect=409),
    artist_edit("noyear", "artist name conflict in another case 409", {"name": "kOEL"}, expect=409),
    artist_edit("noyear", "artist merge", {"name": "Koel", "merge": True}, sql=ARTIST_MERGE_ACTIVITY),
    artist_edit("noyear", "artist merge with a namesake album", {"name": "koel", "merge": True},
                sql=NAMESAKE + ARTIST_MERGE_ACTIVITY),
    # Plus: one of the albums to move is alice's, so admin can't merge (422); Community merges.
    artist_edit("noyear", "artist merge moving another user's album", {"name": "Koel", "merge": True},
                sql=["UPDATE albums SET user_id = {{user.alice}} WHERE id = '{{album.noyear}}'"]),
    # Plus: names are per owner, so alice may take bob's; Community: she may not edit artists.
    artist_edit("alice_private", "artist renamed to another user's artist", {"name": "Bob Duo"}, auth="alice",
                env=NO_DEBUG),
    # Community: a conflict; Plus: admin doesn't own alice's artist.
    artist_edit("alice_private", "artist of another user as admin", {"name": "bob duo"}, env=NO_DEBUG),
    artist_edit("various", "Various Artists 403", {"name": "x"}, expect=403),
    artist_edit("unknown", "Unknown Artist 403", {"name": "x"}, expect=403),
    artist_edit("bob_public", "artist of another user 403", {"name": "x"}, auth="alice", expect=403),
    artist_edit("motor", "artist as a guest 401", {"name": "x"}, auth=None, expect=401),
    artist_edit("motor", "artist without a name 422", {}, expect=422),
    artist_edit("motor", "artist with a name that isn't text 422", {"name": 42}, expect=422),
    artist_edit("motor", "artist with an image that isn't base64 422", {"name": "x", "image": "data:nope"},
                expect=422),
    Case(f"/api/artists/{UNKNOWN}", method="PUT", json={"name": "x"}, env=NO_DEBUG, name="edit/unknown artist 404"),
    Case("/api/artists/{{artist.motor}}", method="POST", env=NO_DEBUG, name="edit/artist POST",
         rows={"artists": []}),
]

CASES = [
    # ---- songs
    *song_lists(),
    # `disc` is in SORT_COLUMNS_NORMALIZE_MAP but not in VALID_SORT_COLUMNS: PHP answers 500 with a trace, Rust 422.
    Case("/api/songs", query={"sort": "disc", "order": "asc"}, compare="status", name="songs/offset/disc (500)",
         known_diff=BAD_SORT_422, approved=b_status(422)),
    Case("/api/queue/fetch", query={"sort": "disc", "order": "asc", "limit": 10}, compare="status",
         name="queue/fetch/disc (500)", known_diff=BAD_SORT_422, approved=b_status(422)),
    Case("/api/songs", query={"sort": "title", "order": "sideways"}, name="songs/invalid order 422"),
    Case("/api/songs", query={"sort": "title", "order": "asc", "page": 1}, auth="alice", name="songs/as alice"),
    Case("/api/songs", query={"sort": "title", "order": "asc", "cursor": ""}, follow="meta.next_cursor",
         auth="alice", name="songs/cursor-page2 as alice"),
    Case("/api/songs", query={"sort": "title", "order": "asc", "page": 1}, auth="carol",
         name="songs/as another organization"),
    Case("/api/songs", query={"sort": "title", "order": "asc", "page": 1}, auth="gina", name="songs/as guest"),
    Case("/api/songs/{{song.sigur}}", name="song/with LRC lyrics"),
    Case("/api/songs/{{song.various_motor}}", name="song/on a compilation"),
    Case("/api/songs/{{song.noyear}}", name="song/hidden, no year or track"),
    Case("/api/songs/{{song.file.no-name}}", name="song/unknown artist"),
    Case("/api/songs/{{song.alice_private}}", auth="alice", name="song/own private song"),
    Case("/api/songs/{{song.bob_private}}", auth="alice", name="song/private song of another user",
         env={"APP_DEBUG": "false"}),
    Case("/api/songs/{{song.carol}}", name="song/of another organization",
         env={"APP_DEBUG": "false"}),
    Case("/api/songs/{{episode.1}}", name="song/podcast episode"),
    Case("/api/songs/by-ids", method="POST", json={"songs": ["{{song.sigur}}", "{{song.motor}}"]},
         write=False, name="songs/by-ids"),
    Case("/api/songs/by-ids", method="POST", write=False, auth="alice", name="songs/by-ids with inaccessible ids",
         json={"songs": ["{{song.alice_private}}", "{{song.bob_private}}", "{{song.carol}}", "{{song.motor}}"]}),
    # FetchSongsByIdsController reads `ids`; the two cases above send `songs`, which it ignores.
    Case("/api/songs/by-ids", method="POST", json={"ids": ["{{song.sigur}}", "{{song.motor}}"]}, write=False,
         unordered=["$"], name="songs/by-ids, ids"),
    Case("/api/songs/by-ids", method="POST", write=False, auth="alice", unordered=["$"],
         name="songs/by-ids, ids with inaccessible ids",
         json={"ids": ["{{song.alice_private}}", "{{song.bob_private}}", "{{song.bob_public}}", "{{song.carol}}"]}),
    Case("/api/songs/by-ids", method="POST", write=False, auth="bob", unordered=["$"],
         name="songs/by-ids, ids as owner", json={"ids": ["{{song.bob_private}}", "{{song.alice_private}}"]}),
    Case("/api/songs", query={"sort": "", "order": ""}, name="songs/blank sort and order 422"),
    Case("/api/songs", query={"sort[]": "title", "cursor[]": "x"}, name="songs/array sort and cursor 422"),
    Case("/api/songs", query={"sort": "title", "order": "asc", "cursor": "not-a-cursor"}, name="songs/garbage cursor"),
    Case("/api/songs/{{song.bob_private}}", auth="bob", name="song/own private song as bob"),
    Case("/api/songs/{{song.alice_private}}", auth="carol", name="song/private song of another organization",
         env={"APP_DEBUG": "false"}),
    Case("/api/songs/00000000-0000-0000-0000-000000000000", name="song/unknown 404", env={"APP_DEBUG": "false"}),
    Case("/api/songs/not-a-uuid", name="song/not a UUID 404 (no route)", compare="status"),

    # ---- queue
    Case("/api/queue/fetch", query={"order": "rand", "limit": 500}, unordered=["$"], check=accessible(),
         name="queue/fetch/random, all songs"),
    Case("/api/queue/fetch", query={"order": "rand", "limit": 500}, unordered=["$"], check=accessible(),
         auth="alice", name="queue/fetch/random, all songs as alice"),
    Case("/api/queue/fetch", query={"order": "rand", "limit": 3}, compare="shape", check=accessible(),
         name="queue/fetch/random 3"),
    Case("/api/queue/fetch", query={"order": "asc", "limit": 10}, name="queue/fetch/missing sort 422"),
    Case("/api/queue/fetch", name="queue/fetch/nothing 422"),
    *[Case("/api/queue/fetch", query={"order": "rand", "limit": limit}, name=f"queue/fetch/limit {limit} 422")
      for limit in ["abc", "0", "1.5", "05", "1e1", "-2"]],
    Case("/api/queue/fetch", query={"order": "rand", "limit": "+2"}, compare="shape", check=accessible(),
         name="queue/fetch/limit +2"),
    Case("/api/queue/fetch", query={"order": "ASC", "limit": 2, "sort": "title"},
         name="queue/fetch/upper-case order 422"),
    Case("/api/queue/fetch", query={"order": "rand", "limit": 2, "sort": ""},
         name="queue/fetch/random, blank sort 422"),
    Case("/api/queue/fetch", query={"order": "asc", "limit": 2, "sort": ""}, name="queue/fetch/blank sort 422"),
    Case("/api/queue/fetch", query={"order": "asc", "limit": 10, "sort": "title"}, auth="alice",
         name="queue/fetch/title as alice"),

    # ---- albums
    *[Case("/api/albums", query={"sort": s, "order": o, **p}, name=f"albums/{kind}/{s}/{o}")
      for s in ALBUM_SORTS for o in ORDERS for kind, p in (("offset", {"page": 1}), ("cursor", {"cursor": ""}))],
    Case("/api/albums", query={"sort": "name", "order": "asc", "favorites_only": 1}, name="albums/favorites only"),
    Case("/api/albums", query={"sort": "name", "order": "asc"}, auth="alice", name="albums/as alice"),
    Case("/api/albums", query={"sort": "name", "order": "asc"}, auth="carol", name="albums/as another organization"),
    Case("/api/albums/{{album.sakamoto}}", name="album/non-ASCII name"),
    Case("/api/albums/{{album.various}}", name="album/compilation of Various Artists"),
    Case("/api/albums/{{album.compilation}}", name="album/unknown album of a scanned artist"),
    Case("/api/albums/{{album.filler}}", name="album/no year"),
    Case("/api/albums/{{album.alice_private}}", auth="bob", name="album/of another user"),
    # Plus answers 404 here, which PHP's debug mode fills with a trace.
    Case("/api/albums/{{album.carol}}", env=NO_DEBUG, name="album/of another organization"),
    Case("/api/albums/random", unordered=["$"], name="albums/random, all albums"),
    Case("/api/albums/random", auth="alice", unordered=["$"], name="albums/random as alice"),
    Case("/api/albums/{{album.sigur}}/songs", name="album songs/sigur"),
    Case("/api/albums/{{album.various}}/songs", name="album songs/compilation"),
    Case("/api/albums/{{album.filler}}/songs", name="album songs/two discs, NULL tracks"),
    Case("/api/albums/{{album.alice_private}}/songs", auth="bob", name="album songs/with a private song"),
    Case("/api/albums/{{album.alice_private}}/songs", auth="alice", name="album songs/own private song"),
    Case("/api/albums/{{album.carol}}/songs", name="album songs/of another organization"),
    Case("/api/albums/nope/songs", name="album songs/unknown 404", env={"APP_DEBUG": "false"}),

    # ---- artists
    *[Case("/api/artists", query={"sort": s, "order": o, **p}, name=f"artists/{kind}/{s}/{o}",
           ignore=["**.album_cover"])
      for s in ARTIST_SORTS for o in ORDERS for kind, p in (("offset", {"page": 1}), ("cursor", {"cursor": ""}))],
    Case("/api/artists", query={"sort": "name", "order": "asc", "favorites_only": 1}, ignore=["**.album_cover"],
         name="artists/favorites only"),
    Case("/api/artists", query={"sort": "name", "order": "asc"}, auth="carol", ignore=["**.album_cover"],
         name="artists/as another organization"),
    Case("/api/artists/{{artist.motor}}", name="artist/motor", ignore=["album_cover"]),
    Case("/api/artists/{{artist.various}}", name="artist/Various Artists", ignore=["album_cover"]),
    Case("/api/artists/{{artist.unknown}}", name="artist/Unknown Artist", ignore=["album_cover"]),
    Case("/api/artists/{{artist.carol}}", env=NO_DEBUG, name="artist/of another organization",
         ignore=["album_cover"]),
    Case("/api/artists/random", unordered=["$"], ignore=["**.album_cover"], name="artists/random, all artists"),
    Case("/api/artists/{{artist.motor}}/albums", name="artist albums/motor"),
    Case("/api/artists/{{artist.various}}/albums", name="artist albums/Various Artists"),
    Case("/api/artists/{{artist.unknown}}/albums", name="artist albums/Unknown Artist"),
    Case("/api/artists/{{artist.motor}}/songs", name="artist songs/motor, with a compilation song"),
    Case("/api/artists/{{artist.unknown}}/songs", name="artist songs/Unknown Artist"),
    Case("/api/artists/{{artist.bob_public}}/songs", auth="alice", name="artist songs/with a private song"),
    Case("/api/artists/{{artist.carol}}/songs", name="artist songs/of another organization"),
    Case("/api/artists/nope/songs", name="artist songs/unknown 404", env={"APP_DEBUG": "false"}),

    # ---- genres
    Case("/api/genres", name="genres"),
    Case("/api/genres", auth="alice", name="genres/as alice"),
    Case("/api/genres/{{genre.rock}}", name="genre/rock"),
    Case("/api/genres/no-genre", name="genre/no genre"),
    # PHP's debug mode adds the exception and its trace, which Rust has no equivalent of.
    Case("/api/genres/does-not-exist", env={"APP_DEBUG": "false"}, name="genre/unknown 404"),
    *[Case(f"/api/genres/{g}/songs", query={"sort": s, "order": o, **p}, name=f"genre songs/{g}/{kind}/{s}/{o}",
           follow="meta.next_cursor" if kind == "cursor-page2" else None)
      for g in ("{{genre.rock}}", "no-genre") for s in ("title", "year") for o in ORDERS
      for kind, p in (("offset", {"page": 1}), ("cursor", {"cursor": ""}), ("cursor-page2", {"cursor": ""}))],
    # PHP's PaginateSongsByGenreRequest has no rules: what SongBuilder refuses is a 500 there, a 422 in Rust.
    *[Case("/api/genres/{{genre.rock}}/songs", query=q, compare="status", name=f"genre songs/{kind} (500)",
           known_diff=BAD_SORT_422, approved=b_status(422))
      for kind, q in (("disc", {"sort": "disc"}), ("empty column", {"sort": "title,"}),
                      ("invalid order", {"order": "sideways"}), ("sort array", {"sort[]": "title"}),
                      ("cursor array", {"cursor[]": "x"}))],
    # ...while a blank or falsy sort or order reads as the default (`?:`) and the order's case doesn't matter.
    Case("/api/genres/{{genre.rock}}/songs", query={"sort": "", "order": ""}, name="genre songs/blank sort and order"),
    Case("/api/genres/{{genre.rock}}/songs", query={"sort": "0", "order": "0"}, name="genre songs/falsy sort and order"),
    Case("/api/genres/{{genre.rock}}/songs", query={"sort": "title", "order": "DESC"},
         name="genre songs/uppercase order"),
    Case("/api/genres/{{genre.jazz}}/songs/queue", query={"limit": 10}, name="genre queue/jazz"),
    Case("/api/genres/no-genre/songs/queue", query={"limit": 500}, name="genre queue/no genre"),
    Case("/api/genres/no-genre/songs/queue", query={"limit": 500, "random": 1}, unordered=["$"],
         check=accessible(), name="genre queue/no genre, random, all songs"),
    Case("/api/genres/{{genre.rock}}/songs/queue", query={"limit": 2, "random": 1}, compare="shape",
         check=accessible(), auth="alice", name="genre queue/rock, random 2"),

    # ---- media browser (Plus only; Community answers the same 404 on both sides). Rust serves these routes (#216).
    # Error cases run without PHP's debug mode, which adds the trace to JSON errors; so does every case run in both
    # editions, for the Community 404.
    Case("/api/browse/folders", env=NO_DEBUG, name="browse folders/root"),
    *[Case("/api/browse/folders", query={"folder": f"{{{{folder.{f}}}}}"}, plus=True, name=f"browse folders/{f}")
      for f in ("subdir", "parity", "sigur_artist", "sigur_album", "carol_long")],
    Case("/api/browse/folders", query={"folder": UNKNOWN}, plus=True, name="browse folders/unknown folder is the root"),
    Case("/api/browse/folders", plus=True, auth="alice", name="browse folders/root as alice, with uploads"),
    Case("/api/browse/folders", query={"folder": "{{folder.alice_uploads}}"}, plus=True, auth="alice",
         name="browse folders/own uploads"),
    Case("/api/browse/folders", query={"folder": "{{folder.alice_uploads}}"}, plus=True, env=NO_DEBUG,
         name="browse folders/uploads of another user 403"),
    Case("/api/browse/folders", query={"folder": "{{folder.alice_uploads}}"}, plus=True, auth="bob", env=NO_DEBUG,
         name="browse folders/uploads of another user 403 as bob"),
    Case("/api/browse/folders", query={"folder": "{{folder.sigur_album}}"}, plus=True, auth="carol",
         name="browse folders/as another organization"),
    Case("/api/browse/songs", env=NO_DEBUG, name="browse songs/root"),
    *[Case("/api/browse/songs", query={"folder": f"{{{{folder.{f}}}}}"}, plus=True, name=f"browse songs/{f}")
      for f in ("subdir", "sigur_album", "filler_album", "carol_long")],
    Case("/api/browse/songs", query={"folder": "{{folder.carol_long}}", "cursor": ""}, plus=True, auth="carol",
         name="browse songs/as carol, first page"),
    Case("/api/browse/songs", query={"folder": "{{folder.carol_long}}", "cursor": ""}, plus=True, auth="carol",
         follow="meta.next_cursor", name="browse songs/as carol, second page"),
    Case("/api/browse/songs", query={"folder": "{{folder.carol_long}}", "cursor": "not-a-cursor"}, plus=True,
         auth="carol", name="browse songs/unreadable cursor is the first page"),
    Case("/api/browse/songs", query={"folder": UNKNOWN}, plus=True, name="browse songs/unknown folder is the root"),
    Case("/api/browse/songs", query={"cursor[]": "x", "folder[]": "y"}, plus=True, env=NO_DEBUG,
         name="browse songs/array input 422"),
    Case("/api/browse/songs", query={"folder": "{{folder.alice_uploads}}"}, plus=True, auth="alice",
         name="browse songs/own uploads"),
    Case("/api/browse/songs", query={"folder": "{{folder.alice_uploads}}"}, plus=True, env=NO_DEBUG,
         name="browse songs/uploads of another user 403"),
    Case("/api/browse/songs", query={"folder": "{{folder.parity}}"}, plus=True, auth="bob",
         name="browse songs/as bob, with private songs"),
    Case("/api/songs/in-folder", env=NO_DEBUG, name="songs in folder/root"),
    *[Case("/api/songs/in-folder", query={"folder": f"{{{{folder.{f}}}}}"}, env=NO_DEBUG, name=f"songs in folder/{f}")
      for f in ("subdir", "parity", "sigur_album")],
    *[Case("/api/songs/in-folder", query={"folder": "{{folder.bob_album}}"}, plus=True, auth=user,
           name=f"songs in folder/bob's private and public songs as {user}")
      for user in ("bob", "alice", "admin", "carol")],
    Case("/api/songs/in-folder", query={"folder": "{{folder.carol_long}}"}, plus=True, auth="carol",
         name="songs in folder/as carol"),
    Case("/api/songs/in-folder", query={"folder": UNKNOWN}, plus=True, name="songs in folder/unknown folder is the root"),
    Case("/api/songs/in-folder", query={"folder": "{{folder.alice_uploads}}"}, plus=True, auth="alice",
         name="songs in folder/own uploads"),
    Case("/api/songs/in-folder", query={"folder": "{{folder.alice_uploads}}"}, plus=True, env=NO_DEBUG,
         name="songs in folder/uploads of another user 403"),
    Case("/api/songs/by-folders", method="POST", json={"folders": ["{{folder.parity}}"]}, write=False,
         env=NO_DEBUG, name="songs by folders/nested"),
    Case("/api/songs/by-folders", method="POST", json={"folders": ["{{folder.subdir}}", "{{folder.sigur_album}}"]},
         write=False, env=NO_DEBUG, name="songs by folders/two folders"),
    Case("/api/songs/by-folders", method="POST", json={"folders": ["{{folder.alice_uploads}}"]}, write=False,
         env=NO_DEBUG, name="songs by folders/uploads of another user"),
    *[Case("/api/songs/by-folders", method="POST", json={"folders": ["{{folder.parity}}", "{{folder.alice_uploads}}"]},
           write=False, plus=True, auth=user, name=f"songs by folders/parity and alice's uploads as {user}")
      for user in ("alice", "bob", "carol")],
    Case("/api/songs/by-folders", method="POST", json={"folders": "{{folder.sigur_album}}"}, write=False, plus=True,
         name="songs by folders/one id, not a list"),
    Case("/api/songs/by-folders", method="POST", form={"folders[]": "{{folder.subdir}}"}, write=False, plus=True,
         name="songs by folders/form body"),
    *[Case("/api/songs/by-folders", method="POST", json=body, write=False, plus=True, name=f"songs by folders/{label}")
      for label, body in (("empty list", {"folders": []}), ("no folders", {}), ("unknown folder", {"folders": [UNKNOWN]}),
                          ("null", {"folders": None}))],

    # ---- summaries
    # Rust serves it (#225): each role and organization, in both editions (manager and guest exist only in Plus).
    *[Case("/api/data", auth=auth, plus=plus, ignore_headers=RUST_FRAMEWORK_HEADERS, name=name)
      for auth, plus, name in [("admin", None, "data"), ("alice", None, "data/as alice"), ("bob", True, "data/as bob"),
                               ("carol", None, "data/as carol"), ("gina", True, "data/as guest"),
                               (None, None, "data/unauthenticated")]],
    Case("/api/data", auth="alice", write=True, ignore_headers=RUST_FRAMEWORK_HEADERS,
         steps=[Case("/api/me/preferences", method="PATCH", auth="alice", expect=204,
                     json={"key": "include_public_media", "value": False})],
         name="data/as alice without public media"),
    # The Plus payload applies the user's own theme; Community ignores the preference.
    Case("/api/data", write=True, ignore_headers=RUST_FRAMEWORK_HEADERS,
         steps=[Case("/api/me/preferences", method="PATCH", expect=204,
                     json={"key": "theme", "value": "{{theme.admin}}"})],
         name="data/with a custom theme"),
    Case("/api/data", method="POST", name="data/post (PHP's 405)", env=NO_DEBUG),
    # The overview's random_* lists change on every call, so compare by shape and check access.
    *[Case("/api/overview", compare="shape", auth=auth, check=overview_access(), name=f"overview/as {name}")
      for auth, name in [("admin", "admin"), ("alice", "alice"), ("bob", "bob"), ("carol", "carol"),
                         ("gina", "gina")]],
    Case("/api/overview", compare="shape", check=overview_access(), env={"PODCASTS_ENABLED": "false",
         "RADIO_ENABLED": "false"}, name="overview/podcasts and radio off"),
    Case("/api/overview", compare="shape", auth="alice", check=overview_access(),
         env={"PODCASTS_ENABLED": "false", "RADIO_ENABLED": "false"}, name="overview/off as alice"),
    Case("/api/overview", method="POST", name="overview/post (PHP's 405)"),
    # Rust serves it (#217), so --strict leaves out the headers only the frameworks differ in.
    *[Case("/api/me/library-statistics", auth=auth, ignore_headers=RUST_FRAMEWORK_HEADERS, name=name)
      for auth, name in [("admin", "library statistics"), ("alice", "library statistics/as alice"),
                         ("bob", "library statistics/as bob"), ("carol", "library statistics/as carol"),
                         ("gina", "library statistics/as guest"), (None, "library statistics/unauthenticated")]],
    Case("/api/me/library-statistics", auth="alice", write=True, ignore_headers=RUST_FRAMEWORK_HEADERS,
         steps=[Case("/api/me/preferences", method="PATCH", auth="alice", expect=204,
                     json={"key": "include_public_media", "value": False})],
         name="library statistics/as alice without public media"),
    # PHP answers the other methods through the front door (GET_SERVED_BY_RUST).
    Case("/api/me/library-statistics", method="POST", name="library statistics/POST 405"),
    Case("/api/me/library-statistics", env={"PODCASTS_ENABLED": "false", "RADIO_ENABLED": "false"},
         ignore_headers=RUST_FRAMEWORK_HEADERS, name="library statistics/podcasts and radio disabled"),

    # ---- search (#226)
    *[search("/api/search", q, EXCERPT, ignore=ARTIST_COVER)
      for q in ["Ace", "spades", "Ace of Spades", "Sigur", "Sigur Rós", "Motörhead", "Motorhead", "坂本龍一", "音楽図鑑",
                "Parity", "Dolor", "Filler", "Unknown", "Sigr", "nomatchxyz"]],
    search("/api/search", "Alice", EXCERPT, auth="alice", ignore=ARTIST_COVER),
    search("/api/search", "Bob", EXCERPT, auth="alice", ignore=ARTIST_COVER),
    search("/api/search", "Elsewhere", EXCERPT, ignore=ARTIST_COVER),
    search("/api/search", "Parity", EXCERPT, auth="carol", ignore=ARTIST_COVER),
    *[search("/api/search/songs", q, {"": 500}) for q in ["Filler", "Dolor", "Sigur", "Hoppípolla"]],
    search("/api/search/songs", "Private", {"": 500}, auth="alice"),
    *[search("/api/search/albums", q, {"": 100}) for q in ["Album", "Ace", "Parity Compilation"]],
    search("/api/search/albums", "Album", {"": 100}, favorites_only=1, name="search/albums/favorites only"),
    *[search("/api/search/artists", q, {"": 100}, ignore=ARTIST_COVER) for q in ["Band", "Sigur", "坂本"]],
    Case("/api/search", name="search/missing q 422"),

    # ---- writes
    *SONG_EDITS,
    *ALBUM_EDITS,
    *ARTIST_EDITS,
    *VISIBILITY,
    *DELETES,
]

# Routes Rust serves aren't passed through, so --strict leaves out the headers only the frameworks differ in.
RUST_SERVED = ("browse folders/", "browse songs/", "songs in folder/", "songs by folders/", "delete/")
for _case in CASES:
    if (_case.name or "").startswith(RUST_SERVED):
        _case.ignore_headers = RUST_FRAMEWORK_HEADERS
