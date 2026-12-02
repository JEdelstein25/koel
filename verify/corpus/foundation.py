"""Section #1: what the Rust front door must pass through unchanged (#64 runs these with --strict).

Web pages, guests, errors, cookies, gzip, redirects, a Range request, a multipart upload and a signed URL.
"""

from parity import Case

CASES = [
    Case("/", auth=None, name="index page"),
    Case("/remote", auth=None, name="remote page"),
    Case("/manifest.json", auth=None, name="manifest"),
    Case("/manifest-remote.json", auth=None, name="remote manifest"),
    Case("/api/ping", auth=None, name="api ping"),
    Case("/up", auth=None, name="health check", known_diff="Laravel Rust's /up health route; PHP has none"),
    Case("/api/me", auth=None, name="guest gets 401"),
    Case("/api/does-not-exist", name="unknown api route 404"),
    Case("/does-not-exist", auth=None, name="unknown web route 404"),
    Case("/api/songs/00000000-0000-0000-0000-000000000000", name="unknown model 404"),
    Case("/api/data", name="gzip response", headers={"Accept-Encoding": "gzip"}),
    Case("/sanctum/csrf-cookie", auth=None, name="set-cookie"),
    Case("/auth/google/redirect", auth=None, name="redirect", location="path", scrub=[r"state=\w+"]),
    Case("/api/me", method="PUT", name="validation error 422", json={"name": ""}, rows=["users"]),
    Case("/play/{{song.file.full}}", query={"t": "{{audio.admin}}"}, headers={"Range": "bytes=0-1"},
         compare="bytes", name="range request on a stream"),
    Case("/api/upload", method="POST", files={"file": "verify/fixtures/upload.mp3"}, name="multipart upload",
         ignore=["id", "**.id", "**.album_id", "**.artist_id", "**.created_at", "**.album_cover",
                 "**.album_artist_id"],
         rows={"songs": ["id", "album_id", "artist_id", "path", "path_hash", "mtime", "folder_id"]}),
    Case("/api/songs/{{song.file.full}}/play-url", name="signed play url",
         # The expiry is "now + 1 year" in seconds, so the two sides differ when a second passes between them.
         scrub=[r"expires=\d+", r"signature=\w+"]),
]
