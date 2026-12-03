#!/usr/bin/env python3
"""Side-by-side parity check: replay the same requests against two backends on the same data and diff them.

Each side is the legacy PHP app (`php`) or the Laravel Rust app (`rust`), started by this script on its own
ports, its own database (`koel_parity` on MariaDB or PostgreSQL, or a SQLite file) and its own PHP storage
directory, so the dev services and the dev database are never touched. Both sides read the same seeded
snapshot (verify/seed.php); write cases restore it before each side and also diff the tables they name.

    verify/parity.py --b php                 control run: PHP against PHP, must report zero differences
    verify/parity.py                         PHP against Rust (Rust proxies what it does not serve to PHP)
    verify/parity.py --corpus subsonic --only 'subsonic/getAlbum*'
    verify/parity.py --engine pgsql --plus   PostgreSQL, with a Plus license
    verify/parity.py --strict                every header and body byte must match (passthrough check)
    verify/parity.py --plant header:X-Parity=1   alter side B on purpose; the run must fail
    verify/parity.py --list | --coverage     list the cases, or the legacy routes no case requests

The corpus lives in verify/corpus/<area>.py; each module defines CASES, a list of Case objects. See AGENTS.md.
"""

from __future__ import annotations

import argparse
import base64
import dataclasses
import difflib
import fnmatch
import gzip
import hashlib
import html
import http.client
import importlib.util
import json
import os
import re
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.parse
import uuid
from pathlib import Path
from typing import Any, Callable

ROOT = Path(__file__).resolve().parent
REPO = ROOT.parent
LEGACY = Path(os.environ.get("KOEL_LEGACY_DIR", REPO.parent / "koel-legacy"))
RUST = REPO / "rust"
STATE = ROOT / ".state"
CORPUS = ROOT / "corpus"

HOST = "parity.koel.test"  # sent as Host to both sides and used as APP_URL, so generated URLs match
APP_URL = f"http://{HOST}"
PORTS = {"a": 8111, "b": 8112, "upstream": 8113}
DB_NAME = "koel_parity"

# Headers whose values change on every response. Set-Cookie keeps its name and attributes, not its value.
VOLATILE_HEADERS = {"date", "host", "x-request-id", "set-cookie", "connection", "keep-alive"}
# Headers compared in the default modes.
# Headers only the frameworks differ in, which --strict leaves out on routes Rust serves (their cases' ignore_headers):
# Rust sends Content-Length and CORS's Vary, PHP's dev server X-Powered-By, and PHP's web group its session and XSRF
# cookies, which Rust's web routes don't set (rust/src/routes/web.rs). A streamed body (Rust's radio proxy, #97) goes out
# chunked on Rust's HTTP/1.1 where PHP's dev server answers HTTP/1.0, close-delimited. Bodies stay byte-exact.
RUST_FRAMEWORK_HEADERS = ["content-length", "transfer-encoding", "vary", "x-powered-by", "set-cookie"]
CORE_HEADERS = ["content-type", "location", "content-disposition", "content-range", "accept-ranges",
                "content-encoding", "www-authenticate", "allow", "cache-control"]
BYTE_HEADERS = CORE_HEADERS + ["content-length", "etag", "last-modified"]
# Settings both sides get. The media browser is off by default and needs Plus too (MediaBrowser::used).
# The dev .env files broadcast to the `reverb` service; parity runs without it, on the log broadcaster. The legacy .env
# names the log mailer and rust/.env none (config/mail.php's default is smtp), so both get it; MAIL_ENV sends mail.
SHARED_ENV = {"MEDIA_BROWSER_ENABLED": "true", "BROADCAST_CONNECTION": "log", "MAIL_MAILER": "log"}
# Columns masked (only null vs set is compared) in row diffs unless a case says otherwise.
VOLATILE_COLUMNS = {"created_at", "updated_at", "last_used_at"}


# --------------------------------------------------------------------------------------------- corpus API

@dataclasses.dataclass
class Case:
    """One request sent to both sides.

    Strings in path, query, headers, json, form and files take {{name}} placeholders from the seed manifest
    (verify/seed.php), such as {{song.sigur}} or {{token.alice}}.

    compare:
      json   (default) status, CORE_HEADERS, and the body as JSON (or text when it isn't JSON)
      exact  status, every non-volatile header, and the raw body bytes
      bytes  status, BYTE_HEADERS, and the body's length and SHA-256 (audio, images, downloads)
      shape  status and the JSON structure: keys, nesting and array lengths, not values (random picks)
      status status code only
      probe  status, content-type, and ffprobe facts of the body (codec, sample rate, duration, bit rate)
    """

    path: str
    method: str = "GET"
    name: str = ""
    query: dict[str, Any] | Callable[[dict[str, Any]], dict[str, Any]] | None = None  # a function of the saved values, like json
    headers: dict[str, str] | Callable[[dict[str, Any]], dict[str, str]] | None = None  # a function of the saved values, like json
    json: Any = None
    form: dict[str, Any] | None = None
    files: dict[str, str] | None = None  # field -> path relative to the repository
    body: bytes | None = None
    auth: str | None = "admin"  # a seed user (admin, alice, bob, carol, gina) or None for a guest
    compare: str = "json"
    ignore: list[str] = dataclasses.field(default_factory=list)  # JSON paths: a.b, a.*.c, **.created_at
    unordered: list[str] = dataclasses.field(default_factory=list)  # JSON paths of arrays compared as sets; $ = root
    scrub: list[str] = dataclasses.field(default_factory=list)  # regexes blanked in bodies, headers and rows first
    compare_headers: list[str] | None = None  # replaces the mode's header list
    ignore_headers: list[str] = dataclasses.field(default_factory=list)
    location: str = "exact"  # or "path": compare only scheme, host and path of Location
    rows: dict[str, list[str]] | list[str] | None = None  # tables to diff after the request -> masked columns
    images: bool = False  # diff the image files after the request: the snapshot's names, new files' codec and size
    write: bool | None = None  # restore the snapshot before each side; defaults to method not GET/HEAD
    plus: bool | None = None  # run only with (True) or without (False) --plus
    env: dict[str, str] | None = None  # extra environment for both apps; they restart with it, after other cases
    sql: list[str] = dataclasses.field(default_factory=list)  # run on the restored database before each side (a write)
    known_diff: str = ""  # an approved difference: reported as KNOWN, not as a failure
    approved: Callable[["Response", "Response"], list[str]] | None = None  # with known_diff: what B must do instead
    check: Callable[["Response", "Response"], list[str]] | None = None  # extra problems to report
    follow: str | None = None  # JSON path of a cursor: each side then fetches the page it points to (compared)
    tags: list[str] = dataclasses.field(default_factory=list)
    # Multi-step cases. Each side first sends `steps` (Cases themselves) in order, sharing one cookie jar, then
    # the case's own request; only that last response is compared. A step's `save` maps a name to a dotted JSON
    # path or a function of its Response, and later steps and the case fill {{name}} with it; `json` and `headers`
    # may also be a function of those values. `expect` is the status a step must get, else the side reports the
    # step's response instead. `on="other"` sends a request to the other side's backend on the same database, so
    # side A's run issues on A and uses on B and side B's the reverse (cross-backend cases). `mail` makes a step
    # read the newest message to that address from Mailpit (needs the MAIL_ENV settings); its body is the text part.
    steps: list["Case"] = dataclasses.field(default_factory=list)
    save: dict[str, str | Callable[["Response"], Any]] = dataclasses.field(default_factory=dict)
    expect: int | None = None
    on: str = "self"
    mail: str | None = None

    @property
    def is_write(self) -> bool:
        if self.write is not None:
            return self.write
        return bool(self.sql) or any(s.mail or s.is_write for s in self.steps) \
            or self.method.upper() not in ("GET", "HEAD", "OPTIONS")


def subsonic(endpoint: str, params: dict[str, Any] | None = None, *, user: str | None = "admin",
             f: str | None = "json", via: str = "apikey", name: str = "", **kwargs: Any) -> Case:
    """A /rest/<endpoint>.view request. via: apikey, token (u+t+s), password (u+p), or none."""
    query: dict[str, Any] = {"v": "1.16.1", "c": "parity"}
    if f:
        query["f"] = f
    if f == "jsonp":
        query["callback"] = "parityCallback"
    if user and via == "apikey":
        query["apiKey"] = f"{{{{subsonic.{user}}}}}"
    elif user and via == "token":
        query.update(u=f"{{{{user.{user}.email}}}}", t=f"{{{{subsonic_token.{user}}}}}", s="paritysalt")
    elif user and via == "password":
        query.update(u=f"{{{{user.{user}.email}}}}", p=f"{{{{subsonic.{user}}}}}")
    query.update(params or {})
    # Rust reads and authenticates every Subsonic request (#14), so --strict leaves out the framework headers.
    kwargs.setdefault("ignore_headers", RUST_FRAMEWORK_HEADERS)
    return Case(path=f"/rest/{endpoint}.view", query=query, auth=None, name=name or f"{endpoint}/{f or 'xml'}",
                **kwargs)


def same_length(path: str) -> Callable[["Response", "Response"], list[str]]:
    """A check for random picks: the array at a dotted JSON path has the same length on both sides."""
    def check(a: Response, b: Response) -> list[str]:
        def length(res: Response) -> int | None:
            value = res.json()
            for key in path.split("."):
                value = value[int(key)] if isinstance(value, list) else (value or {}).get(key)
            return len(value) if isinstance(value, list) else None
        la, lb = length(a), length(b)
        return [] if la == lb and la is not None else [f"length of {path}: A {la}, B {lb}"]
    return check


