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

# ---------------------------------------------------------------------------------------------- POST api/upload
# Section #4's upload route (#115), which Rust serves: the multipart upload is validated (422), then the `upload`
# policy (403: Community needs the manage-songs permission, Plus refuses guests), then stored in the uploader's
# `__KOEL_UPLOADS_$<id>__` folder under the media path and scanned. Each write diffs the song, album, artist and
# folder rows it makes and their audits. The files come from rust/tests/fixtures/audio, none of which the seed
# scanned, so no upload is a duplicate. Every case runs without debug mode, which adds PHP's trace to errors.
UPLOAD_ROWS = {
    "songs": ["id", "album_id", "artist_id", "mtime", "folder_id"],
    "albums": ["id", "artist_id", "cover", "small_cover"],
    "artists": ["id"],
    "folders": ["id", "parent_id"],
    # The values are compared, with generated IDs and the file's mtime scrubbed.
    "audits": ["auditable_id", "url", "user_agent", "ip_address"],
}
UPLOAD_IGNORE = ["song.id", "song.album_id", "song.artist_id", "song.album_artist_id", "song.created_at",
                 "album.id", "album.artist_id", "album.created_at"]
FIXTURES = "rust/tests/fixtures/audio"
# In audits' JSON: the stored file's mtime.
UPLOAD_SCRUB = [r'\\"mtime\\":\d+',
                # Known difference: a cover stored on an album the same upload created. PHP's album model then
                # lacks the attributes the create didn't set, so its audit lists the cover as changed from null
                # and small_cover (which AlbumObserver::updating sets) from null to null; Rust's model holds the
                # row's defaults, so its audit lists the cover changed from "" and no small_cover, as PHP does
                # for an album it loaded. (The new cover's name is random on each side anyway.)
                r'\\"cover\\":(null|\\"\\")(,\\"small_cover\\":null)?(?=\})',
                r'\\"cover\\":\\"(<scrubbed>|[0-9a-f]{40})\.avif\\"(,\\"small_cover\\":null)?']


def multipart_body(field: str, name: str, data: bytes) -> tuple[bytes, dict[str, str]]:
    """A multipart body with one file under a name of the case's choosing."""
    boundary = "parity-upload-" + hashlib.sha1(name.encode() + data).hexdigest()
    body = (f'--{boundary}\r\nContent-Disposition: form-data; name="{field}"; filename="{name}"\r\n'
            f"Content-Type: application/octet-stream\r\n\r\n").encode() + data + f"\r\n--{boundary}--\r\n".encode()
    return body, {"Content-Type": f"multipart/form-data; boundary={boundary}", **JSON}


def upload(name: str, path: str | None = None, *, rows=True, env=None, **kwargs) -> Case:
    kwargs.setdefault("headers", JSON)
    if path is not None:
        kwargs.setdefault("files", {"file": path})
    if rows:
        kwargs.setdefault("rows", UPLOAD_ROWS)
        kwargs.setdefault("images", True)
    kwargs.setdefault("write", True)
    kwargs.setdefault("method", "POST")
    kwargs.setdefault("scrub", GENERATED + UPLOAD_SCRUB)
    return Case("/api/upload", name=f"upload/{name}", env={**NO_DEBUG, **(env or {})}, ignore=UPLOAD_IGNORE,
                ignore_headers=RUST_FRAMEWORK_HEADERS, **kwargs)


def upload_named(name: str, file_name: str, data: bytes, **kwargs) -> Case:
    body, headers = multipart_body("file", file_name, data)
    return upload(name, body=body, headers=headers, **kwargs)


FLAC_WITHOUT_AUDIO = b"fLaC" + bytes(100)
# The orb's storage test servers (AGENTS.md).
S3_ENV = {"AWS_ACCESS_KEY_ID": "koel", "AWS_SECRET_ACCESS_KEY": "koel-secret", "AWS_REGION": "us-east-1",
          "AWS_BUCKET": "koel", "AWS_ENDPOINT": "http://127.0.0.1:9000", "AWS_USE_PATH_STYLE_ENDPOINT": "true"}
SFTP_ENV = {"SFTP_HOST": "127.0.0.2", "SFTP_USERNAME": "koel", "SFTP_PASSWORD": "koel-sftp", "SFTP_ROOT": "/"}
WEBDAV_ENV = {"WEBDAV_BASE_URL": "http://127.0.0.1:8300", "WEBDAV_USERNAME": "koel", "WEBDAV_PASSWORD": "koel-webdav"}
# A storage key's ULID, in the song's path and its path hash.
STORAGE_KEY = [r"__[0-9A-Za-z]{26}__", r'"path_hash": "[0-9a-f]{32}"', r'\\"path_hash\\":\\"[0-9a-f]{32}']

