"""Fixture servers for the podcast and radio parity cases (#98), which both backends reach as a public host.

Both apps refuse to fetch from private addresses (PHP's App\\Services\\Network\\Network and Rust's
app::services::network), and the legacy worktree is frozen, so neither guard gets an exception. Instead the servers
listen on FIXTURE_IP, a public address added to this machine's loopback interface, which both guards accept as they
would any public host. The address only shadows that one host for this orb; nothing else here talks to it.

    FEEDS (port 8401)   tests/fixtures/podcast*.xml as they are, verify/fixtures/parity-podcast.xml with {{base}}
                        filled in (the seeded subscribed podcast, also as /parity.xml), and episode audio. A path under
                        /cors/ answers with Access-Control-Allow-Origin: *, the same path without it does not, and
                        /cors/redirect/<path> redirects to /cors/<path>. /lookup is a fake iTunes lookup API (both apps
                        read ITUNES_ENDPOINT in parity runs). Feeds send a fixed Last-Modified in the past.
    RADIO (port 8402)   an ICY server: GET with Icy-MetaData: 1 gets audio/mpeg with icy-metaint and metadata blocks
                        whose StreamTitle changes (STREAM_TITLES), then the stream ends. /plain never sends metadata,
                        /no-head refuses HEAD, /html is a web page and /missing a 404.
"""

from __future__ import annotations

import http.server
import json
import socket
import socketserver
import subprocess
import threading
import urllib.parse
from pathlib import Path

ROOT = Path(__file__).resolve().parent
REPO = ROOT.parent

FIXTURE_IP = "11.0.0.1"
FEEDS_PORT = 8401
RADIO_PORT = 8402
FEEDS = f"http://{FIXTURE_IP}:{FEEDS_PORT}"
RADIO = f"http://{FIXTURE_IP}:{RADIO_PORT}"

AUDIO = (ROOT / "fixtures" / "upload.mp3").read_bytes()
LAST_MODIFIED = "Mon, 01 Jan 2024 00:00:00 GMT"
# Apple Podcasts IDs the fake lookup knows: one with a feed, one Apple lists without a feed URL, and one that fails.
ITUNES = {"1000001": {"resultCount": 1, "results": [{"kind": "podcast", "feedUrl": f"{FEEDS}/apple.xml"}]},
          "1000002": {"resultCount": 1, "results": [{"kind": "podcast"}]}}
ITUNES_FAILING_ID = "1000500"

# The ICY stream: METAINT audio bytes, then a metadata block, repeated. An empty block and an empty StreamTitle
# change nothing, so the station's now-playing title ends as the last non-empty one.
METAINT = 4096
STREAM_TITLES = ["Parity Artist - First Song", None, "Parity Artist – Second Song (ünïcödé)", ""]


def feed(name: str) -> bytes | None:
    if name in ("parity.xml", "apple.xml", "parity-podcast.xml"):
        return (ROOT / "fixtures" / "parity-podcast.xml").read_text().replace("{{base}}", FEEDS).encode()
    if name == "other.xml":
        name = "podcast.xml"
    path = REPO / "tests" / "fixtures" / name
    if name.startswith("podcast") and name.endswith(".xml") and path.is_file():
        return path.read_bytes()
    return None


