#!/usr/bin/env python3
"""Performance comparison: the same requests against the legacy PHP app and the Rust front door.

For every case and target it sends a few warm-up requests, then measures the latency of sequential requests
(p50, p95, p99) and the throughput of concurrent clients for a fixed time (requests and megabytes per second).
Both targets read the shared `koel` database, so they serve the same library; seed a large one first with
scripts/cc-library/seed.py. A case is timed on a target only when it answers with the status the first target
(legacy) gave: until a route moves to Rust or the proxy (#65) passes it through, Rust shows "not served".

    verify/bench.py                          legacy (8100) and the rust dev service (8200, a debug build)
    verify/bench.py --rust-release           also build and start a release build of the Rust app on 8201
    verify/bench.py --area search,subsonic   only those areas; --only 'library/albums*' selects case names
    verify/bench.py --target name=URL        replace the targets (repeatable; the first is the baseline)
    verify/bench.py --duration 10 --concurrency 8 --requests 50

It mints its own credentials in the legacy app (an API token and audio token named koel-bench for the first
admin, and a Subsonic API key) and writes verify/.state/bench/report.json and report.md.
"""

from __future__ import annotations

import argparse
import dataclasses
import fnmatch
import http.client
import json
import os
import statistics
import subprocess
import sys
import threading
import time
import urllib.parse
from pathlib import Path

ROOT = Path(__file__).resolve().parent
REPO = ROOT.parent
LEGACY = Path(os.environ.get("KOEL_LEGACY_DIR", REPO.parent / "koel-legacy"))
OUT = ROOT / ".state" / "bench"

TOKEN = "koel-bench-token-" + "0" * 24
AUDIO = "koel-bench-audio-" + "0" * 24
SUBSONIC_KEY = "koel-bench-subsonic"

# Runs in the legacy app: creates the bench credentials and picks the records the cases request.
SETUP_PHP = r"""
use App\Models\{Album, Artist, Genre, Song, User};
use App\Services\Subsonic\AuthenticationService;
$admin = User::query()->whereHas('roles', fn ($q) => $q->where('name', 'admin'))->orderBy('id')->firstOrFail();
$admin->tokens()->where('name', 'koel-bench')->delete();
$ids = [];
foreach (['token' => [['*'], '%s'], 'audio' => [['audio'], '%s']] as $kind => [$abilities, $plain]) {
    $row = $admin->tokens()->create(['name' => 'koel-bench', 'token' => hash('sha256', $plain), 'abilities' => $abilities]);
    $ids[$kind] = "{$row->id}|$plain";
}
app(AuthenticationService::class)->assignApiKey($admin, '%s');
$album = Album::query()->where('name', '!=', Album::UNKNOWN_NAME)->withCount('songs')->orderByDesc('songs_count')->orderBy('id')->firstOrFail();
$song = $album->songs()->whereNull('podcast_id')->orderBy('length')->get()->values();
$song = $song[intdiv($song->count(), 2)];
echo json_encode([
    'token' => $ids['token'], 'audio' => $ids['audio'], 'email' => $admin->email,
    'album' => $album->id, 'artist' => $album->artist_id, 'artist_name' => $album->artist->name,
    'song' => $song->id, 'song_bytes' => filesize($song->path),
    'genre' => Genre::query()->orderBy('name')->value('public_id'),
    'songs' => Song::query()->whereNull('podcast_id')->count(),
    'albums' => Album::query()->count(), 'artists' => Artist::query()->count(),
]);
"""


@dataclasses.dataclass
class Case:
    area: str
    name: str
    path: str
    query: dict = dataclasses.field(default_factory=dict)
    headers: dict = dataclasses.field(default_factory=dict)
    auth: bool = True  # send the API token as a bearer token


def subsonic(name: str, endpoint: str, **params) -> Case:
    return Case("subsonic", name, f"/rest/{endpoint}.view",
                {"apiKey": SUBSONIC_KEY, "v": "1.16.1", "c": "koel-bench", "f": "json", **params}, auth=False)