CASES += [
    # UploadTest and KoelPlus/UploadTest.
    upload("mp3", "verify/fixtures/upload.mp3"),
    *[upload(f"format/{p.name}", f"{FIXTURES}/formats/{p.name}")
      for p in sorted((REPO / FIXTURES / "formats").iterdir())],
    *[upload(f"mp3/{p.name}", f"{FIXTURES}/mp3/{p.name}")
      for p in sorted((REPO / FIXTURES / "mp3").iterdir())
      if p.name in ("embedded-cover.mp3", "html-entities.mp3", "id3v24.mp3", "musicbrainz.mp3", "sort-tags.mp3",
                    "non-utf8-gb18030.mp3", "compilation-1.mp3")],
    upload("lyrics", f"{FIXTURES}/lyrics/uslt.mp3"),
    upload_named("untagged, named after the file", "Untagged Song.mp3",
                 (REPO / f"{FIXTURES}/mp3/untagged-sort.mp3").read_bytes()),
    upload_named("non-ascii file name", "Sigur Rós – Hoppípolla.mp3", (REPO / f"{FIXTURES}/mp3/id3v23.mp3").read_bytes()),
    upload_named("a name with a directory", "../../evil/song.mp3", (REPO / f"{FIXTURES}/mp3/id3v23.mp3").read_bytes()),
    # A second file under a name the folder has: stored behind a random 6-character hash.
    upload_named("clashing name", "Song.mp3", (REPO / f"{FIXTURES}/mp3/id3v24.mp3").read_bytes(),
                 steps=[upload_named("step", "Song.mp3", (REPO / f"{FIXTURES}/mp3/id3v23.mp3").read_bytes(),
                                     rows=False, expect=200)],
                 scrub=GENERATED + UPLOAD_SCRUB + [r"\b[0-9a-f]{6}_Song\.mp3", r'"path_hash": "[0-9a-f]{32}"',
                                                     r'\\"path_hash\\":\\"[0-9a-f]{32}']),
    upload("as alice in Plus", "verify/fixtures/upload.mp3", auth="alice", plus=True),
    upload("as bob", "verify/fixtures/upload.mp3", auth="bob"),
    upload("as alice in Community", "verify/fixtures/upload.mp3", auth="alice", plus=False),
    upload("as gina in Plus", "verify/fixtures/upload.mp3", auth="gina", plus=True),
    upload("as carol", "verify/fixtures/upload.mp3", auth="carol"),
    upload("guest", "verify/fixtures/upload.mp3", auth=None),
    upload("guest as a browser", "verify/fixtures/upload.mp3", auth=None, headers={}),
    upload("uploads made public", "verify/fixtures/upload.mp3",
           sql=["UPDATE users SET preferences = '{\"make_uploads_public\":true}' WHERE id = {{user.admin}}"]),

    # UploadSongRequest: `required`, then `file` and SupportedAudioFile, whose getRealPath() call on anything
    # but a file is PHP's 500.
    upload("not audio", "README.md"),
    upload("text named mp3", f"{FIXTURES}/broken/not-audio.flac"),
    upload("empty file", f"{FIXTURES}/broken/empty.mp3"),
    upload("missing file", json={}),
    upload("missing file, as a form", form={"other": "x"}),
    upload("file null", json={"file": None}),
    upload("file blank", json={"file": "  "}),
    upload("file empty list", json={"file": []}),
    upload("file empty object", json={"file": {}}),
    upload("file text", json={"file": "song.mp3"}),
    upload("file text, as a form", form={"file": "song.mp3"}),
    upload("file number", json={"file": 1}),
    upload("file false", json={"file": False}),
    upload("file list", json={"file": ["a"]}),
    upload("validation before the policy", "README.md", auth="alice", plus=False),
    # Stored, then the scanner finds no audio: the upload is undone and the reason answered with 400. Its text is
    # the tag reader's (getID3's in PHP, lofty's in Rust), so only the status and rows are compared.
    upload_named("no audio inside", "broken.flac", FLAC_WITHOUT_AUDIO, compare="status"),
    # No media path: MediaPathNotSetException's empty message, with 403.
    upload("media path not set", "verify/fixtures/upload.mp3",
           sql=["UPDATE settings SET value = '\"\"' WHERE value LIKE '%media\"'"]),
    # Other drivers (Plus only: Community's assertSupported is KoelPlusRequiredException, a 500). The file goes to
    # the orb's versitygw, SFTP and WebDAV servers under `<public id>__<ULID>__<name>`, and the temporary copy the
    # scan read is deleted; the song's path names that key.
    *[upload(f"{driver}/{edition}", "verify/fixtures/upload.mp3", plus=edition == "plus",
             env={"STORAGE_DRIVER": driver, **driver_env}, scrub=GENERATED + UPLOAD_SCRUB + STORAGE_KEY)
      for driver, driver_env in [("s3", S3_ENV), ("sftp", SFTP_ENV), ("webdav", WEBDAV_ENV)]
      for edition in ["plus", "community"]],
    # Methods PHP doesn't route here: its 405.
    upload("other methods/get", method="GET", rows=False, write=False),
    upload("other methods/put", method="PUT", json={}),
]
