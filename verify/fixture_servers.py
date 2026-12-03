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
    S3_ACL (port 8403)  a facade in front of the orb's versitygw (port 9000) for the presigned upload flow (#117):
                        Flysystem's move() reads the source object's ACL (GetObjectAcl) and copies with an
                        x-amz-acl header, and versitygw implements no object ACLs, so it refuses both. The facade
                        answers GetObjectAcl with owner-only grants (private), PutObjectAcl with 200, and CopyObject
                        by copying the object through versitygw itself; every other request is forwarded as it came,
                        Host header included, so signatures stay valid.
"""

from __future__ import annotations

import datetime
import hashlib
import hmac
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
S3_ACL_PORT = 8403
S3_PORT = 9000
FEEDS = f"http://{FIXTURE_IP}:{FEEDS_PORT}"
RADIO = f"http://{FIXTURE_IP}:{RADIO_PORT}"
S3_ACL = f"http://127.0.0.1:{S3_ACL_PORT}"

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


S3_ACL_XML = (b'<?xml version="1.0" encoding="UTF-8"?>\n'
              b'<AccessControlPolicy xmlns="http://s3.amazonaws.com/doc/2006-03-01/">'
              b'<Owner><ID>koel</ID><DisplayName>koel</DisplayName></Owner>'
              b'<AccessControlList><Grant>'
              b'<Grantee xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="CanonicalUser">'
              b'<ID>koel</ID><DisplayName>koel</DisplayName></Grantee>'
              b'<Permission>FULL_CONTROL</Permission></Grant></AccessControlList></AccessControlPolicy>')
# Hop-by-hop headers not forwarded either way, plus the 100-continue expectation (the handler has
# read the body). Content-Length is handled per direction: the request gets its own from the body it
# read, a response keeps the backend's for HEAD (Flysystem reads the object's size from it) and is
# rebuilt from the decoded body otherwise.
HOP_HEADERS = {"connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "te", "trailer",
               "transfer-encoding", "upgrade", "expect"}


def s3_request(method: str, path: str, body: bytes = b"") -> tuple[int, bytes, str | None]:
    """A SigV4 header-auth request of the facade's own to versitygw. Returns status, body and ETag."""
    host = f"127.0.0.1:{S3_PORT}"
    amz = datetime.datetime.now(datetime.UTC).strftime("%Y%m%dT%H%M%SZ")
    day = amz[:8]
    scope = f"{day}/us-east-1/s3/aws4_request"
    payload_hash = hashlib.sha256(body).hexdigest()
    signed = "host;x-amz-content-sha256;x-amz-date"
    canonical = (f"{method}\n{path}\n\nhost:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz}\n\n"
                 f"{signed}\n{payload_hash}")
    to_sign = f"AWS4-HMAC-SHA256\n{amz}\n{scope}\n{hashlib.sha256(canonical.encode()).hexdigest()}"
    key = hmac.new(b"AWS4koel-secret", day.encode(), hashlib.sha256).digest()
    for part in ["us-east-1", "s3", "aws4_request"]:
        key = hmac.new(key, part.encode(), hashlib.sha256).digest()
    signature = hmac.new(key, to_sign.encode(), hashlib.sha256).hexdigest()
    conn = http.client.HTTPConnection("127.0.0.1", S3_PORT, timeout=120)
    conn.request(method, path, body=body or None,
                 headers={"Host": host, "x-amz-date": amz, "x-amz-content-sha256": payload_hash,
                          "Authorization": f"AWS4-HMAC-SHA256 Credential=koel/{scope}, SignedHeaders={signed}, "
                                           f"Signature={signature}"})
    resp = conn.getresponse()
    data = resp.read()
    etag = resp.getheader("ETag")
    conn.close()
    return resp.status, data, etag


