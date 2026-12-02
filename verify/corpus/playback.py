"""Section #5 (#33): audio responses. Streams and downloads compare byte for byte (status, BYTE_HEADERS, length and
SHA-256) on full files and every kind of Range request; transcodes and previews compare with ffprobe, because
ffmpeg output is not byte-stable, and must also be AAC at the target bit rate (within 10%) and at most 48 kHz;
redirects compare Location's scheme, host and path plus the names of its query parameters, not the presigned
signature; signed URLs are issued by one backend and played on the other (`cross/...`), and a tampered or expired
signature must be rejected by both."""

import hashlib
import shutil
from pathlib import Path
import hmac
import subprocess
import time
import urllib.parse

from parity import BYTE_HEADERS, LEGACY, RUST_FRAMEWORK_HEADERS, STATE, Case, probe, read_env_value

PLAY = "/play/{{song.file.full}}"
FLAC = "/play/{{song.file.full-vorbis-comments}}"
AUDIO = {"t": "{{audio.admin}}"}
NO_DEBUG = {"APP_DEBUG": "false"}
# Laravel Boost (a PHP dev dependency) injects its browser logger into PHP's HTML error pages.
BOOST = [r'(?s)\s*(<script id="browser-logger-active">.*?</script>\s*)?</head>']
# A transcode writes a transcodes row and a file; restoring before each side makes each backend transcode itself.
TRANSCODES = {"transcodes": ["id", "location", "hash", "file_size"]}
S3_ENV = {"AWS_ACCESS_KEY_ID": "koel", "AWS_SECRET_ACCESS_KEY": "koel-secret", "AWS_REGION": "us-east-1",
          "AWS_BUCKET": "koel", "AWS_ENDPOINT": "http://127.0.0.1:9000", "AWS_USE_PATH_STYLE_ENDPOINT": "true"}
# The fixtures in tests/songs are mono at 48 kb/s or less, which ffmpeg's AAC encoder turns into about 64 kb/s at
# any target, so the bit rate and sample rate cases transcode a generated 96 kHz stereo FLAC of pink noise
# (deterministic, 10 s, 2.4 MB) instead: the FLAC song points at it for the case.
HIRES = STATE / "fixtures" / "hires-96k-stereo.flac"
if not HIRES.exists():
    HIRES.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                    "anoisesrc=color=pink:sample_rate=96000:duration=10:seed=1:amplitude=0.5", "-ac", "2",
                    "-c:a", "flac", "-y", str(HIRES)], check=True)
ON_HIRES = [f"UPDATE songs SET path = '{HIRES}' WHERE id = '{{{{song.file.full-vorbis-comments}}}}'"]
# A signed URL's expiry follows the clock, so it and the signature differ when a second passes between the sides.
SIGNED = [r"expires=\d+", r"signature=\w+"]
ON_S3 = ["UPDATE songs SET storage = 's3', path = 's3://koel/parity/full.mp3' WHERE id = '{{song.file.full}}'"]
DOWNLOAD = "/download/songs"
# A copy of tests/songs/full.mp3 under a name Content-Disposition has to fall back from.
NON_ASCII = STATE / "fixtures" / "Sigur Rós – 100%.mp3"
# Copies on the orb's SFTP server, under storage keys (`<public id>__<ULID>__<original name>`).
SFTP_ROOT = Path("/home/user/workspace/storage-servers/sftp")
SFTP_PLAIN = "parity/01abc__01xyz__My Song.mp3"
SFTP_NON_ASCII = "parity/01abc__01xyz__Sigur Rós – 100%.mp3"
SFTP_ENV = {"SFTP_HOST": "127.0.0.2", "SFTP_USERNAME": "koel", "SFTP_PASSWORD": "koel-sftp", "SFTP_ROOT": "/"}
for copy in (NON_ASCII, SFTP_ROOT / SFTP_PLAIN, SFTP_ROOT / SFTP_NON_ASCII):
    if not copy.exists() and copy.parent.parent.exists():
        copy.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(LEGACY / "tests" / "songs" / "full.mp3", copy)


WAVEFORM = "/api/songs/{}/waveform"


def analysis(song: str) -> list[str]:
    """A song_analyses row whose waveform has whole floats (PHP prints 1.0 as 1), an integer and three decimals."""
    return [f"INSERT INTO song_analyses (song_id, loudness, true_peak, waveform) "
            f"VALUES ('{song}', -9.5, 0.8, '[0.0, 0.125, 1.0, 1, 0.001, 0.5]')"]


# ------------------------------------------------------------------------------------------------ checks

def aac(kbps: int, max_seconds: float | None = None, at_most: bool = False):
    """Both sides answer 200 with AAC at kbps (within 10%, or at most 10% above it for the mono fixtures, which
    never reach it), at most 48 kHz, and no longer than max_seconds."""
    def check(a, b) -> list[str]:
        problems = []
        for side, res in (("A", a), ("B", b)):
            if res.status != 200:
                problems.append(f"{side} answered {res.status}, not a transcode")
                continue
            p = probe(res.body)
            if p["codec"] != "aac":
                problems.append(f"{side} codec {p['codec']}, expected aac")
            if p["bit_rate"] - kbps * 1000 > kbps * 100 or (not at_most and kbps * 1000 - p["bit_rate"] > kbps * 100):
                problems.append(f"{side} bit rate {p['bit_rate']}, expected {kbps}k within 10%")
            if not 0 < p["sample_rate"] <= 48000:
                problems.append(f"{side} sample rate {p['sample_rate']}, expected at most 48 kHz")
            if max_seconds is not None and p["duration"] > max_seconds + 0.05:
                problems.append(f"{side} lasts {p['duration']} s, expected at most {max_seconds} s")
        return problems
    return check


def partial(first: int, last: int):
    """A Range request on output that differs per transcode: both sides send those bytes of their own file."""
    def check(a, b) -> list[str]:
        problems = []
        for side, res in (("A", a), ("B", b)):
            if not (res.header("content-range") or "").startswith(f"bytes {first}-{last}/") \
                    or len(res.body) != last - first + 1:
                problems.append(f"{side}: Content-Range {res.header('content-range')}, {len(res.body)} bytes")
        return problems
    return check


def same_query_names(a, b) -> list[str]:
    """Presigned redirects: the same query parameter names (algorithm, credential, expiry, signature)."""
    def names(res):
        return sorted(k for k, _ in urllib.parse.parse_qsl(urllib.parse.urlsplit(res.header("location") or "").query))
    return [] if names(a) == names(b) and names(a) else [f"Location query: A {names(a)}, B {names(b)}"]


# ------------------------------------------------------------------------------------------------ signed URLs

