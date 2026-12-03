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

from fixture_servers import S3_ACL
from parity import LEGACY, REPO, RUST_FRAMEWORK_HEADERS, Case, fill, read_env_value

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
    # No audits diff here: with identical tags the only attribute an update can change is mtime
    # (`time()`), so an `updated` audit appears only when the create step and this request straddle a
    # second boundary — on either side independently. The renamed cases below cover the update audit
    # deterministically.
    put("existing song/same tags", TAGS, steps=CREATE_FIRST, headers=JSON,
        rows={table: cols for table, cols in ROWS.items() if table != "audits"}),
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
    kwargs.setdefault("ignore", UPLOAD_IGNORE)
    return Case("/api/upload", name=f"upload/{name}", env={**NO_DEBUG, **(env or {})},
                ignore_headers=RUST_FRAMEWORK_HEADERS, **kwargs)


def upload_named(name: str, file_name: str, data: bytes, **kwargs) -> Case:
    body, headers = multipart_body("file", file_name, data)
    return upload(name, body=body, headers=headers, **kwargs)


FLAC_WITHOUT_AUDIO = b"fLaC" + bytes(100)
# The orb's storage test servers (AGENTS.md).
S3_ENV = {"AWS_ACCESS_KEY_ID": "koel", "AWS_SECRET_ACCESS_KEY": "koel-secret", "AWS_REGION": "us-east-1",
          "AWS_BUCKET": "koel", "AWS_ENDPOINT": "http://127.0.0.1:9000", "AWS_USE_PATH_STYLE_ENDPOINT": "true"}
S3_DRIVER_ENV = {"STORAGE_DRIVER": "s3", **S3_ENV}
# The presigned upload flow's cases talk to the ACL facade instead: Flysystem's move() needs
# GetObjectAcl and a CopyObject with an ACL header, which versitygw refuses (fixture_servers.py).
S3_HOST = S3_ACL.removeprefix("http://")
S3_ACL_DRIVER_ENV = {**S3_DRIVER_ENV, "AWS_ENDPOINT": S3_ACL}
SFTP_ENV = {"SFTP_HOST": "127.0.0.2", "SFTP_USERNAME": "koel", "SFTP_PASSWORD": "koel-sftp", "SFTP_ROOT": "/"}
WEBDAV_ENV = {"WEBDAV_BASE_URL": "http://127.0.0.1:8300", "WEBDAV_USERNAME": "koel", "WEBDAV_PASSWORD": "koel-webdav"}
# A storage key's ULID, in the song's path and its path hash. The second pattern catches the ULIDs
# the word-boundary one misses, those next to an underscore, as in the tmp artifact directory's path
# inside an audit's values.
STORAGE_KEY = [r"__[0-9A-Za-z]{26}__", r"(?<![0-9A-Za-z])[0-9a-z]{26}(?![0-9A-Za-z])", r'"path_hash": "[0-9a-f]{32}"', r'\\"path_hash\\":\\"[0-9a-f]{32}']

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

# ------------------------------------------------------------------------ duplicate uploads (#116)
# The five duplicate upload routes, which Rust serves: `GET`/`POST`/`DELETE api/duplicate-uploads` and
# `POST`/`DELETE api/duplicate-uploads/{duplicateUpload}` (FetchDuplicateUploadsController,
# KeepDuplicateUploadController, KeepAllDuplicateUploadsController, DiscardDuplicateUploadController and
# DiscardAllDuplicateUploadsController). The seed keeps three rows, each over a copy of tests/songs/blank.mp3
# it made in the media path, so a kept duplicate scans into the song an upload of the file would make:
# untagged (title " ", the Unknown Album of Unknown Artist, no cover). Keeping diffs the rows the scan
# writes (the upload's tables, #115) plus the duplicate row it deletes; discarding queues the file's
# deletion and removes the row. The list and the keep-all response's order is the database's, so they
# compare as sets.
DUPLICATE_ROWS = {"duplicate_uploads": ["id"], **UPLOAD_ROWS}
KEEP_IGNORE_ALL = ["**." + ignored for ignored in UPLOAD_IGNORE]
# The four write routes are `#[DisabledInDemo]`, where an admin passes; the GET route has no gate.
DEMO_ENV = {**NO_DEBUG, "KOEL_DEMO": "true"}