def icy_block(title: str | None) -> bytes:
    if title is None:
        return b"\x00"
    meta = f"StreamTitle='{title}';StreamUrl='';".encode()
    meta += b"\x00" * (-len(meta) % 16)
    return bytes([len(meta) // 16]) + meta


def stream_audio(n: int) -> bytes:
    return (AUDIO * (n // len(AUDIO) + 1))[:n]


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


class Base(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args) -> None:  # noqa: D102 - quiet
        pass

    def reply(self, status: int, body: bytes, headers: dict[str, str], head: bool = False) -> None:
        self.send_response(status)
        for k, v in {**headers, "Content-Length": str(len(body))}.items():
            self.send_header(k, v)
        self.end_headers()
        if not head:
            self.wfile.write(body)


class FeedHandler(Base):
    def handle_any(self, head: bool) -> None:
        url = urllib.parse.urlsplit(self.path)
        path = url.path
        if path == "/lookup":
            query = dict(urllib.parse.parse_qsl(url.query))
            if query.get("id") == ITUNES_FAILING_ID:
                return self.reply(500, b'{"errorMessage":"fixture failure"}', {"Content-Type": "application/json"},
                                  head)
            body = json.dumps(ITUNES.get(query.get("id", ""), {"resultCount": 0, "results": []})).encode()
            return self.reply(200, body, {"Content-Type": "text/javascript; charset=utf-8"}, head)
        cors = path.startswith("/cors/")
        headers = {"Access-Control-Allow-Origin": "*"} if cors else {}
        if cors:
            path = path[len("/cors"):]
        if path.startswith("/redirect/"):
            return self.reply(302, b"", {**headers, "Location": f"{FEEDS}/cors/{path[len('/redirect/'):]}"}, head)
        name = path.lstrip("/")
        body = feed(name)
        if body is not None:
            return self.reply(200, body, {**headers, "Content-Type": "application/rss+xml; charset=utf-8",
                                          "Last-Modified": LAST_MODIFIED}, head)
        if name.endswith(".mp3"):
            return self.reply(200, AUDIO, {**headers, "Content-Type": "audio/mpeg", "Last-Modified": LAST_MODIFIED},
                              head)
        if name == "not-a-feed.html":
            return self.reply(200, b"<!doctype html><title>Not a feed</title>", {"Content-Type": "text/html"}, head)
        self.reply(404, b"not found", {**headers, "Content-Type": "text/plain"}, head)

    def do_GET(self) -> None:  # noqa: N802
        self.handle_any(False)

    def do_HEAD(self) -> None:  # noqa: N802
        self.handle_any(True)

    def do_OPTIONS(self) -> None:  # noqa: N802
        # koel asks with OPTIONS whether an episode may be played straight from its host (PodcastService).
        path = urllib.parse.urlsplit(self.path).path
        headers = {"Access-Control-Allow-Origin": "*"} if path.startswith("/cors/") else {}
        if path.startswith("/cors/redirect/"):
            return self.reply(302, b"", {**headers, "Location": f"{FEEDS}/cors/{path[len('/cors/redirect/'):]}"})
        self.reply(200, b"", headers)


class RadioHandler(Base):
    def do_HEAD(self) -> None:  # noqa: N802
        path = urllib.parse.urlsplit(self.path).path
        if path == "/no-head":
            return self.reply(405, b"", {"Content-Type": "text/plain"}, True)
        self.respond(path, head=True)

    def do_GET(self) -> None:  # noqa: N802
        self.respond(urllib.parse.urlsplit(self.path).path, head=False)

    def respond(self, path: str, head: bool) -> None:
        if path == "/missing":
            return self.reply(404, b"not found", {"Content-Type": "text/plain"}, head)
        if path == "/html":
            return self.reply(200, b"<!doctype html><title>Radio</title>", {"Content-Type": "text/html"}, head)
        icy = self.headers.get("Icy-MetaData") == "1" and path != "/plain"
        if head or not icy:
            return self.reply(200, b"" if head else stream_audio(METAINT * len(STREAM_TITLES)),
                              {"Content-Type": "audio/mpeg", "icy-name": "Parity FM"}, head)
        body = b"".join(stream_audio(METAINT) + icy_block(t) for t in STREAM_TITLES)
        # Like Icecast: no Content-Length, the stream ends when the server closes the connection.
        self.send_response(200)
        self.send_header("Content-Type", "audio/mpeg")
        self.send_header("icy-name", "Parity FM")
        self.send_header("icy-metaint", str(METAINT))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)
        self.close_connection = True


def ensure_fixture_ip() -> None:
    """Adds FIXTURE_IP to the loopback interface unless it is there already (needs passwordless sudo)."""
    with socket.socket() as s:
        try:
            s.bind((FIXTURE_IP, 0))
            return
        except OSError:
            pass
    res = subprocess.run(["sudo", "-n", "ip", "addr", "add", f"{FIXTURE_IP}/32", "dev", "lo"], capture_output=True)
    if res.returncode != 0:
        raise RuntimeError(f"cannot add {FIXTURE_IP} to the loopback interface for the podcast and radio fixture "
                           f"servers: {res.stderr.decode(errors='replace').strip()}")


def start() -> None:
    """Starts both servers in background threads for the rest of the process."""
    ensure_fixture_ip()
    for port, handler in [(FEEDS_PORT, FeedHandler), (RADIO_PORT, RadioHandler)]:
        server = Server((FIXTURE_IP, port), handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()


if __name__ == "__main__":
    import signal

    start()
    print(f"feeds on {FEEDS}, radio on {RADIO}; Ctrl-C stops")
    signal.pause()