class S3AclHandler(Base):
    """The ACL facade (S3_ACL): the presigned upload flow's requests, against the versitygw service.

    Flysystem's move() asks for the source object's ACL and copies with an ACL header; versitygw
    implements no object ACLs and refuses both with NotImplemented. GetObjectAcl is answered with
    owner-only grants (Flysystem reads that as private, which every upload is), PutObjectAcl with an
    empty 200, and CopyObject by GETting the source and PUTting the destination through versitygw
    itself. Everything else, ACL headers included, is forwarded byte for byte, Host header too, so
    SigV4 signatures keep verifying.
    """

    def do_GET(self) -> None:  # noqa: N802
        self.handle_any()

    def do_HEAD(self) -> None:  # noqa: N802
        self.handle_any()

    def do_PUT(self) -> None:  # noqa: N802
        self.handle_any()

    def do_POST(self) -> None:  # noqa: N802
        self.handle_any()

    def do_DELETE(self) -> None:  # noqa: N802
        self.handle_any()

    def handle_any(self) -> None:
        parsed = urllib.parse.urlsplit(self.path)
        # An object path has a key after the bucket segment; the bucket's own ACL versitygw serves.
        # parse_qsl with blank values kept: Flysystem's SDK sends "?acl" with no "=".
        query = dict(urllib.parse.parse_qsl(parsed.query, keep_blank_values=True))
        if parsed.path.count("/") >= 2 and "acl" in query:
            body = b"" if self.command == "PUT" else S3_ACL_XML
            return self.reply(200, body, {"Content-Type": "application/xml"}, self.command == "HEAD")
        if self.command == "PUT" and self.headers.get("x-amz-copy-source"):
            return self.copy_object(parsed.path)
        self.forward()

    def copy_object(self, path: str) -> None:
        # PHP's SDK sends "/koel/key" with the key percent-encoded, Rust's "koel/key" unencoded.
        source = urllib.parse.unquote(self.headers["x-amz-copy-source"]).split("?", 1)[0]
        if not source.startswith("/"):
            source = f"/{source}"
        status, data, etag = s3_request("GET", source)
        if status != 200:
            return self.passthrough(status, data, {"Content-Type": "application/xml"})
        status, _, put_etag = s3_request("PUT", path, data)
        if status != 200:
            return self.passthrough(status, b"copy failed", {"Content-Type": "application/xml"})
        now = datetime.datetime.now(datetime.UTC).strftime("%Y-%m-%dT%H:%M:%S.000Z")
        body = ('<?xml version="1.0" encoding="UTF-8"?>\n'
                '<CopyObjectResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">'
                f"<LastModified>{now}</LastModified><ETag>{put_etag}</ETag></CopyObjectResult>\n").encode()
        self.reply(200, body, {"Content-Type": "application/xml", "ETag": put_etag or etag or ""})

    def passthrough(self, status: int, body: bytes, headers: dict[str, str]) -> None:
        self.send_response_only(status)
        for k, v in headers.items():
            self.send_header(k, v)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def forward(self) -> None:
        length = self.headers.get("Content-Length")
        body = self.rfile.read(int(length)) if length else None
        headers = {k: v for k, v in self.headers.items()
                   if k.lower() not in HOP_HEADERS and k.lower() != "content-length"}
        conn = http.client.HTTPConnection("127.0.0.1", S3_PORT, timeout=120)
        conn.request(self.command, self.path, body=body, headers=headers)
        resp = conn.getresponse()
        data = resp.read()
        self.send_response_only(resp.status)
        for k, v in resp.getheaders():
            if k.lower() in HOP_HEADERS or (k.lower() == "content-length" and self.command != "HEAD"):
                continue
            self.send_header(k, v)
        # http.client decoded a chunked body, so the length it read is the length the client gets.
        # A HEAD keeps the backend's own Content-Length: Flysystem reads the object's size from it.
        if self.command != "HEAD":
            self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        if self.command != "HEAD" and data:
            self.wfile.write(data)
        conn.close()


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
    s3_acl = Server(("127.0.0.1", S3_ACL_PORT), S3AclHandler)
    threading.Thread(target=s3_acl.serve_forever, daemon=True).start()


if __name__ == "__main__":
    import signal

    start()
    print(f"feeds on {FEEDS}, radio on {RADIO}, the S3 ACL facade on {S3_ACL}; Ctrl-C stops")
    signal.pause()