def cases() -> list[Case]:
    play = "/play/{song}"
    return [
        Case("library", "library/initial data", "/api/data"),
        Case("library", "library/overview", "/api/overview"),
        Case("library", "library/songs by title", "/api/songs", {"sort": "title", "order": "asc", "page": 1}),
        Case("library", "library/songs page 5", "/api/songs", {"sort": "title", "order": "asc", "page": 5}),
        Case("library", "library/albums", "/api/albums", {"sort": "name", "order": "asc", "page": 1}),
        Case("library", "library/artists", "/api/artists", {"sort": "name", "order": "asc", "page": 1}),
        Case("library", "library/album", "/api/albums/{album}"),
        Case("library", "library/album songs", "/api/albums/{album}/songs"),
        Case("library", "library/artist albums", "/api/artists/{artist}/albums"),
        Case("library", "library/genres", "/api/genres"),
        Case("library", "library/genre songs", "/api/genres/{genre}/songs", {"sort": "title", "order": "asc", "page": 1}),
        Case("library", "library/song", "/api/songs/{song}"),
        Case("search", "search/excerpt artist name", "/api/search", {"q": "{artist_name}"}),
        Case("search", "search/excerpt common word", "/api/search", {"q": "love"}),
        Case("search", "search/songs", "/api/search/songs", {"q": "night"}),
        Case("streaming", "streaming/whole file", play, {"t": "{audio}"}, auth=False),
        Case("streaming", "streaming/first 256 KiB", play, {"t": "{audio}"}, {"Range": "bytes=0-262143"}, auth=False),
        Case("streaming", "streaming/seek mid file", play, {"t": "{audio}"}, {"Range": "bytes={mid}-{mid_end}"},
             auth=False),
        subsonic("subsonic/ping", "ping"),
        subsonic("subsonic/getArtists", "getArtists"),
        subsonic("subsonic/getAlbumList2", "getAlbumList2", type="alphabeticalByName", size=50),
        subsonic("subsonic/getAlbum", "getAlbum", id="{album}"),
        subsonic("subsonic/search3", "search3", query="{artist_name}"),
        subsonic("subsonic/stream", "stream", id="{song}"),
    ]


def fill(value: str, ctx: dict) -> str:
    for key, val in ctx.items():
        value = value.replace("{" + key + "}", str(val))
    return value


class Client:
    """One keep-alive connection; http.client reopens it when the server closes it."""

    def __init__(self, base: str):
        url = urllib.parse.urlsplit(base)
        self.conn = http.client.HTTPConnection(url.hostname, url.port or 80, timeout=60)

    def get(self, target: str, headers: dict, keep: bool = False) -> tuple:
        for attempt in (0, 1):
            try:
                self.conn.request("GET", target, headers=headers)
                resp = self.conn.getresponse()
                if keep:
                    return resp.status, resp.read(), resp.headers
                size = 0
                while chunk := resp.read(1 << 16):
                    size += len(chunk)
                return resp.status, size
            except (http.client.HTTPException, ConnectionError):
                self.conn.close()
                if attempt:
                    raise
        raise AssertionError


def request_of(case: Case, ctx: dict) -> tuple[str, dict]:
    query = {k: fill(str(v), ctx) for k, v in case.query.items()}
    target = fill(case.path, ctx) + ("?" + urllib.parse.urlencode(query) if query else "")
    headers = {"Accept": "application/json", **{k: fill(v, ctx) for k, v in case.headers.items()}}
    if case.auth:
        headers["Authorization"] = f"Bearer {ctx['token']}"
    return target, headers


def pct(values: list[float], p: float) -> float:
    values = sorted(values)
    return values[min(len(values) - 1, round(p / 100 * (len(values) - 1)))]