# ------------------------------------------------------------------------------------------------ engines

class Engine:
    """The database both sides use, with snapshot, restore and row dumps."""

    def __init__(self, kind: str, state: Path):
        self.kind = kind
        self.state = state
        self.sqlite_file = state / "koel.sqlite"

    # environment for the legacy app and for the Rust app
    def php_env(self) -> dict[str, str]:
        if self.kind == "mariadb":
            return dict(DB_CONNECTION="mysql", DB_HOST="127.0.0.1", DB_PORT="3306", DB_DATABASE=DB_NAME,
                        DB_USERNAME="koel", DB_PASSWORD="koel")
        if self.kind == "pgsql":
            return dict(DB_CONNECTION="pgsql", DB_HOST="127.0.0.1", DB_PORT="5432", DB_DATABASE=DB_NAME,
                        DB_USERNAME="koel", DB_PASSWORD="koel")
        return dict(DB_CONNECTION="sqlite", DB_DATABASE=str(self.sqlite_file))

    def rust_env(self) -> dict[str, str]:
        # The Rust app reads the PHP app's DB_* keys (rust/src/config/database.rs). DATABASE_URL is set too,
        # because it replaces those keys and older orbs still have one in rust/.env.
        if self.kind == "mariadb":
            return {**self.php_env(), "DB_CONNECTION": "mariadb",
                    "DATABASE_URL": f"mariadb://koel:koel@127.0.0.1:3306/{DB_NAME}"}
        if self.kind == "pgsql":
            return {**self.php_env(), "DATABASE_URL": f"postgres://koel:koel@127.0.0.1:5432/{DB_NAME}"}
        return {**self.php_env(), "DATABASE_URL": f"sqlite://{self.sqlite_file}?mode=rwc"}

    def create(self) -> None:
        if self.kind == "mariadb":
            self._mariadb(f"DROP DATABASE IF EXISTS {DB_NAME}; CREATE DATABASE {DB_NAME} "
                          "CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci", db=None)
        elif self.kind == "pgsql":
            run(["dropdb", "--if-exists", "--force", *self._pg_conn(), DB_NAME], env=self._pg_env())
            run(["createdb", *self._pg_conn(), DB_NAME], env=self._pg_env())
        else:
            self.sqlite_file.unlink(missing_ok=True)
            self.sqlite_file.touch()

    def snapshot(self) -> None:
        if self.kind == "mariadb":
            with open(self.state / "db.sql", "wb") as out:
                run(["mariadb-dump", "-ukoel", "-pkoel", "-h127.0.0.1", "--skip-comments", "--single-transaction",
                     DB_NAME], stdout=out)
        elif self.kind == "pgsql":
            with open(self.state / "db.sql", "wb") as out:
                run(["pg_dump", *self._pg_conn(), "--clean", "--if-exists", "--no-owner", DB_NAME], stdout=out,
                    env=self._pg_env())
        else:
            shutil.copyfile(self.sqlite_file, self.state / "db.sqlite")

    def restore(self) -> None:
        if self.kind == "mariadb":
            with open(self.state / "db.sql", "rb") as src:
                run(["mariadb", "-ukoel", "-pkoel", "-h127.0.0.1", DB_NAME], stdin=src)
        elif self.kind == "pgsql":
            run(["psql", *self._pg_conn(), "-q", "-v", "ON_ERROR_STOP=1", "-f", str(self.state / "db.sql"),
                 DB_NAME], env=self._pg_env(), stdout=subprocess.DEVNULL)
        else:
            # The backup API copies pages under SQLite's locks, so open connections stay consistent.
            src = sqlite3.connect(self.state / "db.sqlite")
            dst = sqlite3.connect(self.sqlite_file)
            src.backup(dst)
            src.close()
            dst.close()

    def rows(self, table: str) -> list[dict[str, Any]]:
        if self.kind == "mariadb":
            # JSON_OBJECT renders a YEAR of 0 as 0000, which isn't JSON, so YEAR columns go as numbers.
            cols = self._mariadb("SELECT GROUP_CONCAT(CONCAT('''', column_name, ''',', IF(data_type = 'year', "
                                 "CONCAT('CAST(`', column_name, '` AS UNSIGNED)'), CONCAT('`', column_name, '`'))) "
                                 "ORDER BY ordinal_position) FROM information_schema.columns "
                                 f"WHERE table_schema = '{DB_NAME}' AND table_name = '{table}'").strip()
            if not cols or cols == "NULL":
                raise RuntimeError(f"no table {table}")
            out = self._mariadb(f"SELECT JSON_OBJECT({cols}) FROM `{table}`")
        elif self.kind == "pgsql":
            out = run(["psql", *self._pg_conn(), "-At", "-c", f'SELECT row_to_json(t) FROM "{table}" t', DB_NAME],
                      env=self._pg_env(), capture=True)
        else:
            con = sqlite3.connect(self.sqlite_file)
            con.row_factory = sqlite3.Row
            try:
                return [dict(r) for r in con.execute(f'SELECT * FROM "{table}"')]
            finally:
                con.close()
        return [json.loads(line) for line in out.splitlines() if line.strip()]

    def execute(self, sql: str) -> None:
        if self.kind == "mariadb":
            self._mariadb(sql)
        elif self.kind == "pgsql":
            run(["psql", *self._pg_conn(), "-q", "-c", sql, DB_NAME], env=self._pg_env())
        else:
            con = sqlite3.connect(self.sqlite_file)
            con.executescript(sql)
            con.commit()
            con.close()

    def _mariadb(self, sql: str, db: str | None = DB_NAME) -> str:
        return run(["mariadb", "-ukoel", "-pkoel", "-h127.0.0.1", "-N", "-B", "-r", *([db] if db else []),
                    "-e", sql], capture=True)

    @staticmethod
    def _pg_conn() -> list[str]:
        return ["-h", "127.0.0.1", "-U", "koel"]

    @staticmethod
    def _pg_env() -> dict[str, str]:
        return {**os.environ, "PGPASSWORD": "koel"}


def run(cmd: list[str], *, env: dict[str, str] | None = None, cwd: Path | None = None, capture: bool = False,
        stdin: Any = None, stdout: Any = None) -> str:
    res = subprocess.run(cmd, env=env, cwd=cwd, stdin=stdin,
                         stdout=subprocess.PIPE if capture else stdout, stderr=subprocess.PIPE)
    if res.returncode != 0:
        raise RuntimeError(f"{' '.join(cmd[:3])} failed ({res.returncode}): {res.stderr.decode(errors='replace')}"
                           + (res.stdout.decode(errors="replace") if capture and res.stdout else ""))
    return res.stdout.decode() if capture else ""


def koel_init(env: dict[str, str]) -> str:
    """Runs the legacy koel:init. Its storage:link points the worktree's public/storage at LARAVEL_STORAGE_PATH,
    which takes the dev legacy app and the images both apps share away from them, so the link is repaired after."""
    try:
        return run(["php", "artisan", "koel:init", "--no-interaction", "--no-assets", "--no-scheduler"], env=env,
                   cwd=LEGACY, capture=True)
    finally:
        run([str(REPO / ".agents" / "repair-legacy-storage")], env={**os.environ, "KOEL_LEGACY_DIR": str(LEGACY)})


# -------------------------------------------------------------------------------------------- environment

