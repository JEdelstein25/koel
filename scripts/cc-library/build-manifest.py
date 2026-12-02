#!/usr/bin/env python3
"""Regenerate manifest.json and ATTRIBUTION.md from the Internet Archive releases listed in ITEMS.

Every release is a netlabel album under a Creative Commons Attribution (BY) or Attribution-ShareAlike (BY-SA)
licence, which allow copying and redistribution, including commercially, with attribution. The manifest pins each
file's size and MD5 so seed.py fetches exactly the same bytes later. Run this only to change the set:

    scripts/cc-library/build-manifest.py
"""

from __future__ import annotations

import json
import re
import sys
import time
import urllib.parse
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent

# Internet Archive identifiers (https://archive.org/details/<id>), chosen for a mix of genres, multi-artist
# compilations, non-ASCII tags, and licences.
ITEMS = [
    # CC BY 2.0 / 2.5
    "USR-002", "USR-007", "USR-008", "USR-010", "USR-012", "USR-014", "USR-017", "USR-021",
    "mt006", "mt007", "mt009", "mt010", "Jade_Furnace_I", "Generative_I", "EAR014", "acediamusic038",
    "Seetyca_Suite", "laconia002_coldcolours", "treetrunk008", "ndn025", "Infiltration_Lab_-_Ioctl", "BBR006",
    # CC BY 3.0
    "NicolasFalcon-NicolasFalconaaahh011", "onmp163", "BLUnderwood_Geo_Sync_Deluxe", "mt012",
    "Various_Artists_-_Psicotropicodelia_Music_Vol._1", "WizardMasterBlastOfFrost", "bof066",
    "dig019_postwar_brutal_style", "unfound53", "prak003",
    # CC BY 4.0
    "aquatone-mental-images", "aquatone-synthetic-clouds", "derek-nigell-distant-ocean",
    "marcus-denight-legends-of-imminent", "SCL124", "okkulta-deepspacetrip", "tranz011BrazilianDubSystem-JaneiroEp",
    "enrmp262_rolemusic_-_straw_fields", "ARGREC18", "tranz017dubmastor-SegurandoAsPontas_826",
    # CC BY-SA 2.5 / 3.0 / 4.0
    "JOAT022", "alg010", "ConcordantOpposition", "EastCoastCoalition", "In_Vitro_-_Phantastico_Dogma_Remixes",
    "bud001", "nore008", "Robot_After_All_Volume_1", "onmp071", "enrcmp02_-_retork", "BLUnderwood_Techno_Prisoners",
    "aum002", "alg026", "AxBx_-_Soho", "ARGREC10", "draw_002", "AF026", "waag_rel068", "NunoAdelaida-Amentia",
    "aquatone-alpha-song", "derek-nigell-tender-twilight-of-past-years", "MNS007_VA--Colores_Aniversario",
    "Wuerfel18-dLiKdH-Freiheit_Aushalten", "tranz069Airplanemusic-Elements",
]

MAX_FILE_BYTES = 40_000_000  # skip DJ mixes and other hour-long files


def licence_name(url: str) -> str:
    m = re.search(r"creativecommons\.org/licenses/([a-z-]+)/([\d.]+)", url or "")
    if not m:
        sys.exit(f"unexpected licence URL: {url!r}")
    kind, version = m.groups()
    if kind not in ("by", "by-sa"):
        sys.exit(f"licence {url} is not BY or BY-SA")
    return f"CC {kind.upper()} {version}"


def fetch_json(url: str) -> dict:
    for attempt in range(4):
        try:
            with urllib.request.urlopen(url, timeout=60) as r:
                return json.load(r)
        except Exception:
            if attempt == 3:
                raise
            time.sleep(2 ** attempt)
    raise AssertionError


def text(value) -> str | None:
    if isinstance(value, list):
        value = ", ".join(value)
    return value.strip() if isinstance(value, str) and value.strip() else None


def main() -> None:
    releases = []
    for ident in ITEMS:
        meta = fetch_json(f"https://archive.org/metadata/{urllib.parse.quote(ident)}")
        md = meta["metadata"]
        licence_url = md.get("licenseurl")
        mp3s = [f for f in meta["files"] if "MP3" in f.get("format", "") and f["name"].lower().endswith(".mp3")]
        originals = [f for f in mp3s if f.get("source") == "original"]
        files = originals or [f for f in mp3s if f.get("format") == "VBR MP3"]
        # Old items list their 64 kbps and VBR copies as originals too; keep one file per track.
        names = {f["name"] for f in files}
        files = [f for f in files if not f["name"].endswith("_64kb.mp3")
                 and not (f["name"].endswith("_vbr.mp3") and f["name"][:-8] + ".mp3" in names)]
        tracks = [
            {
                "file": f["name"],
                "url": f"https://archive.org/download/{urllib.parse.quote(ident)}/{urllib.parse.quote(f['name'])}",
                "size": int(f["size"]),
                "md5": f["md5"],
                "title": text(f.get("title")),
                "artist": text(f.get("artist") or f.get("creator")),
                "licence": licence_name(licence_url),
            }
            for f in sorted(files, key=lambda f: f["name"])
            if int(f.get("size", 0)) <= MAX_FILE_BYTES
        ]
        if not tracks:
            sys.exit(f"{ident}: no MP3 files")
        releases.append({
            "id": ident,
            "title": text(md.get("title")),
            "creator": text(md.get("creator")),
            "date": text(md.get("date")),
            "source": f"https://archive.org/details/{ident}",
            "licence": licence_name(licence_url),
            "licence_url": licence_url,
            "tracks": tracks,
        })
        print(f"{ident}: {len(tracks)} tracks, {licence_name(licence_url)}", file=sys.stderr)

    count = sum(len(r["tracks"]) for r in releases)
    size = sum(t["size"] for r in releases for t in r["tracks"])
    manifest = {
        "about": "Creative Commons music for koel performance testing; fetch with scripts/cc-library/seed.py",
        "tracks": count,
        "bytes": size,
        "releases": releases,
    }
    (HERE / "manifest.json").write_text(json.dumps(manifest, indent=1, ensure_ascii=False) + "\n")

    lines = [
        "# Creative Commons music library: attribution",
        "",
        f"{count} tracks ({size / 1e9:.1f} GB) from {len(releases)} netlabel releases on the Internet Archive, "
        "used to give the legacy and Rust backends the same realistic library. Every release is licensed under "
        "Creative Commons Attribution (BY) or Attribution-ShareAlike (BY-SA), which allow copying and "
        "redistribution with attribution. The music is not stored in this repository; "
        "`scripts/cc-library/seed.py` downloads it from the sources below and checks each file's MD5.",
        "",
        "| Release | Artist | Licence | Tracks | Source |",
        "| --- | --- | --- | --- | --- |",
    ]
    for r in releases:
        title = (r["title"] or r["id"]).replace("|", "/")
        creator = (r["creator"] or "Various").replace("|", "/")
        lines.append(f"| {title} | {creator} | [{r['licence']}]({r['licence_url']}) | {len(r['tracks'])} | {r['source']} |")
    (HERE / "ATTRIBUTION.md").write_text("\n".join(lines) + "\n")
    print(f"{count} tracks, {size / 1e9:.2f} GB", file=sys.stderr)


if __name__ == "__main__":
    main()
