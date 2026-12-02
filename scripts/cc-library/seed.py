#!/usr/bin/env python3
"""Seed the dev library with the Creative Commons music in manifest.json, so both backends read it.

Downloads every track listed in manifest.json (checking size and MD5, skipping files already present) into
LIBRARY/cc/<release>/, links koel's test fixtures in as LIBRARY/fixtures, points the legacy app's media path at
LIBRARY, and runs koel:scan there. The legacy and Rust apps share the `koel` database, so both then see the same
songs, albums, artists and search index. Opt-in: orb setup does not run it. Running it again only fetches what is
missing and rescans.

    scripts/cc-library/seed.py                  download (about 5.6 GB) and scan
    scripts/cc-library/seed.py --releases 5     only the first 5 releases, for a quick try
    scripts/cc-library/seed.py --download-only  fetch the files without touching the database
    scripts/cc-library/seed.py --remove         point the media path back at tests/songs and rescan (keeps files)
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time
import urllib.request
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
LEGACY = Path(os.environ.get("KOEL_LEGACY_DIR", REPO.parent / "koel-legacy"))
DEFAULT_LIBRARY = Path(os.environ.get("KOEL_CC_LIBRARY", REPO.parent / "media"))


def md5_of(path: Path) -> str:
    h = hashlib.md5()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def fetch(track: dict, dest: Path) -> str:
    if dest.exists() and dest.stat().st_size == track["size"]:
        return "present"
    dest.parent.mkdir(parents=True, exist_ok=True)
    part = dest.with_name(dest.name + ".part")
    for attempt in range(5):
        try:
            with urllib.request.urlopen(track["url"], timeout=120) as r, part.open("wb") as out:
                shutil.copyfileobj(r, out, 1 << 20)
            if part.stat().st_size != track["size"] or md5_of(part) != track["md5"]:
                raise ValueError("size or MD5 does not match the manifest")
            part.rename(dest)
            return "downloaded"
        except Exception as e:  # network hiccups are common on archive.org; retry with backoff
            if attempt == 4:
                part.unlink(missing_ok=True)
                raise RuntimeError(f"{track['url']}: {e}") from e
            time.sleep(2 ** attempt)
    raise AssertionError


def artisan(*args: str) -> str:
    result = subprocess.run(["php", "artisan", *args], cwd=LEGACY, text=True, capture_output=True)
    if result.returncode != 0:
        sys.exit(f"php artisan {' '.join(args)} failed:\n{result.stdout}{result.stderr}")
    return result.stdout


def set_media_path(path: Path) -> None:
    artisan("tinker", f"--execute=App\\Models\\Setting::set('media_path', '{path}');")


def scan() -> None:
    print("Scanning with koel:scan (about 20 seconds for the full set)...", flush=True)
    started = time.monotonic()
    out = artisan("koel:scan", "--no-interaction")
    summary = [line.strip() for line in out.splitlines() if "song(s)" in line or "invalid file" in line]
    print("\n".join(summary) or out.strip())
    print(f"Scan took {time.monotonic() - started:.0f}s.")
    counts = artisan("tinker", "--execute=echo json_encode(['songs' => App\\Models\\Song::query()->whereNull('podcast_id')"
                     "->count(), 'albums' => App\\Models\\Album::query()->count(), 'artists' => "
                     "App\\Models\\Artist::query()->count()]);")
    print("Library now:", counts.strip().splitlines()[-1])


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--dir", type=Path, default=DEFAULT_LIBRARY, help=f"library root (default {DEFAULT_LIBRARY})")
    parser.add_argument("--releases", type=int, help="only the first N releases of the manifest")
    parser.add_argument("--jobs", type=int, default=6, help="parallel downloads (default 6)")
    parser.add_argument("--download-only", action="store_true", help="fetch files, leave the database alone")
    parser.add_argument("--remove", action="store_true", help="point the media path back at tests/songs and rescan")
    args = parser.parse_args()

    if args.remove:
        set_media_path(LEGACY / "tests" / "songs")
        scan()
        print(f"Files stay in {args.dir}; delete it to free the space.")
        return

    manifest = json.loads((HERE / "manifest.json").read_text())
    releases = manifest["releases"][: args.releases] if args.releases else manifest["releases"]
    cc_dir = args.dir.resolve() / "cc"
    jobs = [(t, cc_dir / r["id"] / t["file"]) for r in releases for t in r["tracks"]]
    total = sum(t["size"] for t, _ in jobs)
    print(f"{len(jobs)} tracks from {len(releases)} releases ({total / 1e9:.2f} GB) into {cc_dir}", flush=True)

    started, done, fetched, failed = time.monotonic(), 0, 0, []
    with ThreadPoolExecutor(args.jobs) as pool:
        futures = {pool.submit(fetch, t, dest): dest for t, dest in jobs}
        for future in as_completed(futures):
            done += 1
            try:
                fetched += future.result() == "downloaded"
            except Exception as e:
                failed.append(str(e))
            if done % 25 == 0 or done == len(jobs):
                print(f"  {done}/{len(jobs)} ({fetched} downloaded, {len(failed)} failed, "
                      f"{time.monotonic() - started:.0f}s)", flush=True)
    if failed:
        sys.exit("Some downloads failed:\n" + "\n".join(failed))
    shutil.copy(HERE / "ATTRIBUTION.md", cc_dir / "ATTRIBUTION.md")

    if args.download_only:
        return

    fixtures = args.dir.resolve() / "fixtures"
    if not fixtures.is_symlink():
        fixtures.symlink_to(LEGACY / "tests" / "songs")
    set_media_path(args.dir.resolve())
    scan()


if __name__ == "__main__":
    main()