class Environment:
    """The seeded snapshot plus the app processes of both sides."""

    def __init__(self, args: argparse.Namespace):
        self.args = args
        self.mode = "plus" if args.plus else "community"
        self.state = STATE / f"{args.engine}-{self.mode}"
        self.state.mkdir(parents=True, exist_ok=True)
        self.storage = self.state / "storage"
        # Transcodes and previews (koel's artifacts_path), kept with the storage so restores reset them with the
        # transcodes table and neither side serves a file the other one transcoded.
        self.artifacts = self.storage / "artifacts"
        self.media = self.state / "media"  # a copy of tests/songs, so uploads never touch the legacy worktree
        self.engine = Engine(args.engine, self.state)
        self.procs: list[tuple[str, subprocess.Popen]] = []
        self.extra_env: dict[str, str] = {}  # a case's env, set by start()
        self.manifest: dict[str, Any] = {}
        self.app_key = read_env_value(LEGACY / ".env", "APP_KEY")

    def image_dir(self, public: Path) -> str:
        # Both sides keep images in the snapshot's PHP storage, given relative to each app's public directory as
        # PHP's public_path() joins it; Rust's is the repository's public directory, not rust/public.
        images = self.storage / "app" / "public" / "images"
        # Image URLs carry this text, so both sides get PHP's when it reaches the same directory from Rust's public
        # directory too (the legacy worktree and the repository are siblings).
        legacy = os.path.relpath(images, LEGACY / "public")
        if (public / legacy).resolve() == images.resolve():
            return legacy
        return os.path.relpath(images, public)

    def php_env(self) -> dict[str, str]:
        return {**os.environ, **self.engine.php_env(), **SHARED_ENV, "APP_URL": APP_URL, "APP_ENV": "local",
                "IMAGE_STORAGE_DRIVER": "local", "IMAGE_STORAGE_DIR": self.image_dir(LEGACY / "public"),
                "ARTIFACTS_PATH": str(self.artifacts), "LARAVEL_STORAGE_PATH": str(self.storage),
                "MEDIA_PATH": str(self.media), "PHP_CLI_SERVER_WORKERS": "4",
                "KOEL_LEGACY_DIR": str(LEGACY), **({"PARITY_PLUS": "1"} if self.args.plus else {}),
                **self.extra_env}

    def fingerprint(self) -> str:
        h = hashlib.sha256()
        h.update((ROOT / "seed.php").read_bytes())
        for migration in sorted((RUST / "database" / "migrations").glob("*.rs")):
            h.update(migration.name.encode() + migration.read_bytes())
        h.update(run(["git", "-C", str(LEGACY), "rev-parse", "HEAD"], capture=True).encode())
        h.update(f"{self.args.engine}-{self.mode}".encode())
        return h.hexdigest()

    def prepare(self) -> None:
        stamp = self.state / "fingerprint"
        fresh = self.args.reseed or not stamp.exists() or stamp.read_text() != self.fingerprint()
        if fresh:
            log(f"seeding {self.args.engine} ({self.mode}) ...")
            shutil.rmtree(self.storage, ignore_errors=True)
            for d in ["framework/cache/data", "framework/sessions", "framework/views", "logs", "app/public/images",
                      "search-indexes", "artifacts"]:
                (self.storage / d).mkdir(parents=True, exist_ok=True)
            shutil.rmtree(self.media, ignore_errors=True)
            shutil.copytree(LEGACY / "tests" / "songs", self.media)
            self.engine.create()
            env = self.php_env()
            out = koel_init(env)
            if "ERROR" in out:
                raise RuntimeError(out)
            run(["php", "artisan", "koel:scan", "--no-interaction"], env=env, cwd=LEGACY, capture=True)
            out = run(["php", str(ROOT / "seed.php")], env=env, cwd=LEGACY, capture=True)
            (self.state / "manifest.json").write_text(out.strip().splitlines()[-1])
            # The Rust app's own tables (rust/database/migrations), such as its database cache store's, as a
            # deployment adds them; the PHP side ignores them.
            run(["cargo", "run", "-q", "--", "migrate", "--force"], env={**os.environ, **self.engine.rust_env()}, cwd=RUST)
            self.engine.snapshot()
            shutil.rmtree(self.state / "storage.snapshot", ignore_errors=True)
            shutil.copytree(self.storage, self.state / "storage.snapshot", symlinks=True)
            shutil.rmtree(self.state / "media.snapshot", ignore_errors=True)
            shutil.copytree(self.media, self.state / "media.snapshot")
            stamp.write_text(self.fingerprint())
        manifest = json.loads((self.state / "manifest.json").read_text())
        for key, value in list(manifest.items()):
            if key.startswith("subsonic.") and value:
                manifest[f"subsonic_token.{key[9:]}"] = hashlib.md5(f"{value}paritysalt".encode()).hexdigest()
                manifest[f"subsonic_token_upper.{key[9:]}"] = manifest[f"subsonic_token.{key[9:]}"].upper()
                manifest[f"subsonic_hex.{key[9:]}"] = value.encode().hex()
        self.manifest = {k: v for k, v in manifest.items() if v is not None}
        self.restore()

    def restore(self) -> None:
        self.engine.restore()
        # The PHP storage holds the TNTSearch index, the license cache and rate limits, and the images
        # (covers, avatars) that deletes remove, and the media directory holds uploads; all must match the database.
        for live, snap in [(self.storage / "search-indexes", "storage.snapshot/search-indexes"),
                           (self.storage / "framework" / "cache", "storage.snapshot/framework/cache"),
                           (self.storage / "app" / "public" / "images", "storage.snapshot/app/public/images"),
                           (self.artifacts, "storage.snapshot/artifacts"),
                           (self.media, "media.snapshot")]:
            # Emptied in place, not replaced: a running Rust app keeps a handle on its disk's directory, and would
            # go on writing into a replaced one.
            live.mkdir(parents=True, exist_ok=True)
            for child in live.iterdir():
                if child.is_dir() and not child.is_symlink():
                    shutil.rmtree(child)
                else:
                    child.unlink()
            shutil.copytree(self.state / snap, live, dirs_exist_ok=True)

    def images(self) -> list[str]:
        """The image files: a file the snapshot has by its name, a new one (random names differ per side) by its
        thumbnail suffix, codec and size, as the encoders' bytes differ."""
        live, snap = self.storage / "app" / "public" / "images", self.state / "storage.snapshot/app/public/images"
        out = []
        for f in sorted(live.iterdir()):
            if (snap / f.name).exists():
                out.append(f.name)
                continue
            res = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
                                  "stream=codec_name,width,height", "-of", "json", str(f)], capture_output=True)
            stream = (json.loads(res.stdout or b"{}").get("streams") or [{}])[0]
            thumb = "_thumb" if f.stem.endswith("_thumb") else ""
            out.append(f"new{thumb}{f.suffix} {stream.get('codec_name')} {stream.get('width')}x{stream.get('height')}")
        return sorted(out)

    def start(self, extra_env: dict[str, str] | None = None) -> dict[str, int]:
        self.extra_env = extra_env or {}
        sides = {"a": self.args.a, "b": self.args.b}
        if "rust" in sides.values() and not self.args.no_build:
            log("building the Rust app ...")
            run(["cargo", "build", "-q"], cwd=RUST)
            self.args.no_build = True  # a restart for a case's env reuses the build
        ports: dict[str, int] = {}
        upstream = None
        for side, kind in sides.items():
            if kind == "php":
                self._start_php(side, PORTS[side])
                upstream = upstream or PORTS[side]
        if "rust" in sides.values() and upstream is None:
            self._start_php("upstream", PORTS["upstream"])
            upstream = PORTS["upstream"]
        for side, kind in sides.items():
            if kind == "rust":
                self._start_rust(side, PORTS[side], upstream)
            ports[side] = PORTS[side]
        for side, port in ports.items():
            wait_for_port(port, sides[side], self.state / f"{side}.log")
        return ports

    def _start_php(self, label: str, port: int) -> None:
        # variables_order=EGPCS fills $_ENV, where Laravel looks for LARAVEL_STORAGE_PATH. verify/php-router.php sets
        # the configuration that koel's .env cannot: the iTunes, Ticketmaster and IPinfo endpoints.
        hooked = {"ITUNES_ENDPOINT", "TICKETMASTER_ENDPOINT", "IPINFO_ENDPOINT", "LASTFM_ENDPOINT"}
        router = str(ROOT / "php-router.php") if hooked & self.extra_env.keys() else "server.php"
        cmd = ["php", "-d", "variables_order=EGPCS", "-S", f"127.0.0.1:{port}", "-t", "public", router]
        self._spawn(label, cmd, LEGACY, self.php_env())

    def _start_rust(self, label: str, port: int, upstream: int) -> None:
        env = {**os.environ, **self.engine.rust_env(), **SHARED_ENV, "APP_URL": APP_URL, "APP_KEY": self.app_key,
               "IMAGE_STORAGE_DRIVER": "local", "IMAGE_STORAGE_DIR": self.image_dir(REPO / "public"),
               "ARTIFACTS_PATH": str(self.artifacts), "SERVER_HOST": "127.0.0.1", "SERVER_PORT": str(port),
               # The front door proxies every route it does not serve to this PHP instance (#65).
               "KOEL_LEGACY_URL": f"http://127.0.0.1:{upstream}",
               # Rust checks the seeded Plus license against fake_license_api(), never the real one.
               "KOEL_LICENSE_API_URL": f"http://127.0.0.1:{FAKE_LICENSE_PORT}/v1/", **self.extra_env}
        self._spawn(label, [str(RUST / "target" / "debug" / "koel"), "serve"], RUST, env)

    def _spawn(self, label: str, cmd: list[str], cwd: Path, env: dict[str, str]) -> None:
        if port_open(PORTS[label]):
            raise RuntimeError(f"port {PORTS[label]} is busy; is another parity run still going?")
        logf = open(self.state / f"{label}.log", "wb")
        proc = subprocess.Popen(cmd, cwd=cwd, env=env, stdout=logf, stderr=subprocess.STDOUT,
                                start_new_session=True)
        self.procs.append((label, proc))

    def stop(self) -> None:
        for _, proc in self.procs:
            try:
                os.killpg(proc.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
        for _, proc in self.procs:
            try:
                proc.wait(5)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
        for label, _ in self.procs:
            deadline = time.time() + 10
            while port_open(PORTS[label]) and time.time() < deadline:
                time.sleep(0.1)
        self.procs = []


def read_env_value(path: Path, key: str) -> str:
    for line in path.read_text().splitlines():
        if line.startswith(f"{key}="):
            return line.split("=", 1)[1].strip().strip('"')
    raise RuntimeError(f"{key} missing from {path}")


def port_open(port: int) -> bool:
    with socket.socket() as s:
        return s.connect_ex(("127.0.0.1", port)) == 0


def wait_for_port(port: int, kind: str, logfile: Path, timeout: float = 60) -> None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if port_open(port):
            return
        time.sleep(0.2)
    raise RuntimeError(f"{kind} did not listen on {port} within {timeout}s; see {logfile}")


# ---------------------------------------------------------------------------------------------- requests

@dataclasses.dataclass
class Response:
    status: int
    headers: list[tuple[str, str]]
    body: bytes
    ms: float
    rows: dict[str, list[dict[str, Any]]] = dataclasses.field(default_factory=dict)
    images: list[str] = dataclasses.field(default_factory=list)
    # For checks: the seed manifest and the case's auth user, such as manifest[f"user.{auth}.public_id"].
    manifest: dict[str, Any] = dataclasses.field(default_factory=dict, repr=False)
    auth: str | None = None

    def header(self, name: str) -> str | None:
        values = [v for k, v in self.headers if k == name]
        return ", ".join(values) if values else None

    def decoded_body(self) -> bytes:
        if (self.header("content-encoding") or "").lower() == "gzip":
            try:
                return gzip.decompress(self.body)
            except OSError:
                return self.body
        return self.body

    def json(self) -> Any:
        try:
            return json.loads(self.decoded_body())
        except ValueError:
            return NOT_JSON


NOT_JSON = object()
PLACEHOLDER = re.compile(r"\{\{([\w.\-]+)\}\}")


def fill(value: Any, manifest: dict[str, Any]) -> Any:
    if isinstance(value, str):
        def sub(m: re.Match) -> str:
            if m.group(1) not in manifest:
                raise KeyError(f"no seed value {{{{{m.group(1)}}}}}")
            return str(manifest[m.group(1)])
        return PLACEHOLDER.sub(sub, value)
    if isinstance(value, dict):
        return {fill(k, manifest): fill(v, manifest) for k, v in value.items()}
    if isinstance(value, list):
        return [fill(v, manifest) for v in value]
    return value


def build_request(case: Case, manifest: dict[str, Any],
                  cookies: dict[str, str] | None = None) -> tuple[str, str, dict[str, str], bytes | None]:
    if callable(case.json):
        case = dataclasses.replace(case, json=case.json(manifest))
    if callable(case.query):
        case = dataclasses.replace(case, query=case.query(manifest))
    if callable(case.headers):
        case = dataclasses.replace(case, headers=case.headers(manifest))
    path = fill(case.path, manifest)
    if case.query:
        q = fill(case.query, manifest)
        pairs = [(k, x) for k, v in q.items() for x in (v if isinstance(v, list) else [v])]
        path += ("&" if "?" in path else "?") + urllib.parse.urlencode(pairs)
    headers = {"Host": HOST, "User-Agent": "koel-parity/1"}
    if path.startswith("/api/"):
        headers["Accept"] = "application/json"
    if case.auth:
        headers["Authorization"] = f"Bearer {fill('{{token.' + case.auth + '}}', manifest)}"
    body = None
    if case.json is not None:
        body = json.dumps(fill(case.json, manifest)).encode()
        headers["Content-Type"] = "application/json"
    elif case.files:
        body, ctype = multipart(fill(case.form or {}, manifest), fill(case.files, manifest))
        headers["Content-Type"] = ctype
    elif case.form is not None:
        body = urllib.parse.urlencode(fill(case.form, manifest), doseq=True).encode()
        headers["Content-Type"] = "application/x-www-form-urlencoded"
    elif case.body is not None:
        body = case.body
    if cookies:
        headers["Cookie"] = "; ".join(f"{k}={v}" for k, v in cookies.items())
    headers.update(fill(case.headers or {}, manifest))
    return case.method.upper(), path, headers, body


MAILPIT = "http://127.0.0.1:8025"
# Settings for cases whose steps read mail: both apps send through the orb's Mailpit (see AGENTS.md). Rust queues mail
# (on its database queue by default, which no worker reads here), so it sends inline like the legacy app's sync queue.
MAIL_ENV = {"MAIL_MAILER": "smtp", "MAIL_HOST": "127.0.0.1", "MAIL_PORT": "1025", "MAIL_FROM_ADDRESS": "koel@parity.test",
            "QUEUE_CONNECTION": "sync"}


def read_mail(to: str, since: float, timeout: float = 10) -> Response:
    """The newest Mailpit message to `to` created after `since`, as a Response whose body is its text part."""
    import urllib.request
    started = time.perf_counter()
    deadline = time.time() + timeout
    while time.time() < deadline:
        query = urllib.parse.urlencode({"query": f'to:"{to}"', "limit": 1})
        with urllib.request.urlopen(f"{MAILPIT}/api/v1/search?{query}", timeout=10) as r:
            found = json.load(r).get("messages") or []
        if found and _iso_time(found[0]["Created"]) >= since:
            with urllib.request.urlopen(f"{MAILPIT}/api/v1/message/{found[0]['ID']}", timeout=10) as r:
                msg = json.load(r)
            body = (msg.get("Text") or msg.get("HTML") or "").encode()
            return Response(200, [("subject", msg.get("Subject", ""))], body, (time.perf_counter() - started) * 1000)
        time.sleep(0.2)
    return Response(404, [], f"no mail to {to} in Mailpit".encode(), (time.perf_counter() - started) * 1000)


def _iso_time(value: str) -> float:
    from datetime import datetime
    return datetime.fromisoformat(value.replace("Z", "+00:00")).timestamp()


def extract(res: Response, how: str | Callable[[Response], Any]) -> Any:
    """A step's saved value: a function of its Response, or a dotted JSON path."""
    if callable(how):
        return how(res)
    value = res.json()
    for key in how.split("."):
        value = value[int(key)] if isinstance(value, list) else value[key]
    return value


FAKE_OIDC_PORT = 8114
# Settings for the OpenID Connect cases: both apps sign in against fake_oidc(), a local provider.
OIDC_ENV = {"SSO_OIDC_ISSUER": f"http://127.0.0.1:{FAKE_OIDC_PORT}", "SSO_OIDC_CLIENT_ID": "parity",
            "SSO_OIDC_CLIENT_SECRET": "parity-oidc-secret"}


def fake_oidc() -> None:
    """A local OpenID Connect provider in a background thread, for the SSO callback cases. The authorization
    code is the base64url JSON of the userinfo claims the provider returns for it, so each case picks the identity
    in its callback URL; the access token is the code again."""
    import http.server
    import threading

    base = f"http://127.0.0.1:{FAKE_OIDC_PORT}"

    class Handler(http.server.BaseHTTPRequestHandler):
        def _json(self, data: Any, status: int = 200) -> None:
            body = json.dumps(data).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self) -> None:  # noqa: N802
            if self.path == "/.well-known/openid-configuration":
                self._json({"issuer": base, "authorization_endpoint": f"{base}/authorize",
                            "token_endpoint": f"{base}/token", "userinfo_endpoint": f"{base}/userinfo"})
            elif self.path == "/userinfo":
                token = (self.headers.get("Authorization") or "").removeprefix("Bearer ")
                try:
                    self._json(json.loads(base64.urlsafe_b64decode(token + "=" * (-len(token) % 4))))
                except ValueError:
                    self._json({"error": "invalid_token"}, 401)
            else:
                self._json({"error": "not_found"}, 404)

        def do_POST(self) -> None:  # noqa: N802
            form = urllib.parse.parse_qs(self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode())
            if self.path == "/token" and form.get("code"):
                self._json({"access_token": form["code"][0], "token_type": "Bearer", "expires_in": 3600})
            else:
                self._json({"error": "invalid_grant"}, 400)

        def log_message(self, *args: Any) -> None:
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", FAKE_OIDC_PORT), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()


