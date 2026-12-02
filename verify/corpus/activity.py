"""Section #6 (#152): playlists, playlist folders, smart playlists, collaboration, favorites and likes, ratings,
hidden songs, the queue, plays, listening statistics, equalizer presets and themes.

Every write case diffs all of the section's tables (ACTIVITY), with generated IDs, tokens and times masked, so a
route that writes the wrong row, or a row it should not touch, fails. Run the area with and without --plus:
Plus changes payloads (CollaborativeSongResource, is_collaborative) and gates themes and collaboration.
"""

import dataclasses

from parity import Case

# Tables the section writes -> columns compared only as null or set (created_at and updated_at always are).
ACTIVITY = {
    "favorites": ["id"],
    "ratings": ["id"],
    "hidden_songs": ["id"],
    "interactions": ["id", "last_played_at"],
    "plays": ["id", "played_at"],
    "queue_states": ["id"],
    "playlists": [],
    "playlist_song": ["id"],
    "playlist_folders": [],
    "playlist_playlist_folder": [],
    "playlist_user": ["id"],  # the playlist collaborators and owners
    "playlist_collaboration_tokens": ["id"],
    "themes": [],
    "users": ["password", "remember_token"],  # for users.preferences
}
TIMES = ["**.created_at", "**.updated_at", "**.added_at", "**.fmt_added_at"]  # added_at: songs a collaborator adds
ULID = r"[0-9A-HJKMNP-TV-Z]{26}"  # equalizer preset and theme IDs
NEW_PLAYLIST = dict(playlists=["id"], playlist_song=["playlist_id"], playlist_user=["playlist_id"],
                    playlist_playlist_folder=["playlist_id"])


def rows(**extra: list[str]) -> dict[str, list[str]]:
    return {table: ACTIVITY.get(table, []) + extra.get(table, []) for table in {**ACTIVITY, **extra}}


def write(path: str, method: str = "POST", *, name: str, masked: dict[str, list[str]] | None = None,
          ignore: list[str] | None = None, **kwargs) -> Case:
    return Case(path, method=method, name=name, rows=rows(**(masked or {})), ignore=TIMES + (ignore or []),
                **kwargs)


IMAGE_NAME = r"\b[0-9a-z]{26}\.(avif|webp|png|jpe?g)"  # stored images' ULID names
# tests/Helpers.php's minimal_base64_encoded_image(): an 8×8 PNG, unpadded.
THEME_PNG = ("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAgAAAAIAQMAAAD+wSzIAAAABlBMVEX///+/v7+jQ3Y5AAAADklEQVQI"
             "12P4AIX8EAgALgAD/aNpbtEAAAAASUVORK5CYII")

NO_DEBUG = {"APP_DEBUG": "false"}  # PHP's debug mode adds the exception and trace to JSON errors

SONGS = ["{{song.sigur}}", "{{song.sakamoto}}"]

# #162: a subfolder of admin's folder holding the smart playlist, a second top-level folder of admin's, and a
# folder of alice's.
CHILD_FOLDER = "9b1e2c3d-0000-4000-8000-0000000000f1"
OTHER_FOLDER = "9b1e2c3d-0000-4000-8000-0000000000f2"
ALICE_FOLDER = "9b1e2c3d-0000-4000-8000-0000000000f3"
CHILD_FOLDERS = [
    "INSERT INTO playlist_folders (id, name, user_id, parent_id) VALUES "
    f"('{CHILD_FOLDER}', 'Parity Child', {{{{user.admin}}}}, '{{{{playlist_folder.admin}}}}'), "
    f"('{OTHER_FOLDER}', 'Parity Other', {{{{user.admin}}}}, NULL), "
    f"('{ALICE_FOLDER}', 'Alice Folder', {{{{user.alice}}}}, NULL)",
    f"INSERT INTO playlist_playlist_folder (folder_id, playlist_id) VALUES ('{CHILD_FOLDER}', '{{{{playlist.smart}}}}')",
]


def folder_write(path: str, method: str = "POST", *, name: str, **kwargs) -> Case:
    """A playlist folder write, which also diffs `audits`. A new folder's generated id is masked in the rows and
    its audit, and ignored in the response."""
    if path != "/api/playlist-folders":
        return write(path, method, name=name, masked={"audits": ["id"]}, **kwargs)
    return write(path, method, name=name, masked={"audits": ["id", "auditable_id"], "playlist_folders": ["id"]},
                 ignore=["id"], scrub=[r'(?<="id":")[0-9a-f-]{36}', r'(?<=\\"id\\":\\")[0-9a-f-]{36}'], **kwargs)


