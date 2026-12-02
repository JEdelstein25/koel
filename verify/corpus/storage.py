"""Section #4: media storage routes.

The legacy S3 + Lambda flow (#118): an AWS Lambda function reads the tags of a file uploaded to a bucket and calls
`POST api/os/s3/song` (create or update the song at s3://<bucket>/<key>) or `DELETE api/os/s3/song` (delete it),
authenticated by an `appKey` parameter equal to APP_KEY (ObjectStorageAuthenticate). Writes diff the songs, the
artists and albums they create, and their audits, with generated IDs and times masked.

Kept as parity: posting a song that already exists updates its row and then answers 500, because the eager-loaded
models leave json_last_error() set ("Syntax error") when the response is encoded; a tag value PHP can't pass to
createSongEntry's typed parameters (a missing or blank album, a null artist, a string cover, an array lyrics)
answers 500 before anything is written, and a cover without `data` answers 500 after the artist and album exist.
"""

import base64
import hashlib

from parity import LEGACY, REPO, RUST_FRAMEWORK_HEADERS, Case, read_env_value

APP_KEY = read_env_value(LEGACY / ".env", "APP_KEY")
PATH = "/api/os/s3/song"
JSON = {"Accept": "application/json"}
# Every case runs as in production: PHP's debug mode adds the exception and its trace to errors.
NO_DEBUG = {"APP_DEBUG": "false"}
# Laravel Boost (a dev dependency) injects its browser logger into PHP's HTML pages in local development.
BOOST = [r'(?s)\s*(<script id="browser-logger-active">.*?</script>\s*)?</head>']
# Generated IDs inside audits' JSON and the stored cover's file name.
GENERATED = [r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}", r"\b[0-9a-z]{26}\b",
             r"\b[0-9a-f]{40}\.(avif|webp|jpg|png)\b"]
ROWS = {
    "songs": ["id", "album_id", "artist_id", "mtime"],
    "artists": ["id"],
    "albums": ["id", "artist_id", "cover", "small_cover"],
    "audits": ["auditable_id", "new_values", "old_values", "url", "user_agent", "ip_address"],
}
RESPONSE_IGNORE = ["id", "album_id", "artist_id", "created_at"]
# The embedded cover the Lambda sends, base64-encoded.
PNG = base64.b64encode((REPO / "tests/fixtures/cover.png").read_bytes()).decode()
# Moves a seeded song to where the Lambda's sample lands.
MOVE_SIGUR = (f"UPDATE songs SET path = 's3://koel/sample.mp3', "
              f"path_hash = '{hashlib.md5(b'koel-hash:s3://koel/sample.mp3').hexdigest()}' WHERE id = '{{{{song.sigur}}}}'")
TAGS = {"title": "A Koel Song", "album": "Koel Testing Vol. 1", "artist": "Koel",
        "lyrics": "When you wake up, turn your radio on, and you'll hear this simple song", "duration": 10,
        "track": 5}


def lambda_case(name: str, method: str = "POST", *, json=None, query=None, auth_key: str | None = APP_KEY,
                **kwargs) -> Case:
    q = dict(query or {})
    if auth_key is not None:
        q.setdefault("appKey", auth_key)
    kwargs.setdefault("rows", ROWS)
    kwargs.setdefault("scrub", GENERATED + BOOST)
    kwargs.setdefault("ignore", RESPONSE_IGNORE)
    kwargs.setdefault("ignore_headers", RUST_FRAMEWORK_HEADERS)
    kwargs.setdefault("env", NO_DEBUG)
    return Case(PATH, method=method, name=f"os/s3/song/{name}", query=q or None, json=json, auth=None,
                **kwargs)


def put(name: str, tags=None, **kwargs) -> Case:
    return lambda_case(f"put/{name}", json={"bucket": "koel", "key": "sample.mp3", "tags": tags or TAGS}, **kwargs)


CREATE_FIRST = [lambda_case("step", json={"bucket": "koel", "key": "sample.mp3", "tags": TAGS}, expect=200)]