FAKE_LISTENBRAINZ_PORT = 8115
# Settings for the ListenBrainz cases (#128): both apps talk to fake_listenbrainz(), which accepts one token.
LISTENBRAINZ_ENV = {"LISTENBRAINZ_API_ENDPOINT": f"http://127.0.0.1:{FAKE_LISTENBRAINZ_PORT}"}
LISTENBRAINZ_GOOD_TOKEN = "parity-listenbrainz-token"


def fake_listenbrainz() -> None:
    """A local ListenBrainz API in a background thread: validate-token answers valid only for
    LISTENBRAINZ_GOOD_TOKEN, and submit-listens accepts every listen, as the real API answers them."""
    import http.server
    import threading

    class Handler(http.server.BaseHTTPRequestHandler):
        def _json(self, data: Any, status: int = 200) -> None:
            body = json.dumps(data).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self) -> None:  # noqa: N802
            if self.path == "/1/validate-token":
                valid = self.headers.get("Authorization") == f"Token {LISTENBRAINZ_GOOD_TOKEN}"
                self._json({"code": 200, "message": "Token valid." if valid else "Token invalid.", "valid": valid})
            else:
                self._json({"code": 404, "error": "Not found"}, 404)

        def do_POST(self) -> None:  # noqa: N802
            self.rfile.read(int(self.headers.get("Content-Length") or 0))
            if self.path == "/1/submit-listens":
                self._json({"status": "ok"})
            else:
                self._json({"code": 404, "error": "Not found"}, 404)

        def log_message(self, *args: Any) -> None:
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", FAKE_LISTENBRAINZ_PORT), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()


FAKE_TICKETMASTER_PORT = 8117
_TICKETMASTER = f"http://127.0.0.1:{FAKE_TICKETMASTER_PORT}"
# Settings for the artist events cases (#138): both apps send Ticketmaster's and IPinfo's requests to
# fake_ticketmaster(), which knows only these credentials.
TICKETMASTER_ENV = {"TICKETMASTER_API_KEY": "parity-tm-key", "TICKETMASTER_ENDPOINT": f"{_TICKETMASTER}/discovery/v2",
                    "IPINFO_TOKEN": "parity-ipinfo-token", "IPINFO_ENDPOINT": _TICKETMASTER}