def song_id(key: str) -> str:
    """A seeded song's ID placeholder, or an ID no song has."""
    return "01a2366f-0000-7000-8000-000000000000" if key == "unknown" else f"{{{{song.{key}}}}}"


def relative(url: str) -> str:
    u = urllib.parse.urlsplit(url)
    return f"{u.path}?{u.query}"


def play_url(res) -> str:
    return relative(res.json()["url"])


def embed_url(res) -> str:
    return relative(res.json()["embed"]["embeddable"]["embed_stream_url"])


def resign(url: str, *, expires: int | None = None, absolute: bool = False) -> str:
    """Re-signs a URL as Laravel's URL::temporarySignedRoute does (HMAC-SHA256 with the raw APP_KEY over the URL
    without its signature, relative or with APP_URL), with another expiry; parameter order stays."""
    u = urllib.parse.urlsplit(url)
    pairs = [p for p in u.query.split("&") if p and not p.startswith("signature=")]
    if expires is not None:
        pairs = [f"expires={expires}" if p.startswith("expires=") else p for p in pairs]
    unsigned = f"{u.path}?{'&'.join(pairs)}"
    key = read_env_value(LEGACY / ".env", "APP_KEY")
    signature = hmac.new(key.encode(), (("http://parity.koel.test" if absolute else "") + unsigned).encode(),
                         hashlib.sha256).hexdigest()
    return f"{unsigned}&signature={signature}"


def expired(how):
    return lambda res: resign(how(res), expires=int(time.time()) - 60, absolute=how is embed_url)


def tampered(how):
    def change(res):
        url = how(res)
        return url[:-1] + ("0" if url[-1] != "0" else "1")
    return change


def issued_by_other(path: str, how=play_url, auth: str | None = "admin") -> list[Case]:
    """A step that asks the other side's backend for a signed URL and saves it as {{url}}."""
    return [Case(path, auth=auth, on="other", expect=200, save={"url": how})]


# ------------------------------------------------------------------------------------------------ embed options

def sealed(res) -> str | None:
    """The serialize() inside a response's `encrypted`, as PHP's decrypt() opens it with APP_KEY (MAC first), or
    None when it doesn't open."""
    import base64
    import json
    try:
        payload = json.loads(base64.b64decode(res.json()["encrypted"]))
        key = base64.b64decode(read_env_value(LEGACY / ".env", "APP_KEY").removeprefix("base64:"))
        mac = hmac.new(key, (payload["iv"] + payload["value"]).encode(), hashlib.sha256).hexdigest()
        if not hmac.compare_digest(mac, payload["mac"]):
            return None
        out = subprocess.run(["openssl", "enc", "-d", "-aes-256-cbc", "-K", key.hex(),
                              "-iv", base64.b64decode(payload["iv"]).hex()],
                             input=base64.b64decode(payload["value"]), capture_output=True, check=True)
        return out.stdout.decode()
    except Exception:  # noqa: BLE001 - any failure means the payload doesn't open
        return None


def same_sealed_options(a, b) -> list[str]:
    """POST api/embed-options: each side's payload opens with APP_KEY to the same serialized options (the IVs
    differ, so the payloads themselves never match)."""
    opened = {side: sealed(res) for side, res in (("A", a), ("B", b))}
    problems = [f"{side}'s payload doesn't open" for side, value in opened.items() if value is None]
    if not problems and opened["A"] != opened["B"]:
        problems.append(f"A sealed {opened['A']!r}, B {opened['B']!r}")
    return problems


EMBED_OPTIONS = "/api/embed-options"


def embed_options(name: str, **kwargs) -> Case:
    if kwargs.get("expect", 200) == 200:
        kwargs.setdefault("check", same_sealed_options)
    return Case(EMBED_OPTIONS, method="POST", auth=kwargs.pop("auth", None), ignore=["encrypted"],
                ignore_headers=RUST_FRAMEWORK_HEADERS, name=f"embed options/{name}", **kwargs)


EMBED_RESOLVE = "/api/embeds/resolve"


def embed_resolve(name: str, body, **kwargs) -> Case:
    """POST api/embeds/resolve, diffing the embeds a resolve may add (each side makes its own ULID)."""
    if body is not None:
        kwargs["json"] = body
    if kwargs.get("expect", 200) != 200 and kwargs.get("expect") != 201:
        kwargs.setdefault("env", NO_DEBUG)
    return Case(EMBED_RESOLVE, method="POST", auth=kwargs.pop("auth", "admin"), ignore=["id"],
                rows={"embeds": ["id"]}, name=f"embeds/resolve/{name}", **kwargs)


SONG_PLAY_URL = "/api/songs/{{song.file.full}}/play-url"
EMBED = "/api/embeds/{{embed.song}}/{{embed.options}}"
EMBED_PREVIEW = "/api/embeds/{{embed.song}}/{{embed.preview_options}}"