def duplicate(name: str, method: str, *, id_: str | None = None, auth: str | None = "admin", **kwargs) -> Case:
    kwargs.setdefault("env", NO_DEBUG)
    kwargs.setdefault("ignore_headers", RUST_FRAMEWORK_HEADERS)
    return Case(f"/api/duplicate-uploads/{id_}" if id_ else "/api/duplicate-uploads", method=method,
                name=f"duplicates/{name}", auth=auth, **kwargs)


def keep(name: str, *, id_: str = "{{duplicate_upload.admin}}", rows=DUPLICATE_ROWS, **kwargs) -> Case:
    kwargs.setdefault("ignore", UPLOAD_IGNORE)
    kwargs.setdefault("scrub", GENERATED + UPLOAD_SCRUB)
    kwargs.setdefault("expect", 200)
    return duplicate(name, "POST", id_=id_, rows=rows, **kwargs)


CASES += [
    # GET api/duplicate-uploads: the signed-in user's own rows.
    Case("/api/duplicate-uploads", name="duplicates/list as admin", ignore=["*.id", "*.created_at"],
         ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case("/api/duplicate-uploads", name="duplicates/list as alice", auth="alice", ignore=["*.id", "*.created_at"],
         ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case("/api/duplicate-uploads", name="duplicates/list as bob", auth="bob", ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case("/api/duplicate-uploads", name="duplicates/list as guest", auth=None),

    # POST api/duplicate-uploads/{duplicateUpload}: the file scans into a song, the library is marked
    # changed and the row is deleted.
    keep("keep as admin"),
    keep("keep as alice", id_="{{duplicate_upload.alice}}", auth="alice"),
    duplicate("keep as bob", "POST", id_="{{duplicate_upload.admin}}", auth="bob", expect=403),
    duplicate("keep unknown id", "POST", id_="00000000-0000-0000-0000-000000000000", expect=404),
    duplicate("keep not a uuid", "POST", id_="not-a-uuid", expect=404),
    # The file is gone: the scan fails and answers its reason with 400 (the readers' texts differ).
    duplicate("keep a missing file", "POST", id_="{{duplicate_upload.admin}}", expect=400, compare="status",
              rows=DUPLICATE_ROWS,
              sql=["UPDATE duplicate_uploads SET location = '/nowhere/parity-duplicate.mp3' "
                   "WHERE id = '{{duplicate_upload.admin}}'"]),

    # POST api/duplicate-uploads: keeps all of the user's rows, two here.
    duplicate("keep all as admin", "POST", rows=DUPLICATE_ROWS, ignore=KEEP_IGNORE_ALL, unordered=["$"],
              scrub=GENERATED + UPLOAD_SCRUB, expect=200),
    duplicate("keep all as bob", "POST", auth="bob", expect=200),

    # DELETE api/duplicate-uploads/{duplicateUpload}: the file's deletion is queued and the row goes.
    duplicate("discard as admin", "DELETE", id_="{{duplicate_upload.admin}}", rows=DUPLICATE_ROWS, expect=204),
    duplicate("discard as bob", "DELETE", id_="{{duplicate_upload.admin}}", auth="bob", expect=403),
    duplicate("discard unknown id", "DELETE", id_="00000000-0000-0000-0000-000000000000", expect=404),
    duplicate("discard not a uuid", "DELETE", id_="not-a-uuid", expect=404),

    # DELETE api/duplicate-uploads: discards the user's own rows, two here, alice's row staying.
    duplicate("discard all as admin", "DELETE", rows=DUPLICATE_ROWS, expect=204),
    duplicate("discard all as bob", "DELETE", auth="bob", expect=204),

    # Demo mode: the write routes refuse everyone but an admin; the GET route has no gate.
    keep("keep in demo as alice", auth="alice", expect=403, env=DEMO_ENV),
    keep("keep in demo as admin", env=DEMO_ENV),
    duplicate("keep in demo unknown id", "POST", id_="not-a-uuid", expect=404, env=DEMO_ENV),
    duplicate("discard in demo as alice", "DELETE", id_="{{duplicate_upload.alice}}", auth="alice", expect=403,
              env=DEMO_ENV),
    duplicate("discard in demo as admin", "DELETE", id_="{{duplicate_upload.admin}}", rows=DUPLICATE_ROWS,
              expect=204, env=DEMO_ENV),
    duplicate("discard all in demo as alice", "DELETE", auth="alice", expect=403, env=DEMO_ENV),
    Case("/api/duplicate-uploads", name="duplicates/list in demo as alice", auth="alice",
         ignore=["*.id", "*.created_at"], env=DEMO_ENV, ignore_headers=RUST_FRAMEWORK_HEADERS),

    # Methods PHP doesn't route on these paths: its 404 (no GET on the one-item path) and 405s, sent
    # to PHP by `SERVED_BY_RUST`.
    duplicate("other methods/get one", "GET", id_="{{duplicate_upload.admin}}", expect=404),
    duplicate("other methods/put", "PUT", expect=405),
    duplicate("other methods/patch one", "PATCH", id_="{{duplicate_upload.admin}}", expect=405),

    # The upload's duplicate detection: an upload of a file the uploader already has (a scanned song,
    # so admin's) is stored and kept as a row, and answered with the resource and 409. The later
    # keep-all and discard-all cases run first without it, so their rows come from the seed only.
    upload_named("upload a duplicate", "full.mp3", (LEGACY / "tests/songs/full.mp3").read_bytes(),
                 rows={"duplicate_uploads": ["id"]}, expect=409, ignore=["id", "created_at"]),
    upload_named("upload a duplicate with detection off", "full.mp3", (LEGACY / "tests/songs/full.mp3").read_bytes(),
                 rows=UPLOAD_ROWS,
                 sql=["UPDATE users SET preferences = '{\"detect_duplicate_uploads\": false}' "
                      "WHERE id = {{user.admin}}"]),
]


# ---------------------------------------------------------------------------------- presigned uploads (#117)
# POST api/upload/presign and POST api/upload/complete, which Rust serves. Validation answers like
# PHP's form requests, the `upload` policy gates (403: Community needs the manage-songs permission,
# Plus refuses guests), a driver that can't presign answers 501, and a complete checks the key's
# owner (403), an existing song at its location (409) and the object's size (413) before moving it
# out of pending/ and handling it as an upload. Every case runs without debug mode, which adds PHP's
# trace to errors. The successes PUT a real object into the orb's versitygw (steps: presign, PUT the
# file to the presigned URL, then complete) and diff the rows the scan writes, like the uploads do.
PRESIGN = "/api/upload/presign"
COMPLETE = "/api/upload/complete"
# The presigned PUT URL, the key's ULID and the expiry differ per side; the key's owner UUID and the
# headers must not.
PRESIGN_SCRUB = [r'"url":\s*"[^"]*"', r'"expires_at":\s*"[^"]*"', r"\b[0-9A-Za-z]{26}\b"]
UPLOAD_FILE = (REPO / "verify/fixtures/upload.mp3").read_bytes()
UNTAGGED_FILE = (REPO / f"{FIXTURES}/mp3/untagged-sort.mp3").read_bytes()
# An object bigger than a 1 MiB presigned limit (the fixture is 8572 bytes), for the 413.
BIG_FILE = bytes((REPO / "verify/fixtures/upload.mp3").read_bytes() * 256)


def presign(name: str, json_body=None, **kwargs) -> Case:
    kwargs.setdefault("headers", JSON)
    kwargs.setdefault("env", NO_DEBUG)
    kwargs.setdefault("ignore_headers", RUST_FRAMEWORK_HEADERS)
    if json_body is None:
        json_body = kwargs.pop("json", None)
    method = kwargs.pop("method", "POST")
    return Case(PRESIGN, method=method, name=f"presign/{name}", json=json_body, **kwargs)


def complete(name: str, json_body=None, **kwargs) -> Case:
    kwargs.setdefault("headers", JSON)
    kwargs.setdefault("env", NO_DEBUG)
    kwargs.setdefault("ignore_headers", RUST_FRAMEWORK_HEADERS)
    if json_body is None:
        json_body = kwargs.pop("json", None)
    method = kwargs.pop("method", "POST")
    return Case(COMPLETE, method=method, name=f"complete/{name}", json=json_body, **kwargs)


def upload_steps(name: str, data: bytes, auth: str = "admin") -> list[Case]:
    """Presign a file of `data`'s size (saving its key and URL) and PUT the bytes to the URL."""
    return [
        presign(f"step presign {name}", {"file_name": name, "file_size": len(data)}, auth=auth, env={},
                expect=200, save={"key": "key", "url": "url"}),
        Case("{{url}}", method="PUT", body=data, auth=None,
             headers={"Host": S3_HOST, "If-None-Match": "*",
                      "Content-Type": "application/octet-stream"},
             expect=200, name=f"step put {name}"),
    ]


def aws_put(path: str, data: bytes) -> Case:
    """A PUT of `data` to the ACL facade at /koel<path>, signed with SigV4 in the harness. The
    presigned PUT binds the object's size, so a too-large object has to be PUT by the harness itself.
    The signature is computed when the request is built, so the key's {{...}} placeholder is already
    the real one and every header it sends is signed."""
    import datetime
    import hashlib
    import hmac as hmac_module

    def headers(manifest: dict) -> dict[str, str]:
        key = fill(f"/koel/{path.lstrip('/')}", manifest)
        host = S3_HOST
        amz = datetime.datetime.now(datetime.UTC).strftime("%Y%m%dT%H%M%SZ")
        day = amz[:8]
        scope = f"{day}/us-east-1/s3/aws4_request"
        payload_hash = hashlib.sha256(data).hexdigest()
        # S3's SigV4 requires x-amz-content-sha256 as a signed header; canonical headers sort by
        # name, and a header sent but not signed (Content-Type) is refused, so it is signed too.
        signed_headers = "content-type;host;x-amz-content-sha256;x-amz-date"
        canonical = (f"PUT\n{key}\n\ncontent-type:application/octet-stream\nhost:{host}\n"
                     f"x-amz-content-sha256:{payload_hash}\nx-amz-date:{amz}\n\n"
                     f"{signed_headers}\n{payload_hash}")
        to_sign = "AWS4-HMAC-SHA256\n" + f"{amz}\n{scope}\n{hashlib.sha256(canonical.encode()).hexdigest()}"
        signing_key = hmac_module.new(b"AWS4" + b"koel-secret", day.encode(), hashlib.sha256).digest()
        for part in ["us-east-1", "s3", "aws4_request"]:
            signing_key = hmac_module.new(signing_key, part.encode(), hashlib.sha256).digest()
        signature = hmac_module.new(signing_key, to_sign.encode(), hashlib.sha256).hexdigest()
        return {"Host": host,
                "Authorization": f"AWS4-HMAC-SHA256 Credential=koel/{scope}, SignedHeaders={signed_headers}, "
                                 f"Signature={signature}",
                "x-amz-date": amz, "x-amz-content-sha256": payload_hash,
                "Content-Type": "application/octet-stream"}

    return Case(f"http://{S3_HOST}/koel/{path.lstrip('/')}", method="PUT", body=data, auth=None,
                headers=headers, expect=200, name="step put an unpresigned object")


CASES += [
    # PresignUploadRequest and the policy, with the local driver (the 501 comes after validation and
    # the policy).
    presign("guest", {"file_name": "song.mp3", "file_size": 1234}, auth=None),
    presign("guest as a browser", {"file_name": "song.mp3", "file_size": 1234}, auth=None, headers={}),
    presign("no file name", {"file_size": 1234}),
    presign("no file size", {"file_name": "song.mp3"}),
    presign("empty body", {}),
    presign("file name null", {"file_name": None, "file_size": 1234}),
    presign("file name blank", {"file_name": "", "file_size": 1234}),
    presign("file name number", {"file_name": 123, "file_size": 1234}),
    presign("file name true", {"file_name": True, "file_size": 1234}),
    presign("file name false", {"file_name": False, "file_size": 1234}),
    presign("file name float", {"file_name": 12.5, "file_size": 1234}),
    presign("file name empty object", {"file_name": {}, "file_size": 1234}),
    presign("file name empty list", {"file_name": [], "file_size": 1234}),
    presign("file name list", {"file_name": ["x"], "file_size": 1234}),
    presign("file name object", {"file_name": {"a": 1}, "file_size": 1234}),
    presign("file size zero", {"file_name": "x.mp3", "file_size": 0}),
    presign("file size negative", {"file_name": "x.mp3", "file_size": -5}),
    presign("file size text", {"file_name": "x.mp3", "file_size": "abc"}),
    presign("file size float text", {"file_name": "x.mp3", "file_size": "1.5"}),
    presign("file size float", {"file_name": "x.mp3", "file_size": 1234.5}),
    presign("file size true", {"file_name": "x.mp3", "file_size": True}),
    presign("file size empty list", {"file_name": "x.mp3", "file_size": []}),
    presign("file size object", {"file_name": "x.mp3", "file_size": {}}),
    presign("file size past the default max", {"file_name": "x.mp3", "file_size": 2147483649}),
    presign("file name too long", {"file_name": "a" * 256 + ".mp3", "file_size": 1234}),
    presign("not audio", {"file_name": "invoice.pdf", "file_size": 1234}),
    presign("no extension", {"file_name": "song", "file_size": 1234}),
    # PHP's failed string rule on a non-empty array reports "Array to string conversion" as a 500.
    presign("file name array to string", {"file_name": ["x"], "file_size": 1234}, env=NO_DEBUG),
    # A driver that can't presign, reached with valid input.
    presign("501 on the local driver", {"file_name": "song.mp3", "file_size": 1234}),
    presign("501 on the local driver as alice", {"file_name": "song.mp3", "file_size": 1234}, auth="alice"),

    # Successes need the orb's versitygw. The responses differ in the ULID, the URL's signature and
    # the expiry; the key's owner UUID and the headers must not.
    presign("presign as admin", {"file_name": "song.mp3", "file_size": 1234}, env=S3_DRIVER_ENV, compare="shape",
            plus=True, scrub=PRESIGN_SCRUB),
    presign("presign numeric text size", {"file_name": "song.mp3", "file_size": "1234"}, env=S3_DRIVER_ENV,
            compare="shape", plus=True, scrub=PRESIGN_SCRUB),
    presign("presign upper case and padded name", {"file_name": " SONG.MP3 ", "file_size": 1234},
            env=S3_DRIVER_ENV, compare="shape", plus=True, scrub=PRESIGN_SCRUB),
    presign("presign non-ascii name", {"file_name": "Sigur Rós – Hoppípolla.mp3", "file_size": 1234},
            env=S3_DRIVER_ENV, compare="shape", plus=True, scrub=PRESIGN_SCRUB),
    presign("presign 255 characters", {"file_name": "a" * 251 + ".mp3", "file_size": 1234}, env=S3_DRIVER_ENV,
            compare="shape", plus=True, scrub=PRESIGN_SCRUB),
    presign("presign a 2 GiB size", {"file_name": "song.flac", "file_size": 2147483648}, env=S3_DRIVER_ENV,
            compare="shape", plus=True, scrub=PRESIGN_SCRUB),
    presign("presign as alice", {"file_name": "song.mp3", "file_size": 1234}, auth="alice", env=S3_DRIVER_ENV,
            compare="shape", plus=True, scrub=PRESIGN_SCRUB),
    presign("presign as bob", {"file_name": "song.mp3", "file_size": 1234}, auth="bob", env=S3_DRIVER_ENV,
            compare="shape", plus=True, scrub=PRESIGN_SCRUB),
    presign("presign as carol", {"file_name": "song.mp3", "file_size": 1234}, auth="carol", env=S3_DRIVER_ENV,
            compare="shape", plus=True, scrub=PRESIGN_SCRUB),
    presign("presign as gina", {"file_name": "song.mp3", "file_size": 1234}, auth="gina",
            env={**NO_DEBUG, **S3_ENV}),
    # A 1 MiB limit: the boundary size passes, one byte more is refused.
    presign("presign at a 1 MiB limit", {"file_name": "song.mp3", "file_size": 1048576},
            env={**S3_DRIVER_ENV, "PRESIGNED_UPLOAD_MAX_SIZE": "1"}, compare="shape", plus=True,
            scrub=PRESIGN_SCRUB),
    presign("presign past a 1 MiB limit", {"file_name": "song.mp3", "file_size": 1048577},
            env={**S3_DRIVER_ENV, "PRESIGNED_UPLOAD_MAX_SIZE": "1"}),

    # Complete: validation, ownership and the other guards, with the local driver answering 501
    # first for valid keys.
    complete("guest", {"key": "pending/x"}, auth=None),
    complete("no key", {}),
    complete("key null", {"key": None}),
    complete("key blank", {"key": ""}),
    complete("key number", {"key": 1}),
    complete("key true", {"key": True}),
    complete("key list", {"key": ["pending/x"]}),
    complete("key object", {"key": {"a": 1}}),
    complete("501 on the local driver", {"key": "pending/{{user.admin.public_id}}__parity__song.mp3"}),
    complete("key of alice's", {"key": "pending/{{user.alice.public_id}}__parity__song.mp3"},
             env={**NO_DEBUG, **S3_DRIVER_ENV}, plus=True),
    complete("key under another folder", {"key": "pending/{{user.admin.public_id}}__a/b.mp3"},
             env={**NO_DEBUG, **S3_DRIVER_ENV}, plus=True),
    complete("key not under pending", {"key": "{{user.admin.public_id}}__parity__song.mp3"},
             env={**NO_DEBUG, **S3_DRIVER_ENV}, plus=True),
    # An owned key whose object doesn't exist: the size check's error is a 500.
    complete("owned key with no object", {"key": "pending/{{user.admin.public_id}}__parity__song.mp3"},
             env={**NO_DEBUG, **S3_DRIVER_ENV}, plus=True),

    # A real complete: presign, PUT the file to the presigned URL, complete. The scan's rows are the
    # upload's rows (#115). The steps and the app both reach the bucket through the ACL facade,
    # because Flysystem's move needs the object ACLs versitygw lacks.
    complete("an upload", {"key": "{{key}}"}, env=S3_ACL_DRIVER_ENV, rows=UPLOAD_ROWS, images=True, plus=True,
             steps=upload_steps("song.mp3", UPLOAD_FILE),
             scrub=GENERATED + UPLOAD_SCRUB + STORAGE_KEY, ignore=UPLOAD_IGNORE),
    complete("an untagged upload", {"key": "{{key}}"}, env=S3_ACL_DRIVER_ENV, rows=UPLOAD_ROWS, images=True,
             plus=True, steps=upload_steps("Untagged Song.mp3", UNTAGGED_FILE),
             scrub=GENERATED + UPLOAD_SCRUB + STORAGE_KEY, ignore=UPLOAD_IGNORE),
    complete("as alice", {"key": "{{key}}"}, auth="alice", env=S3_ACL_DRIVER_ENV, rows=UPLOAD_ROWS, images=True,
             plus=True, steps=upload_steps("song.mp3", UPLOAD_FILE, auth="alice"),
             scrub=GENERATED + UPLOAD_SCRUB + STORAGE_KEY, ignore=UPLOAD_IGNORE),
    # In Community alice and gina have no manage-songs permission, and on Plus gina is a guest.
    complete("as alice in community", {"key": "pending/x"}, auth="alice", plus=False),
    complete("as gina", {"key": "pending/x"}, auth="gina"),
    # Twice: the second complete of the same key answers 409, one song written.
    complete("twice", {"key": "{{key}}"}, env={**NO_DEBUG, **S3_ACL_DRIVER_ENV}, rows=UPLOAD_ROWS,
             images=True, plus=True,
             steps=upload_steps("song.mp3", UPLOAD_FILE)
             + [complete("step", {"key": "{{key}}"}, env={}, expect=200)],
             scrub=GENERATED + UPLOAD_SCRUB + STORAGE_KEY, ignore=UPLOAD_IGNORE),
    # A duplicate of admin's scanned full.mp3: the inline job raises the duplicate and the 409
    # carries the resource.
    complete("a duplicate", {"key": "{{key}}"}, env=S3_ACL_DRIVER_ENV, rows={"duplicate_uploads": ["id"]},
             plus=True, steps=upload_steps("full.mp3", (LEGACY / "tests/songs/full.mp3").read_bytes()),
             expect=409,
             scrub=GENERATED + STORAGE_KEY, ignore=["id", "created_at"]),
    # Queued: the job goes to the queue and the caller gets 202 and no body.
    complete("queued", {"key": "{{key}}"}, env={**S3_ACL_DRIVER_ENV, "QUEUE_CONNECTION": "database"},
             compare="status", plus=True, steps=upload_steps("song.mp3", UPLOAD_FILE)),
    # An object larger than a 1 MiB limit, PUT into the bucket directly: 413, before anything is
    # moved or scanned.
    complete("an object larger than the limit",
             {"key": "pending/{{user.admin.public_id}}__parity-big__song.mp3"},
             env={**NO_DEBUG, **S3_ACL_DRIVER_ENV, "PRESIGNED_UPLOAD_MAX_SIZE": "1"}, plus=True,
             steps=[aws_put("pending/{{user.admin.public_id}}__parity-big__song.mp3", BIG_FILE)]),
    # The S3 storage is Plus-only: assertSupported answers 500 in Community.
    presign("s3 driver in community", {"file_name": "song.mp3", "file_size": 1234},
            env={**NO_DEBUG, **S3_DRIVER_ENV}, plus=False),
    complete("s3 driver in community", {"key": "pending/x"}, env={**NO_DEBUG, **S3_DRIVER_ENV}, plus=False),

    # Demo mode: the write routes refuse everyone but an admin.
    presign("in demo as alice", {"file_name": "song.mp3", "file_size": 1234}, auth="alice", expect=403,
            env=DEMO_ENV),
    complete("in demo as alice", {"key": "pending/x"}, auth="alice", expect=403, env=DEMO_ENV),

    # Methods PHP doesn't route on these paths: its 405.
    presign("other methods/get", method="GET", rows=None, write=False),
    complete("other methods/put", method="PUT", json={}),
]
