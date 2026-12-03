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


def equalizer(case: str, **body) -> Case:
    """POST me/equalizer-presets with a valid body changed by `body` (None removes a field)."""
    data = {"name": "Odd", "preamp": 0, "gains": [0, 1, 2, 3, 4, 5, 6, 7, 8, 9], **body}
    return write("/api/me/equalizer-presets", json={k: v for k, v in data.items() if v is not None},
                 name=f"me/equalizer-presets store {case}", scrub=[ULID])


# #160: StoreEqualizerPresetRequest's quirks (every failing rule reported, sizes as a value, a count or a text's
# length, `(string)` floats at 14 digits, gains as an object) and where presets sort among admin's.
EQUALIZER_ODD_INPUTS = [
    equalizer("numeric text", name="  Padded  ", preamp=" 1.5 ", gains=["1", " 2 ", "3.0", "+4", "5.", ".5", "1e1",
                                                                       "-0", "-20", "20"]),
    equalizer("tiny and boundary floats", preamp=0.00001, gains=[1e-7, -2.5e-5, 0.0001, 19.999999999999,
                                                                  20.00000000000001, 0, 0, 0, 0, -0.0]),
    equalizer("gains as an object", gains={str(i): i for i in range(10)}),
    equalizer("sorted before uppercase", name="_underscore"),
    equalizer("sorted after letters", name="Ébène"),
    equalizer("case-insensitive sort", name="parity preset"),
    write("/api/me/equalizer-presets", form={"name": "Form", "preamp": "2", "gains[]": [str(i) for i in range(10)]},
          name="me/equalizer-presets store form body", scrub=[ULID]),
    write("/api/me/equalizer-presets", json={"name": "Alice", "preamp": 0, "gains": [0] * 10}, auth="alice",
          name="me/equalizer-presets store as alice", scrub=[ULID]),
    write("/api/me/equalizer-presets", json={"name": "Guest", "preamp": 0, "gains": [0] * 10}, auth=None,
          name="me/equalizer-presets store as guest"),
    write("/api/me/equalizer-presets", json={}, name="me/equalizer-presets store 422 empty"),
    equalizer("422 blank", name="   ", preamp="", gains=[]),
    equalizer("422 not strings or arrays", name=5, preamp=True, gains="abcdefghij"),
    equalizer("422 arrays", name=["x"], preamp=list(range(25)), gains=1234567890),
    equalizer("422 long text", name={"a": 1}, preamp="abcdefghijklmnopqrstuvwxyz", gains=1.23456789),
    equalizer("422 out of range", preamp="20.0000000000000000001", gains=[50, -21, "1e2000", "1e-1001", 20.0001,
                                                                         [1], [], None, "x", {"a": 1, "b": 2}]),
    equalizer("422 eleven gains", preamp=-50, gains=[0] * 11),
    equalizer("422 odd keys", gains={"myKey": "x", "a.b": 1, "": 2, "with space": None, "c.d": "y",
                                     **{str(i): 0 for i in range(5)}}),
    equalizer("422 empty key", gains={"": "x", "a.b": 1, **{str(i): 0 for i in range(8)}}),
    write("/api/me/equalizer-presets/{{equalizer_preset.admin}}", "DELETE", auth="alice",
          name="me/equalizer-presets destroy another user's preset"),
    write("/api/me/equalizer-presets/{{equalizer_preset.admin}}", "DELETE", auth=None,
          name="me/equalizer-presets destroy as guest"),
    write("/api/me/equalizer-presets/parity%20equalizer%20preset", "DELETE",
          name="me/equalizer-presets destroy encoded id"),
    # The methods Rust doesn't serve on these paths stay PHP's (SERVED_BY_RUST).
    Case("/api/me/equalizer-presets", name="me/equalizer-presets other methods/GET", env=NO_DEBUG),
    write("/api/me/equalizer-presets/{{equalizer_preset.admin}}", "PUT", json={"name": "X"},
          name="me/equalizer-presets other methods/PUT", env=NO_DEBUG),
]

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


NEW_ID = [r'(?<="id":")[0-9a-f-]{36}', r'(?<=\\"id\\":\\")[0-9a-f-]{36}']


def playlist_write(path: str, method: str = "POST", *, name: str, image: bool = False, new_folder: bool = False,
                   **kwargs) -> Case:
    """A playlist write (#163), which also diffs `audits`. A new playlist's or folder's generated id is masked in the
    rows and audits and ignored in the response; with `image`, so is a newly stored cover's name."""
    masked: dict[str, list[str]] = {"audits": ["id"]}
    ignore: list[str] = []
    scrub: list[str] = []
    if path == "/api/playlists" or new_folder:
        masked["audits"].append("auditable_id")
        scrub += NEW_ID
    if path == "/api/playlists":
        masked.update({k: v for k, v in NEW_PLAYLIST.items() if k != "playlist_playlist_folder"})
        masked["playlist_playlist_folder"] = ["playlist_id"]
        ignore.append("id")
    if new_folder:
        masked["playlist_folders"] = ["id"]
        masked["playlist_playlist_folder"] = masked.get("playlist_playlist_folder", []) + ["folder_id"]
        ignore.append("folder_id")
    if image:
        masked["playlists"] = masked.get("playlists", []) + ["cover"]
        scrub.append(IMAGE_NAME)
    return write(path, method, name=name, masked=masked, ignore=ignore, scrub=scrub, **kwargs)



# #164: a playlist's songs. The regular playlist holds sigur, sakamoto and motor (positions 1 to 3); alice's shared
# playlist holds alice_public, with admin as its collaborator. Writes also diff `songs`: adding to a collaborative
# playlist (Plus) makes the adder's private songs in it public.
PS = "/api/playlists/{{playlist.regular}}/songs"
PS_SHARED = "/api/playlists/{{playlist.alice_shared}}/songs"
PS_SMART = "/api/playlists/{{playlist.smart}}/songs"
PS_MOVE = "/api/playlists/{{playlist.regular}}/songs/move"
UNKNOWN_PLAYLIST = "/api/playlists/9b1e2c3d-0000-4000-8000-0000000000ff/songs"
UNKNOWN_SONG = "00000000-0000-0000-0000-000000000000"


def ps_write(path: str, method: str = "POST", *, name: str, **kwargs) -> Case:
    return write(path, method, name=f"playlist songs/{name}", masked={"songs": []}, **kwargs)


def playlist_song(playlist: str, song: str, user: str, position: int) -> str:
    return ("INSERT INTO playlist_song (playlist_id, song_id, user_id, position, created_at, updated_at) VALUES "
            f"('{{{{playlist.{playlist}}}}}', '{{{{{song}}}}}', {{{{user.{user}}}}}, {position}, "
            "'2026-01-02 03:04:05', '2026-01-02 03:04:05')")


MAKE_MOTOR_PRIVATE = "UPDATE songs SET is_public = false WHERE id = '{{song.motor}}'"


# #165: playlist collaboration (Plus; Community answers 404 once the playlist is bound). Alice's shared playlist has
# admin as its collaborator; the seeded invite `parity-collaboration-token` is to admin's regular playlist, which
# holds admin's sigur, sakamoto and motor. Writes also diff `songs`: joining makes the owner's private songs in the
# playlist public. PHP's answers to odd inputs are kept: `request('token')` goes to a `string` parameter (numbers as
# text, null and arrays a TypeError 500), and `collaborator` is bound as PHP binds it for `exists` (integers as
# numbers on MariaDB), then looked up as text after the policy check.
COLLAB = "/api/playlists/{{playlist.alice_shared}}/collaborators"
INVITE = "/api/playlists/{{playlist.regular}}/collaborators/invite"
ACCEPT = "/api/playlists/collaborators/accept"
TOKEN = "parity-collaboration-token"
EXPIRE_TOKEN = f"UPDATE playlist_collaboration_tokens SET created_at = '2000-01-01 00:00:00' WHERE token = '{TOKEN}'"
SHARED_TOKEN = ("INSERT INTO playlist_collaboration_tokens (playlist_id, token, created_at, updated_at) VALUES "
                "('{{playlist.alice_shared}}', 'parity-shared-token', '2099-01-01 00:00:00', '2099-01-01 00:00:00')")