def fake_ticketmaster() -> None:
    """A local Ticketmaster Discovery API and IPinfo lite API in a background thread, for the artist events cases.
    It answers 401 without TICKETMASTER_ENV's credentials and 400 unless a search sends PHP's query
    (classificationName[0]=Music, size=5). IPinfo: 84.124.22.13 is in Germany (tests/fixtures/ipinfo), 1.2.3.4 in
    Japan, 9.9.9.9 fails with a 500, and anything else is a bogon without a country. Ticketmaster finds an attraction
    for some seeded artists: Sigur Rós (after a tribute act, in another case), Motörhead, Bob Duo and 坂本龍一.
    Sigur Rós plays in Germany (tests/fixtures/ticketmaster's two events) and once elsewhere; Motörhead's event
    lacks most fields; Bob Duo's events fail with a 500; 坂本龍一's event has a time Carbon can't read."""
    import http.server
    import threading

    fixtures = REPO / "tests" / "fixtures"
    attractions = {
        "Sigur Rós": [{"id": "tm-sigur-tribute", "name": "Sigur Rós Tribute"}, {"id": "tm-sigur", "name": "SIGUR RÓS"},
                      {"id": "tm-sigur-later", "name": "sigur rós"}],
        "Motörhead": [{"id": "tm-motor", "name": "Motörhead", "url": "https://tm.test/motorhead",
                       "images": [{"url": "https://tm.test/motorhead.jpg"}]}],
        "Bob Duo": [{"id": "tm-bob", "name": "Bob Duo"}],
        "坂本龍一": [{"id": "tm-sakamoto", "name": "坂本龍一"}],
    }
    anywhere = {"id": "sigur-anywhere", "name": "Sigur Rós World Tour", "url": "https://tm.test/sigur",
                "images": [{"url": "https://tm.test/sigur.jpg"}, {"url": "https://tm.test/other.jpg"}],
                "dates": {"start": {"localDate": "2026-01-04", "localTime": "09:05:00"},
                          "end": {"localDate": "2026-01-05"}},
                "_embedded": {"venues": [{"name": "Harpa", "url": "https://tm.test/harpa", "city": {"name": "Reykjavík"},
                                          "country": {"name": "Iceland"}}]}}

    def events(attraction: str, country: str | None) -> tuple[int, Any]:
        if attraction == "tm-sigur":
            if country == "DE":
                return 200, json.loads((fixtures / "ticketmaster" / "event-search.json").read_text())
            return 200, {"page": {"totalElements": 0}} if country else {"_embedded": {"events": [anywhere]}}
        if attraction == "tm-motor":
            return 200, {"_embedded": {"events": [{"id": "motor-1", "dates": {"start": {"localDate": "2026-02-28"}}}]}}
        if attraction == "tm-sakamoto":
            return 200, {"_embedded": {"events": [{"id": "s", "dates": {"start": {"localDate": "2026-03-01",
                                                                                 "localTime": "19:00"}}}]}}
        if attraction == "tm-bob":
            return 500, {"fault": "boom"}
        return 200, {"page": {"totalElements": 0}}

    class Handler(http.server.BaseHTTPRequestHandler):
        def _json(self, data: Any, status: int = 200) -> None:
            body = json.dumps(data).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self) -> None:  # noqa: N802
            url = urllib.parse.urlsplit(self.path)
            q = {k: v[0] for k, v in urllib.parse.parse_qs(url.query, keep_blank_values=True).items()}
            if url.path.startswith("/lite/"):
                ip = url.path.removeprefix("/lite/")
                if q.get("token") != TICKETMASTER_ENV["IPINFO_TOKEN"]:
                    return self._json({"status": 403, "error": {"title": "Unknown token"}}, 403)
                if ip == "84.124.22.13":
                    return self._json(json.loads((fixtures / "ipinfo" / "lite-data.json").read_text()))
                if ip == "1.2.3.4":
                    return self._json({"ip": ip, "country_code": "JP", "country": "Japan"})
                if ip == "9.9.9.9":
                    return self._json({"error": "boom"}, 500)
                return self._json({"ip": ip, "bogon": True})
            if q.get("apikey") != TICKETMASTER_ENV["TICKETMASTER_API_KEY"]:
                return self._json({"fault": {"faultstring": "Invalid ApiKey"}}, 401)
            if q.get("classificationName[0]") != "Music":
                return self._json({"errors": [{"detail": "unexpected query"}]}, 400)
            if url.path == "/discovery/v2/attractions.json" and q.get("size") == "5":
                found = attractions.get(q.get("keyword", ""))
                return self._json({"_embedded": {"attractions": found}} if found else {"page": {"totalElements": 0}})
            if url.path == "/discovery/v2/events.json":
                status, data = events(q.get("attractionId", ""), q.get("countryCode"))
                return self._json(data, status)
            self._json({"errors": [{"detail": "not found"}]}, 404)

        def log_message(self, *args: Any) -> None:
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", FAKE_TICKETMASTER_PORT), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()


FAKE_LASTFM_PORT = 8118
# Settings for the album and artist information cases (#134): both apps take entries from fake_lastfm(), which
# knows only this key. MusicBrainz stays off, so neither side calls it (or Wikidata and Wikipedia, whose
# endpoints PHP fixes in its connectors).
LASTFM_ENV = {"LASTFM_API_KEY": "parity-lastfm-key", "LASTFM_API_SECRET": "parity-lastfm-secret",
              "LASTFM_ENDPOINT": f"http://127.0.0.1:{FAKE_LASTFM_PORT}/2.0", "USE_MUSICBRAINZ": "false"}


def fake_lastfm() -> None:
    """A local Last.fm API in a background thread, for the album and artist information cases. It answers
    artist.getInfo and album.getInfo (any other method, or another api_key, is Last.fm's error 10): Sigur Rós is
    tests/fixtures/lastfm/artist.json, Motörhead's bio has markup, links and a "Read more" link to clean, Bob Duo
    fails with a 500, and every other artist is error 6; the album Ágætis byrjun is album.json, Ace of Spades
    album-single-track.json (a track object instead of a list), Bob Album fails with a 500, and every other album
    is album-notfound.json."""
    import http.server
    import threading

    fixtures = REPO / "tests" / "fixtures" / "lastfm"
    motor_bio = {"artist": {"name": "Motörhead", "url": "https://www.last.fm/music/Mot%C3%B6rhead",
                            "bio": {"summary": 'Mot&ouml;rhead were <b>loud</b>. <a href="https://www.last.fm/music/'
                                               'Mot%C3%B6rhead">Read more on Last.fm</a>',
                                    "content": "Line one\n\nLine <script>alert(1)</script>two <a href=\"https://"
                                               "example.com\" onclick=\"x()\">link</a> User-contributed text is "
                                               "available under the Creative Commons By-SA License; additional "
                                               "terms may apply."}}}

    class Handler(http.server.BaseHTTPRequestHandler):
        def _json(self, data: Any, status: int = 200) -> None:
            body = (data if isinstance(data, bytes) else json.dumps(data).encode())
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self) -> None:  # noqa: N802
            q = {k: v[0] for k, v in urllib.parse.parse_qs(urllib.parse.urlsplit(self.path).query).items()}
            if q.get("api_key") != LASTFM_ENV["LASTFM_API_KEY"]:
                return self._json({"error": 10, "message": "Invalid API key"}, 403)
            method, artist, album = q.get("method"), q.get("artist", ""), q.get("album")
            if method == "artist.getInfo":
                if artist == "Sigur Rós":
                    return self._json((fixtures / "artist.json").read_bytes())
                if artist == "Motörhead":
                    return self._json(motor_bio)
                if artist == "Bob Duo":
                    return self._json({"error": 8, "message": "Operation failed"}, 500)
                return self._json((fixtures / "artist-notfound.json").read_bytes())
            if method == "album.getInfo":
                files = {"Ágætis byrjun": "album.json", "Ace of Spades": "album-single-track.json"}
                if album in files:
                    return self._json((fixtures / files[album]).read_bytes())
                if album == "Bob Album":
                    return self._json({"error": 8, "message": "Operation failed"}, 500)
                return self._json((fixtures / "album-notfound.json").read_bytes())
            self._json({"error": 3, "message": "Invalid Method"}, 400)

        def log_message(self, *args: Any) -> None:
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", FAKE_LASTFM_PORT), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()


FAKE_LICENSE_PORT = 8116


def fake_license_api(manifest: dict[str, Any]) -> None:
    """A local license API (LemonSqueezyConnector's `licenses/validate`) in a background thread, for --plus runs.
    It validates the seeded license and answers with what its row already holds, so the Rust side, whose license
    service checks the license where PHP reads its primed cache, resolves Plus and leaves the row as it was. Any
    other key gets the API's 404."""
    import http.server
    import threading

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_POST(self) -> None:  # noqa: N802
            form = urllib.parse.parse_qs(self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode())
            key = (form.get("license_key") or [""])[0]
            instance = manifest.get("license.instance") or {}
            if self.path == "/v1/licenses/validate" and key == "parity-plus-license" \
                    and (form.get("instance_id") or [""])[0] == instance.get("id"):
                status, data = 200, {"valid": True, "error": None,
                                     "license_key": {"key": key, "created_at": manifest["license.created_at"],
                                                     "expires_at": None},
                                     "instance": instance, "meta": manifest["license.meta"]}
            else:
                status, data = 404, {"valid": False, "error": "license_key not found"}
            body = json.dumps(data).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args: Any) -> None:
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", FAKE_LICENSE_PORT), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()