CASES = [
    # ObjectStorageAuthenticate: `appKey` must equal APP_KEY exactly, before validation.
    lambda_case("put/no app key", json={}, auth_key=None),
    lambda_case("put/no app key/json", json={}, auth_key=None, headers=JSON),
    lambda_case("put/wrong app key", json={"bucket": "koel", "key": "a.mp3", "tags": TAGS}, auth_key="nope",
                headers=JSON),
    lambda_case("put/blank app key", json={}, auth_key="", headers=JSON),
    lambda_case("put/app key array", json={}, auth_key=None, query={"appKey[]": APP_KEY}, headers=JSON),
    lambda_case("put/app key padded", json={}, auth_key=f"  {APP_KEY} ", headers=JSON),
    lambda_case("put/app key in body", json={"appKey": APP_KEY}, auth_key=None, headers=JSON),
    lambda_case("put/app key number in body", json={"appKey": 1}, auth_key=None, headers=JSON),
    lambda_case("put/wrong app key in query wins over body", json={"appKey": APP_KEY}, auth_key="nope",
                headers=JSON),
    lambda_case("delete/no app key", "DELETE", json={"bucket": "koel", "key": "a.mp3"}, auth_key=None),
    lambda_case("delete/no app key/json", "DELETE", json={"bucket": "koel", "key": "a.mp3"}, auth_key=None,
                headers=JSON),

    # PutSongRequest: bucket, key and tags.duration (numeric) are required.
    lambda_case("put/empty", json={}, headers=JSON),
    lambda_case("put/empty/no accept", json={}),
    lambda_case("put/blank", json={"bucket": " ", "key": "", "tags": {"duration": None}}, headers=JSON),
    lambda_case("put/duration not numeric", json={"bucket": "koel", "key": "a.mp3", "tags": {"duration": "ten"}},
                headers=JSON),
    lambda_case("put/duration array", json={"bucket": "koel", "key": "a.mp3", "tags": {"duration": [1]}},
                headers=JSON),
    lambda_case("put/duration empty array", json={"bucket": "koel", "key": "a.mp3", "tags": {"duration": []}},
                headers=JSON),
    lambda_case("put/tags not an object", json={"bucket": "koel", "key": "a.mp3", "tags": "duration"},
                headers=JSON),
    lambda_case("put/bucket empty array", json={"bucket": [], "key": "a.mp3", "tags": {"duration": 1}},
                headers=JSON),

    # S3Test::storingASong, and the ways the Lambda sends tags.
    put("new"),
    put("new/json accept", headers=JSON),
    put("album artist and coercions", {"title": " Tom &amp; Jerry ", "album": "Ünïcode Älbum", "artist": "Koel",
                                       "albumartist": " Various Artists ", "duration": "187.9", "track": "3",
                                       "lyrics": "line one<br/>line two"}),
    put("same album artist", {"album": "Koel Testing Vol. 1", "artist": "Koel", "albumartist": "Koel",
                              "duration": 1e2, "track": 2.7}),
    put("untitled in a folder", {"album": "Folder Album", "duration": 3}, ),
    lambda_case("put/untitled key with folders",
                json={"bucket": "koel", "key": "some/dir/My Song.flac", "tags": {"album": "A", "duration": 1}}),
    put("numbers as text", {"title": 42, "album": 7, "artist": 3.5, "albumartist": True, "duration": "1e3",
                            "track": "12abc", "lyrics": False}),
    put("minimal", {"album": "Only an album", "duration": 0}),
    put("existing artist and album", {"title": "Another", "album": "Ágætis byrjun", "artist": "Sigur Rós",
                                      "duration": 5}),
    put("cover", {**TAGS, "album": "Covered Album", "cover": {"data": PNG, "extension": "png"}}),
    put("empty cover", {**TAGS, "cover": []}),
    put("cover with empty data", {**TAGS, "album": "Cover Album", "cover": {"data": ""}},
        headers=JSON),
    put("cover with bad data", {**TAGS, "album": "Cover Album", "cover": {"data": "not base64!"}},
        headers=JSON),
    lambda_case("put/bucket and key in query", query={"bucket": "q-bucket", "key": "q.mp3"},
                json={"tags": TAGS}),
    lambda_case("put/form", json=None, form={"bucket": "koel", "key": "form.mp3", "tags[title]": "From a form",
                                             "tags[album]": "Form Album", "tags[artist]": "Form Artist",
                                             "tags[duration]": "12"}),
    lambda_case("put/numeric bucket", json={"bucket": 5, "key": 6, "tags": TAGS}),

    # Arguments PHP's typed parameters refuse: 500 before anything is written.
    put("no album", {"title": "x", "artist": "Koel", "duration": 1}, headers=JSON),
    put("blank album", {"album": " ", "duration": 1}, headers=JSON),
    put("null artist", {"album": "A", "artist": None, "duration": 1}, headers=JSON),
    put("cover string", {**TAGS, "cover": "abc"}, headers=JSON),
    put("lyrics array", {**TAGS, "lyrics": ["a"]}, headers=JSON),
    put("title array", {**TAGS, "title": ["a"]}, headers=JSON),
    lambda_case("put/bucket array", json={"bucket": ["a"], "key": "a.mp3", "tags": TAGS},
                headers=JSON),
    # After the artist and album are created.
    put("cover without data", {**TAGS, "album": "Cover Album", "cover": {"extension": "png"}},
        headers=JSON),

    # Posting an existing song updates it, then answers 500 (see the module docstring).
    put("existing song", {**TAGS, "title": "Renamed", "album": "Second Album", "duration": 20},
        steps=CREATE_FIRST, headers=JSON),
    put("existing song/owner without preferences", {**TAGS, "title": "Renamed"}, steps=CREATE_FIRST,
        headers=JSON, sql=["UPDATE users SET preferences = NULL WHERE id = {{user.admin}}"]),
    put("existing song/same tags", TAGS, steps=CREATE_FIRST, headers=JSON),
    put("existing scanned song", {**TAGS, "title": "Moved"}, headers=JSON,
        sql=[MOVE_SIGUR]),

    # RemoveSongRequest, and S3Test::removingASong.
    lambda_case("delete/created", "DELETE", json={"bucket": "koel", "key": "sample.mp3"}, steps=CREATE_FIRST),
    lambda_case("delete/scanned song", "DELETE", json={"bucket": "koel", "key": "sample.mp3"},
                sql=[MOVE_SIGUR]),
    lambda_case("delete/query", "DELETE", query={"bucket": "koel", "key": "sample.mp3"}, steps=CREATE_FIRST),
    lambda_case("delete/missing", "DELETE", json={"bucket": "koel", "key": "nope.mp3"}),
    lambda_case("delete/missing/json", "DELETE", json={"bucket": "koel", "key": "nope.mp3"}, headers=JSON),
    lambda_case("delete/empty", "DELETE", json={}, headers=JSON),
    lambda_case("delete/blank key", "DELETE", json={"bucket": "koel", "key": " "}, headers=JSON),

    # Methods PHP doesn't route here: its 405.
    lambda_case("other methods/get", "GET", headers=JSON, rows=None),
    lambda_case("other methods/put", "PUT", json={}, headers=JSON),
]