CASES = [
    # ---------------------------------------------------------------- local streams, byte for byte
    Case(PLAY, query=AUDIO, compare="bytes", name="stream whole file"),
    Case(PLAY, method="HEAD", query=AUDIO, compare="bytes", name="stream HEAD"),
    Case(PLAY, query=AUDIO, headers={"Range": "bytes=0-1"}, compare="bytes", name="stream Safari probe range"),
    Case(PLAY, query=AUDIO, headers={"Range": "bytes=1000-2999"}, compare="bytes", name="stream mid range"),
    Case(PLAY, query=AUDIO, headers={"Range": "bytes=70000-"}, compare="bytes", name="stream open-ended range"),
    Case(PLAY, query=AUDIO, headers={"Range": "bytes=-500"}, compare="bytes", name="stream suffix range"),
    # PHP (Symfony's BinaryFileResponse) answers 416 with Content-Length 0 only for a bounded range past the end; an
    # open-ended one, a reversed one and several ranges get the whole file with 200.
    Case(PLAY, query=AUDIO, headers={"Range": "bytes=99999999-99999999"}, compare="bytes", expect=416,
         name="stream range past end"),
    Case(PLAY, query=AUDIO, headers={"Range": "bytes=99999999-"}, compare="bytes", expect=200,
         name="stream open-ended range past end"),
    Case(PLAY, query=AUDIO, headers={"Range": "bytes=5-2"}, compare="bytes", expect=200, name="stream reversed range"),
    Case(PLAY, query=AUDIO, headers={"Range": "bytes=0-1,5-6"}, compare="bytes", expect=200,
         name="stream multiple ranges"),
    Case(PLAY, query=AUDIO, headers={"Range": "items=0-1"}, compare="bytes", expect=200, name="stream other range unit"),
    # If-Range that names neither the ETag (none) nor Last-Modified: the whole file.
    Case(PLAY, query=AUDIO, headers={"Range": "bytes=0-1", "If-Range": '"parity"'}, compare="bytes", expect=200,
         name="stream range with a stale If-Range"),
    Case(PLAY, method="HEAD", query=AUDIO, headers={"Range": "bytes=0-1"}, compare="bytes", expect=200,
         name="stream HEAD with a range"),
    # STREAMING_METHOD x-sendfile and x-accel-redirect: PHP sends only the adapter's headers (it exits before any
    # middleware), with no body, so every header but the frameworks' own must match.
    Case(PLAY, query=AUDIO, env={"STREAMING_METHOD": "x-sendfile"}, compare="exact",
         ignore_headers=RUST_FRAMEWORK_HEADERS, expect=200, name="stream with x-sendfile"),
    Case(PLAY, query=AUDIO, headers={"Range": "bytes=0-1"}, env={"STREAMING_METHOD": "x-sendfile"}, compare="exact",
         ignore_headers=RUST_FRAMEWORK_HEADERS, expect=200, name="stream with x-sendfile and a range"),
    Case("/play/{{song.file.back-in-black}}", query=AUDIO, env={"STREAMING_METHOD": "x-sendfile"}, compare="exact",
         ignore_headers=RUST_FRAMEWORK_HEADERS, expect=200, name="stream Ogg Vorbis with x-sendfile"),
    Case(PLAY, query=AUDIO, env={"STREAMING_METHOD": "x-accel-redirect"}, compare="exact",
         ignore_headers=RUST_FRAMEWORK_HEADERS, expect=200, name="stream with x-accel-redirect"),
    Case("/play/{{song.alice_private}}", query={"t": "{{audio.alice}}"}, auth=None,
         env={"STREAMING_METHOD": "x-accel-redirect"}, compare="exact", ignore_headers=RUST_FRAMEWORK_HEADERS,
         expect=200, name="stream an uploaded song with x-accel-redirect"),
    # A transcode under x-sendfile still streams the transcode itself.
    Case(FLAC, query=AUDIO, env={"STREAMING_METHOD": "x-sendfile"}, compare="probe", rows=TRANSCODES,
         check=aac(128, at_most=True), name="transcode FLAC with x-sendfile"),
    # SongPlayRequest: lossless must be a list of flac, alac, wav or aiff.
    Case(FLAC, query={**AUDIO, "lossless[]": "FLAC"}, headers={"Accept": "application/json"}, env=NO_DEBUG,
         expect=422, name="stream with an unknown lossless format"),
    Case(FLAC, query={**AUDIO, "lossless": "flac"}, headers={"Accept": "application/json"}, env=NO_DEBUG,
         expect=422, name="stream with lossless not a list"),
    Case(FLAC + "?lossless[]=FLAC&lossless[x][]=wav&lossless[]=&lossless[7]=flac&lossless[]=x&lossless[]=wav",
         query=AUDIO, headers={"Accept": "application/json"}, env=NO_DEBUG, expect=422,
         name="stream with lossless keys, nested lists and blanks"),
    Case(FLAC, query={**AUDIO, "lossless[]": "mp3"}, headers={"Referer": "http://parity.koel.test/#/queue"},
         env=NO_DEBUG, expect=302, name="stream with an unknown lossless format from a browser"),
    # Generated songs have no file: 404 (in Community, before that the access check passes; with Plus it fails).
    Case("/play/{{song.alice_private}}", query=AUDIO, env=NO_DEBUG, name="stream another user's private song"),
    Case("/play/{{song.alice_private}}", query={"t": "{{audio.alice}}"}, headers={"Accept": "application/json"},
         auth=None, env=NO_DEBUG, expect=404, name="stream a song whose file is missing as JSON"),
    Case("/play/not-a-song", query=AUDIO, env=NO_DEBUG, expect=404, name="stream a song ID that isn't a UUID"),
    Case("/play/not-a-song", query=AUDIO, headers={"Accept": "application/json"}, env=NO_DEBUG, expect=404,
         name="stream a song ID that isn't a UUID as JSON"),
    Case(PLAY, method="POST", query=AUDIO, env=NO_DEBUG, expect=405, name="stream other methods/POST"),
    Case(f"{PLAY}/0", query=AUDIO, compare="bytes", expect=200, name="stream with transcode 0 in the path"),
    Case(PLAY, query={"t": "{{audio.alice}}"}, auth=None, compare="bytes", name="stream as another user"),
    Case(PLAY, query={"t": "{{audio.carol}}"}, auth=None, env=NO_DEBUG, name="stream another organization's song"),
    Case(FLAC, query={**AUDIO, "lossless[]": "flac"}, compare="bytes", name="stream FLAC to a client that plays it"),
    Case("/play/{{song.file.back-in-black}}", query=AUDIO, compare="bytes", name="stream Ogg Vorbis"),
    Case(PLAY, auth=None, env=NO_DEBUG, expect=401, name="stream without a token"),
    Case(PLAY, query={"t": "1|wrong"}, auth=None, env=NO_DEBUG, expect=401, name="stream with a wrong token"),
    Case(PLAY, query={"t": "{{token.admin}}"}, compare="status", name="stream with an api token"),
    Case("/play/01a2366f-0000-7000-8000-000000000000", query=AUDIO, env=NO_DEBUG, name="stream an unknown song"),
    # An episode URL on loopback, which koel refuses to fetch or redirect to: PHP answers 500. Episodes on the
    # podcasts corpus's fixture host (#98) redirect or stream; see podcasts/play/*.
    Case("/play/{{episode.1}}", query=AUDIO, compare="status", name="stream an episode on an unsafe host",
         sql=["UPDATE songs SET path = 'http://127.0.0.1:8401/episode-1.mp3' WHERE id = '{{episode.1}}'"]),

    # ---------------------------------------------------------------- downloads
    Case("/download/songs", query={"songs[]": "{{song.file.full}}", **AUDIO}, compare="bytes",
         name="download one song"),
    Case("/download/songs", query={"songs[]": "{{song.file.full-vorbis-comments}}", **AUDIO}, compare="bytes",
         name="download FLAC"),
    Case("/download/songs", query={"songs[]": "{{song.file.full}}", **AUDIO}, headers={"Range": "bytes=0-1"},
         compare="bytes", name="download range"),
    Case("/download/songs", query={"songs[]": "{{song.file.full}}"}, auth=None, env=NO_DEBUG, expect=401,
         name="download without a token"),
    Case("/download/songs", query={"songs[]": "{{song.file.full}}", "t": "{{audio.carol}}"}, auth=None,
         env=NO_DEBUG, name="download another organization's song"),
    # Section #5's download route (#40). Laravel's `download()` is Symfony's BinaryFileResponse as an attachment,
    # whose 416 keeps the file's length in Content-Length (koel's StreamedFileResponse, for /play, sends 0).
    *[Case(DOWNLOAD, query={"songs[]": "{{song.file.full}}", **AUDIO}, headers=headers, compare="bytes",
           name=f"download {name}")
      for name, headers in [
          ("range past the end", {"Range": "bytes=99999999-99999999"}),
          ("open-ended range", {"Range": "bytes=100-"}),
          ("suffix range", {"Range": "bytes=-100"}),
          ("several ranges", {"Range": "bytes=0-1,5-6"}),
      ]],
    Case(DOWNLOAD, method="HEAD", query={"songs[]": "{{song.file.full}}", **AUDIO}, compare="bytes",
         name="download HEAD"),
    Case(DOWNLOAD, query={"songs[]": "{{song.file.back-in-black}}", **AUDIO}, compare="bytes",
         name="download Ogg Vorbis"),
    Case(DOWNLOAD, query={"songs[]": "{{song.file.full}}", "api_token": "{{token.admin}}"}, compare="bytes",
         name="download with an api token"),
    Case(DOWNLOAD, query={"songs[]": "{{song.file.full}}"}, headers={"Authorization": "Bearer {{audio.admin}}"},
         auth=None, compare="bytes", name="download with a bearer token"),
    Case(DOWNLOAD, query={"songs[]": "{{song.file.full}}", "t": "{{audio.alice}}"}, auth=None, compare="bytes",
         name="download as alice"),
    # A non-ASCII file name: an ASCII fallback plus filename*.
    Case(DOWNLOAD, query={"songs[]": "{{song.file.full}}", **AUDIO}, compare="bytes",
         sql=[f"UPDATE songs SET path = '{NON_ASCII}' WHERE id = '{{{{song.file.full}}}}'"],
         name="download a file with a non-ASCII name"),
    # A missing file is BinaryFileResponse's FileException.
    Case(DOWNLOAD, query={"songs[]": "{{song.file.full}}", **AUDIO}, env=NO_DEBUG, compare="status",
         sql=["UPDATE songs SET path = '/nonexistent/song.mp3' WHERE id = '{{song.file.full}}'"],
         name="download a missing file"),
    # Another user's private song: everyone may download it in Community, only its owner with Plus.
    Case(DOWNLOAD, query={"songs[]": "{{song.alice_private}}", **AUDIO}, env=NO_DEBUG, compare="status",
         sql=[f"UPDATE songs SET path = '{LEGACY / 'tests' / 'songs' / 'full.mp3'}' "
              "WHERE id = '{{song.alice_private}}'"],
         name="download another user's private song"),
    Case(DOWNLOAD, query={"songs[]": "01a2366f-0000-7000-8000-000000000000", **AUDIO}, env=NO_DEBUG,
         name="download an unknown song"),
    Case(DOWNLOAD, query={"songs[]": "01a2366f-0000-7000-8000-000000000000", **AUDIO}, env=NO_DEBUG,
         headers={"Accept": "text/html"}, name="download an unknown song as a browser"),
    # DownloadSongRequest: `songs` is required|array|size:1, in Laravel's order (a browser is sent back).
    *[Case(DOWNLOAD, query={**query, **AUDIO}, headers=headers, env=NO_DEBUG, name=f"download/validation/{name}")
      for name, query, headers in [
          ("missing", {}, {"Accept": "application/json"}),
          ("missing, as a browser", {}, {"Referer": "http://parity.koel.test/#/songs"}),
          ("blank", {"songs": " "}, {"Accept": "application/json"}),
          ("a string of one character", {"songs": "x"}, {"Accept": "application/json"}),
          ("a string", {"songs": "{{song.file.full}}"}, {"Accept": "application/json"}),
          ("two songs", {"songs[]": ["{{song.file.full}}", "{{song.file.blank}}"]}, {"Accept": "application/json"}),
          ("an array replaced by a string", {"songs[]": "{{song.file.full}}", "songs": "y"},
           {"Accept": "application/json"}),
      ]],
    # PHP's answers to odd arrays: a blank item is findOrFail(null), an item under another key has no item 0, and
    # a list item is findMany, whose collection only an admin gets past the policy with (then a TypeError).
    *[Case(DOWNLOAD, query={**query, "t": f"{{{{audio.{user}}}}}"}, auth=None, env=NO_DEBUG,
           headers={"Accept": "application/json"}, name=f"download/odd/{name}")
      for name, query, user in [
          ("blank item", {"songs[]": ""}, "admin"),
          ("item under another key", {"songs[x]": "{{song.file.full}}"}, "admin"),
          ("item 0 by its key", {"songs[0]": "{{song.file.full}}"}, "admin"),
          ("list item", {"songs[0][]": "{{song.file.full}}"}, "admin"),
          ("list item as alice", {"songs[0][]": "{{song.file.full}}"}, "alice"),
          ("list item of an unknown song", {"songs[0][]": ["{{song.file.full}}", "unknown"]}, "admin"),
          ("list item with a blank", {"songs[0][]": ""}, "admin"),
          ("list of two songs", {"songs[0][]": ["{{song.file.full}}", "{{song.file.blank}}"]}, "admin"),
          ("nested list item", {"songs[0][0][]": "{{song.file.full}}"}, "admin"),
          ("nested list items", {"songs[0][0][]": ["{{song.file.full}}", "{{song.file.blank}}"]}, "admin"),
      ]],
    Case(DOWNLOAD, query={"songs[]": "{{song.file.full}}", **AUDIO}, env={**NO_DEBUG, "ALLOW_DOWNLOAD": "false"},
         name="download with downloads off"),
    *[Case(DOWNLOAD, method=method, query={"songs[]": "{{song.file.full}}", **AUDIO}, env=NO_DEBUG,
           name=f"download/other methods/{method}") for method in ("POST", "PUT", "DELETE")],
    # Cloud songs redirect to their presigned URL (Plus); SFTP songs send a copy under the original file name.
    Case(DOWNLOAD, query={"songs[]": "{{song.file.full}}", **AUDIO}, plus=True, sql=ON_S3, env=S3_ENV,
         location="path", expect=302, scrub=[r"\?X-Amz-[^'\"<\s]*&amp;[^'\"<\s]*"], check=same_query_names,
         name="download/redirect to S3"),
    Case(DOWNLOAD, query={"songs[]": "{{song.file.full}}", **AUDIO}, plus=False, sql=ON_S3,
         env={**S3_ENV, **NO_DEBUG}, name="download/S3 song in Community"),
    *[Case(DOWNLOAD, query={"songs[]": "{{song.file.full}}", **AUDIO}, plus=plus, compare="bytes" if plus else "json",
           env={**SFTP_ENV, **NO_DEBUG},
           # Each download is a fresh copy, whose Last-Modified is the second it was made.
           compare_headers=[h for h in BYTE_HEADERS if h != "last-modified"] if plus else None,
           sql=[f"UPDATE songs SET storage = 'sftp', path = 'sftp://{key}' WHERE id = '{{{{song.file.full}}}}'"],
           name=f"download/SFTP song {name}")
      for name, key, plus in [
          ("named after the original file", SFTP_PLAIN, True),
          ("with a non-ASCII name", SFTP_NON_ASCII, True),
          ("in Community", SFTP_PLAIN, False),
      ]],

    # ---------------------------------------------------------------- transcodes (ffprobe)
    Case(FLAC, query=AUDIO, compare="probe", rows=TRANSCODES, check=aac(128, at_most=True), name="transcode FLAC"),
    Case(FLAC, query=AUDIO, compare="probe", rows=TRANSCODES, check=aac(128), sql=ON_HIRES,
         name="transcode hi-res FLAC"),
    Case(FLAC, query=AUDIO, compare="probe", rows=TRANSCODES, check=aac(256), sql=ON_HIRES,
         env={"TRANSCODE_BIT_RATE": "256"}, name="transcode hi-res FLAC at 256k"),
    Case(FLAC, query={**AUDIO, "lossless[]": "flac"}, compare="bytes", sql=ON_HIRES,
         name="stream hi-res FLAC to a client that plays it"),
    Case(f"{PLAY}/1", query=AUDIO, compare="probe", rows=TRANSCODES, check=aac(128, at_most=True),
         name="transcode to 128k"),
    Case(f"{PLAY}/1/320", query=AUDIO, compare="probe", rows=TRANSCODES, check=aac(128, at_most=True),
         name="transcode ignores the bit rate in the path"),
    Case(f"{FLAC}/1", query={"t": "{{audio.alice}}"}, auth=None, compare="probe", rows=TRANSCODES, check=aac(64),
         sql=ON_HIRES,
         steps=[Case("/api/me/preferences", method="PATCH", auth="alice", expect=204,
                     json={"key": "transcode_quality", "value": 64})],
         name="transcode at the user's quality"),
    Case(f"{PLAY}/1", query=AUDIO, headers={"Range": "bytes=0-1"}, compare="status", write=True, check=partial(0, 1),
         name="transcode range"),

    # ---------------------------------------------------------------- signed URLs, across backends
    Case("{{url}}", auth=None, compare="bytes", steps=issued_by_other(SONG_PLAY_URL),
         name="cross/play URL issued by the other backend"),
    Case("{{url}}", auth=None, compare="bytes", headers={"Range": "bytes=0-1"}, steps=issued_by_other(SONG_PLAY_URL),
         name="cross/play URL with a range"),
    Case("{{url}}&time=5", auth=None, compare="bytes", steps=issued_by_other(SONG_PLAY_URL),
         name="cross/play URL with a start time, which the signature ignores"),
    Case("{{url}}", auth=None, compare="probe", rows=TRANSCODES, check=aac(128, at_most=True), write=True,
         steps=issued_by_other("/api/songs/{{song.file.full}}/play-url?transcode=1"),
         name="cross/transcoding play URL"),
    Case("{{url}}", auth=None, compare="bytes",
         steps=issued_by_other("/api/songs/{{song.file.full-vorbis-comments}}/play-url?lossless[]=flac"),
         name="cross/lossless play URL"),
    Case("{{url}}", auth=None, compare="bytes", steps=issued_by_other("/api/songs/{{song.file.full}}/download-url"),
         name="cross/download URL issued by the other backend"),
    Case("{{url}}", auth=None, env=NO_DEBUG, expect=401,
         steps=issued_by_other(SONG_PLAY_URL, tampered(play_url)), name="cross/tampered play URL"),
    Case("{{url}}", auth=None, env=NO_DEBUG, expect=401,
         steps=issued_by_other(SONG_PLAY_URL, lambda res: play_url(res).replace("/play/", "/play/0", 1)),
         name="cross/play URL signed for another song"),
    Case("{{url}}", auth=None, env=NO_DEBUG, expect=401, steps=issued_by_other(SONG_PLAY_URL, expired(play_url)),
         name="cross/expired play URL"),
    Case("{{url}}", auth=None, compare="bytes", expect=200,
         steps=issued_by_other(SONG_PLAY_URL, lambda res: resign(play_url(res), expires=int(time.time()) + 600)),
         name="control/play URL re-signed by the harness"),
    Case("{{url}}", auth=None, env=NO_DEBUG, expect=401,
         steps=issued_by_other("/api/songs/{{song.file.full}}/download-url", expired(play_url)),
         name="cross/expired download URL"),

    # ---------------------------------------------------------------- the play-url and download-url routes (#37)
    *[Case(f"/api/songs/{song_id(song)}/play-url", query=query, auth=auth, env=NO_DEBUG,
           ignore_headers=RUST_FRAMEWORK_HEADERS, scrub=SIGNED, name=f"play-url/{name}")
      for name, song, query, auth in [
          ("plain", "file.full", {}, "admin"),
          ("transcode", "file.full", {"transcode": "1"}, "admin"),
          ("transcode off", "file.full", {"transcode": "0"}, "admin"),
          ("lossless", "file.full-vorbis-comments", {"lossless[]": ["flac", "alac"]}, "admin"),
          ("lossless with keys", "file.full", {"lossless[3]": "wav", "lossless[1]": "aiff", "lossless[]": "flac"},
           "admin"),
          ("lossless padded", "file.full", {"lossless[]": " flac "}, "admin"),
          ("lossless after a string", "file.full", {"lossless": "wav", "lossless[]": "flac"}, "admin"),
          ("transcode wins over lossless", "file.full", {"transcode": "1", "lossless[]": "flac"}, "admin"),
          ("as alice", "file.full", {}, "alice"),
          ("as a guest role", "file.full", {}, "gina"),
          ("another user's private song", "alice_private", {}, "admin"),
          ("another organization's song", "carol", {}, "admin"),
          ("unknown song", "unknown", {}, "admin"),
          ("unauthenticated", "file.full", {}, None),
          ("transcode true", "file.full", {"transcode": "true"}, "admin"),
          ("transcode blank", "file.full", {"transcode": ""}, "admin"),
          ("transcode array", "file.full", {"transcode[]": "1"}, "admin"),
          ("lossless string", "file.full", {"lossless": "flac"}, "admin"),
          ("lossless blank", "file.full", {"lossless[]": ""}, "admin"),
          ("lossless unknown formats", "file.full", {"lossless[]": ["mp3", "flac"], "lossless[x]": "FLAC"}, "admin"),
          ("lossless nested", "file.full", {"lossless[0][0]": "flac"}, "admin"),
          ("lossless replaced by a string", "file.full", {"lossless[]": "flac", "lossless": "wav"}, "admin"),
          ("every error", "file.full", {"transcode": "x", "lossless": "y"}, "admin"),
          ("unknown song before validation", "unknown", {"transcode": "x"}, "admin"),
      ]],
    Case("/api/songs/NOT-A-UUID/play-url", env=NO_DEBUG, name="play-url/not a UUID"),
    *[Case(f"/api/songs/{song_id(song)}/download-url", auth=auth, env=env, ignore_headers=RUST_FRAMEWORK_HEADERS,
           scrub=SIGNED, name=f"download-url/{name}")
      for name, song, auth, env in [
          ("plain", "file.full", "admin", NO_DEBUG),
          ("as alice", "file.full", "alice", NO_DEBUG),
          ("another user's private song", "alice_private", "admin", NO_DEBUG),
          ("another organization's song", "carol", "admin", NO_DEBUG),
          ("unknown song", "unknown", "admin", NO_DEBUG),
          ("unauthenticated", "file.full", None, NO_DEBUG),
          # PHP registers the route only when downloads are allowed.
          ("downloads off", "file.full", "admin", {**NO_DEBUG, "ALLOW_DOWNLOAD": "false"}),
      ]],
    Case("/api/songs/NOT-A-UUID/download-url", env=NO_DEBUG, name="download-url/not a UUID"),
    *[Case(f"/api/songs/{{{{song.file.full}}}}/{route}", method=method, env=NO_DEBUG,
           name=f"{route}/other methods/{method}")
      for route in ("play-url", "download-url") for method in ("POST", "PUT", "DELETE")],

    # ---------------------------------------------------------------- embeds and previews
    Case("/embeds/{{embed.song}}/stream/{{song.file.full}}/default", query={"signature": "{{embed.stream_signature}}"},
         auth=None, compare="bytes", name="embed stream"),
    Case("{{url}}", auth=None, compare="bytes", steps=issued_by_other(EMBED, embed_url, auth=None),
         name="cross/embed stream URL issued by the other backend"),
    Case("{{url}}", auth=None, compare="bytes", headers={"Range": "bytes=0-1"},
         steps=issued_by_other(EMBED, embed_url, auth=None), name="cross/embed stream with a range"),
    # Preview mode needs Plus: Community streams the whole song, Plus the 30-second preview the seed made.
    Case("{{url}}", auth=None, compare="bytes", plus=False, steps=issued_by_other(EMBED_PREVIEW, embed_url, auth=None),
         name="cross/embed preview stream in Community"),
    Case("{{url}}", auth=None, compare="bytes", plus=True, check=aac(64, max_seconds=30, at_most=True),
         steps=issued_by_other(EMBED_PREVIEW, embed_url, auth=None), name="cross/embed preview stream"),
    Case("{{url}}", auth=None, env=NO_DEBUG, expect=403, steps=issued_by_other(EMBED, tampered(embed_url), auth=None),
         name="cross/tampered embed stream URL"),
    Case("{{url}}", auth=None, env=NO_DEBUG, expect=403, steps=issued_by_other(EMBED, expired(embed_url), auth=None),
         name="cross/expired embed stream URL"),

    # ---------------------------------------------------------------- embed resolve, payload and stream (#44)
    # resolve: firstOrCreate of the user's embed (201 when new, 200 for the one the seed made), its embeddable as
    # each resource renders it for the user, and the embed policy's 403s.
    *[embed_resolve(name, body, auth=auth, expect=status) for name, body, auth, status in [
        ("song already embedded", {"embeddable_type": "playable", "embeddable_id": "{{song.file.full}}"}, "admin", 200),
        ("song", {"embeddable_type": "playable", "embeddable_id": "{{song.sigur}}"}, "admin", 201),
        ("album", {"embeddable_type": "album", "embeddable_id": "{{album.motor}}"}, "admin", 201),
        ("album already embedded", {"embeddable_type": "album", "embeddable_id": "{{album.sigur}}"}, "admin", 200),
        ("artist", {"embeddable_type": "artist", "embeddable_id": "{{artist.motor}}"}, "admin", 201),
        ("playlist", {"embeddable_type": "playlist", "embeddable_id": "{{playlist.regular}}"}, "admin", 200),
        ("smart playlist as its owner", {"embeddable_type": "playlist", "embeddable_id": "{{playlist.smart}}"},
         "admin", 200),
        ("collaborated playlist", {"embeddable_type": "playlist", "embeddable_id": "{{playlist.alice_shared}}"},
         "admin", None),
        ("favorites", {"embeddable_type": "favorites"}, "alice", 201),
        ("favorites already embedded", {"embeddable_type": "favorites", "embeddable_id": None}, "admin", 200),
        ("favorites ignore the id", {"embeddable_type": "favorites", "embeddable_id": "{{song.sigur}}"}, "alice", 201),
        ("own private song", {"embeddable_type": "playable", "embeddable_id": "{{song.bob_private}}"}, "bob", 201),
        ("public song of another user", {"embeddable_type": "playable", "embeddable_id": "{{song.bob_public}}"},
         "alice", None),
        # Community has no private songs or organization walls for access, so these answer 403 only with Plus.
        ("another user's private song", {"embeddable_type": "playable", "embeddable_id": "{{song.bob_private}}"},
         "alice", None),
        ("another user's playlist", {"embeddable_type": "playlist", "embeddable_id": "{{playlist.regular}}"},
         "alice", 403),
        ("another organization's song", {"embeddable_type": "playable", "embeddable_id": "{{song.sigur}}"},
         "carol", None),
        ("song as a guest", {"embeddable_type": "playable", "embeddable_id": "{{song.sigur}}"}, "gina", 403),
        ("favorites as a guest", {"embeddable_type": "favorites"}, "gina", 403),
        ("an episode", {"embeddable_type": "playable", "embeddable_id": "{{episode.1}}"}, "admin", None),
        ("unknown song", {"embeddable_type": "playable", "embeddable_id": "01a2366f-0000-7000-8000-000000000000"},
         "admin", 404),
        ("unknown album", {"embeddable_type": "album", "embeddable_id": "nope"}, "admin", 404),
        ("padded type", {"embeddable_type": " album ", "embeddable_id": "{{album.motor}}"}, "admin", 201),
        ("nothing", {}, "admin", 422),
        ("no id", {"embeddable_type": "playable"}, "admin", 422),
        ("blank id", {"embeddable_type": "playable", "embeddable_id": "  "}, "admin", 422),
        ("number id", {"embeddable_type": "playable", "embeddable_id": 5}, "admin", 422),
        ("array id", {"embeddable_type": "album", "embeddable_id": ["{{album.motor}}"]}, "admin", 422),
        ("empty array id", {"embeddable_type": "album", "embeddable_id": []}, "admin", 422),
        ("number id for favorites", {"embeddable_type": "favorites", "embeddable_id": 5}, "admin", 422),
        ("empty array id for favorites", {"embeddable_type": "favorites", "embeddable_id": []}, "admin", 422),
        ("unknown type", {"embeddable_type": "podcast", "embeddable_id": "x"}, "admin", 422),
        ("type in another case", {"embeddable_type": "Album", "embeddable_id": "{{album.motor}}"}, "admin", 422),
        ("array type", {"embeddable_type": ["favorites"]}, "admin", 422),
        ("number type", {"embeddable_type": 1, "embeddable_id": "x"}, "admin", 422),
    ]],
    embed_resolve("form body", None, form={"embeddable_type": "album", "embeddable_id": "{{album.motor}}"}),
    embed_resolve("guest", {"embeddable_type": "favorites"}, auth=None, expect=401),
    embed_resolve("disabled", {"embeddable_type": "favorites"}, env={"EMBED_ENABLED": "false", **NO_DEBUG},
                  expect=404),
    *[Case(EMBED_RESOLVE, method=method, env=NO_DEBUG, name=f"embeds/resolve/other methods/{method}")
      for method in ("GET", "PUT", "DELETE")],

    # payload: public, the embeddable and its songs as the owner may see them, each with a signed stream URL for
    # this embed and options (scrubbed: its expiry follows the clock), and in Plus the owner's theme.
    *[Case(f"/api/embeds/{{{{embed.{embed}}}}}/{{{{embed.{options}}}}}", auth=auth, scrub=SIGNED,
           name=f"embeds/payload/{name}")
      for name, embed, options, auth in [
          ("song", "song", "options", None),
          ("song as a signed-in user", "song", "options", "alice"),
          ("song with preview options", "song", "preview_options", None),
          ("album", "album", "options", None),
          ("artist", "artist", "options", None),
          ("playlist", "playlist", "options", None),
          ("smart playlist", "smart", "options", None),
          ("collaborated playlist", "shared_playlist", "options", None),
          ("favorites", "favorites", "options", None),
          ("own theme", "song", "theme_options", None),
          ("another user's theme", "song", "foreign_theme_options", None),
      ]],
    Case("/api/embeds/{{embed.song}}/garbage", auth=None, scrub=SIGNED, name="embeds/payload/options that don't open"),
    # alice may see bob's private song only in Community, so her embed of it is a 404 only with Plus.
    *[Case(f"/api/embeds/{embed}/{{{{embed.options}}}}", auth=None, env=NO_DEBUG, expect=status, headers=headers,
           scrub=SIGNED, name=f"embeds/payload/{name}")
      for name, embed, headers, status in [
          ("owner lost access", "{{embed.lost}}", {}, None),
          ("embeddable deleted", "{{embed.gone}}", {}, 404),
          ("owner lost access as a browser", "{{embed.lost}}", {"Accept": "text/html"}, None),
          ("unknown embed", "01kbpzzzzzzzzzzzzzzzzzzzzz", {}, 404),
          ("unknown embed as a browser", "01kbpzzzzzzzzzzzzzzzzzzzzz", {"Accept": "text/html"}, 404),
          ("embed id that isn't a ULID", "nope", {}, 404),
      ]],
    Case(EMBED, auth=None, env={"EMBED_ENABLED": "false", **NO_DEBUG}, expect=404, name="embeds/payload/disabled"),
    Case("/api/embeds/01kbpzzzzzzzzzzzzzzzzzzzzz/x", auth=None, env={"EMBED_ENABLED": "false", **NO_DEBUG},
         expect=404, name="embeds/payload/disabled with an unknown embed"),
    Case(EMBED, auth=None, sql=["DELETE FROM songs WHERE id = '{{song.file.full}}'"], env=NO_DEBUG, expect=404,
         name="embeds/payload/song deleted since"),
    *[Case(EMBED, method=method, auth=None, env=NO_DEBUG, name=f"embeds/payload/other methods/{method}")
      for method in ("POST", "PUT", "DELETE")],

    # stream: the bindings come before embeds.enabled and the signature, as PHP's middleware priority orders them.
    *[Case(f"/embeds/{embed}/stream/{song}/default", query=query, auth=None, env=env, expect=status,
           compare="bytes" if status == 200 else "json", name=f"embeds/stream/{name}")
      for name, embed, song, query, env, status in [
          ("unknown embed", "01kbpzzzzzzzzzzzzzzzzzzzzz", "{{song.file.full}}", {"signature": "x"}, NO_DEBUG, 404),
          ("unknown song", "{{embed.song}}", "01a2366f-0000-7000-8000-000000000000", {"signature": "x"}, NO_DEBUG,
           404),
          ("no signature", "{{embed.song}}", "{{song.file.full}}", {}, NO_DEBUG, 403),
          ("wrong signature", "{{embed.song}}", "{{song.file.full}}", {"signature": "0" * 64}, NO_DEBUG, 403),
          ("disabled", "{{embed.song}}", "{{song.file.full}}", {"signature": "{{embed.stream_signature}}"},
           {"EMBED_ENABLED": "false", **NO_DEBUG}, 404),
          ("disabled without a signature", "{{embed.song}}", "{{song.file.full}}", {},
           {"EMBED_ENABLED": "false", **NO_DEBUG}, 404),
      ]],
    Case("/embeds/{{embed.song}}/stream/{{song.file.full}}/default", query={"signature": "{{embed.stream_signature}}"},
         method="HEAD", auth=None, compare="bytes", name="embeds/stream/HEAD"),
    Case("/embeds/{{embed.song}}/stream/{{song.file.full}}/default", query={"signature": "{{embed.stream_signature}}"},
         method="POST", auth=None, env=NO_DEBUG, name="embeds/stream/other methods/POST"),
    # A song without a preview streams whole even in preview mode.
    Case("{{url}}", auth=None, compare="bytes", steps=issued_by_other(EMBED_PREVIEW, embed_url, auth=None),
         sql=["DELETE FROM transcodes WHERE song_id = '{{song.file.full}}' AND is_preview = TRUE"],
         name="cross/embed preview stream of a song without a preview"),

    # ---------------------------------------------------------------- waveforms (#42)
    # Plus only (#[RequiresPlus]: 404 in Community, after the song is bound). Exact: the body's bytes, ETag (PHP's
    # xxh128 of the body) and Cache-Control. A 304 sends the ETag each side issued itself.
    *[Case(WAVEFORM.format(song), compare="exact", ignore_headers=RUST_FRAMEWORK_HEADERS, sql=analysis(song),
           auth=auth, env=NO_DEBUG, name=f"waveform/{name}")
      for song, auth, name in [("{{song.file.full}}", "admin", "analyzed"),
                               ("{{song.bob_private}}", "alice", "another user's private song"),
                               ("{{song.bob_private}}", "bob", "own private song")]],
    *[Case(WAVEFORM.format("{{song.file.full}}"), compare="exact", ignore_headers=RUST_FRAMEWORK_HEADERS,
           sql=analysis("{{song.file.full}}"), plus=True, headers={"If-None-Match": etag}, expect=status,
           steps=[Case(WAVEFORM.format("{{song.file.full}}"), expect=200, save={"etag": lambda r: r.header("etag")})],
           name=f"waveform/{name}")
      for etag, status, name in [("{{etag}}", 304, "If-None-Match"), ("W/{{etag}}", 304, "weak If-None-Match"),
                                 ('"other", {{etag}}', 304, "If-None-Match list"), ("*", 304, "If-None-Match any"),
                                 ('"other"', 200, "other If-None-Match")]],
    Case(WAVEFORM.format("{{song.file.full}}"), method="HEAD", compare="exact", ignore_headers=RUST_FRAMEWORK_HEADERS,
         sql=analysis("{{song.file.full}}"), name="waveform/HEAD"),
    # Laravel empties a HEAD response's body before SetCacheHeaders hashes it, so it has no ETag and never 304s.
    Case(WAVEFORM.format("{{song.file.full}}"), method="HEAD", compare="exact", ignore_headers=RUST_FRAMEWORK_HEADERS,
         sql=analysis("{{song.file.full}}"), headers={"If-None-Match": "*"}, name="waveform/HEAD If-None-Match any"),
    Case(WAVEFORM.format("{{song.file.full}}"), compare="exact", ignore_headers=RUST_FRAMEWORK_HEADERS,
         env=NO_DEBUG, expect=404, name="waveform/unanalyzed"),
    Case(WAVEFORM.format("{{song.file.full}}"), compare="exact", ignore_headers=RUST_FRAMEWORK_HEADERS,
         headers={"Accept": "text/html"}, env=NO_DEBUG, expect=404, name="waveform/unanalyzed as a browser"),
    Case(WAVEFORM.format("01a2366f-0000-7000-8000-000000000000"), compare="exact",
         ignore_headers=RUST_FRAMEWORK_HEADERS, env=NO_DEBUG, expect=404, name="waveform/unknown song"),
    Case(WAVEFORM.format("01A2366F-0000-7000-8000-000000000000"), env=NO_DEBUG, expect=404,
         name="waveform/song id that isn't a lowercase UUID"),
    Case(WAVEFORM.format("{{song.file.full}}"), auth=None, env=NO_DEBUG, expect=401, name="waveform/guest"),
    Case(WAVEFORM.format("{{song.file.full}}"), method="POST", env=NO_DEBUG, expect=405,
         name="waveform/other methods/POST"),

    # ---------------------------------------------------------------- embed options (#43)
    # Community seals only the layout; Plus also the theme and preview. Defaults are left out of the payload.
    embed_options("everything", json={"theme": "cat", "layout": "compact", "preview": True}),
    embed_options("defaults", json={"theme": "classic", "layout": "full", "preview": False}),
    embed_options("theme only", json={"theme": "cat", "layout": "full"}),
    embed_options("non-ASCII theme", json={"theme": "ねこ \"q\";", "layout": "compact", "preview": 1}),
    embed_options("32 characters", json={"theme": "é" * 32, "layout": "full", "preview": "1"}),
    embed_options("padded", json={"theme": "  cat  ", "layout": "compact", "preview": "0"}),
    embed_options("form body", form={"theme": "cat", "layout": "compact", "preview": "1"}),
    embed_options("as a user", auth="alice", json={"theme": "cat", "layout": "compact", "preview": True}),
    embed_options("nothing", json={}, expect=422),
    embed_options("33 characters", json={"theme": "x" * 33, "layout": "full"}, expect=422),
    embed_options("number theme", json={"theme": 5, "layout": "full"}, expect=422),
    embed_options("array theme", json={"theme": ["cat"], "layout": "full"}, expect=422),
    embed_options("blank theme", json={"theme": " ", "layout": "full"}, expect=422),
    embed_options("unknown layout", json={"theme": "cat", "layout": "tiny"}, expect=422),
    embed_options("yes preview", json={"theme": "cat", "layout": "full", "preview": "yes"}, expect=422),
    embed_options("true text preview", json={"theme": "cat", "layout": "full", "preview": "true"}, expect=422),
    embed_options("2 preview", json={"theme": "cat", "layout": "full", "preview": 2}, expect=422),
    embed_options("null preview", json={"theme": "cat", "layout": "full", "preview": None}, expect=422),
    embed_options("empty form preview", form={"theme": "cat", "layout": "full", "preview": ""}, expect=422),
    embed_options("disabled", json={"theme": "cat", "layout": "full"}, env={"EMBED_ENABLED": "false", **NO_DEBUG}, expect=404),
    embed_options("disabled in a browser", json={"theme": "cat", "layout": "full"}, headers={"Accept": "text/html"},
                  env={"EMBED_ENABLED": "false", **NO_DEBUG}, expect=404),
    # The other methods stay in PHP: its 404 for a GET, its 405, and its CORS preflight.
    Case(EMBED_OPTIONS, auth=None, expect=404, env=NO_DEBUG, name="embed options/other methods/GET"),
    Case(EMBED_OPTIONS, method="PUT", auth=None, expect=405, env=NO_DEBUG, name="embed options/other methods/PUT"),
    Case(EMBED_OPTIONS, method="OPTIONS", auth=None, name="embed options/other methods/preflight",
         headers={"Origin": "http://example.com", "Access-Control-Request-Method": "POST"}),

    # ---------------------------------------------------------------- redirects
    # A song on S3 redirects to a presigned URL (versitygw's endpoint; nothing is fetched). Plus only: Community
    # refuses the storage.
    Case(PLAY, query=AUDIO, plus=True, sql=ON_S3, env=S3_ENV, location="path", expect=302,
         # the presigned query in the redirect page's HTML-escaped URLs (Location keeps it, for the check)
         scrub=[r"\?X-Amz-[^'\"<\s]*&amp;[^'\"<\s]*"], check=same_query_names, name="redirect to S3"),
    Case(PLAY, query=AUDIO, plus=False, sql=ON_S3, env={**S3_ENV, **NO_DEBUG}, name="S3 song in Community"),
]

# The error cases (run without debug mode) may answer with an HTML page.
for case in CASES:
    if case.env and case.env.get("APP_DEBUG") == "false":
        case.scrub = case.scrub + BOOST