def oidc_code(claims: dict[str, Any]) -> str:
    """The fake provider's authorization code for these userinfo claims."""
    return base64.urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip("=")


def run_side(case: Case, env: "Environment", ports: dict[str, int], side: str) -> tuple[Response, str, str | None]:
    """Send the case's steps, then its request, for one side. Returns the response to compare, the request
    path, and a problem when a step did not get its expected status (that step's response is returned then)."""
    other = "b" if side == "a" else "a"
    values = dict(env.manifest)
    cookies: dict[str, str] = {}
    started = time.time() - 0.002  # Mailpit's timestamps have millisecond precision
    for i, step in enumerate(case.steps, 1):
        if step.mail:
            res = read_mail(fill(step.mail, values), started)
        else:
            method, path, headers, body = build_request(step, values, cookies)
            res = send(ports[side if step.on == "self" else other], method, path, headers, body)
            for k, v in res.headers:
                if k == "set-cookie":
                    name, _, rest = v.partition("=")
                    cookies[name.strip()] = rest.split(";", 1)[0]
        if step.expect is not None and res.status != step.expect:
            return res, case.path, (f"step {i} ({step.name or step.mail or step.path}) on side {side.upper()}: "
                                    f"expected {step.expect}, got {res.status}")
        for name, how in step.save.items():
            values[name] = extract(res, how)
    method, path, headers, body = build_request(case, values, cookies)
    res = send(ports[side if case.on == "self" else other], method, path, headers, body)
    if case.follow:
        res = follow_cursor(res, case.follow, ports[side], method, path, headers, body)
    return res, path, None


def multipart(fields: dict[str, Any], files: dict[str, str]) -> tuple[bytes, str]:
    boundary = "parity" + hashlib.sha1(json.dumps([fields, files], sort_keys=True).encode()).hexdigest()
    out = bytearray()
    for k, v in fields.items():
        out += f'--{boundary}\r\nContent-Disposition: form-data; name="{k}"\r\n\r\n{v}\r\n'.encode()
    for k, rel in files.items():
        p = (REPO / rel) if not os.path.isabs(rel) else Path(rel)
        out += (f'--{boundary}\r\nContent-Disposition: form-data; name="{k}"; filename="{p.name}"\r\n'
                f"Content-Type: application/octet-stream\r\n\r\n").encode() + p.read_bytes() + b"\r\n"
    out += f"--{boundary}--\r\n".encode()
    return bytes(out), f"multipart/form-data; boundary={boundary}"


def send(port: int, method: str, path: str, headers: dict[str, str], body: bytes | None) -> Response:
    # A step may talk to a helper server of its own, such as the storage tests' S3 (a presigned PUT).
    # An absolute http URL on a loopback port other than the side's goes there; the apps' own URLs
    # (Host: parity.koel.test) stay absolute-form request targets on the side's port, as before.
    split = urllib.parse.urlsplit(path)
    if split.scheme == "http" and split.hostname in ("127.0.0.1", "localhost") and split.port \
            and split.port != port:
        conn = http.client.HTTPConnection(split.hostname, split.port, timeout=120)
        path = urllib.parse.urlunsplit(("", "", split.path, split.query, ""))
        headers = {**headers, "Host": split.netloc}
    else:
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
    started = time.perf_counter()
    try:
        conn.request(method, path, body=body, headers=headers)
        res = conn.getresponse()
        try:
            data = res.read()
        except http.client.IncompleteRead as e:
            # A response shorter than its Content-Length, such as Symfony's 416 for a download, which keeps the
            # file's length but sends no body: compare what arrived.
            data = e.partial
        return Response(res.status, [(k.lower(), v) for k, v in res.getheaders()], data,
                        (time.perf_counter() - started) * 1000)
    finally:
        conn.close()


def follow_cursor(res: Response, path: str, port: int, method: str, url: str, headers: dict[str, str],
                  body: bytes | None) -> Response:
    """Fetch the page the cursor at `path` in res points to, with this side's own cursor value."""
    value = res.json()
    for key in path.split("."):
        value = value.get(key) if isinstance(value, dict) else None
    if not isinstance(value, str):
        return res  # no next page: compare the first one, so a missing cursor on one side still shows
    split = urllib.parse.urlsplit(url)
    query = [(k, v) for k, v in urllib.parse.parse_qsl(split.query, keep_blank_values=True) if k != "cursor"]
    url = urllib.parse.urlunsplit(("", "", split.path, urllib.parse.urlencode(query + [("cursor", value)]), ""))
    return send(port, method, url, headers, body)


# -------------------------------------------------------------------------------------------- comparison

def path_matches(pattern: list[str], path: list[str]) -> bool:
    if not pattern:
        return not path
    if pattern[0] == "**":
        return any(path_matches(pattern[1:], path[i:]) for i in range(len(path) + 1))
    if not path:
        return False
    return (pattern[0] == "*" or pattern[0] == path[0]) and path_matches(pattern[1:], path[1:])


def transform(value: Any, ignore: list[list[str]], unordered: list[list[str]], path: list[str] | None = None) -> Any:
    path = path or []
    if path and any(path_matches(p, path) for p in ignore):
        return None if value is None else f"<ignored {type(value).__name__}>"
    if isinstance(value, dict):
        return {k: transform(v, ignore, unordered, path + [k]) for k, v in value.items()}
    if isinstance(value, list):
        items = [transform(v, ignore, unordered, path + [str(i)]) for i, v in enumerate(value)]
        if any(path_matches(p, path) for p in unordered):
            items.sort(key=lambda x: json.dumps(x, sort_keys=True))
        return items
    return value


def shape(value: Any) -> Any:
    """Keys, nesting and array lengths. An array's items contribute the keys every item has, so lists of
    random picks compare equal when each pick has the same fields; scalar types are not compared."""
    if isinstance(value, dict):
        return {k: shape(v) for k, v in value.items()}
    if isinstance(value, list):
        dicts = [v for v in value if isinstance(v, dict)]
        if dicts and len(dicts) == len(value):
            common = set.intersection(*(set(d) for d in dicts))
            return [f"<{len(value)} items>", {k: shape(dicts[0][k]) if all(
                isinstance(d[k], (dict, list)) for d in dicts) else "scalar" for k in sorted(common)}]
        return [f"<{len(value)} items>"]
    return "scalar"


def pretty(value: Any) -> list[str]:
    return json.dumps(value, indent=2, sort_keys=True, ensure_ascii=False).splitlines()


def text_diff(a: list[str], b: list[str], label: str, limit: int = 60) -> str:
    lines = list(difflib.unified_diff(a, b, "A", "B", lineterm="", n=2))
    if len(lines) > limit:
        lines = lines[:limit] + [f"... {len(lines) - limit} more diff lines"]
    return f"{label}:\n" + "\n".join("    " + line for line in lines)


def norm_max_age(attr: str) -> str:
    # PHP sends Max-Age as Expires minus the current second, so it is one lower when the clock
    # ticks mid-request; compare it to the minute, as Expires is not compared at all.
    name, _, value = attr.partition("=")
    if name.strip() == "max-age" and value.strip().lstrip("-").isdigit():
        return f"max-age={round(int(value) / 60) * 60}"
    return attr


def norm_headers(res: Response, names: list[str] | None, case: Case, location: str) -> list[str]:
    ignored = {h.lower() for h in case.ignore_headers}
    skip = VOLATILE_HEADERS | ignored
    out = []
    for k, v in res.headers:
        # Set-Cookie is volatile only in its value, unless the case ignores it outright...
        if names is None and k in skip and (k != "set-cookie" or k in ignored):
            continue
        if names is not None and k not in names:
            continue
        if k == "set-cookie":
            name, _, rest = v.partition("=")
            attrs = sorted(norm_max_age(a.strip().lower()) for a in rest.split(";")[1:]
                           if not a.strip().lower().startswith("expires"))
            v = f"{name}=<value>; " + "; ".join(attrs)
        if k == "location" and location == "path":
            u = urllib.parse.urlsplit(v)
            v = f"{u.scheme}://{u.netloc}{u.path}"
        out.append(f"{k}: {v}")
    return sorted(out)


def probe(body: bytes) -> dict[str, Any]:
    with tempfile.NamedTemporaryFile(suffix=".audio") as f:
        f.write(body)
        f.flush()
        res = subprocess.run(["ffprobe", "-v", "error", "-print_format", "json", "-show_format", "-show_streams",
                              f.name], capture_output=True)
    data = json.loads(res.stdout or b"{}")
    stream = next((s for s in data.get("streams", []) if s.get("codec_type") == "audio"), {})
    fmt = data.get("format", {})
    return {"codec": stream.get("codec_name"), "sample_rate": int(stream.get("sample_rate") or 0),
            "duration": float(fmt.get("duration") or 0), "bit_rate": int(fmt.get("bit_rate") or 0)}