ALICE_COLLABORATES = ("INSERT INTO playlist_user (playlist_id, user_id, role, position, created_at, updated_at) VALUES "
                      "('{{playlist.regular}}', {{user.alice}}, 'collaborator', 0, '2026-01-02 03:04:05', "
                      "'2026-01-02 03:04:05')")


def collab_write(path: str, method: str = "POST", *, name: str, env: dict[str, str] | None = None,
                 **kwargs) -> Case:
    return write(path, method, name=f"playlist collaboration/{name}", env={**NO_DEBUG, **(env or {})},
                 masked={"songs": [], "playlist_collaboration_tokens": ["token"]}, **kwargs)


def collab_read(path: str, *, name: str, **kwargs) -> Case:
    return Case(path, name=f"playlist collaboration/{name}", env=NO_DEBUG, **kwargs)


# Joining queues MakePlaylistSongsPublic: the legacy app runs it inline on its sync queue, and Rust queues it on the
# database queue unless told otherwise, which no worker reads here.
SYNC_QUEUE = {"QUEUE_CONNECTION": "sync"}


def accept(name: str, body=None, *, auth: str = "bob", env: dict[str, str] | None = None, path: str = ACCEPT,
           **kwargs) -> Case:
    if body is None:
        body = {"token": TOKEN}
    return collab_write(path, json=body, auth=auth, name=f"accept {name}", env={**SYNC_QUEUE, **(env or {})},
                        **kwargs)


def remove(name: str, collaborator, *, auth: str = "alice", **kwargs) -> Case:
    return collab_write(COLLAB, "DELETE", json={"collaborator": collaborator}, auth=auth, name=f"destroy {name}",
                        **kwargs)


COLLABORATION = [
    # Listing
    collab_read(COLLAB, name="index as collaborator"),
    collab_read(COLLAB, auth="alice", name="index as owner"),
    collab_read(COLLAB, auth="bob", name="index as stranger"),
    collab_read("/api/playlists/{{playlist.regular}}/collaborators", name="index without collaborators"),
    collab_read("/api/playlists/{{playlist.smart}}/collaborators", name="index smart"),
    collab_read("/api/playlists/9b1e2c3d-0000-4000-8000-0000000000ff/collaborators", name="index unknown playlist"),
    collab_read("/api/playlists/9b1e2c3d-0000-4000-8000-0000000000ff/collaborators", headers={"Accept": "text/html"},
                name="index unknown playlist as a browser"),
    collab_read("/api/playlists/not-a-uuid/collaborators", name="index id not a uuid"),
    collab_read(COLLAB, auth=None, name="index guest 401"),
    collab_read(COLLAB, name="index with a second collaborator", write=True,
                sql=[ALICE_COLLABORATES.replace("{{playlist.regular}}", "{{playlist.alice_shared}}")
                     .replace("{{user.alice}}", "{{user.bob}}")]),

    # Inviting
    collab_write(INVITE, name="invite", scrub=[r'"token":"[^"]+"']),
    collab_write(INVITE, name="invite as a form", form={"x": "1"}, scrub=[r'"token":"[^"]+"']),
    collab_write("/api/playlists/{{playlist.alice_shared}}/collaborators/invite", name="invite as collaborator"),
    collab_write(INVITE, auth="bob", name="invite as stranger"),
    collab_write("/api/playlists/{{playlist.smart}}/collaborators/invite", name="invite smart"),
    collab_write("/api/playlists/9b1e2c3d-0000-4000-8000-0000000000ff/collaborators/invite",
                 name="invite unknown playlist"),
    collab_write(INVITE, auth=None, name="invite guest 401"),

    # Accepting
    accept("new collaborator"),
    accept("makes the owner's private songs public", sql=[MAKE_MOTOR_PRIVATE]),
    accept("as the owner", auth="admin", sql=[MAKE_MOTOR_PRIVATE]),
    accept("as a second collaborator", sql=[ALICE_COLLABORATES]),
    accept("as a collaborator already", {"token": "parity-shared-token"}, auth="admin",
           sql=[SHARED_TOKEN, "UPDATE songs SET is_public = false WHERE id = '{{song.alice_public}}'"]),
    accept("expired", sql=[EXPIRE_TOKEN]),
    accept("unknown token", {"token": "no-such-token"}),
    accept("unknown token as a browser", {"token": "no-such-token"}, headers={"Accept": "text/html"}),
    accept("in another letter case", {"token": TOKEN.upper()}),
    accept("padded", {"token": f"  {TOKEN}  "}),
    collab_write(ACCEPT, form={"token": TOKEN}, auth="bob", env=SYNC_QUEUE, name="accept as a form"),
    accept("in the query", {}, path=ACCEPT + f"?token={TOKEN}"),
    accept("body before query", path=ACCEPT + "?token=no-such-token"),
    accept("missing token", {}),
    accept("blank token", {"token": "  "}),
    accept("number token", {"token": 42}),
    accept("float token", {"token": 1.0}),
    accept("true token", {"token": True}),
    accept("false token", {"token": False}),
    accept("list token", {"token": [TOKEN]}),
    accept("object token", {"token": {"a": TOKEN}}),
    accept("query array", {}, path=ACCEPT + "?token[]=x"),
    accept("guest 401", auth=None),

    # Removing
    remove("collaborator", "{{user.admin.public_id}}"),
    remove("collaborator with the songs they added", "{{user.admin.public_id}}",
           sql=[playlist_song("alice_shared", "song.motor", "admin", 2),
                playlist_song("alice_shared", "song.sigur", "alice", 3)]),
    remove("the owner", "{{user.alice.public_id}}"),
    remove("a non-collaborator", "{{user.bob.public_id}}"),
    remove("as the collaborator", "{{user.admin.public_id}}", auth="admin"),
    remove("as stranger", "{{user.admin.public_id}}", auth="bob"),
    remove("as stranger invalid", "nope", auth="bob"),
    collab_write("/api/playlists/9b1e2c3d-0000-4000-8000-0000000000ff/collaborators", "DELETE",
                 json={"collaborator": "{{user.admin.public_id}}"}, name="destroy unknown playlist"),
    collab_write(COLLAB, "DELETE", json={}, auth="alice", name="destroy 422 missing"),
    remove("422 unknown", "nope"),
    remove("422 blank", "  "),
    remove("422 null", None),
    remove("padded", "  {{user.admin.public_id}}  "),
    collab_write(COLLAB, "DELETE", json=lambda m: {"collaborator": m["user.admin.public_id"].upper()}, auth="alice",
                 name="destroy in upper case"),
    collab_write(COLLAB, "DELETE", form={"collaborator": "{{user.admin.public_id}}"}, auth="alice",
                 name="destroy as a form"),
    remove("quirk integer 0", 0),
    remove("quirk integer 1", 1),
    remove("quirk true", True),
    remove("quirk false", False),
    remove("quirk list", ["{{user.admin.public_id}}"]),
    remove("quirk nested list", [["{{user.admin.public_id}}"]]),
    remove("quirk list of two", ["{{user.admin.public_id}}", "{{user.bob.public_id}}"]),
    remove("quirk object", {"a": "{{user.admin.public_id}}"}),
    collab_write(COLLAB, "DELETE", json={"collaborator": "{{user.admin.public_id}}"}, auth=None,
                 name="destroy guest 401"),

    # The resource's other methods stay in PHP.
    collab_write(COLLAB, "POST", name="other methods/POST collaborators"),
    collab_write(COLLAB, "PUT", name="other methods/PUT collaborators"),
    collab_read(INVITE, name="other methods/GET invite"),
    collab_read(ACCEPT, name="other methods/GET accept"),
    collab_write(ACCEPT, "DELETE", name="other methods/DELETE accept"),
]