CASES = [
    # Favorites and the deprecated likes
    Case("/api/songs/favorites", name="songs/favorites"),
    Case("/api/songs/favorite", name="songs/favorite (deprecated)"),
    Case("/api/songs/favorites", auth="alice", name="songs/favorites as alice"),
    write("/api/favorites/toggle", json={"type": "playable", "id": "{{song.motor}}"}, name="favorites/toggle on"),
    write("/api/favorites/toggle", json={"type": "playable", "id": "{{song.sigur}}"}, name="favorites/toggle off"),
    write("/api/favorites/toggle", json={"type": "album", "id": "{{album.motor}}"}, name="favorites/toggle album"),
    write("/api/favorites/toggle", json={"type": "artist", "id": "{{artist.sigur}}"},
          name="favorites/toggle artist"),
    write("/api/favorites/toggle", json={"type": "radio-station", "id": "{{radio.admin_public}}"},
          name="favorites/toggle radio station"),
    write("/api/favorites/toggle", json={"type": "playable", "id": "{{song.bob_private}}"}, auth="alice",
          name="favorites/toggle an inaccessible song"),
    write("/api/favorites/toggle", json={"type": "nope", "id": "{{song.motor}}"}, name="favorites/toggle 422"),
    write("/api/favorites", json={"type": "playable", "ids": ["{{song.motor}}", "{{song.noyear}}",
                                                              "{{song.sigur}}"]}, name="favorites/store"),
    write("/api/favorites", method="DELETE", json={"type": "playable", "ids": SONGS}, name="favorites/destroy"),
    write("/api/favorites", json={"type": "playable", "ids": []}, name="favorites/store 422"),
    write("/api/favorites/move", json={"songs": ["{{song.sakamoto}}"], "target": "{{song.sigur}}",
                                       "placement": "before"}, name="favorites/move before"),
    write("/api/favorites/move", json={"songs": ["{{song.sigur}}"], "target": "{{song.sakamoto}}",
                                       "placement": "after"}, name="favorites/move after"),
    write("/api/favorites/move", json={"songs": ["{{song.motor}}"], "target": "{{song.sigur}}",
                                       "placement": "after"}, name="favorites/move a non-favorite 422"),
    write("/api/interaction/like", json={"song": "{{song.motor}}"}, name="interaction/like"),
    write("/api/interaction/like", json={"song": "{{song.sigur}}"}, name="interaction/like off"),
    write("/api/interaction/batch/like", json={"songs": ["{{song.motor}}", "{{song.sigur}}"]},
          name="interaction/batch/like"),
    write("/api/interaction/batch/unlike", json={"songs": SONGS}, name="interaction/batch/unlike"),
    write("/api/interaction/batch/like", json={"songs": ["00000000-0000-0000-0000-000000000000"]},
          name="interaction/batch/like 422"),

    # Plays and recently played
    Case("/api/songs/recently-played", name="songs/recently-played"),
    Case("/api/songs/recently-played", query={"count": 1}, name="songs/recently-played count"),
    write("/api/interaction/play", json={"song": "{{song.motor}}"}, name="interaction/play",
          ignore=["**.last_played_at"]),
    write("/api/interaction/play", json={"song": "{{song.sakamoto}}"}, name="interaction/play first play",
          ignore=["**.last_played_at"]),
    write("/api/interaction/play", json={"song": "{{song.bob_private}}"}, auth="alice",
          name="interaction/play an inaccessible song", env=NO_DEBUG),
    write("/api/interaction/play", json={"song": "{{episode.1}}"}, name="interaction/play an episode",
          ignore=["**.last_played_at"]),
    # #157: what reaches Rust's play routes besides a valid song.
    Case("/api/songs/recently-played", auth="alice", name="songs/recently-played as alice"),
    Case("/api/songs/recently-played", auth="carol", name="songs/recently-played as carol"),
    Case("/api/songs/recently-played", auth=None, name="songs/recently-played guest 401"),
    Case("/api/songs/recently-played", method="POST", name="songs/recently-played POST 405"),
    Case("/api/interaction/play", name="interaction/play GET 404"),
    write("/api/interaction/play", form={"song": "{{song.motor}}"}, name="interaction/play form body"),
    write("/api/interaction/play", json={"song": "{{song.sigur}}"}, auth="alice", name="interaction/play as alice"),
    write("/api/interaction/play", json={"song": "{{song.carol}}"}, name="interaction/play another organization's song",
          env=NO_DEBUG),
    write("/api/interaction/play", json={"song": "{{song.motor}}"}, auth=None, name="interaction/play guest 401"),
    *[write("/api/interaction/play", json=body, name=f"interaction/play {label} 422")
      for label, body in [("missing", {}), ("blank", {"song": ""}), ("null", {"song": None}),
                          ("empty list", {"song": []}), ("unknown song", {"song": "00000000-0000-0000-0000-000000000000"}),
                          ("number", {"song": 42})]],

    # Hidden songs (Plus; 404 in Community, whose trace PHP's debug mode adds). #156: Rust serves them.
    *[dataclasses.replace(case, env=NO_DEBUG) for case in [
        Case("/api/songs/hidden", name="hidden songs/list"),
        Case("/api/songs/hidden", auth="alice", name="hidden songs/list as alice"),
        Case("/api/songs/hidden", auth="gina", name="hidden songs/list as a guest user"),
        Case("/api/songs/hidden", auth=None, name="hidden songs/list unauthenticated 401"),
        Case("/api/songs/hidden", method="PUT", name="hidden songs/list PUT 405"),
        write("/api/songs/hide", json={"songs": SONGS}, name="hidden songs/hide"),
        write("/api/songs/hide", json={"songs": ["{{song.noyear}}", "{{song.motor}}", "{{song.motor}}"]},
              name="hidden songs/hide one already hidden and a duplicate"),
        write("/api/songs/hide", form={"songs[]": ["{{song.motor}}", "{{song.sigur}}"]},
              name="hidden songs/hide form body"),
        write("/api/songs/hide", json={"songs": {"a": "{{song.motor}}"}}, name="hidden songs/hide an object"),
        write("/api/songs/hide", json={"songs": ["{{song.alice_public}}"]}, auth="alice",
              name="hidden songs/hide as alice"),
        write("/api/songs/hide", json={"songs": ["{{song.bob_public}}"]}, auth="gina",
              name="hidden songs/hide as a guest user"),
        write("/api/songs/hide", json={"songs": ["{{episode.1}}"]}, name="hidden songs/hide an episode"),
        write("/api/songs/hide", json={"songs": ["{{song.alice_public}}", "{{song.bob_private}}"]}, auth="alice",
              name="hidden songs/hide an inaccessible song 403"),
        write("/api/songs/hide", json={"songs": ["{{song.carol}}"]},
              name="hidden songs/hide another organization's song"),
        write("/api/songs/hide", json={"songs": []}, name="hidden songs/hide empty 422"),
        write("/api/songs/hide", json={}, name="hidden songs/hide missing 422"),
        write("/api/songs/hide", json={"songs": "{{song.motor}}"}, name="hidden songs/hide not an array 422"),
        write("/api/songs/hide", json={"songs": "nope"}, name="hidden songs/hide not an array or a song 422"),
        write("/api/songs/hide", json={"songs": ["{{song.motor}}", "00000000-0000-0000-0000-000000000000"]},
              name="hidden songs/hide an unknown song 422"),
        # PHP binds integers and booleans as integers: on MariaDB, 1 matches every seeded id (they start "01a"),
        # so these reach the access check (403); elsewhere they're 422s.
        write("/api/songs/hide", json={"songs": [None, 1, True]}, name="hidden songs/hide integers and a null"),
        write("/api/songs/hide", json={"songs": [False, 1.0, "1"]}, name="hidden songs/hide false, a float and text 422"),
        # array_unique leaves a list of one alone and whereIn binds the one value in its item; two items fail.
        write("/api/songs/hide", json={"songs": [["{{song.motor}}"]]}, name="hidden songs/hide a list in a list"),
        write("/api/songs/hide", json={"songs": [{"a": ["{{song.motor}}"]}]}, name="hidden songs/hide an object in a list"),
        write("/api/songs/hide", json={"songs": [["{{song.motor}}", "{{song.sigur}}"]]},
              name="hidden songs/hide two songs in a list in a list 500"),
        write("/api/songs/hide", json={"songs": [["{{song.motor}}"], ["{{song.sigur}}"]]},
              name="hidden songs/hide two lists in a list 500"),
        write("/api/songs/hide", json={"songs": SONGS}, auth=None, name="hidden songs/hide unauthenticated 401"),
        write("/api/songs/hide", json={}, auth=None, name="hidden songs/hide unauthenticated and invalid 401"),
        Case("/api/songs/hide", name="hidden songs/hide GET"),
        write("/api/songs/unhide", json={"songs": ["{{song.noyear}}"]}, name="hidden songs/unhide"),
        write("/api/songs/unhide", json={"songs": ["{{song.motor}}", "{{song.noyear}}"]},
              name="hidden songs/unhide one not hidden"),
        write("/api/songs/unhide", json={"songs": ["{{song.noyear}}"]}, auth="alice",
              name="hidden songs/unhide another user's hidden song"),
        write("/api/songs/unhide", json={"songs": ["{{song.bob_private}}"]}, auth="alice",
              name="hidden songs/unhide an inaccessible song 403"),
        write("/api/songs/unhide", json={"songs": ["nope"]}, name="hidden songs/unhide an unknown song 422"),
        write("/api/songs/unhide", json={"songs": ["{{song.noyear}}"]}, auth=None,
              name="hidden songs/unhide unauthenticated 401"),
        Case("/api/songs/unhide", method="DELETE", name="hidden songs/unhide DELETE 405"),
    ]],

    # Ratings
    write("/api/songs/{{song.motor}}/rating", "PUT", json={"rating": 4}, name="songs/rating new"),
    write("/api/songs/{{song.sigur}}/rating", "PUT", json={"rating": 2}, name="songs/rating change"),
    write("/api/songs/{{song.sigur}}/rating", "PUT", json={"rating": 0}, name="songs/rating clear"),
    write("/api/songs/{{song.sigur}}/rating", "PUT", json={"rating": 6}, name="songs/rating 422"),
    write("/api/songs/{{song.bob_private}}/rating", "PUT", json={"rating": 3}, auth="alice",
          name="songs/rating an inaccessible song", env=NO_DEBUG),
    write("/api/albums/{{album.sigur}}/rating", "PUT", json={"rating": 5}, name="albums/rating new"),
    write("/api/albums/{{album.motor}}/rating", "PUT", json={"rating": 1}, name="albums/rating change"),
    write("/api/artists/{{artist.sakamoto}}/rating", "PUT", json={"rating": 3}, name="artists/rating"),
    # #155: what reaches Rust's rating routes besides a valid rating.
    write("/api/songs/{{song.motor}}/rating", "PUT", form={"rating": "5"}, name="songs/rating form body"),
    write("/api/songs/{{song.motor}}/rating", "PUT", json={"rating": "3"}, name="songs/rating as text"),
    write("/api/songs/{{song.motor}}/rating", "PUT", json={"rating": 2.5}, name="songs/rating a fraction 422"),
    write("/api/songs/{{song.motor}}/rating", "PUT", json={"rating": -1}, name="songs/rating negative 422"),
    write("/api/songs/{{song.motor}}/rating", "PUT", json={}, name="songs/rating missing 422"),
    write("/api/songs/{{song.motor}}/rating", "PUT", json={"rating": "four"}, name="songs/rating not a number 422"),
    write("/api/songs/{{song.motor}}/rating", "PUT", json={"rating": 4}, auth=None, name="songs/rating guest 401"),
    *[write("/api/songs/{{song.motor}}/rating", "PUT", json={"rating": value}, name=f"songs/rating {label}")
      for label, value in [("too long text 422", "sixsix"), ("true", True), ("false 422", False), ("a list 422", [1]),
                           ("a long list 422", [1, 2, 3, 4, 5, 6]), ("a whole float", 5.0),
                           ("a whole float over 5 422", 6.0), ("leading zero 422", "03"), ("plus sign", "+3"),
                           ("blank 422", " "), ("null 422", None), ("an object 422", {"a": 1})]],
    write("/api/songs/00000000-0000-0000-0000-000000000000/rating", "PUT", json={"rating": 4},
          name="songs/rating unknown song 404",
          env=NO_DEBUG),
    write("/api/songs/00000000-0000-0000-0000-000000000000/rating", "PUT", json={"rating": 9},
          name="songs/rating unknown song with a bad rating 404",
          env=NO_DEBUG),
    write("/api/songs/not-a-uuid/rating", "PUT", json={"rating": 4}, name="songs/rating not a UUID 404",
          env=NO_DEBUG),
    write("/api/songs/not-a-uuid/rating", "PUT", json={"rating": 4}, auth=None,
          name="songs/rating not a UUID as a guest 404",
          env=NO_DEBUG),
    write("/api/songs/{{song.bob_private}}/rating", "PUT", json={"rating": 9}, auth="alice",
          name="songs/rating an inaccessible song with a bad rating"),
    write("/api/songs/{{episode.1}}/rating", "PUT", json={"rating": 4}, name="songs/rating an episode"),
    write("/api/songs/{{song.carol}}/rating", "PUT", json={"rating": 4}, name="songs/rating another organization's song",
          env=NO_DEBUG),
    Case("/api/songs/{{song.motor}}/rating", name="songs/rating GET 405"),
    write("/api/albums/{{album.motor}}/rating", "PUT", json={"rating": 0}, name="albums/rating clear"),
    write("/api/albums/{{album.bob_private}}/rating", "PUT", json={"rating": 3}, auth="alice",
          name="albums/rating an inaccessible album"),
    write("/api/albums/{{album.carol}}/rating", "PUT", json={"rating": 3}, name="albums/rating another organization's album",
          env=NO_DEBUG),
    write("/api/albums/nope/rating", "PUT", json={"rating": 3}, name="albums/rating unknown album 404",
          env=NO_DEBUG),
    write("/api/albums/{{album.motor}}/rating", "PUT", json={"rating": 6}, name="albums/rating 422"),
    write("/api/artists/{{artist.sakamoto}}/rating", "PUT", json={"rating": 0}, name="artists/rating clear"),
    write("/api/artists/{{artist.bob_private}}/rating", "PUT", json={"rating": 3}, auth="alice",
          name="artists/rating an inaccessible artist"),
    write("/api/artists/{{artist.unknown}}/rating", "PUT", json={"rating": 2}, name="artists/rating unknown artist"),
    write("/api/artists/nope/rating", "PUT", json={"rating": 3}, name="artists/rating not found 404",
          env=NO_DEBUG),
    write("/api/artists/{{artist.sakamoto}}/rating", "PUT", json={"rating": 6}, auth="gina", name="artists/rating 422 as guest"),

    # Queue
    Case("/api/queue/state", name="queue/state"),
    Case("/api/queue/state", auth="alice", name="queue/state without one"),
    write("/api/queue/state", "PUT", json={"songs": ["{{song.sakamoto}}", "{{song.sigur}}", "{{song.motor}}"]},
          name="queue/state update"),
    write("/api/queue/state", "PUT", json={"songs": []}, name="queue/state clear"),
    write("/api/queue/state", "PUT", json={"songs": ["{{song.motor}}"]}, auth="alice", name="queue/state create"),
    write("/api/queue/state", "PUT", json={"songs": ["{{song.bob_private}}"]}, auth="alice",
          name="queue/state an inaccessible song"),
    write("/api/queue/playback-status", "PUT", json={"song": "{{song.sigur}}", "position": 77},
          name="queue/playback-status"),
    write("/api/queue/playback-status", "PUT", json={"song": "{{song.sigur}}", "position": 5}, auth="alice",
          name="queue/playback-status without a queue"),
    write("/api/queue/playback-status", "PUT", json={"song": "{{song.sigur}}"}, name="queue/playback-status 422"),

    # Equalizer presets (in users.preferences; new IDs are ULIDs)
    write("/api/me/equalizer-presets", json={"name": "Another Preset", "preamp": -3,
                                             "gains": [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]},
          name="me/equalizer-presets store", scrub=[ULID]),
    write("/api/me/equalizer-presets", json={"name": "Short", "preamp": 0, "gains": [1, 2]},
          name="me/equalizer-presets store 422"),
    write("/api/me/equalizer-presets/{{equalizer_preset.admin}}", "DELETE", name="me/equalizer-presets destroy"),
    write("/api/me/equalizer-presets/unknown", "DELETE", name="me/equalizer-presets destroy unknown"),

    # Themes (Plus), without PHP's debug mode, which adds a trace to the Community edition's 404s
    Case("/api/themes", name="themes", env=NO_DEBUG),
    Case("/api/themes", auth="alice", name="themes as alice", env=NO_DEBUG),
    write("/api/themes", json={"name": "Parity Night", "fg_color": "#eeeeee", "bg_color": "#111111",
                               "highlight_color": "#ff0066", "font_family": "Inter", "font_size": 14},
          name="themes store", masked={"themes": ["id"]}, ignore=["id"], env=NO_DEBUG),
    write("/api/themes", json={"name": "Parity Day", "bg_image": THEME_PNG, "font_size": "16.5"},
          name="themes store with background", masked={"themes": ["id"]}, ignore=["id"], scrub=[IMAGE_NAME],
          env=NO_DEBUG),
    write("/api/themes", json={"name": " <b>Marked</b> up ", "fg_color": " #eee<script>x</script> ",
                               "bg_color": "a & b < c", "highlight_color": "<i>red</b>",
                               "font_family": "\"Fira Sans\", serif", "font_size": None, "bg_image": ""},
          name="themes store purified", masked={"themes": ["id"]}, ignore=["id"], env=NO_DEBUG),
    write("/api/themes", json={"name": "Bare"}, name="themes store name only", masked={"themes": ["id"]},
          ignore=["id"], env=NO_DEBUG),
    write("/api/themes", form={"name": "Form", "font_size": "12"}, name="themes store form",
          masked={"themes": ["id"]}, ignore=["id"], env=NO_DEBUG),
    write("/api/themes", json={"name": ""}, name="themes store 422", env=NO_DEBUG),
    write("/api/themes", json={"name": "x" * 192, "font_size": "big", "bg_image": "not an image!"},
          name="themes store 422 invalid fields", env=NO_DEBUG),
    write("/api/themes", json={"name": "Guest"}, auth=None, name="themes store as guest", env=NO_DEBUG),
    Case("/api/themes", auth=None, name="themes as guest", env=NO_DEBUG),
    write("/api/themes/{{theme.admin}}", "DELETE", name="themes destroy", env=NO_DEBUG),
    write("/api/themes/{{theme.admin}}", "DELETE", auth="alice", name="themes destroy as non-owner",
          env=NO_DEBUG),
    write("/api/themes/01jfakefakefakefakefakefak", "DELETE", name="themes destroy unknown", env=NO_DEBUG),
    write("/api/themes/{{theme.admin}}", "DELETE", auth=None, name="themes destroy as guest", env=NO_DEBUG),
    Case("/api/themes/{{theme.admin}}", name="themes other methods/GET", env=NO_DEBUG),
    write("/api/themes/{{theme.admin}}", "PUT", json={"name": "x"}, name="themes other methods/PUT",
          env=NO_DEBUG),

    # Playlist folders
    Case("/api/playlist-folders", name="playlist-folders"),
    Case("/api/playlist-folders", auth="alice", name="playlist-folders as alice"),
    write("/api/playlist-folders", json={"name": "New Folder"}, name="playlist-folders store",
          masked={"playlist_folders": ["id"]}, ignore=["id"]),
    write("/api/playlist-folders", json={"name": "Child", "parent_id": "{{playlist_folder.admin}}"},
          name="playlist-folders store nested", masked={"playlist_folders": ["id"]}, ignore=["id"]),
    write("/api/playlist-folders", json={"name": ""}, name="playlist-folders store 422"),
    write("/api/playlist-folders/{{playlist_folder.admin}}", "PATCH", json={"name": "Renamed Folder"},
          name="playlist-folders update"),
    write("/api/playlist-folders/{{playlist_folder.admin}}", "PATCH", json={"name": "Mine"}, auth="alice",
          name="playlist-folders update as non-owner", env=NO_DEBUG),
    write("/api/playlist-folders/{{playlist_folder.admin}}", "DELETE", name="playlist-folders destroy"),
    write("/api/playlist-folders/{{playlist_folder.admin}}/playlists", json={"playlists": ["{{playlist.smart}}"]},
          name="playlist-folders/playlists store"),
    write("/api/playlist-folders/{{playlist_folder.admin}}/playlists", "DELETE",
          json={"playlists": ["{{playlist.regular}}"]}, name="playlist-folders/playlists destroy"),
    write("/api/playlist-folders/{{playlist_folder.admin}}/playlists",
          json={"playlists": ["{{playlist.alice_shared}}"]}, auth="alice",
          name="playlist-folders/playlists store as non-owner", env=NO_DEBUG),
    # #162: what reaches Rust's playlist folder routes besides the cases above. Folder writes also diff
    # `audits` (PlaylistFolder is Auditable).
    *[folder_write(path, method, name=f"playlist-folders {label}", **kwargs) for label, path, method, kwargs in [
        ("store form body", "/api/playlist-folders", "POST", dict(form={"name": "  Form Folder  "})),
        ("store non-ASCII", "/api/playlist-folders", "POST", dict(json={"name": "Sigur Rós ✨"})),
        ("store parent null", "/api/playlist-folders", "POST", dict(json={"name": "Top", "parent_id": None})),
        ("store parent blank", "/api/playlist-folders", "POST", dict(json={"name": "Top", "parent_id": " "})),
        ("store parent in another case", "/api/playlist-folders", "POST",
         dict(json={"name": "Upper", "parent_id": OTHER_FOLDER.upper()}, sql=CHILD_FOLDERS)),
        ("store 422 every message", "/api/playlist-folders", "POST", dict(json={"name": 123, "parent_id": "abc"})),
        ("store 422 too long", "/api/playlist-folders", "POST", dict(json={"name": "x" * 192, "parent_id": 5})),
        ("store 422 a list", "/api/playlist-folders", "POST", dict(json={"name": ["a"]})),
        ("store 422 unknown parent", "/api/playlist-folders", "POST",
         dict(json={"name": "Orphan", "parent_id": "00000000-0000-4000-8000-000000000000"})),
        ("store 422 another user's parent", "/api/playlist-folders", "POST",
         dict(json={"name": "Mine", "parent_id": ALICE_FOLDER}, sql=CHILD_FOLDERS)),
        ("store guest 401", "/api/playlist-folders", "POST", dict(json={"name": "Guest"}, auth=None)),
        ("update PUT", "/api/playlist-folders/{{playlist_folder.admin}}", "PUT", dict(json={"name": "Put Folder"})),
        ("update same name", "/api/playlist-folders/{{playlist_folder.admin}}", "PATCH",
         dict(json={"name": "Parity Folder"})),
        ("update nothing", "/api/playlist-folders/{{playlist_folder.admin}}", "PATCH", dict(json={})),
        ("update 422 name null", "/api/playlist-folders/{{playlist_folder.admin}}", "PATCH",
         dict(json={"name": None})),
        ("update 422 into itself", "/api/playlist-folders/{{playlist_folder.admin}}", "PATCH",
         dict(json={"name": "Loop", "parent_id": "{{playlist_folder.admin}}"})),
        ("update 422 into a descendant", "/api/playlist-folders/{{playlist_folder.admin}}", "PATCH",
         dict(json={"parent_id": CHILD_FOLDER}, sql=CHILD_FOLDERS)),
        ("update 422 into another user's folder", "/api/playlist-folders/{{playlist_folder.admin}}", "PATCH",
         dict(json={"parent_id": ALICE_FOLDER}, sql=CHILD_FOLDERS)),
        ("update 422 as non-owner", "/api/playlist-folders/{{playlist_folder.admin}}", "PATCH",
         dict(json={"name": ""}, auth="alice")),
        ("update move to root", f"/api/playlist-folders/{CHILD_FOLDER}", "PATCH",
         dict(json={"parent_id": None}, sql=CHILD_FOLDERS)),
        ("update move and rename", "/api/playlist-folders/{{playlist_folder.admin}}", "PATCH",
         dict(json={"name": "Moved", "parent_id": OTHER_FOLDER}, sql=CHILD_FOLDERS)),
        ("update parent in another case", "/api/playlist-folders/{{playlist_folder.admin}}", "PATCH",
         dict(json={"parent_id": OTHER_FOLDER.upper()}, sql=CHILD_FOLDERS)),
        ("update unknown 404", "/api/playlist-folders/nope", "PATCH", dict(json={"name": "x"}, env=NO_DEBUG)),
        ("update guest 401", "/api/playlist-folders/{{playlist_folder.admin}}", "PATCH",
         dict(json={"name": "x"}, auth=None)),
        ("destroy with subfolders and playlists", "/api/playlist-folders/{{playlist_folder.admin}}", "DELETE",
         dict(sql=CHILD_FOLDERS)),
        ("destroy as non-owner", "/api/playlist-folders/{{playlist_folder.admin}}", "DELETE",
         dict(auth="alice", env=NO_DEBUG)),
        ("destroy unknown 404", "/api/playlist-folders/nope", "DELETE", dict(env=NO_DEBUG)),
    ]],
    *[write(path, method, name=f"playlist-folders/playlists {label}", **kwargs) for label, path, method, kwargs in [
        ("store from another folder", "/api/playlist-folders/{{playlist_folder.admin}}/playlists", "POST",
         dict(json={"playlists": ["{{playlist.smart}}", "{{playlist.regular}}"]}, sql=CHILD_FOLDERS)),
        ("store into a subfolder", f"/api/playlist-folders/{CHILD_FOLDER}/playlists", "POST",
         dict(json={"playlists": ["{{playlist.regular}}"]}, sql=CHILD_FOLDERS)),
        ("store one not as a list", "/api/playlist-folders/{{playlist_folder.admin}}/playlists", "POST",
         dict(json={"playlists": "{{playlist.smart}}"})),
        ("store a collaborated playlist", "/api/playlist-folders/{{playlist_folder.admin}}/playlists", "POST",
         dict(json={"playlists": ["{{playlist.alice_shared}}"]})),
        ("store form body", "/api/playlist-folders/{{playlist_folder.admin}}/playlists", "POST",
         dict(form={"playlists[]": "{{playlist.smart}}"})),
        ("store 422 missing", "/api/playlist-folders/{{playlist_folder.admin}}/playlists", "POST", dict(json={})),
        ("store 422 empty", "/api/playlist-folders/{{playlist_folder.admin}}/playlists", "POST",
         dict(json={"playlists": []})),
        ("store 422 not a list", "/api/playlist-folders/{{playlist_folder.admin}}/playlists", "POST",
         dict(json={"playlists": "nope"})),
        ("store 422 unknown", "/api/playlist-folders/{{playlist_folder.admin}}/playlists", "POST",
         dict(json={"playlists": ["{{playlist.smart}}", "nope", 1]})),
        ("store 422 another user's", "/api/playlist-folders/{{playlist_folder.admin}}/playlists", "POST",
         dict(json={"playlists": ["{{playlist.alice_shared}}"]}, auth="bob")),
        ("store unknown folder 404", "/api/playlist-folders/nope/playlists", "POST",
         dict(json={"playlists": ["{{playlist.smart}}"]}, env=NO_DEBUG)),
        ("store guest 401", "/api/playlist-folders/{{playlist_folder.admin}}/playlists", "POST",
         dict(json={"playlists": ["{{playlist.smart}}"]}, auth=None)),
        ("destroy one not in it", "/api/playlist-folders/{{playlist_folder.admin}}/playlists", "DELETE",
         dict(json={"playlists": ["{{playlist.smart}}"]})),
        ("destroy as non-owner", "/api/playlist-folders/{{playlist_folder.admin}}/playlists", "DELETE",
         dict(json={"playlists": ["{{playlist.alice_shared}}"]}, auth="alice", env=NO_DEBUG)),
        ("destroy 422", "/api/playlist-folders/{{playlist_folder.admin}}/playlists", "DELETE",
         dict(json={"playlists": "nope"})),
        ("destroy unknown folder 404", "/api/playlist-folders/nope/playlists", "DELETE",
         dict(json={"playlists": ["{{playlist.regular}}"]}, env=NO_DEBUG)),
    ]],
    # The resource routes without a controller method stay in PHP (its 500), as do the other methods.
    Case("/api/playlist-folders/{{playlist_folder.admin}}", name="playlist-folders show 500", env=NO_DEBUG),
    Case("/api/playlist-folders/{{playlist_folder.admin}}/playlists", name="playlist-folders/playlists index 500",
         env=NO_DEBUG),
    write("/api/playlist-folders", "DELETE", name="playlist-folders other methods/DELETE 405", env=NO_DEBUG),
    write("/api/playlist-folders/{{playlist_folder.admin}}", "POST", name="playlist-folders other methods/POST 405",
          env=NO_DEBUG),
    write("/api/playlist-folders/{{playlist_folder.admin}}/playlists", "PUT",
          name="playlist-folders other methods/playlists PUT 405", env=NO_DEBUG),

    # Playlists
    Case("/api/playlists", name="playlists"),
    Case("/api/playlists", auth="alice", name="playlists as alice"),
    Case("/api/playlists/{{playlist.regular}}/songs", name="playlists/songs"),
    Case("/api/playlists/{{playlist.alice_shared}}/songs", name="playlists/songs as collaborator"),
    Case("/api/playlists/{{playlist.alice_shared}}/songs", auth="alice", name="playlists/songs as owner of shared"),
    Case("/api/playlists/{{playlist.regular}}/songs", auth="bob", name="playlists/songs as stranger"),
    write("/api/playlists", json={"name": "Parity New", "songs": ["{{song.sigur}}", "{{song.motor}}"],
                                  "description": "made by the parity check"},
          name="playlists store", masked=NEW_PLAYLIST, ignore=["id"]),
    write("/api/playlists", json={"name": "In A Folder", "folder_id": "{{playlist_folder.admin}}"},
          name="playlists store in a folder", masked=NEW_PLAYLIST, ignore=["id"]),
    write("/api/playlists", json={"name": "In A New Folder", "folder_name": "Fresh Folder"},
          name="playlists store in a new folder",
          masked={**NEW_PLAYLIST, "playlist_folders": ["id"], "playlist_playlist_folder": ["folder_id", "playlist_id"]},
          ignore=["id", "folder_id"]),
    write("/api/playlists", json={"name": "Smart New", "rules": [{
        "id": "9b1e2c3d-0000-4000-8000-000000000901",
        "rules": [{"id": "9b1e2c3d-0000-4000-8000-000000000902", "model": "artist.name", "operator": "is",
                   "value": ["Motörhead"]}]}]},
          name="playlists store smart", masked=NEW_PLAYLIST, ignore=["id"]),
    write("/api/playlists", json={"name": "Bad Rules", "rules": [{"id": "x", "rules": [{"model": "nope"}]}]},
          name="playlists store smart 422"),
    write("/api/playlists", json={"name": "Stolen", "songs": ["{{song.bob_private}}"]}, auth="alice",
          name="playlists store with an inaccessible song", masked=NEW_PLAYLIST, ignore=["id"]),
    write("/api/playlists", json={}, name="playlists store 422"),
    write("/api/playlists/{{playlist.regular}}", "PUT", json={"name": "Parity Mix 2", "description": "changed"},
          name="playlists update"),
    write("/api/playlists/{{playlist.regular}}", "PUT", json={"name": "Parity Mix", "folder_id": None},
          name="playlists update out of its folder"),
    write("/api/playlists/{{playlist.smart}}", "PUT", json={"name": "Parity Smart", "rules": [{
        "id": "9b1e2c3d-0000-4000-8000-000000000903",
        "rules": [{"id": "9b1e2c3d-0000-4000-8000-000000000904", "model": "year", "operator": "isLessThan",
                   "value": [1990]}]}]},
          name="playlists update rules"),
    write("/api/playlists/{{playlist.regular}}", "PUT", json={"name": "Hijacked"}, auth="alice",
          name="playlists update as non-owner"),
    write("/api/playlists/{{playlist.regular}}", "DELETE", name="playlists destroy"),
    write("/api/playlists/{{playlist.alice_shared}}", "DELETE", name="playlists destroy as collaborator"),
    write("/api/playlists/{{playlist.regular}}/songs", json={"songs": ["{{song.noyear}}", "{{song.bob_public}}"]},
          name="playlists/songs store"),
    write("/api/playlists/{{playlist.regular}}/songs", json={"songs": ["{{song.sigur}}"]},
          name="playlists/songs store a duplicate"),
    write("/api/playlists/{{playlist.alice_shared}}/songs", json={"songs": ["{{song.motor}}"]},
          name="playlists/songs store as collaborator"),
    write("/api/playlists/{{playlist.smart}}/songs", json={"songs": ["{{song.motor}}"]},
          name="playlists/songs store on a smart playlist"),
    write("/api/playlists/{{playlist.regular}}/songs", json={"songs": ["{{song.motor}}"]}, auth="bob",
          name="playlists/songs store as stranger"),
    write("/api/playlists/{{playlist.regular}}/songs", "DELETE", json={"songs": ["{{song.sakamoto}}"]},
          name="playlists/songs destroy"),
    write("/api/playlists/{{playlist.regular}}/songs", "DELETE", json={"songs": []},
          name="playlists/songs destroy 422"),
    write("/api/playlists/{{playlist.regular}}/songs/move",
          json={"songs": ["{{song.motor}}"], "target": "{{song.sigur}}", "placement": "before"},
          name="playlists/songs/move before"),
    write("/api/playlists/{{playlist.regular}}/songs/move",
          json={"songs": ["{{song.sigur}}", "{{song.sakamoto}}"], "target": "{{song.motor}}", "placement": "after"},
          name="playlists/songs/move after"),
    write("/api/playlists/{{playlist.regular}}/songs/move",
          json={"songs": ["{{song.sigur}}"], "target": "{{song.motor}}", "placement": "sideways"},
          name="playlists/songs/move 422"),

    # Collaboration (Plus)
    Case("/api/playlists/{{playlist.alice_shared}}/collaborators", name="playlists/collaborators"),
    Case("/api/playlists/{{playlist.regular}}/collaborators", auth="bob", name="playlists/collaborators as stranger"),
    write("/api/playlists/{{playlist.regular}}/collaborators/invite", name="playlists/collaborators/invite",
          masked={"playlist_collaboration_tokens": ["token"]}, scrub=[r'"token":"[^"]+"']),
    write("/api/playlists/{{playlist.alice_shared}}/collaborators/invite",
          name="playlists/collaborators/invite as collaborator"),
    write("/api/playlists/collaborators/accept", json={"token": "parity-collaboration-token"}, auth="bob",
          name="playlists/collaborators/accept"),
    write("/api/playlists/collaborators/accept", json={"token": "no-such-token"}, auth="bob",
          name="playlists/collaborators/accept unknown token"),
    write("/api/playlists/{{playlist.alice_shared}}/collaborators", "DELETE",
          json={"collaborator": "{{user.admin.public_id}}"}, auth="alice", name="playlists/collaborators destroy"),
    write("/api/playlists/{{playlist.alice_shared}}/collaborators", "DELETE",
          json={"collaborator": "{{user.alice.public_id}}"}, auth="alice",
          name="playlists/collaborators destroy the owner"),
    write("/api/playlists/{{playlist.alice_shared}}/collaborators", "DELETE",
          json={"collaborator": "{{user.bob.public_id}}"}, auth="alice",
          name="playlists/collaborators destroy a non-collaborator"),

    # The approved difference (Jesse): PHP fails to delete a user who has favorites, Rust deletes them.
    write("/api/users/{{user.bob.public_id}}", "DELETE", name="delete a user with favorites",
          masked={"users": ["deletion_requested_at"]},
          known_diff="approved: deleting a user with favorites succeeds in Rust and fails in PHP"),
]