def apply_scrub(res: Response, patterns: list[str]) -> Response:
    if not patterns:
        return res
    body, headers = res.decoded_body(), res.headers
    for pat in patterns:
        body = re.sub(pat.encode(), b"<scrubbed>", body)
        headers = [(k, re.sub(pat, "<scrubbed>", v)) for k, v in headers]
    headers = [(k, v) for k, v in headers if k != "content-encoding"]
    return dataclasses.replace(res, body=body, headers=headers)


def compare(case: Case, a: Response, b: Response, strict: bool) -> list[str]:
    problems: list[str] = []
    a, b = apply_scrub(a, case.scrub), apply_scrub(b, case.scrub)
    mode = case.compare
    all_headers = strict and mode in ("json", "exact", "bytes")
    if strict and mode == "json":
        mode = "exact"
    if a.status != b.status:
        problems.append(f"status: A {a.status}, B {b.status}")

    if mode != "status":
        names = None if all_headers else case.compare_headers
        if names is None and not all_headers:
            names = None if mode == "exact" else (BYTE_HEADERS if mode == "bytes" else CORE_HEADERS)
            if mode == "probe":
                names = ["content-type"]
        ha, hb = norm_headers(a, names, case, case.location), norm_headers(b, names, case, case.location)
        # A body PHP's server sends chunked has no Content-Length, where Rust's framework adds one; on a case that
        # ignores the framework headers, compare it only when both sides send it (bytes compares the length anyway).
        if "content-length" in {h.lower() for h in case.ignore_headers}:
            has_length = [any(h.startswith("content-length:") for h in hs) for hs in (ha, hb)]
            if has_length[0] != has_length[1]:
                ha, hb = ([h for h in hs if not h.startswith("content-length:")] for hs in (ha, hb))
        if ha != hb:
            problems.append(text_diff(ha, hb, "headers"))

    if mode == "exact" and not case.ignore and not case.unordered and not case.scrub:
        if a.body != b.body:
            ja, jb = a.json(), b.json()
            if ja is not NOT_JSON and jb is not NOT_JSON:
                problems.append(text_diff(pretty(ja), pretty(jb), "body (bytes differ)"))
            else:
                problems.append(text_diff(safe_text(a.body), safe_text(b.body), "body (bytes differ)"))
    elif mode in ("json", "exact"):
        ja, jb = a.json(), b.json()
        if ja is NOT_JSON or jb is NOT_JSON:
            if a.decoded_body() != b.decoded_body():
                problems.append(text_diff(safe_text(a.decoded_body()), safe_text(b.decoded_body()), "body"))
        else:
            ig = [p.split(".") for p in case.ignore]
            un = [[] if p == "$" else p.split(".") for p in case.unordered]
            ta, tb = transform(ja, ig, un), transform(jb, ig, un)
            if ta != tb:
                problems.append(text_diff(pretty(ta), pretty(tb), "body"))
    elif mode == "shape":
        sa, sb = shape(a.json() if a.json() is not NOT_JSON else "<not json>"), shape(
            b.json() if b.json() is not NOT_JSON else "<not json>")
        if sa != sb:
            problems.append(text_diff(pretty(sa), pretty(sb), "shape"))
    elif mode == "bytes":
        da = (len(a.body), hashlib.sha256(a.body).hexdigest())
        db = (len(b.body), hashlib.sha256(b.body).hexdigest())
        if da != db:
            problems.append(f"body bytes: A {da[0]} bytes sha256 {da[1][:16]}, B {db[0]} bytes sha256 {db[1][:16]}")
    elif mode == "probe":
        pa, pb = probe(a.body), probe(b.body)
        if pa["codec"] != pb["codec"] or pa["sample_rate"] != pb["sample_rate"] \
                or abs(pa["duration"] - pb["duration"]) > 0.1 \
                or (pa["bit_rate"] and abs(pa["bit_rate"] - pb["bit_rate"]) > 0.1 * pa["bit_rate"]):
            problems.append(f"ffprobe: A {pa}, B {pb}")

    for table in sorted(a.rows):
        masked = (case.rows or {}).get(table, []) if isinstance(case.rows, dict) else []
        ra, rb = mask_rows(a.rows[table], masked, case.scrub), mask_rows(b.rows[table], masked, case.scrub)
        if ra != rb:
            problems.append(text_diff(ra, rb, f"rows of {table}"))

    if a.images != b.images:
        problems.append(text_diff(a.images, b.images, "image files"))

    if case.check:
        try:
            problems.extend(case.check(a, b))
        except Exception as e:  # noqa: BLE001 - a check that cannot read a response is a difference
            problems.append(f"check failed: {type(e).__name__}: {e}")
    return problems


def mask_rows(rows: list[dict[str, Any]], masked: list[str], scrub: list[str]) -> list[str]:
    cols = VOLATILE_COLUMNS | set(masked)
    out = []
    for r in rows:
        line = json.dumps({k: (v if k not in cols or v is None else "<set>") for k, v in r.items()},
                          sort_keys=True, ensure_ascii=False, default=str)
        for pat in scrub:  # such as a generated ID inside a JSON column
            line = re.sub(pat, "<scrubbed>", line)
        out.append(line)
    return sorted(out)


def safe_text(body: bytes) -> list[str]:
    try:
        return body.decode().splitlines()
    except UnicodeDecodeError:
        return [f"<{len(body)} binary bytes, sha256 {hashlib.sha256(body).hexdigest()[:16]}>"]


def apply_plant(spec: str, res: Response, env: Environment | None, after_request: bool) -> None:
    """--plant: change side B on purpose to prove the check catches it."""
    kind, _, arg = spec.partition(":")
    if kind == "sql":
        if after_request and env:
            env.engine.execute(arg)
        return
    if after_request:
        return
    if kind == "header":
        name, _, value = arg.partition("=")
        res.headers = [(k, v) for k, v in res.headers if k != name.lower()] + [(name.lower(), value)]
    elif kind == "json":
        path, _, value = arg.partition("=")
        data = res.json()
        if data is NOT_JSON:
            return
        target = data
        keys = path.split(".")
        for k in keys[:-1]:
            target = target[int(k)] if isinstance(target, list) else target.get(k, {})
        if isinstance(target, dict):
            target[keys[-1]] = json.loads(value) if value[:1] in '[{"0123456789-tfn' else value
        res.body = json.dumps(data).encode()
    elif kind == "body":
        res.body = res.body + b" "
    elif kind == "re":
        # re:PATTERN=REPLACEMENT (the first = splits), on the decoded body, such as a window.KOEL key removed
        pattern, _, replacement = arg.partition("=")
        res.body = re.sub(pattern.encode(), replacement.encode(), res.decoded_body())
        res.headers = [(k, v) for k, v in res.headers if k != "content-encoding"]
    else:
        raise SystemExit(f"unknown --plant kind {kind}: use header:, json:, re:, body or sql:")


# ------------------------------------------------------------------------------------------------ running

def load_cases(areas: list[str] | None) -> list[Case]:
    cases: list[Case] = []
    sys.path.insert(0, str(ROOT))
    for file in sorted(CORPUS.glob("*.py")):
        if file.name.startswith("_") or (areas and file.stem not in areas):
            continue
        spec = importlib.util.spec_from_file_location(f"corpus_{file.stem}", file)
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)  # type: ignore[union-attr]
        for i, case in enumerate(getattr(mod, "CASES", [])):
            case.name = f"{file.stem}/{case.name or f'{case.method} {case.path}'}"
            cases.append(case)
    names = [c.name for c in cases]
    dupes = {n for n in names if names.count(n) > 1}
    if dupes:
        raise SystemExit(f"duplicate case names: {', '.join(sorted(dupes))}")
    return cases


def select(cases: list[Case], args: argparse.Namespace) -> list[Case]:
    out = []
    for c in cases:
        if args.only and not any(fnmatch.fnmatchcase(c.name, pat) for pat in args.only):
            continue
        if c.plus is not None and c.plus != args.plus:
            continue
        out.append(c)
    return out


