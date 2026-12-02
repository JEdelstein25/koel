#!/usr/bin/env python3
"""Scan parity check (#106): scan the same media directory with PHP and with Rust and diff the library rows.

For each engine, each side gets its own database (`koel_scan_php`, `koel_scan_rust`, or SQLite files) and its
own PHP storage and image directories, made fresh by the legacy `koel:init`; both scan the same media path with
`koel:scan --force`. The dump holds songs, albums, artists, genres, genre_song, folders and the scan summary
counts, keyed by path or name instead of ids, without timestamps or public ids, with covers as decoded image
sizes. Lengths may differ by 0.1 s. Any other difference fails the run.

    scripts/parity/scan/run.py                       PHP against Rust on sqlite, mariadb and pgsql
    scripts/parity/scan/run.py --control             PHP against PHP (two fresh runs): must report no difference
    scripts/parity/scan/run.py --engine pgsql --jobs 4 --media tests/songs
    scripts/parity/scan/run.py --tags-only           FileScanner::scan() of every file, PHP against Rust
    scripts/parity/scan/run.py --control --plant "UPDATE songs SET length = length + 0.2"   must fail

Exit codes: 0 no difference, 1 differences or a failed run, 2 the Rust side has no command for this mode yet
(the PHP side ran and its dump is written). Output goes to scripts/parity/scan/.state/. See AGENTS.md.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
LEGACY = Path(os.environ.get("KOEL_LEGACY_DIR", REPO.parent / "koel-legacy"))
RUST = REPO / "rust"
RUST_BIN = RUST / "target" / "debug" / "koel"
STATE = HERE / ".state"
FIXTURES = RUST / "tests" / "fixtures" / "audio"
ENGINES = ["sqlite", "mariadb", "pgsql"]
LENGTH_TOLERANCE = 0.1
PARALLEL_MASKED = {"albums": ["year", "cover", "small_cover", "mbid"], "artists": ["mbid", "image"]}
RUST_SCAN = "koel:scan"  # same name and options as PHP's command
RUST_TAGS = "parity:scan-tags"  # FILE... -> the JSON array php-tags.php prints


def log(msg: str) -> None:
    print(msg, file=sys.stderr, flush=True)


def run(cmd: list[str], env: dict[str, str] | None = None, cwd: Path | None = None) -> str:
    res = subprocess.run(cmd, env=env, cwd=cwd, capture_output=True)
    out = res.stdout.decode(errors="replace")
    if res.returncode != 0:
        raise RuntimeError(f"{' '.join(cmd[:4])} failed ({res.returncode}):\n{out}{res.stderr.decode(errors='replace')}")
    return out


# --------------------------------------------------------------------------------------------- databases

class Database:
    def __init__(self, engine: str, name: str, side_dir: Path):
        self.engine, self.name, self.file = engine, name, side_dir / "koel.sqlite"

    def env(self, rust: bool = False) -> dict[str, str]:
        if self.engine == "sqlite":
            env = dict(DB_CONNECTION="sqlite", DB_DATABASE=str(self.file))
            url = f"sqlite://{self.file}?mode=rwc"
        elif self.engine == "mariadb":
            env = dict(DB_CONNECTION="mariadb" if rust else "mysql", DB_HOST="127.0.0.1", DB_PORT="3306",
                       DB_DATABASE=self.name, DB_USERNAME="koel", DB_PASSWORD="koel")
            url = f"mariadb://koel:koel@127.0.0.1:3306/{self.name}"
        else:
            env = dict(DB_CONNECTION="pgsql", DB_HOST="127.0.0.1", DB_PORT="5432", DB_DATABASE=self.name,
                       DB_USERNAME="koel", DB_PASSWORD="koel")
            url = f"postgres://koel:koel@127.0.0.1:5432/{self.name}"
        # DATABASE_URL replaces the DB_* keys in the Rust app; older orbs still have one in rust/.env.
        return {**env, "DATABASE_URL": url} if rust else env

    def reset(self) -> None:
        if self.engine == "sqlite":
            self.file.unlink(missing_ok=True)
            self.file.touch()
        elif self.engine == "mariadb":
            self._mariadb(f"DROP DATABASE IF EXISTS {self.name}; CREATE DATABASE {self.name} "
                          "CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci", db=None)
        else:
            pg = {**os.environ, "PGPASSWORD": "koel"}
            run(["dropdb", "--if-exists", "--force", "-h", "127.0.0.1", "-U", "koel", self.name], env=pg)
            run(["createdb", "-h", "127.0.0.1", "-U", "koel", self.name], env=pg)

    def rows(self, table: str) -> list[dict[str, Any]]:
        if self.engine == "sqlite":
            con = sqlite3.connect(self.file)
            con.row_factory = sqlite3.Row
            try:
                return [dict(r) for r in con.execute(f'SELECT * FROM "{table}"')]
            finally:
                con.close()
        if self.engine == "mariadb":
            cols = self._mariadb("SELECT GROUP_CONCAT(CONCAT('''', column_name, ''',`', column_name, '`')) FROM "
                                 f"information_schema.columns WHERE table_schema = '{self.name}' "
                                 f"AND table_name = '{table}'").strip()
            out = self._mariadb(f"SELECT JSON_OBJECT({cols}) FROM `{table}`")
        else:
            out = run(["psql", "-h", "127.0.0.1", "-U", "koel", "-At", "-c", f'SELECT row_to_json(t) FROM "{table}" t',
                       self.name], env={**os.environ, "PGPASSWORD": "koel"})
        return [json.loads(line) for line in out.splitlines() if line.strip()]

    def execute(self, sql: str) -> None:
        if self.engine == "sqlite":
            con = sqlite3.connect(self.file)
            con.executescript(sql)
            con.commit()
            con.close()
        elif self.engine == "mariadb":
            self._mariadb(sql)
        else:
            run(["psql", "-h", "127.0.0.1", "-U", "koel", "-q", "-v", "ON_ERROR_STOP=1", "-c", sql, self.name],
                env={**os.environ, "PGPASSWORD": "koel"})

    def _mariadb(self, sql: str, db: str | None = "") -> str:
        return run(["mariadb", "-ukoel", "-pkoel", "-h127.0.0.1", "-N", "-B", "-r",
                    *([db or self.name] if db is not None else []), "-e", sql])


# ------------------------------------------------------------------------------------------------- sides

class Side:
    """One scan: a fresh database, PHP storage and image directory, then koel:scan by PHP or Rust."""

    def __init__(self, kind: str, label: str, engine: str, media: Path, jobs: int):
        self.kind, self.label, self.media, self.jobs = kind, label, media, jobs
        self.dir = STATE / engine / label
        self.db = Database(engine, f"koel_scan_{label}", self.dir)
        self.images = self.dir / "images"

    def env(self, rust: bool = False) -> dict[str, str]:
        # Image paths are relative to the app's public directory, as PHP's public_path() joins them. Rust's is the
        # repository's public directory, which it shares with PHP, not rust/public.
        public = (REPO if rust else LEGACY) / "public"
        return {**os.environ, **self.db.env(rust), "APP_ENV": "local", "MEDIA_PATH": str(self.media),
                "LARAVEL_STORAGE_PATH": str(self.dir / "storage"), "QUEUE_CONNECTION": "sync",
                "CACHE_DRIVER": "file", "STORAGE_DRIVER": "local", "IMAGE_STORAGE_DRIVER": "local",
                "IMAGE_STORAGE_DIR": os.path.relpath(self.images, public), "KOEL_LEGACY_DIR": str(LEGACY)}

    def prepare(self) -> None:
        shutil.rmtree(self.dir, ignore_errors=True)
        for d in ["framework/cache/data", "framework/sessions", "framework/views", "logs", "app/public",
                  "search-indexes"]:
            (self.dir / "storage" / d).mkdir(parents=True)
        self.images.mkdir(parents=True)
        self.db.reset()
        # The legacy app creates the schema, seed rows, first admin and media_path setting for both sides.
        # koel:init's storage:link points the worktree's public/storage at LARAVEL_STORAGE_PATH, which takes the
        # dev legacy app and the images both apps share away from them, so the link is put back.
        link = LEGACY / "public" / "storage"
        target = os.readlink(link) if link.is_symlink() else None
        try:
            out = run(["php", "artisan", "koel:init", "--no-interaction", "--no-assets", "--no-scheduler"],
                      env=self.env(), cwd=LEGACY)
        finally:
            if target is not None and not (link.is_symlink() and os.readlink(link) == target):
                link.unlink(missing_ok=True)
                link.symlink_to(target)
        if "ERROR" in out:
            raise RuntimeError(out)

    def scan(self) -> dict[str, int]:
        args = [RUST_SCAN, "--force", "--no-interaction", f"--jobs={self.jobs}"]
        if self.kind == "php":
            out = run(["php", "artisan", *args], env=self.env(), cwd=LEGACY)
        else:
            run([str(RUST_BIN), "migrate", "--force"], env=self.env(rust=True), cwd=RUST)
            out = run([str(RUST_BIN), *args], env=self.env(rust=True), cwd=RUST)
        (self.dir / "scan.log").write_text(out)
        return scan_summary(out)


def scan_summary(out: str) -> dict[str, int]:
    text = re.sub(r"\x1b\[[0-9;]*m", "", out)
    summary = {}
    for key, label in [("new_or_updated", "new or updated song"), ("unchanged", "unchanged song"),
                       ("invalid", "invalid file")]:
        m = re.search(rf"(\d+)\s+{label}", text)
        summary[key] = int(m.group(1)) if m else None
    return summary


def rust_has(command: str) -> bool:
    if not RUST_BIN.exists():
        return False
    # `help` also finds hidden commands, such as parity:scan-tags, which `list` leaves out.
    return subprocess.run([str(RUST_BIN), "help", command], cwd=RUST, capture_output=True).returncode == 0


# ------------------------------------------------------------------------------------------------- dumps

def image_info(root: Path, name: str | None) -> dict[str, Any] | None:
    if not name:
        return None
    path = root / name
    if not path.is_file():
        return {"exists": False}
    out = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height",
                          "-of", "json", str(path)], capture_output=True).stdout
    streams = json.loads(out or b"{}").get("streams") or [{}]
    return {"exists": True, "width": streams[0].get("width"), "height": streams[0].get("height")}


def dump(side: Side, summary: dict[str, int]) -> dict[str, Any]:
    db, media = side.db, str(side.media)
    rel = lambda p: p.replace(media, "<media>", 1) if isinstance(p, str) else p  # noqa: E731
    users = {u["id"]: u["email"] for u in db.rows("users")}
    artists = {a["id"]: a for a in db.rows("artists")}
    albums = {a["id"]: a for a in db.rows("albums")}
    folders = {f["id"]: f for f in db.rows("folders")}
    genres = {g["id"]: g["name"] for g in db.rows("genres")}
    songs = {s["id"]: s for s in db.rows("songs")}
    drop = {"id", "public_id", "created_at", "updated_at"}

    def artist_key(aid: Any) -> str | None:
        a = artists.get(aid)
        return f"{a['name']} [{users.get(a['user_id'])}]" if a else None

    def album_key(aid: Any) -> str | None:
        a = albums.get(aid)
        return f"{a['name']} / {artist_key(a['artist_id'])}" if a else None

    out: dict[str, Any] = {"scan_summary": summary, "artists": {}, "albums": {}, "songs": {}, "folders": {},
                           "genres": sorted(genres.values()), "genre_song": []}
    for a in artists.values():
        row = {k: v for k, v in a.items() if k not in drop}
        row["user_id"] = users.get(a["user_id"])
        row["image"] = image_info(side.images, a["image"])
        out["artists"][artist_key(a["id"])] = row
    for a in albums.values():
        row = {k: v for k, v in a.items() if k not in drop}
        row["user_id"] = users.get(a["user_id"])
        row["artist_id"] = artist_key(a["artist_id"])
        row["cover"] = image_info(side.images, a["cover"])
        row["small_cover"] = image_info(side.images, a["small_cover"])
        out["albums"][album_key(a["id"])] = row
    for f in folders.values():
        parent = folders.get(f["parent_id"])
        out["folders"][rel(f["path"])] = {"parent": rel(parent["path"]) if parent else None, "hash": f["hash"]}
    for s in songs.values():
        row = {k: rel(v) for k, v in s.items() if k not in drop}
        row["owner_id"] = users.get(s["owner_id"])
        row["album_id"] = album_key(s["album_id"])
        row["artist_id"] = artist_key(s["artist_id"])
        row["folder_id"] = rel(folders[s["folder_id"]]["path"]) if s["folder_id"] in folders else s["folder_id"]
        row["is_public"] = bool(row["is_public"]) if row["is_public"] is not None else None
        out["songs"][rel(s["path"])] = row
    out["genre_song"] = sorted([rel(songs[gs["song_id"]]["path"]), genres[gs["genre_id"]]]
                               for gs in db.rows("genre_song"))
    if side.jobs > 1:
        # Parallel PHP scans set these from whichever song lands first, and concurrent workers sometimes lose a
        # cover or MBID altogether (seen in the PHP-against-PHP control), so they are not comparable.
        out["masked_with_jobs"] = PARALLEL_MASKED
        for table, cols in PARALLEL_MASKED.items():
            for row in out[table].values():
                for col in cols:
                    row.pop(col, None)
    return out


# -------------------------------------------------------------------------------------------------- diff

def normalize_number(value: Any) -> Any:
    # Engines return DECIMAL/float columns as strings or numbers; compare them as numbers.
    if isinstance(value, str) and re.fullmatch(r"-?\d+\.\d+", value):
        return float(value)
    return value


def diff(a: Any, b: Any, path: str = "") -> list[str]:
    a, b = normalize_number(a), normalize_number(b)
    if isinstance(a, dict) and isinstance(b, dict):
        problems = []
        for key in sorted(set(a) | set(b), key=str):
            where = f"{path}.{key}" if path else str(key)
            if key not in a:
                problems.append(f"{where}: only in B: {json.dumps(b[key], ensure_ascii=False)[:200]}")
            elif key not in b:
                problems.append(f"{where}: only in A: {json.dumps(a[key], ensure_ascii=False)[:200]}")
            else:
                problems += diff(a[key], b[key], where)
        return problems
    if isinstance(a, list) and isinstance(b, list) and path.split(".")[-1] in {"genre_song", "genres"}:
        sa, sb = {json.dumps(x, ensure_ascii=False) for x in a}, {json.dumps(x, ensure_ascii=False) for x in b}
        return [f"{path}: only in A: {x}" for x in sorted(sa - sb)] + [f"{path}: only in B: {x}" for x in sorted(sb - sa)]
    if path.split(".")[-1] == "length" and isinstance(a, (int, float)) and isinstance(b, (int, float)):
        return [] if abs(a - b) <= LENGTH_TOLERANCE else [f"{path}: A {a}, B {b} (more than {LENGTH_TOLERANCE} s)"]
    if isinstance(a, (int, float)) and isinstance(b, (int, float)) and not isinstance(a, bool) \
            and not isinstance(b, bool):
        return [] if float(a) == float(b) else [f"{path}: A {a}, B {b}"]
    if a != b:
        return [f"{path}: A {json.dumps(a, ensure_ascii=False)[:300]}, B {json.dumps(b, ensure_ascii=False)[:300]}"]
    return []


def write(path: Path, data: Any) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2, sort_keys=True, ensure_ascii=False) + "\n")


def report(label: str, problems: list[str], out_dir: Path) -> None:
    (out_dir / "diff.txt").write_text("\n".join(problems) + ("\n" if problems else ""))
    log(f"{label}: {'no differences' if not problems else f'{len(problems)} difference(s)'}")
    for p in problems[:40]:
        log(f"  {p}")
    if len(problems) > 40:
        log(f"  ... {len(problems) - 40} more in {out_dir / 'diff.txt'}")


# ----------------------------------------------------------------------------------------------- modes

def scan_mode(args: argparse.Namespace) -> int:
    rust_missing = args.b == "rust" and not rust_has(RUST_SCAN)
    if rust_missing:
        log(f"Rust side: MISSING (rust/target/debug/koel has no `{RUST_SCAN}` command); running the PHP side only")
    status = 0
    for engine in args.engine:
        sides = [Side("php", "php", engine, args.media, args.jobs)]
        if not rust_missing:
            sides.append(Side(args.b, "rust" if args.b == "rust" else "php2", engine, args.media, args.jobs))
        dumps = []
        for side in sides:
            log(f"[{engine}] {side.label}: init and koel:scan --force --jobs={args.jobs} {args.media}")
            side.prepare()
            summary = side.scan()
            if side is sides[-1] and len(sides) == 2:
                for sql in args.plant:
                    side.db.execute(sql)
            data = dump(side, summary)
            write(STATE / engine / f"{side.label}.json", data)
            log(f"[{engine}] {side.label}: {summary}, {len(data['songs'])} songs, {len(data['albums'])} albums, "
                f"{len(data['artists'])} artists, {len(data['folders'])} folders, {len(data['genres'])} genres")
            dumps.append(data)
        if len(dumps) == 2:
            problems = diff(dumps[0], dumps[1])
            report(f"[{engine}] A=php B={sides[1].label}", problems, STATE / engine)
            status = status or (1 if problems else 0)
    return 2 if rust_missing and status == 0 else status


def collect_files(media: Path) -> list[str]:
    # koel's accepted extensions (config/koel.php supported_mime_types), as PHP's DirectoryScanner gathers them.
    exts = run(["php", "artisan", "tinker", "--execute=echo implode(',', collect_accepted_audio_extensions());"],
               cwd=LEGACY).strip().split(",")
    pattern = re.compile(r"\.(" + "|".join(map(re.escape, exts)) + r")$", re.I)
    return sorted(str(p.resolve()) for p in media.rglob("*") if p.is_file() and pattern.search(p.name))


def tags_mode(args: argparse.Namespace) -> int:
    files = collect_files(args.media)
    out_dir = STATE / "tags"
    php = json.loads(run(["php", str(HERE / "php-tags.php"), *files], cwd=LEGACY,
                         env={**os.environ, "KOEL_LEGACY_DIR": str(LEGACY)}))
    write(out_dir / "php.json", php)
    media = str(args.media.resolve())
    for r in php:
        name = r["path"].replace(media + "/", "")
        if "error" in r:
            print(f"{name}\tERROR {r['error']}")
        else:
            i = r["info"]
            shown = {k: i[k] for k in ["title", "artist", "album", "albumartist", "track", "track_label", "disc",
                                       "year", "genre", "length", "mime_type", "title_sort", "mbid"] if i[k]}
            if i["lyrics"]:
                shown["lyrics"] = i["lyrics"][:40]
            if i["cover"]:
                shown["cover"] = i["cover"]
            print(f"{name}\t{json.dumps(shown, ensure_ascii=False)}")
    if not rust_has(RUST_TAGS):
        log(f"PHP read {len(php)} files ({sum('error' in r for r in php)} rejected); written to {out_dir / 'php.json'}")
        log(f"Rust side: MISSING (rust/target/debug/koel has no `{RUST_TAGS}` command)")
        return 2
    rust = json.loads(run([str(RUST_BIN), RUST_TAGS, *files], cwd=RUST))
    write(out_dir / "rust.json", rust)

    def key(rows: list[dict]) -> dict[str, Any]:
        result = {}
        for r in rows:
            if "error" in r:
                result[r["path"]] = {"rejected": True}
            else:
                info = {k: v for k, v in r["info"].items() if k != "hash"}
                result[r["path"]] = {"rejected": False, **info}
        return result

    problems = diff(key(php), key(rust))
    report("tags-only A=php B=rust", problems, out_dir)
    return 1 if problems else 0


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--engine", action="append", choices=ENGINES, help="repeatable; default: all three")
    p.add_argument("--media", type=Path, default=FIXTURES, help="directory to scan (default: the audio fixtures)")
    p.add_argument("--jobs", type=int, default=1, help="koel:scan --jobs on both sides (default 1)")
    p.add_argument("--control", action="store_const", dest="b", const="php", default="rust",
                   help="side B is a second fresh PHP run instead of Rust")
    p.add_argument("--tags-only", action="store_true", help="diff FileScanner::scan() output instead of rows")
    p.add_argument("--plant", action="append", default=[], metavar="SQL",
                   help="run this SQL on side B's database before dumping it, to prove a difference fails the run")
    p.add_argument("--no-build", action="store_true", help="do not run cargo build first")
    args = p.parse_args()
    args.engine = args.engine or ENGINES
    args.media = args.media.resolve()
    if not args.no_build and (args.b == "rust" or args.tags_only):
        log("building the Rust app ...")
        run(["cargo", "build", "-q"], cwd=RUST)
    return tags_mode(args) if args.tags_only else scan_mode(args)


if __name__ == "__main__":
    sys.exit(main())