# Listening statistics: every period, in UTC (the default) and two timezones on either side of it. Each case
# starts from the snapshot, so neither side reads statistics the other cached.
for period in ("week", "month", "year", "all"):
    for tz in (None, "America/Los_Angeles", "Asia/Tokyo"):
        CASES.append(Case("/api/me/listening-statistics", query={"period": period, **({"timezone": tz} if tz else {})},
                          name=f"me/listening-statistics {period} {tz or 'UTC'}", write=True))
CASES += [
    Case("/api/me/listening-statistics", query={"period": "all"}, auth="alice", write=True,
         name="me/listening-statistics without plays"),
    Case("/api/me/listening-statistics", query={"period": "decade"}, name="me/listening-statistics 422"),
    Case("/api/me/listening-statistics", query={"period": "week", "timezone": "Mars/Base"},
         name="me/listening-statistics bad timezone 422"),
]

# One smart playlist per rule model/operator pair of SmartPlaylistServiceTest (seeded in verify/seed.php).
SMART_RULES = [
    "title.is", "title.is_case", "title.isNot", "title.contains", "title.notContain", "title.beginsWith",
    "title.endsWith", "album.name.is", "artist.name.is", "artist.name.beginsWith", "genre.is", "genre.isNot",
    "year.is", "year.isNot", "year.isGreaterThan", "year.isLessThan", "year.isBetween",
    "interactions.play_count.isGreaterThan", "interactions.last_played_at.inLast",
    "interactions.last_played_at.notInLast", "interactions.last_played_at.is", "length.isGreaterThan",
    "length.isBetween", "created_at.inLast", "created_at.notInLast", "created_at.isBetween", "groups.or",
    "episodes.excluded",
]
CASES += [Case(f"/api/playlists/{{{{playlist.smart.{key}}}}}/songs", name=f"smart playlist {key}")
          for key in SMART_RULES]