def run_cases(env: Environment, ports: dict[str, int], cases: list[Case], args: argparse.Namespace) -> list[dict]:
    results = []
    dirty = False
    for case in sorted(cases, key=lambda c: sorted((c.env or {}).items())):
        if (case.env or {}) != env.extra_env:
            log(f"restarting both sides with {case.env or 'the default environment'} ...")
            env.stop()
            ports = env.start(case.env)
        result = {"name": case.name, "area": case.name.split("/")[0], "method": case.method.upper(),
                  "path": case.path, "compare": case.compare + (" strict" if args.strict else "")}
        try:
            sides = {}
            step_problems = []
            for side in ("a", "b"):
                if case.is_write or dirty:
                    env.restore()
                    dirty = False
                for statement in case.sql:
                    env.engine.execute(fill(statement, env.manifest))
                res, path, step_problem = run_side(case, env, ports, side)
                if side == "a":
                    result["path"] = path
                if step_problem:
                    step_problems.append(step_problem)
                res.manifest, res.auth = env.manifest, case.auth
                if side == "b":
                    for spec in args.plant:
                        apply_plant(spec, res, env, after_request=True)
                if case.rows:
                    res.rows = {t: env.engine.rows(t) for t in case.rows}
                if case.images:
                    res.images = env.images()
                if side == "b":
                    for spec in args.plant:
                        apply_plant(spec, res, env, after_request=False)
                sides[side] = res
                dirty = dirty or case.is_write
            a, b = sides["a"], sides["b"]
            problems = step_problems + compare(case, a, b, args.strict)
            if case.expect is not None and a.status != case.expect:
                # The reference side must answer what the case is about, or the case no longer tests it.
                problems.append(f"A answered {a.status}; the case expects {case.expect}")
            result.update(a_status=a.status, b_status=b.status, a_ms=round(a.ms, 1), b_ms=round(b.ms, 1),
                          problems=problems)
            result["outcome"] = ("known" if case.known_diff else "fail") if problems else "pass"
            if problems and case.known_diff and case.approved:
                unapproved = case.approved(a, b)
                if unapproved:
                    problems += [f"not the approved difference: {p}" for p in unapproved]
                    result["outcome"] = "fail"
            if problems:
                dump = Path(args.report) / "bodies"
                dump.mkdir(parents=True, exist_ok=True)
                slug = re.sub(r"[^\w.-]+", "_", case.name)
                for side, res in sides.items():
                    (dump / f"{slug}.{side}").write_bytes(
                        f"HTTP {res.status}\n".encode() + b"".join(f"{k}: {v}\n".encode() for k, v in res.headers)
                        + b"\n" + res.body)
                result["bodies"] = f"bodies/{slug}.a, bodies/{slug}.b"
            if case.known_diff:
                result["known_diff"] = case.known_diff
        except Exception as e:  # noqa: BLE001 - one broken case must not stop the run
            result.update(outcome="error", problems=[f"{type(e).__name__}: {e}"])
        results.append(result)
        print_result(result, args.verbose)
    return results


COLORS = {"pass": "\033[32m", "fail": "\033[31m", "known": "\033[33m", "error": "\033[35m"}


def print_result(r: dict, verbose: bool) -> None:
    tty = sys.stdout.isatty()
    color, reset = (COLORS[r["outcome"]], "\033[0m") if tty else ("", "")
    timing = f"  A {r.get('a_status', '-')} {r.get('a_ms', '-')}ms  B {r.get('b_status', '-')} {r.get('b_ms', '-')}ms"
    print(f"{color}{r['outcome'].upper():5}{reset} {r['name']}{timing}")
    if r["outcome"] != "pass" and (verbose or r["outcome"] != "known"):
        for p in r["problems"]:
            print("      " + p.replace("\n", "\n      "))
        if r.get("known_diff"):
            print(f"      known difference: {r['known_diff']}")


def log(msg: str) -> None:
    print(f"==> {msg}", file=sys.stderr, flush=True)


# -------------------------------------------------------------------------------------------- route coverage

def legacy_routes() -> list[dict[str, Any]]:
    """The frozen legacy app's routes (`route:list --json`, cached), without dev tooling and the SPA fallback."""
    routes_file = STATE / "routes.json"
    if not routes_file.exists():
        STATE.mkdir(exist_ok=True)
        routes_file.write_text(run(["php", "artisan", "route:list", "--json"], cwd=LEGACY, capture=True))
    # Dev tooling routes (Boost, log viewer) and the SPA fallback are not part of the contract.
    return [r for r in json.loads(routes_file.read_text())
            if not r["uri"].startswith(("_boost", "log-viewer", "sanctum", "storage/", "{fallback"))]


def coverage(cases: list[Case]) -> int:
    routes = legacy_routes()
    patterns = []
    for r in routes:
        pattern = re.sub(r"/\\\{[^}]*\?\\\}", r"(/[^/]+)?", re.escape(r["uri"]))
        pattern = re.sub(r"\\\{[^}]*\?\\\}", r"[^/]*", pattern)
        patterns.append(re.compile(re.sub(r"\\\{[^}]*\\\}", r"[^/]+", pattern)))
    hit = set()
    for case in [s for c in cases for s in (*c.steps, c) if not s.mail]:
        path = PLACEHOLDER.sub("x", case.path).lstrip("/").split("?")[0] or "/"
        for i, r in enumerate(routes):
            if case.method.upper() in r["method"].split("|") and patterns[i].fullmatch(path):
                hit.add(i)
    missing = [r for i, r in enumerate(routes) if i not in hit]
    for r in missing:
        print(f"{r['method']:10} /{r['uri']}")
    print(f"{len(routes) - len(missing)} of {len(routes)} legacy routes have a case; {len(missing)} have none")
    return 0


# ------------------------------------------------------------------------------------------------ reports

def write_reports(results: list[dict], args: argparse.Namespace, started: float) -> Path:
    out = Path(args.report)
    out.mkdir(parents=True, exist_ok=True)
    meta = {"a": args.a, "b": args.b, "engine": args.engine, "license": "plus" if args.plus else "community",
            "strict": args.strict, "plant": args.plant, "only": args.only, "corpus": args.corpus,
            "started": time.strftime("%Y-%m-%d %H:%M:%S %Z", time.localtime(started)),
            "seconds": round(time.time() - started, 1)}
    data = {"meta": meta, "results": results}
    (out / "report.json").write_text(json.dumps(data, indent=2, ensure_ascii=False))
    template = (ROOT / "report.html").read_text()
    payload = json.dumps(data, ensure_ascii=False).replace("</", "<\\/")
    (out / "report.html").write_text(template.replace("/*PARITY_DATA*/null", payload))
    return out


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--a", choices=["php", "rust"], default="php", help="side A (the reference), default php")
    p.add_argument("--b", choices=["php", "rust"], default="rust", help="side B (under test), default rust")
    p.add_argument("--engine", choices=["mariadb", "pgsql", "sqlite"], default="mariadb")
    p.add_argument("--plus", action="store_true", help="seed a Plus license (PHP's license check is primed)")
    p.add_argument("--corpus", help="comma-separated areas (file names in verify/corpus), default all")
    p.add_argument("--only", action="append", default=[], help="glob on case names, such as 'library/songs*'")
    p.add_argument("--strict", action="store_true", help="compare every header and the raw body of every case")
    p.add_argument("--plant", action="append", default=[],
                   help="alter side B: header:Name=value, json:path=value, re:PATTERN=REPLACEMENT, body, "
                        "or sql:STATEMENT (after writes)")
    p.add_argument("--reseed", action="store_true", help="rebuild the seeded snapshot")
    p.add_argument("--no-build", action="store_true", help="skip cargo build before starting Rust")
    p.add_argument("--report", default=str(STATE / "report"), help="directory for report.json and report.html")
    p.add_argument("--serve", action="store_true",
                   help="start both sides on the seeded snapshot and wait, to try requests by hand")
    p.add_argument("--list", action="store_true", help="list the selected cases and exit")
    p.add_argument("--coverage", action="store_true", help="list legacy routes no case requests and exit")
    p.add_argument("-v", "--verbose", action="store_true", help="also print the diffs of known differences")
    args = p.parse_args()

    cases = select(load_cases(args.corpus.split(",") if args.corpus else None), args)
    if args.list:
        for c in cases:
            print(f"{c.name:60} {c.method.upper():6} {c.path}")
        return 0
    if args.coverage:
        return coverage(cases)
    if not cases and not args.serve:
        raise SystemExit("no cases selected")

    started = time.time()
    shutil.rmtree(Path(args.report) / "bodies", ignore_errors=True)
    env = Environment(args)
    env.prepare()
    if any((c.env or {}).get("SSO_OIDC_ISSUER") == OIDC_ENV["SSO_OIDC_ISSUER"] for c in cases):
        fake_oidc()
    if any((c.env or {}).get("LISTENBRAINZ_API_ENDPOINT") == LISTENBRAINZ_ENV["LISTENBRAINZ_API_ENDPOINT"]
           for c in cases):
        fake_listenbrainz()
    if any((c.env or {}).get("TICKETMASTER_ENDPOINT") == TICKETMASTER_ENV["TICKETMASTER_ENDPOINT"] for c in cases):
        fake_ticketmaster()
    if any((c.env or {}).get("LASTFM_ENDPOINT") == LASTFM_ENV["LASTFM_ENDPOINT"] for c in cases):
        fake_lastfm()
    # The podcast feed, iTunes and radio servers (#98). The seeded podcasts and stations point at them, so every
    # run starts them: a foundation case that streams a station then gets the same audio on both sides.
    import fixture_servers
    try:
        fixture_servers.start()
    except (RuntimeError, OSError) as e:
        if any(c.name.startswith("podcasts/") for c in cases):
            raise
        log(f"warning: no podcast and radio fixture servers: {e}")
    if args.plus:
        fake_license_api(env.manifest)
    try:
        ports = env.start()
        if args.serve:
            log(f"A ({args.a}) on http://127.0.0.1:{ports['a']}, B ({args.b}) on http://127.0.0.1:{ports['b']}; "
                f"send 'Host: {HOST}'. Seed values: {env.state / 'manifest.json'}. Ctrl-C stops.")
            signal.pause()
        log(f"comparing {len(cases)} cases: A={args.a} B={args.b} on {args.engine} ({env.mode})")
        results = run_cases(env, ports, cases, args)
    finally:
        env.stop()
    out = write_reports(results, args, started)
    counts = {k: sum(r["outcome"] == k for r in results) for k in ("pass", "fail", "known", "error")}
    print(f"\n{counts['pass']} pass, {counts['fail']} fail, {counts['known']} known, {counts['error']} error "
          f"in {round(time.time() - started, 1)}s; report: {out / 'report.html'}")
    return 0 if counts["fail"] == 0 and counts["error"] == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