PLAYLIST_SONGS = [
    # Listing
    Case(PS, name="playlist songs/index"),
    Case(PS_SHARED, name="playlist songs/index as collaborator"),
    Case(PS_SHARED, auth="alice", name="playlist songs/index as owner of shared"),
    Case(PS, auth="bob", name="playlist songs/index as stranger", env=NO_DEBUG),
    Case(PS_SMART, name="playlist songs/index smart"),
    Case(PS_SMART, auth="bob", name="playlist songs/index smart as stranger", env=NO_DEBUG),
    Case(PS, auth=None, name="playlist songs/index guest 401"),
    Case(UNKNOWN_PLAYLIST, name="playlist songs/index unknown playlist", env=NO_DEBUG),
    Case(UNKNOWN_PLAYLIST, name="playlist songs/index unknown playlist as a browser", headers={"Accept": "text/html"},
         env=NO_DEBUG),
    Case("/api/playlists/not-a-uuid/songs", name="playlist songs/index id not a uuid", env=NO_DEBUG),
    Case(PS, name="playlist songs/index with another user's private and public songs and an episode", write=True,
         sql=[playlist_song("regular", "song.bob_private", "bob", 4), playlist_song("regular", "song.bob_public", "bob", 5),
              playlist_song("regular", "episode.1", "admin", 6)]),
    Case(PS_SHARED, name="playlist songs/index collaborative with alice's private song", write=True,
         sql=[playlist_song("alice_shared", "song.alice_private", "alice", 2)]),

    # Adding
    ps_write(PS, json={"songs": ["{{song.noyear}}", "{{song.bob_public}}"]}, name="store"),
    ps_write(PS, json={"songs": ["{{song.sigur}}"]}, name="store a duplicate"),
    ps_write(PS, json={"songs": ["{{song.noyear}}", "{{song.sigur}}", "{{song.noyear}}"]},
             name="store new, held and repeated songs"),
    ps_write(PS, json={"songs": ["{{episode.1}}", "{{song.carol}}"]}, name="store an episode and another org's song",
             env=NO_DEBUG),
    ps_write(PS, json={"songs": ["{{episode.1}}", "{{song.various_motor}}"]}, name="store an episode"),
    ps_write(PS, form={"songs[]": "{{song.noyear}}"}, name="store form body"),
    ps_write(PS, json={"songs": {"a": "{{song.noyear}}", "b": "{{song.motor_remorse}}"}}, name="store an object"),
    ps_write(PS, json={"songs": [["{{song.noyear}}"]]}, name="store a nested list of one", env=NO_DEBUG),
    ps_write(PS, json={"songs": [["{{song.noyear}}", "{{song.motor_remorse}}"]]}, name="store a nested list of two",
             env=NO_DEBUG),
    ps_write(PS, json={"songs": ["{{song.noyear}}", ["{{song.motor_remorse}}"]]},
             name="store a list beside an id", env=NO_DEBUG),
    ps_write(PS_SHARED, json={"songs": ["{{song.motor}}"]}, name="store as collaborator"),
    ps_write(PS_SHARED, json={"songs": ["{{song.motor}}", "{{song.alice_public}}"]}, sql=[MAKE_MOTOR_PRIVATE],
             name="store own private song as collaborator"),
    ps_write(PS, json={"songs": ["{{song.motor_remorse}}"]}, sql=[MAKE_MOTOR_PRIVATE.replace("motor", "motor_remorse")],
             name="store own private song as owner"),
    ps_write(PS_SHARED, json={"songs": ["{{song.alice_private}}"]}, auth="alice",
             name="store own private song into shared as owner"),
    ps_write(PS_SMART, json={"songs": ["{{song.motor}}"]}, name="store on a smart playlist", env=NO_DEBUG),
    ps_write(PS_SMART, json={"songs": ["{{song.motor}}"]}, auth="bob", name="store on a smart playlist as stranger",
             env=NO_DEBUG),
    ps_write(PS, json={"songs": ["{{song.motor}}"]}, auth="bob", name="store as stranger", env=NO_DEBUG),
    ps_write(PS, json={"songs": [UNKNOWN_SONG]}, auth="bob", name="store invalid as stranger", env=NO_DEBUG),
    ps_write(PS, json={"songs": ["{{song.bob_private}}"]}, name="store an inaccessible song", env=NO_DEBUG),
    ps_write(PS, json={"songs": [UNKNOWN_SONG]}, name="store an unknown song", env=NO_DEBUG),
    ps_write(UNKNOWN_PLAYLIST, json={"songs": ["{{song.motor}}"]}, name="store unknown playlist", env=NO_DEBUG),
    ps_write(PS, json={"songs": ["{{song.motor}}"]}, auth=None, name="store guest 401"),
    *[ps_write(PS, json=body, name=f"store {label}", env=NO_DEBUG)
      for label, body in [("missing 422", {}), ("null 422", {"songs": None}), ("empty 422", {"songs": []}),
                          ("blank 422", {"songs": " "}), ("text 422", {"songs": "{{song.noyear}}"}),
                          ("number 422", {"songs": 5}), ("true 422", {"songs": True}),
                          ("integer item", {"songs": [1]}), ("true item", {"songs": [True]}),
                          ("null item", {"songs": [None]}), ("empty object 422", {"songs": {}})]],

    # Removing
    ps_write(PS, "DELETE", json={"songs": ["{{song.sakamoto}}"]}, name="destroy"),
    ps_write(PS, "DELETE", json={"songs": ["{{song.sakamoto}}", "{{song.sigur}}", "{{song.sakamoto}}"]},
             name="destroy several"),
    ps_write(PS, "DELETE", json={"songs": ["{{song.noyear}}"]}, name="destroy a song not in the playlist"),
    ps_write(PS, "DELETE", form={"songs[]": "{{song.sigur}}"}, name="destroy form body"),
    ps_write(PS, "DELETE", json={"songs": {"x": "{{song.sigur}}"}}, name="destroy an object"),
    ps_write(PS, "DELETE", json={"songs": [["{{song.sigur}}"]]}, name="destroy a nested list of one"),
    ps_write(PS, "DELETE", json={"songs": [["{{song.sigur}}", "{{song.motor}}"]]}, name="destroy a nested list of two",
             env=NO_DEBUG),
    ps_write(PS, "DELETE", json={"songs": ["{{song.sigur}}", ["{{song.motor}}"]]}, name="destroy a list beside an id",
             env=NO_DEBUG),
    ps_write(PS_SHARED, "DELETE", json={"songs": ["{{song.alice_public}}"]}, name="destroy as collaborator"),
    ps_write(PS, "DELETE", json={"songs": ["{{song.sigur}}"]}, auth="bob", name="destroy as stranger", env=NO_DEBUG),
    ps_write(PS_SMART, "DELETE", json={"songs": ["{{song.sigur}}"]}, name="destroy on a smart playlist", env=NO_DEBUG),
    ps_write(UNKNOWN_PLAYLIST, "DELETE", json={"songs": ["{{song.sigur}}"]}, name="destroy unknown playlist",
             env=NO_DEBUG),
    ps_write(PS, "DELETE", json={"songs": ["{{song.sigur}}"]}, auth=None, name="destroy guest 401"),
    *[ps_write(PS, "DELETE", json=body, name=f"destroy {label}", env=NO_DEBUG)
      for label, body in [("missing 422", {}), ("empty 422", {"songs": []}), ("text 422", {"songs": "{{song.sigur}}"}),
                          ("unknown song 422", {"songs": [UNKNOWN_SONG]}),
                          ("one unknown song 422", {"songs": ["{{song.sigur}}", UNKNOWN_SONG]}),
                          ("integer item", {"songs": [1]}), ("true item", {"songs": [True]}),
                          ("true 422", {"songs": True})]],

    # Reordering
    ps_write(PS_MOVE, json={"songs": ["{{song.motor}}"], "target": "{{song.sigur}}", "placement": "before"},
             name="move before"),
    ps_write(PS_MOVE, json={"songs": ["{{song.sigur}}", "{{song.sakamoto}}"], "target": "{{song.motor}}",
                            "placement": "after"}, name="move after"),
    ps_write(PS_MOVE, json={"songs": ["{{song.motor}}", "{{song.sigur}}"], "target": "{{song.sakamoto}}",
                            "placement": "before"}, name="move from both sides of the target"),
    ps_write(PS_MOVE, json={"songs": ["{{song.motor}}", "{{song.motor}}"], "target": "{{song.sigur}}",
                            "placement": "after"}, name="move a repeated song once"),
    ps_write(PS_MOVE, json={"songs": ["{{song.noyear}}", "{{song.motor}}"], "target": "{{song.sigur}}",
                            "placement": "before"}, name="move ignores songs not in the playlist"),
    ps_write(PS_MOVE, json={"songs": ["{{song.sigur}}"], "target": "{{song.sigur}}", "placement": "after"},
             name="move onto itself"),
    ps_write(PS_MOVE, json={"songs": ["{{song.sigur}}"], "target": "{{song.alice_public}}", "placement": "after"},
             name="move after a song of another playlist"),
    ps_write(PS_MOVE, form={"songs[]": "{{song.motor}}", "target": "{{song.sigur}}", "placement": "before"},
             name="move form body"),
    ps_write(PS_MOVE, json={"songs": {"k": "{{song.motor}}"}, "target": "{{song.sigur}}", "placement": "before"},
             name="move an object"),
    ps_write(PS_MOVE, json={"songs": [["{{song.motor}}"]], "target": "{{song.sigur}}", "placement": "before"},
             name="move a nested list of one", env=NO_DEBUG),
    ps_write(PS_MOVE, json={"songs": [["{{song.noyear}}"]], "target": "{{song.sigur}}", "placement": "before"},
             name="move a nested list of one not in the playlist"),
    ps_write(PS_MOVE, json={"songs": [["{{song.motor}}"]], "target": "{{song.alice_public}}", "placement": "before"},
             name="move a nested list of one before another playlist's song"),
    ps_write(PS_MOVE, json={"songs": [[["{{song.motor}}"]]], "target": "{{song.sigur}}", "placement": "before"},
             name="move a list nested twice", env=NO_DEBUG),
    ps_write(PS_MOVE, json={"songs": ["{{song.motor}}"], "target": ["{{song.sigur}}"], "placement": "before"},
             name="move with a list target", env=NO_DEBUG),
    ps_write(PS_MOVE, json={"songs": ["{{song.motor}}"], "target": 1, "placement": "before"},
             name="move with an integer target", env=NO_DEBUG),
    ps_write(PS_MOVE, json={"songs": [1], "target": "{{song.sigur}}", "placement": "after"},
             name="move an integer item", env=NO_DEBUG),
    ps_write("/api/playlists/{{playlist.alice_shared}}/songs/move",
             json={"songs": ["{{song.alice_public}}"], "target": "{{song.motor}}", "placement": "before"},
             sql=[playlist_song("alice_shared", "song.motor", "admin", 2)], name="move as collaborator"),
    ps_write(PS_MOVE, json={"songs": ["{{song.motor}}"], "target": "{{song.sigur}}", "placement": "before"},
             auth="bob", name="move as stranger", env=NO_DEBUG),
    ps_write(PS_MOVE, json={"songs": [UNKNOWN_SONG], "target": "{{song.sigur}}", "placement": "before"},
             auth="bob", name="move invalid as stranger", env=NO_DEBUG),
    ps_write("/api/playlists/{{playlist.smart}}/songs/move",
             json={"songs": ["{{song.motor}}"], "target": "{{song.sigur}}", "placement": "before"},
             name="move on a smart playlist", env=NO_DEBUG),
    ps_write("/api/playlists/9b1e2c3d-0000-4000-8000-0000000000ff/songs/move",
             json={"songs": ["{{song.motor}}"], "target": "{{song.sigur}}", "placement": "before"},
             name="move unknown playlist", env=NO_DEBUG),
    ps_write(PS_MOVE, json={"songs": ["{{song.motor}}"], "target": "{{song.sigur}}", "placement": "before"},
             auth=None, name="move guest 401"),
    *[ps_write(PS_MOVE, json=body, name=f"move {label}", env=NO_DEBUG)
      for label, body in [
          ("missing everything 422", {}),
          ("sideways 422", {"songs": ["{{song.sigur}}"], "target": "{{song.motor}}", "placement": "sideways"}),
          ("placement a number 422", {"songs": ["{{song.sigur}}"], "target": "{{song.motor}}", "placement": 1}),
          ("placement a list 422", {"songs": ["{{song.sigur}}"], "target": "{{song.motor}}", "placement": ["after"]}),
          ("placement in capitals 422", {"songs": ["{{song.sigur}}"], "target": "{{song.motor}}",
                                         "placement": "AFTER"}),
          ("unknown target 422", {"songs": ["{{song.sigur}}"], "target": UNKNOWN_SONG, "placement": "after"}),
          ("target in no playlist 422", {"songs": ["{{song.sigur}}"], "target": "{{song.noyear}}",
                                         "placement": "after"}),
          ("unknown song 422", {"songs": [UNKNOWN_SONG], "target": "{{song.motor}}", "placement": "after"}),
          ("songs text 422", {"songs": "{{song.sigur}}", "target": "{{song.motor}}", "placement": "after"}),
          ("songs a list beside an id", {"songs": ["{{song.sigur}}", ["{{song.motor}}"]], "target": "{{song.motor}}",
                                         "placement": "after"}),
      ]],

    # Methods and paths the controllers don't serve, which stay in PHP.
    write(PS, "PUT", name="playlist songs/other methods/PUT 405", env=NO_DEBUG),
    write(PS_MOVE, "DELETE", name="playlist songs/other methods/move DELETE 405", env=NO_DEBUG),
    Case(PS_MOVE, name="playlist songs/other methods/move GET is show 500", env=NO_DEBUG),
    Case(PS + "/{{song.sigur}}", name="playlist songs/other methods/show 500", env=NO_DEBUG),
]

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
          name="favorites/toggle an inaccessible song", env=NO_DEBUG),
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
    # #154: what else reaches Rust's favorite and like routes.
    *[write("/api/favorites/toggle", json=body, name=f"favorites/toggle {label}", env=NO_DEBUG)
      for label, body in [("missing everything 422", {}), ("type a number 422", {"type": 1, "id": "{{song.motor}}"}),
                          ("type null 422", {"type": None, "id": "{{song.motor}}"}),
                          ("type a list 422", {"type": ["playable"], "id": "{{song.motor}}"}),
                          ("type blank 422", {"type": " ", "id": "{{song.motor}}"}),
                          ("id a number 422", {"type": "playable", "id": 5}),
                          ("id a list 422", {"type": "album", "id": ["{{album.motor}}"]}),
                          ("id null 422", {"type": "album", "id": None}),
                          ("podcast", {"type": "podcast", "id": "{{podcast.subscribed}}"}),
                                                    ("episode", {"type": "playable", "id": "{{episode.1}}"}),
                          ("album off", {"type": "album", "id": "{{album.sigur}}"}),
                          ("another organization's song", {"type": "playable", "id": "{{song.carol}}"}),
                          ("another organization's album", {"type": "album", "id": "{{album.carol}}"}),
                          ("unknown artist", {"type": "artist", "id": "{{artist.unknown}}"})]],
    *[write("/api/favorites/toggle", json=body, name=f"favorites/toggle {label} 404", env=NO_DEBUG)
      for label, body in [("unknown song", {"type": "playable", "id": "00000000-0000-0000-0000-000000000000"}),
                          ("not a UUID", {"type": "playable", "id": "nope"}),
                          ("unknown album", {"type": "album", "id": "nope"}),
                          ("unknown artist id", {"type": "artist", "id": "nope"}),
                          ("unknown podcast", {"type": "podcast", "id": "nope"}),
                          ("unknown radio station", {"type": "radio-station", "id": "nope"})]],
    *[write("/api/favorites/toggle", json=body, auth=auth, name=f"favorites/toggle {label}", env=NO_DEBUG)
      for label, auth, body in [
          ("unsubscribed podcast", "admin", {"type": "podcast", "id": "{{podcast.unsubscribed}}"}),
          ("an inaccessible album", "alice", {"type": "album", "id": "{{album.bob_private}}"}),
          ("an inaccessible artist", "alice", {"type": "artist", "id": "{{artist.bob_private}}"}),
          ("another user's private station", "admin", {"type": "radio-station", "id": "{{radio.alice_private}}"}),
          ("another organization's song as carol", "carol", {"type": "playable", "id": "{{song.motor}}"}),
          ("bob's private song as alice", "alice", {"type": "playable", "id": "{{song.bob_private}}"})]],
    write("/api/favorites/toggle", json={"type": "radio-station", "id": "{{radio.alice_private}}"}, auth="alice",
          name="favorites/toggle own private station"),
    write("/api/favorites/toggle", json={"type": "playable", "id": "{{song.motor}}"}, auth=None,
          name="favorites/toggle guest 401"),
    write("/api/favorites/toggle", form={"type": "playable", "id": "{{song.motor}}"}, name="favorites/toggle form body"),
    write("/api/favorites/toggle", json={"type": "playable", "id": "{{song.motor}}"}, auth="gina",
          name="favorites/toggle as a guest user"),
    *[write("/api/favorites", json=body, name=f"favorites/store {label}", env=NO_DEBUG)
      for label, body in [("missing everything 422", {}), ("ids text 422", {"type": "playable", "ids": "{{song.motor}}"}),
                          ("ids an object", {"type": "playable", "ids": {"a": "{{song.motor}}"}}),
                          ("ids of numbers 422", {"type": "playable", "ids": [1, "{{song.motor}}", None]}),
                          ("ids nested 422", {"type": "playable", "ids": [["{{song.motor}}"]]}),
                          ("ids null 422", {"type": "playable", "ids": None}),
                          ("type unknown and ids missing 422", {"type": "song"}),
                          ("unknown ids", {"type": "playable", "ids": ["nope", "{{song.motor}}"]}),
                          ("duplicate ids", {"type": "playable", "ids": ["{{song.motor}}", "{{song.motor}}"]}),
                          ("albums", {"type": "album", "ids": ["{{album.motor}}", "{{album.sigur}}", "{{album.noyear}}"]}),
                          ("artists", {"type": "artist", "ids": ["{{artist.motor}}", "{{artist.sakamoto}}"]}),
                          ("podcasts", {"type": "podcast", "ids": ["{{podcast.subscribed}}"]}),
                          ("radio stations", {"type": "radio-station", "ids": ["{{radio.admin_public}}"]}),
                          ("episodes", {"type": "playable", "ids": ["{{episode.1}}", "{{episode.2}}"]}),
                          ("another organization's song", {"type": "playable", "ids": ["{{song.motor}}", "{{song.carol}}"]})]],
    write("/api/favorites", json={"type": "playable", "ids": ["{{song.alice_public}}", "{{song.bob_private}}"]},
          auth="alice", name="favorites/store an inaccessible song", env=NO_DEBUG),
    write("/api/favorites", form={"type": "playable", "ids[]": "{{song.motor}}"}, name="favorites/store form body"),
    write("/api/favorites", json={"type": "playable", "ids": SONGS}, auth=None, name="favorites/store guest 401"),
    *[write("/api/favorites", method="DELETE", json=body, name=f"favorites/destroy {label}", env=NO_DEBUG)
      for label, body in [("missing everything 422", {}), ("ids empty 422", {"type": "album", "ids": []}),
                          ("album", {"type": "album", "ids": ["{{album.sigur}}"]}),
                          ("not favorites", {"type": "playable", "ids": ["{{song.motor}}", "nope"]}),
                          ("another organization's song", {"type": "playable", "ids": ["{{song.sigur}}", "{{song.carol}}"]})]],
    write("/api/favorites", method="DELETE", json={"type": "playable", "ids": ["{{song.bob_private}}"]}, auth="alice",
          name="favorites/destroy an inaccessible song", env=NO_DEBUG),
    write("/api/favorites", method="DELETE", json={"type": "podcast", "ids": ["{{podcast.unsubscribed}}"]},
          name="favorites/destroy an unsubscribed podcast", env=NO_DEBUG),
    *[write("/api/interaction/like", json=body, name=f"interaction/like {label}", env=NO_DEBUG)
      for label, body in [("missing 422", {}), ("unknown song 422", {"song": "nope"}),
                          ("an episode", {"song": "{{episode.1}}"}),
                          ("another organization's song", {"song": "{{song.carol}}"})]],
    write("/api/interaction/like", json={"song": "{{song.bob_private}}"}, auth="alice",
          name="interaction/like an inaccessible song", env=NO_DEBUG),
    # PHP's input quirks, matched (Space decision, 2026-12-02; #156's finding 460): `exists` binds integers and
    # booleans as integers (MariaDB then matches ids starting "01"), findOrFail compares a scalar as text (404), and
    # findOrFail of a list returns a collection, which toggleFavorite() refuses (a 500), or a 404 naming the misses.
    *[write("/api/interaction/like", json={"song": song}, name=f"interaction/like quirk {label}", env=NO_DEBUG)
      for label, song in [("a list 500", ["{{song.motor}}"]), ("a number", 1), ("true", True), ("a float 422", 1.5),
                          ("an object 500", {"a": "{{song.motor}}"}), ("an object of a number", {"a": 1}),
                          ("a list in a list 500", [["{{song.motor}}"]]),
                          ("two songs 500", ["{{song.motor}}", "{{song.sigur}}"]),
                          ("a number and a song", [1, "{{song.motor}}"]),
                          ("two lists 500", [["{{song.motor}}"], ["{{song.sigur}}"]])]],
    *[write(f"/api/interaction/batch/{verb}", json={"songs": songs}, name=f"interaction/batch/{verb} quirk {label}",
            env=NO_DEBUG)
      for verb in ["like", "unlike"]
      for label, songs in [("a number", [1]), ("true and null", [True, None]), ("a list in a list", [["{{song.sigur}}"]]),
                           ("two songs in a list in a list 500", [["{{song.motor}}", "{{song.sigur}}"]]),
                           ("two lists 500", [["{{song.motor}}"], ["{{song.sigur}}"]]),
                           ("false, a float and text 422", [False, 1.0, "1"])]],
    *[write("/api/favorites/move", json=body, name=f"favorites/move quirk {label}", env=NO_DEBUG)
      for label, body in [("a number", {"songs": [1], "target": "{{song.sakamoto}}", "placement": "after"}),
                          ("true", {"songs": [True], "target": "{{song.sakamoto}}", "placement": "before"}),
                          ("a number target", {"songs": ["{{song.sakamoto}}"], "target": 1, "placement": "after"}),
                          ("a list in songs", {"songs": [["{{song.sakamoto}}"]], "target": "{{song.sigur}}",
                                               "placement": "after"}),
                          ("two in a list 500", {"songs": [["{{song.sakamoto}}", "{{song.sigur}}"]],
                                                 "target": "{{album.sigur}}", "placement": "after"}),
                          ("a number among the songs", {"songs": ["{{song.sigur}}", 1], "target": "{{song.sakamoto}}",
                                                        "placement": "before"})]],
    write("/api/interaction/like", form={"song": "{{song.motor}}"}, name="interaction/like form body"),
    *[write(f"/api/interaction/batch/{verb}", json=body, name=f"interaction/batch/{verb} {label}", env=NO_DEBUG)
      for verb in ["like", "unlike"]
      for label, body in [("missing 422", {}), ("empty 422", {"songs": []}), ("text", {"songs": "{{song.motor}}"}),
                          ("unknown text 422", {"songs": "nope"}),
                          ("one unknown 422", {"songs": ["{{song.motor}}", "nope"]}),
                          ("duplicates", {"songs": ["{{song.motor}}", "{{song.motor}}", "{{song.noyear}}"]}),
                          ("episodes", {"songs": ["{{episode.1}}"]}),
                          ("another organization's song", {"songs": ["{{song.carol}}"]})]],
    write("/api/interaction/batch/like", json={"songs": ["{{song.alice_public}}", "{{song.bob_private}}"]},
          auth="alice", name="interaction/batch/like an inaccessible song", env=NO_DEBUG),
    write("/api/interaction/batch/unlike", json={"songs": ["{{song.motor}}"]}, auth="carol",
          name="interaction/batch/unlike another organization's song as carol", env=NO_DEBUG),
    write("/api/interaction/batch/unlike", form={"songs[]": "{{song.sigur}}"}, name="interaction/batch/unlike form body"),
    *[write("/api/favorites/move", json=body, name=f"favorites/move {label}")
      for label, body in [("missing everything 422", {}),
                          ("bad placement 422", {"songs": ["{{song.sakamoto}}"], "target": "{{song.sigur}}",
                                                 "placement": "inside"}),
                          ("placement a number 422", {"songs": ["{{song.sakamoto}}"], "target": "{{song.sigur}}",
                                                      "placement": 1}),
                          ("target among songs 422", {"songs": ["{{song.sakamoto}}", "{{song.sigur}}"],
                                                      "target": "{{song.sigur}}", "placement": "after"}),
                          ("songs text 422", {"songs": "{{song.sakamoto}}", "target": "{{song.sigur}}",
                                              "placement": "after"}),
                          ("songs text equal to target 422", {"songs": "{{song.sigur}}", "target": "{{song.sigur}}",
                                                              "placement": "after"}),
                          ("an album target 422", {"songs": ["{{song.sakamoto}}"], "target": "{{album.sigur}}",
                                                   "placement": "before"}),
                          ("one unknown among songs 422", {"songs": ["{{song.sakamoto}}", "nope"],
                                                           "target": "{{song.sigur}}", "placement": "after"}),
                          ("empty songs 422", {"songs": [], "target": "{{song.sigur}}", "placement": "after"})]],
    write("/api/favorites/move", json={"songs": ["{{song.sigur}}"], "target": "{{song.sakamoto}}",
                                       "placement": "after"}, auth="dave",
          name="favorites/move another user's favorite 422"),
    # moveFavorites() takes the target as a string: a 500 for a list.
    write("/api/favorites/move", json={"songs": ["{{song.sakamoto}}"], "target": ["{{song.sigur}}"],
                                       "placement": "after"}, name="favorites/move target a list 500", env=NO_DEBUG),
    write("/api/favorites/move", json={"songs": ["{{song.sigur}}", "{{song.sakamoto}}"],
                                       "target": "{{song.motor}}", "placement": "before"},
          sql=["INSERT INTO favorites (user_id, favoriteable_id, favoriteable_type, position, created_at) "
               "VALUES ({{user.admin}}, '{{song.motor}}', 'playable', 1, '2026-01-01 00:00:00'), "
               "({{user.admin}}, '{{song.noyear}}', 'playable', 2, '2026-01-01 00:00:00')"],
          name="favorites/move several before"),
    *[Case(path, method=method, name=f"favorites/other methods/{method} {path}")
      for path, method in [("/api/favorites/toggle", "GET"), ("/api/favorites", "GET"), ("/api/favorites", "PUT"),
                           ("/api/interaction/like", "GET"), ("/api/interaction/batch/like", "PUT"),
                           ("/api/favorites/move", "DELETE"), ("/api/songs/favorites", "POST"),
                           ("/api/songs/favorite", "DELETE"), ("/api/favorites", "OPTIONS")]],
    Case("/api/songs/favorites", auth=None, name="songs/favorites guest 401"),
    Case("/api/songs/favorites", auth="dave", name="songs/favorites as dave"),
    Case("/api/songs/favorites", auth="carol", name="songs/favorites none"),
    Case("/api/songs/favorites", name="songs/favorites with episodes and positions",
         sql=["INSERT INTO favorites (user_id, favoriteable_id, favoriteable_type, position, created_at) "
              "VALUES ({{user.admin}}, '{{episode.1}}', 'playable', 2, '2026-01-01 00:00:00'), "
              "({{user.admin}}, '{{song.motor}}', 'playable', 1, '2026-01-01 00:00:00')"]),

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
    # #240: values PHP's `exists` binds as integers or lists; on MariaDB 1 and true match ids starting 01a…, then
    # findOrFail looks them up as text.
    *[write("/api/interaction/play", json={"song": value}, name=f"interaction/play odd/{label}", env=NO_DEBUG)
      for label, value in [("empty object", {}), ("object", {"a": "{{song.motor}}"}), ("true", True),
                           ("false", False), ("one", 1), ("zero", 0), ("float", 1.5), ("numeric text", "1"),
                           ("list", ["{{song.motor}}"]), ("list of two", ["{{song.motor}}", "{{song.sigur}}"]),
                           ("list with a duplicate", ["{{song.motor}}", "{{song.motor}}"]),
                           ("list of one", [1]), ("list with true", [True]),
                           ("list of an unknown song", ["00000000-0000-0000-0000-000000000000"]),
                           ("nested list", [["{{song.motor}}"]]), ("list of lists", [["{{song.motor}}"], ["x"]]),
                           ("list of an episode", ["{{episode.1}}"])]],
    write("/api/interaction/play", json={"song": ["{{song.bob_private}}"]}, auth="alice",
          name="interaction/play odd/list of an inaccessible song", env=NO_DEBUG),
    write("/api/interaction/play", json={"song": 1}, auth="alice", name="interaction/play odd/one as alice",
          env=NO_DEBUG),
    write("/api/interaction/play", json={"song": [["{{song.sigur}}"]]}, auth="alice",
          name="interaction/play odd/nested list as alice", env=NO_DEBUG),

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
          name="queue/playback-status without a queue", env=NO_DEBUG),  # a 500 where the engine refuses the row
    write("/api/queue/playback-status", "PUT", json={"song": "{{song.sigur}}"}, name="queue/playback-status 422"),
    # #159: the routes' edge cases, now that Rust serves them.
    Case("/api/queue/state", auth="gina", name="queue/state as guest"),
    Case("/api/queue/state", auth=None, name="queue/state unauthenticated"),
    Case("/api/queue/state", name="queue/state order and inaccessible songs",
         sql=["UPDATE queue_states SET song_ids = '[\"{{song.sigur}}\",\"{{song.carol}}\",\"{{episode.2}}\","
              "\"{{song.motor}}\",\"{{song.sigur}}\"]', current_song_id = '{{song.carol}}', playback_position = 0 "
              "WHERE user_id = 1"]),
    Case("/api/queue/state", auth="alice", name="queue/state inaccessible current song",
         sql=["INSERT INTO queue_states (user_id, song_ids, current_song_id, playback_position) "
              "SELECT id, '[\"{{song.bob_public}}\"]', '{{song.bob_private}}', 9 FROM users WHERE id = 2"]),
    write("/api/queue/state", "PUT", json={}, name="queue/state missing songs 422"),
    write("/api/queue/state", "PUT", json={"songs": None}, name="queue/state null songs 422"),
    write("/api/queue/state", "PUT", json={"songs": "{{song.motor}}"}, name="queue/state text songs 422"),
    write("/api/queue/state", "PUT", json={"songs": ["{{song.motor}}", 3]}, name="queue/state a number 422"),
    write("/api/queue/state", "PUT", json={"songs": ["00000000-0000-0000-0000-000000000000"]},
          name="queue/state unknown song 422"),
    write("/api/queue/state", "PUT", json={"songs": ["{{song.motor}}", "{{episode.1}}", "{{song.motor}}"]},
          name="queue/state an episode and a duplicate"),
    write("/api/queue/state", "PUT", json={"songs": ["{{song.carol}}"]}, name="queue/state another organization's song"),
    write("/api/queue/state", "PUT", form={"songs[]": "{{song.sigur}}"}, name="queue/state form body"),
    write("/api/queue/state", "PUT", json={"songs": []}, auth=None, name="queue/state unauthenticated update"),
    # PHP binds integers and booleans as integers (MariaDB compares them with the ids as numbers), stores the
    # decoded array as it came, and fails on nested lists and on stored values it can't read back.
    write("/api/queue/state", "PUT", json={"songs": [1]}, name="queue/state an integer 422"),
    write("/api/queue/state", "PUT", json={"songs": True}, name="queue/state true 422"),
    write("/api/queue/state", "PUT", json={"songs": {"x": "{{song.motor}}", "y": "{{song.sigur}}"}},
          name="queue/state an object"),
    write("/api/queue/state", "PUT", json={"songs": {"0": "{{song.motor}}", "1": "{{song.sigur}}"}},
          name="queue/state an object keyed like a list"),
    write("/api/queue/state", "PUT", json={"songs": [["{{song.motor}}"]]}, name="queue/state a list in a list"),
    write("/api/queue/state", "PUT", json={"songs": [["{{song.motor}}", "{{song.sigur}}"]]},
          name="queue/state two in a list in a list 500", env=NO_DEBUG),
    write("/api/queue/state", "PUT", json={"songs": [["{{song.motor}}"], "{{song.sigur}}"]},
          name="queue/state a list and an id 500", env=NO_DEBUG),
    Case("/api/queue/state", name="queue/state stored object",
         sql=["UPDATE queue_states SET song_ids = '{\"b\":\"{{song.motor}}\",\"a\":\"{{song.sigur}}\"}' WHERE user_id = 1"]),
    Case("/api/queue/state", name="queue/state stored integer",
         sql=["UPDATE queue_states SET song_ids = '[1,\"{{song.sigur}}\"]' WHERE user_id = 1"]),
    Case("/api/queue/state", name="queue/state stored list in a list",
         sql=["UPDATE queue_states SET song_ids = '[[\"{{song.motor}}\"]]' WHERE user_id = 1"], env=NO_DEBUG),
    Case("/api/queue/state", name="queue/state stored true 500",
         sql=["UPDATE queue_states SET song_ids = '[true]' WHERE user_id = 1"], env=NO_DEBUG),
    Case("/api/queue/state", name="queue/state stored blank 500",
         sql=["UPDATE queue_states SET song_ids = '' WHERE user_id = 1"], env=NO_DEBUG),
    Case("/api/queue/state", method="POST", json={}, name="queue/state POST 405", env=NO_DEBUG),
    write("/api/queue/playback-status", "PUT", json={"song": "{{song.motor}}", "position": "12"},
          name="queue/playback-status position as text"),
    write("/api/queue/playback-status", "PUT", json={"song": "{{song.motor}}", "position": 12.0},
          name="queue/playback-status whole float"),
    write("/api/queue/playback-status", "PUT", json={"song": "{{song.motor}}", "position": 12.5},
          name="queue/playback-status fraction 422"),
    write("/api/queue/playback-status", "PUT", json={"song": "{{song.motor}}", "position": "soon"},
          name="queue/playback-status position not a number 422"),
    write("/api/queue/playback-status", "PUT", json={"song": 5, "position": 1}, name="queue/playback-status song a number 422"),
    write("/api/queue/playback-status", "PUT", json={"song": ["{{song.motor}}"], "position": 1},
          name="queue/playback-status song an array 422"),
    write("/api/queue/playback-status", "PUT", json={"song": "00000000-0000-0000-0000-000000000000", "position": 1},
          name="queue/playback-status unknown song 422"),
    write("/api/queue/playback-status", "PUT", json={"song": " ", "position": None},
          name="queue/playback-status blank 422"),
    write("/api/queue/playback-status", "PUT", json={}, name="queue/playback-status empty 422"),
    write("/api/queue/playback-status", "PUT", json={"song": "{{song.bob_private}}", "position": 3}, auth="alice",
          name="queue/playback-status an inaccessible song", env=NO_DEBUG),
    write("/api/queue/playback-status", "PUT", json={"song": "{{song.carol}}", "position": 3},
          name="queue/playback-status another organization's song", env=NO_DEBUG),
    write("/api/queue/playback-status", "PUT", form={"song": "{{song.motor}}", "position": "9"},
          name="queue/playback-status form body"),
    write("/api/queue/playback-status", "PUT", json={"song": "{{song.motor}}", "position": 1}, auth=None,
          name="queue/playback-status unauthenticated"),
    Case("/api/queue/playback-status", method="PUT", json={"song": "{{episode.1}}", "position": 33},
         name="queue/playback-status an episode", rows={**rows(), "podcast_user": ["id"]}, ignore=TIMES),
    Case("/api/queue/playback-status", method="PUT", json={"song": "{{episode.1}}", "position": 33}, auth="alice",
         name="queue/playback-status an episode without a subscription", rows={**rows(), "podcast_user": ["id"]},
         ignore=TIMES, env=NO_DEBUG),
    Case("/api/queue/playback-status", name="queue/playback-status GET 405", env=NO_DEBUG),

    # Equalizer presets (in users.preferences; new IDs are ULIDs)
    write("/api/me/equalizer-presets", json={"name": "Another Preset", "preamp": -3,
                                             "gains": [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]},
          name="me/equalizer-presets store", scrub=[ULID]),
    write("/api/me/equalizer-presets", json={"name": "Short", "preamp": 0, "gains": [1, 2]},
          name="me/equalizer-presets store 422"),
    write("/api/me/equalizer-presets/{{equalizer_preset.admin}}", "DELETE", name="me/equalizer-presets destroy"),
    write("/api/me/equalizer-presets/unknown", "DELETE", name="me/equalizer-presets destroy unknown"),
    *EQUALIZER_ODD_INPUTS,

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
          name="playlists update as non-owner", env=NO_DEBUG),
    write("/api/playlists/{{playlist.regular}}", "DELETE", name="playlists destroy"),
    write("/api/playlists/{{playlist.alice_shared}}", "DELETE", name="playlists destroy as collaborator",
          env=NO_DEBUG),
    # #163: what else reaches Rust's playlist routes. Playlist writes also diff `audits`.
    *[playlist_write("/api/playlists", name=f"playlists store {label}", **kwargs) for label, kwargs in [
        ("with a cover", dict(json={"name": "Covered", "cover": THEME_PNG}, image=True)),
        ("with data that isn't an image", dict(json={"name": "Not An Image", "cover": "data:image/png;base64,aGVsbG8="})),
        ("non-ASCII", dict(json={"name": "Sigur Rós ✨", "description": "Ágætis byrjun"})),
        ("name a number", dict(json={"name": 123})),
        ("description null", dict(json={"name": "No Description", "description": None})),
        ("songs null 422", dict(json={"name": "Null Songs", "songs": None})),
        ("songs not a list 422", dict(json={"name": "Text Songs", "songs": "nope"})),
        ("songs and rules 422", dict(json={"name": "Both", "songs": ["{{song.sigur}}"], "rules": [{
            "id": "9b1e2c3d-0000-4000-8000-000000000905",
            "rules": [{"id": "9b1e2c3d-0000-4000-8000-000000000906", "model": "title", "operator": "is",
                       "value": ["x"]}]}]})),
        ("songs with empty rules", dict(json={"name": "Empty Rules", "songs": ["{{song.sigur}}"], "rules": []})),
        ("songs twice and an episode", dict(json={"name": "Dupes", "songs": [
            "{{song.sigur}}", "{{song.motor}}", "{{episode.1}}", "{{song.sigur}}"]})),
        ("rules null", dict(json={"name": "Null Rules", "rules": None})),
        ("rules not a list 422", dict(json={"name": "Text Rules", "rules": "nope"})),
        ("form body", dict(form={"name": "  Form Playlist  ", "songs[]": "{{song.motor}}", "description": ""})),
        ("folder in another case", dict(json={"name": "Upper", "folder_id": OTHER_FOLDER.upper()}, sql=CHILD_FOLDERS)),
        ("folder null and folder name null", dict(json={"name": "Top", "folder_id": None, "folder_name": None})),
        ("folder and folder name 422", dict(json={"name": "Both Folders", "folder_id": "{{playlist_folder.admin}}",
                                                  "folder_name": "Another"})),
        ("unknown folder 422", dict(json={"name": "Lost", "folder_id": "9b1e2c3d-0000-4000-8000-0000000000ff"})),
        ("another user's folder 422", dict(json={"name": "Theirs", "folder_id": ALICE_FOLDER}, sql=CHILD_FOLDERS)),
        ("422 every message", dict(json={"name": None, "songs": ["nope"], "description": 5, "rules": [{"id": "x"}],
                                         "folder_name": ["a"], "cover": "!"})),
        ("422 folder name too long", dict(json={"name": "Long", "folder_name": "x" * 192})),
        ("422 folder name a number", dict(json={"name": "Number", "folder_name": 5})),
        ("cover base64 that isn't an image", dict(json={"name": "Odd Cover", "cover": "nope"})),
        ("422 invalid cover", dict(json={"name": "Bad Cover", "cover": "not base64!"})),
        ("422 cover a list", dict(json={"name": "Bad Cover", "cover": [THEME_PNG]})),
        ("guest 401", dict(json={"name": "Guest"}, auth=None)),
        # PHP's input quirks (Space decision): ids bind as PHP binds them, and lists answer its 500s.
        ("quirk songs a number", dict(json={"name": "Q", "songs": [1]}, env=NO_DEBUG)),
        ("quirk songs true", dict(json={"name": "Q", "songs": True}, env=NO_DEBUG)),
        ("quirk songs one nested list", dict(json={"name": "Q", "songs": [["{{song.sigur}}"]]}, env=NO_DEBUG)),
        ("quirk songs a nested list of two", dict(json={"name": "Q", "songs": [["{{song.sigur}}", "{{song.motor}}"]]},
                                                  env=NO_DEBUG)),
        ("quirk songs a list among ids", dict(json={"name": "Q", "songs": ["{{song.sigur}}", ["{{song.motor}}"]]},
                                              env=NO_DEBUG)),
        ("quirk songs a nested list with rules", dict(json={"name": "Q", "songs": [["{{song.sigur}}"]], "rules": [{
            "id": "9b1e2c3d-0000-4000-8000-000000000907",
            "rules": [{"id": "9b1e2c3d-0000-4000-8000-000000000908", "model": "title", "operator": "is",
                       "value": ["x"]}]}]}, env=NO_DEBUG)),
        ("quirk folder a number", dict(json={"name": "Q", "folder_id": 9}, sql=CHILD_FOLDERS, env=NO_DEBUG)),
        ("quirk folder true", dict(json={"name": "Q", "folder_id": True}, env=NO_DEBUG)),
        ("quirk folder a list", dict(json={"name": "Q", "folder_id": ["{{playlist_folder.admin}}"]}, env=NO_DEBUG)),
    ]],
    playlist_write("/api/playlists/{{playlist.regular}}", "PUT", json={"name": "Q", "folder_id": [OTHER_FOLDER]},
                   sql=CHILD_FOLDERS, name="playlists update quirk folder a list", env=NO_DEBUG),
    *[playlist_write("/api/playlists/{{playlist.regular}}", method, name=f"playlists update {label}", **kwargs)
      for label, method, kwargs in [
        ("PATCH", "PATCH", dict(json={"name": "Patched", "description": "patched"})),
        ("nothing changed", "PUT", dict(json={"name": "Parity Mix", "description": "Parity Mix description",
                                               "folder_id": "{{playlist_folder.admin}}"})),
        ("replacing the cover", "PUT", dict(json={"name": "Parity Mix", "cover": THEME_PNG}, image=True)),
        ("removing the cover", "PUT", dict(json={"name": "Parity Mix", "cover": None})),
        ("removing the cover with blank text", "PUT", dict(json={"name": "Parity Mix", "cover": ""})),
        ("into another folder", "PUT", dict(json={"name": "Parity Mix", "folder_id": OTHER_FOLDER},
                                             sql=CHILD_FOLDERS)),
        ("into a new folder", "PUT", dict(json={"name": "Parity Mix", "folder_name": "Brand New"}, new_folder=True)),
        ("422 folder and folder name", "PUT", dict(json={"name": "x", "folder_id": "{{playlist_folder.admin}}",
                                                         "folder_name": "y"})),
        ("422 another user's folder", "PUT", dict(json={"name": "x", "folder_id": ALICE_FOLDER}, sql=CHILD_FOLDERS)),
        ("422 cover a number", "PUT", dict(json={"name": "x", "cover": 5})),
        ("422 name missing", "PUT", dict(json={"description": "x"})),
        ("422 as non-owner", "PUT", dict(json={}, auth="alice")),
        ("as stranger", "PUT", dict(json={"name": "Stranger"}, auth="bob", env=NO_DEBUG)),
        ("form body", "PUT", dict(form={"name": "Form Mix", "description": "form"})),
        ("guest 401", "PUT", dict(json={"name": "Guest"}, auth=None)),
    ]],
    playlist_write("/api/playlists/{{playlist.smart}}", "PUT", json={"name": "No Longer Smart"},
                   name="playlists update a smart playlist without rules"),
    playlist_write("/api/playlists/{{playlist.alice_shared}}", "PUT", json={"name": "Shared"},
                   name="playlists update as collaborator", env=NO_DEBUG),
    playlist_write("/api/playlists/nope", "PUT", json={"name": "x"}, name="playlists update unknown 404",
                   env=NO_DEBUG),
    playlist_write("/api/playlists/9b1e2c3d-0000-4000-8000-0000000000ff", "PATCH", json={"name": "x"},
                   name="playlists update unknown uuid 404", env=NO_DEBUG),
    playlist_write("/api/playlists/{{playlist.smart}}", "DELETE", name="playlists destroy a smart one in a folder",
                   sql=CHILD_FOLDERS),
    playlist_write("/api/playlists/{{playlist.regular}}", "DELETE", name="playlists destroy as stranger", auth="bob",
                   env=NO_DEBUG),
    playlist_write("/api/playlists/nope", "DELETE", name="playlists destroy unknown 404", env=NO_DEBUG),
    playlist_write("/api/playlists/{{playlist.regular}}", "DELETE", name="playlists destroy guest 401", auth=None),
    Case("/api/playlists", auth="bob", name="playlists as bob"),
    Case("/api/playlists", auth=None, name="playlists guest 401"),
    # No controller method: PHP's 500, which stays in PHP.
    Case("/api/playlists/{{playlist.regular}}", name="playlists show 500", env=NO_DEBUG),
    write("/api/playlists", "DELETE", name="playlists other methods/DELETE 405", env=NO_DEBUG),
    write("/api/playlists/{{playlist.regular}}", "POST", name="playlists other methods/POST 405", env=NO_DEBUG),
    *PLAYLIST_SONGS,

    *COLLABORATION,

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
    Case("/api/me/listening-statistics", auth=None, name="me/listening-statistics guest 401"),
    Case("/api/me/listening-statistics", query={"period": "month"}, auth="bob", write=True,
         name="me/listening-statistics manager"),
    Case("/api/me/listening-statistics", query={"period": "year", "timezone": "Pacific/Kiritimati"}, write=True,
         name="me/listening-statistics year Pacific/Kiritimati"),
]
# Odd input: Laravel trims and drops blanks, the last repeated key wins, `period` and `timezone` match exactly, and a
# blank timezone passes `nullable` and then fails in Carbon (PHP's 500).
for name, query in [
    ("missing period", {}),
    ("blank period", {"period": " "}),
    ("period list", {"period[]": "week"}),
    ("period map", {"period[a]": "week"}),
    ("period in capitals", {"period": "WEEK"}),
    ("padded period", {"period": " week "}),
    ("repeated period", {"period": ["decade", "week"]}),
    ("lowercase timezone", {"period": "week", "timezone": "utc"}),
    ("timezone list", {"period": "week", "timezone[]": "UTC"}),
    ("backward-compatible timezone", {"period": "week", "timezone": "US/Pacific"}),
    ("Etc timezone", {"period": "week", "timezone": "Etc/GMT+5"}),
    ("timezone group name", {"period": "week", "timezone": "all"}),
    ("padded timezone", {"period": "week", "timezone": " Asia/Tokyo "}),
    ("repeated timezone", {"period": "all", "timezone": ["Mars/Base", "Asia/Tokyo"]}),
    ("bad period and timezone", {"period": "decade", "timezone": "Mars/Base"}),
    ("blank timezone", {"period": "week", "timezone": ""}),
    ("spaces timezone", {"period": "all", "timezone": "  "}),
]:
    CASES.append(Case("/api/me/listening-statistics", query=query, write=True, env=NO_DEBUG,
                      name=f"me/listening-statistics odd/{name}"))
for method in ("POST", "PUT", "DELETE"):
    CASES.append(Case("/api/me/listening-statistics", method=method, json={}, env=NO_DEBUG,
                      name=f"me/listening-statistics other methods/{method}"))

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
CASES += [Case(f"/api/playlists/{{{{playlist.smart.{key}}}}}/songs", name=f"playlist songs/smart {key}")
          for key in SMART_RULES]
