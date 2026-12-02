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
BAD_SORT_422 = ("Rust answers 422 for a sort column outside SongBuilder::VALID_SORT_COLUMNS, such as disc; "
                "PHP fails Assert::oneOf and answers 500 with a trace (#3 decision)")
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
    Case("/api/songs/{{song.bob_private}}", auth="alice", name="song/private song of another user"),
    Case("/api/songs/{{song.carol}}", name="song/of another organization"),
    Case("/api/songs/{{episode.1}}", name="song/podcast episode"),
    Case("/api/songs/by-ids", method="POST", json={"songs": ["{{song.sigur}}", "{{song.motor}}"]},
         write=False, name="songs/by-ids"),
    Case("/api/songs/by-ids", method="POST", write=False, auth="alice", name="songs/by-ids with inaccessible ids",
         json={"songs": ["{{song.alice_private}}", "{{song.bob_private}}", "{{song.carol}}", "{{song.motor}}"]}),

    # ---- queue
    Case("/api/queue/fetch", query={"order": "rand", "limit": 500}, unordered=["$"], check=accessible(),
         name="queue/fetch/random, all songs"),
    Case("/api/queue/fetch", query={"order": "rand", "limit": 500}, unordered=["$"], check=accessible(),
         auth="alice", name="queue/fetch/random, all songs as alice"),
    Case("/api/queue/fetch", query={"order": "rand", "limit": 3}, compare="shape", check=accessible(),
         name="queue/fetch/random 3"),
    Case("/api/queue/fetch", query={"order": "asc", "limit": 10}, name="queue/fetch/missing sort 422"),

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
    Case("/api/data", name="data"),
    Case("/api/data", auth="alice", name="data/as alice"),
    Case("/api/overview", compare="shape", name="overview"),  # its random_* lists change on every call
    Case("/api/overview", compare="shape", auth="alice", name="overview/as alice"),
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
    Case("/api/songs", method="PUT", json={"songs": ["{{song.motor}}"], "data": {"title": "Ace of Spades (Live)"}},
         name="edit/a song title", rows={"songs": [], "albums": [], "artists": []}),
    Case("/api/songs", method="PUT", name="edit/songs onto a new album and artist",
         json={"songs": ["{{song.sigur}}", "{{song.sakamoto}}"],
               "data": {"album_name": "Parity Moved", "artist_name": "Parity Mover", "year": 2024, "genre": "Ambient"}},
         # The new album, artist and genre get fresh random IDs on each side.
         ignore=["**.album_id", "**.artist_id", "**.album_artist_id", "albums.*.id", "artists.*.id",
                 "albums.*.artist_id", "albums.*.created_at", "artists.*.created_at", "**.album_cover", "**.album_small_cover", "removed.genre_ids"],
         rows={"songs": ["album_id", "artist_id"], "albums": ["id", "artist_id"], "artists": ["id"],
               "genres": ["id", "public_id"], "genre_song": ["genre_id"]}),
    Case("/api/songs", method="PUT", auth="alice", json={"songs": ["{{song.bob_public}}"], "data": {"title": "x"}},
         name="edit/song of another user 403", rows={"songs": []}),
    Case("/api/songs", method="PUT", json={"songs": ["{{song.motor}}"]}, name="edit/song without data 422"),
    Case("/api/albums/{{album.motor}}", method="PUT", json={"name": "Ace of Spades (Remastered)", "year": 1996},
         name="edit/an album", rows={"albums": [], "songs": []}),
    Case("/api/albums/{{album.compilation}}", method="PUT", json={"name": "x"},
         name="edit/unknown album 403", rows={"albums": []}),
    Case("/api/albums/{{album.motor}}", method="PUT", json={"name": "No Remorse"},
         name="edit/album name conflict 409", rows={"albums": []}),
    Case("/api/albums/{{album.motor}}", method="PUT", json={"name": "No Remorse", "merge": True},
         name="edit/album merge", rows={"albums": [], "songs": [], "favorites": [], "ratings": []}),
    Case("/api/albums/{{album.bob_public}}", method="PUT", auth="alice", json={"name": "x"},
         name="edit/album of another user 403", rows={"albums": []}),
    Case("/api/artists/{{artist.motor}}", method="PUT", json={"name": "Motörhead (UK)"}, ignore=["album_cover"],
         name="edit/an artist", rows={"artists": [], "albums": [], "songs": []}),
    Case("/api/artists/{{artist.noyear}}", method="PUT", json={"name": "Koel"}, ignore=["album_cover"],
         name="edit/artist name conflict 409", rows={"artists": []}),
    Case("/api/artists/{{artist.noyear}}", method="PUT", json={"name": "Koel", "merge": True},
         ignore=["album_cover"], name="edit/artist merge", rows={"artists": [], "albums": [], "songs": []}),
    Case("/api/songs/publicize", method="PUT", auth="alice", json={"songs": ["{{song.alice_private}}"]},
         name="visibility/publicize", rows={"songs": []}),
    Case("/api/songs/privatize", method="PUT", auth="bob", json={"songs": ["{{song.bob_public}}"]},
         name="visibility/privatize", rows={"songs": []}),
    Case("/api/songs/privatize", method="PUT", auth="alice", json={"songs": ["{{song.bob_public}}"]},
         name="visibility/privatize song of another user 403", rows={"songs": []}),
    Case("/api/songs", method="DELETE", json={"songs": ["{{song.motor}}", "{{song.noyear}}"]},
         name="delete/songs", rows={"songs": [], "albums": [], "artists": [], "interactions": []}),
    Case("/api/songs", method="DELETE", auth="alice", json={"songs": ["{{song.bob_public}}"]},
         name="delete/song of another user 403", rows={"songs": []}),
]

# Routes Rust serves aren't passed through, so --strict leaves out the headers only the frameworks differ in.
RUST_SERVED = ("browse folders/", "browse songs/", "songs in folder/", "songs by folders/")
for _case in CASES:
    if (_case.name or "").startswith(RUST_SERVED):
        _case.ignore_headers = RUST_FRAMEWORK_HEADERS