def measure(base: str, target: str, headers: dict, expect: int, args) -> dict:
    client = Client(base)
    for _ in range(args.warmup):
        client.get(target, headers)
    latencies = []
    for _ in range(args.requests):
        started = time.perf_counter()
        status, _ = client.get(target, headers)
        latencies.append((time.perf_counter() - started) * 1000)
        if status != expect:
            return {"error": f"status {status} during the latency run"}

    done, errors, nbytes, lock = [0], [0], [0], threading.Lock()
    deadline = time.perf_counter() + args.duration

    def worker() -> None:
        c = Client(base)
        while time.perf_counter() < deadline:
            try:
                status, size = c.get(target, headers)
                ok = status == expect
            except Exception:
                ok, size = False, 0
            with lock:
                done[0] += ok
                errors[0] += not ok
                nbytes[0] += size

    started = time.perf_counter()
    threads = [threading.Thread(target=worker) for _ in range(args.concurrency)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    elapsed = time.perf_counter() - started
    return {
        "p50_ms": round(statistics.median(latencies), 1),
        "p95_ms": round(pct(latencies, 95), 1),
        "p99_ms": round(pct(latencies, 99), 1),
        "rps": round(done[0] / elapsed, 1),
        "mb_per_s": round(nbytes[0] / elapsed / 1e6, 2),
        "errors": errors[0],
    }


def wait_up(url: str, seconds: float) -> None:
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            if Client(url).get("/up", {})[0] == 200:
                return
        except OSError:
            pass
        time.sleep(0.5)
    sys.exit(f"{url}/up did not answer")


def start_rust_release() -> subprocess.Popen:
    print("Building the Rust app in release mode...", flush=True)
    subprocess.run(["cargo", "build", "--release", "-q"], cwd=REPO / "rust", check=True)
    # The legacy key, so Rust decrypts the Crypt columns (such as the Subsonic API key) PHP wrote.
    app_key = next(line.split("=", 1)[1].strip() for line in (LEGACY / ".env").read_text().splitlines()
                   if line.startswith("APP_KEY="))
    env = {**os.environ, "SERVER_HOST": "127.0.0.1", "SERVER_PORT": "8201", "KOEL_LEGACY_URL": "http://127.0.0.1:8100",
           "APP_KEY": app_key}
    log = open(OUT / "rust-release.log", "w")
    proc = subprocess.Popen([str(REPO / "rust/target/release/koel"), "serve"], cwd=REPO / "rust", env=env,
                            stdout=log, stderr=subprocess.STDOUT)
    wait_up("http://127.0.0.1:8201", 60)
    return proc


def render(report: dict) -> str:
    names = [t["name"] for t in report["targets"]]
    base_name, last = names[0], names[-1]
    lib = report["library"]
    lines = [
        f"# koel benchmark, {report['started']}",
        "",
        f"Library: {lib['songs']} songs, {lib['albums']} albums, {lib['artists']} artists. "
        f"{report['settings']['requests']} sequential requests for latency (p50, p95 in ms), then "
        f"{report['settings']['concurrency']} clients for {report['settings']['duration']} s for throughput "
        "(requests per second). Targets: " + ", ".join(f"{t['name']} ({t['url']})" for t in report["targets"]) + ". "
        f"\"Served by\" is who answered on {last}: Rust itself, or PHP behind Rust's proxy. "
        f"The last column divides {last}'s throughput and median by {base_name}'s (above 1x req/s and below 1x p50 "
        "is faster).",
        "",
    ]
    header = "| Case | Served by | " + " | ".join(f"{n} p50 | {n} p95 | {n} req/s" for n in names) + \
        f" | {last} vs {base_name} |"
    align = "| --- | --- | " + " | ".join("---: | ---: | ---:" for _ in names) + " | --- |"

    def served(row: dict) -> str:
        return row["targets"].get(last, {}).get("served_by", "not served")

    for title, keep in (("Served by Rust", "rust"), ("Passed through to PHP", "php"), ("Not served", "not served")):
        rows = [row for row in report["results"] if served(row) == keep]
        if not rows:
            continue
        lines += [f"## {title}", "", header, align]
        for row in rows:
            cells = []
            for name in names:
                r = row["targets"].get(name, {})
                if "p50_ms" in r:
                    errs = f" ({r['errors']} errors)" if r["errors"] else ""
                    cells.append(f"{r['p50_ms']} | {r['p95_ms']} | {r['rps']}{errs}")
                else:
                    cells.append(f" | | {r.get('error', '')}")
            base, other = row["targets"].get(base_name, {}), row["targets"].get(last, {})
            ratio = ""
            if base.get("rps") and other.get("rps"):
                ratio = f"{other['rps'] / base['rps']:.2f}x req/s, {other['p50_ms'] / base['p50_ms']:.2f}x p50"
            lines.append(f"| {row['case']} | {keep} | " + " | ".join(cells) + f" | {ratio} |")
        lines.append("")
    return "\n".join(lines)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--target", action="append", help="name=URL; the first is the baseline")
    parser.add_argument("--rust-release", action="store_true", help="also time a release build of Rust on 8201")
    parser.add_argument("--area", help="comma-separated areas: library, search, streaming, subsonic")
    parser.add_argument("--only", action="append", help="case name glob (repeatable)")
    parser.add_argument("--warmup", type=int, default=3)
    parser.add_argument("--requests", type=int, default=30, help="sequential requests for latency (default 30)")
    parser.add_argument("--duration", type=float, default=5, help="seconds of concurrent load per case (default 5)")
    parser.add_argument("--concurrency", type=int, default=4, help="concurrent clients (default 4)")
    args = parser.parse_args()

    targets = [t.split("=", 1) for t in args.target or ["legacy=http://127.0.0.1:8100", "rust=http://127.0.0.1:8200"]]
    selected = [c for c in cases()
                if (not args.area or c.area in args.area.split(","))
                and (not args.only or any(fnmatch.fnmatch(c.name, p) for p in args.only))]
    OUT.mkdir(parents=True, exist_ok=True)

    php = subprocess.run(["php", "artisan", "tinker", "--execute=" + SETUP_PHP % (TOKEN, AUDIO, SUBSONIC_KEY)],
                         cwd=LEGACY, text=True, capture_output=True)
    if php.returncode != 0:
        sys.exit(f"Setting up credentials in the legacy app failed:\n{php.stdout}{php.stderr}")
    ctx = json.loads(php.stdout.strip().splitlines()[-1])
    ctx.update(mid=ctx["song_bytes"] // 2, mid_end=ctx["song_bytes"] // 2 + 262143)
    print(f"Library: {ctx['songs']} songs, {ctx['albums']} albums, {ctx['artists']} artists; "
          f"streaming a {ctx['song_bytes'] / 1e6:.1f} MB file.", flush=True)

    rust = start_rust_release() if args.rust_release else None
    if rust:
        targets.append(["rust-release", "http://127.0.0.1:8201"])
    report = {
        "started": time.strftime("%Y-%m-%d %H:%M:%S %Z"),
        "settings": {k: getattr(args, k) for k in ("warmup", "requests", "duration", "concurrency")},
        "library": {k: ctx[k] for k in ("songs", "albums", "artists", "song_bytes")},
        "targets": [{"name": n, "url": u} for n, u in targets],
        "results": [],
    }
    try:
        for case in selected:
            target, headers = request_of(case, ctx)
            row = {"case": case.name, "area": case.area, "path": target.split("?")[0], "targets": {}}
            expect = None
            for name, url in targets:
                try:
                    status, body, response_headers = Client(url).get(target, headers, keep=True)
                except OSError as e:
                    row["targets"][name] = {"error": f"unreachable: {e}"}
                    continue
                if expect is None:
                    expect = status
                if status != expect or status >= 500:
                    row["targets"][name] = {"status": status, "error": f"not served (status {status}, "
                                            f"{targets[0][0]} gave {expect})" if name != targets[0][0]
                                            else f"status {status}"}
                elif (case.area == "subsonic" and body.startswith(b"{")
                      and b'"status":"ok"' not in body.replace(b" ", b"")):
                    row["targets"][name] = {"status": status, "error": f"Subsonic error: {body[:200]!r}"}
                else:
                    row["targets"][name] = {"status": status, "bytes": len(body),
                                            **measure(url, target, headers, expect, args)}
                r = row["targets"][name]
                # php -S stamps every response with X-Powered-By: PHP/..., and Rust's proxy passes PHP's headers
                # through unchanged, so a Rust target answering with it handed the request to PHP.
                r["served_by"] = "php" if response_headers.get("X-Powered-By", "").startswith("PHP") else "rust"
                summary = (f"p50 {r['p50_ms']} ms, {r['rps']} req/s" if "p50_ms" in r else r["error"])
                summary += f" [served by {r['served_by']}]"
                print(f"{case.name:32} {name:13} {summary}", flush=True)
            report["results"].append(row)
    finally:
        if rust:
            rust.terminate()

    (OUT / "report.json").write_text(json.dumps(report, indent=1) + "\n")
    (OUT / "report.md").write_text(render(report))
    print(f"\nWrote {OUT / 'report.md'} and report.json")


if __name__ == "__main__":
    main()
