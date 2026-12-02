#!/usr/bin/env -S uv run -q --with mutagen==1.47.0 python3
"""Regenerate rust/tests/fixtures/audio, the extended audio fixtures of the scan parity check (#106).

The fixtures are committed; run this only to change them, then rerun `scripts/parity/scan/run.py --tags-only`
and commit both. Audio comes from ffmpeg (sine tones, bit-exact, no encoder tags), except Musepack (mpcenc,
Debian `musepack-tools`) and Monkey's Audio (`mac`, built once from the pinned SDK into ~/.cache), which ffmpeg
cannot encode. Tags are written with mutagen. Files never go into tests/songs: PHP tests count the files there.

    scripts/parity/scan/generate-fixtures.py [OUT_DIR]
"""

from __future__ import annotations

import hashlib
import os
import random
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile
from pathlib import Path

from mutagen import apev2, asf, flac, id3, mp4, oggopus, oggvorbis
from mutagen.aiff import AIFF

REPO = Path(__file__).resolve().parents[3]
OUT = Path(sys.argv[1]) if len(sys.argv) > 1 else REPO / "rust" / "tests" / "fixtures" / "audio"
CACHE = Path.home() / ".cache" / "scan-fixtures"
MAC_SDK = ("https://monkeysaudio.com/files/MAC_1350_SDK.zip",
           "64a347668211efbc564a8543b28be612895caddf0a5f317b9404255fcffc0be1")

ARTIST = "Fixture Artist"
MB = {  # fixed MusicBrainz IDs
    "track": "8f1e0a2c-6b0e-4a43-9d3c-1c2b5a7e9f01",
    "album": "3b9c6d1e-2f4a-4c8b-8e7d-5a6b7c8d9e02",
    "artist": "c1d2e3f4-a5b6-4c7d-8e9f-0a1b2c3d4e03",
    "albumartist": "d4e5f6a7-b8c9-4d0e-9f1a-2b3c4d5e6f04",
}


def sh(*cmd: str | Path) -> None:
    subprocess.run([str(c) for c in cmd], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)


def ffmpeg(out: Path, *args: str, seconds: float = 1.5, freq: int = 440, channels: int = 1) -> Path:
    out.parent.mkdir(parents=True, exist_ok=True)
    sh("ffmpeg", "-y", "-v", "error", "-f", "lavfi", "-i", f"sine=frequency={freq}:sample_rate=44100:duration={seconds}",
       "-ac", str(channels), "-map_metadata", "-1", "-fflags", "+bitexact", "-flags:a", "+bitexact", *args, out)
    return out


def image(out: Path, width: int, height: int, color: str) -> Path:
    out.parent.mkdir(parents=True, exist_ok=True)
    sh("ffmpeg", "-y", "-v", "error", "-f", "lavfi", "-i", f"color=c={color}:s={width}x{height}", "-frames:v", "1",
       "-fflags", "+bitexact", "-flags", "+bitexact", out)
    return out


def mac_binary() -> Path:
    found = shutil.which("mac")
    if found:
        return Path(found)
    binary = CACHE / "mac"
    if binary.exists():
        return binary
    CACHE.mkdir(parents=True, exist_ok=True)
    src = Path(tempfile.mkdtemp(prefix="mac-sdk-"))
    data = urllib.request.urlopen(MAC_SDK[0]).read()
    if hashlib.sha256(data).hexdigest() != MAC_SDK[1]:
        raise SystemExit(f"checksum mismatch for {MAC_SDK[0]}")
    (src / "sdk.zip").write_bytes(data)
    zipfile.ZipFile(src / "sdk.zip").extractall(src)
    cmake = ["uvx", "--from", "cmake==3.31.6", "cmake"]
    sh(*cmake, "-S", src, "-B", src / "build", "-DCMAKE_BUILD_TYPE=Release")
    sh(*cmake, "--build", src / "build", "-j2")
    shutil.copy(src / "build" / "mac", binary)
    shutil.rmtree(src)
    return binary


def mp3(out: Path, **kw) -> Path:
    return ffmpeg(out, "-c:a", "libmp3lame", "-b:a", "128k", "-id3v2_version", "0", "-write_id3v1", "0", **kw)


def id3_tags(path: Path, frames: list, version: int = 4) -> None:
    tags = id3.ID3()
    for frame in frames:
        tags.add(frame)
    tags.save(path, v1=0, v2_version=version)


def basic_frames(title: str, album: str, track: str = "1", artist: str = ARTIST, year: str = "2020",
                 genre: str = "Electronic") -> list:
    return [id3.TIT2(encoding=3, text=title), id3.TPE1(encoding=3, text=artist), id3.TALB(encoding=3, text=album),
            id3.TRCK(encoding=3, text=track), id3.TDRC(encoding=3, text=year), id3.TCON(encoding=3, text=genre)]


def id3v1(path: Path, title: bytes, artist: bytes, album: bytes, year: bytes, track: int, genre: int) -> None:
    def field(value: bytes, size: int) -> bytes:
        return value[:size].ljust(size, b"\0")
    tag = b"TAG" + field(title, 30) + field(artist, 30) + field(album, 30) + field(year, 4) + field(b"", 28) \
        + b"\0" + bytes([track, genre])
    with open(path, "ab") as f:
        f.write(tag)


def vorbis_fields(title: str, album: str, track: str) -> dict[str, str]:
    return {"title": title, "artist": ARTIST, "album": album, "tracknumber": track, "date": "2021",
            "genre": "Ambient", "discnumber": "1"}


def apev2_tags(path: Path, title: str, track: str) -> None:
    tags = apev2.APEv2()
    for key, value in {"Title": title, "Artist": ARTIST, "Album": "Formats", "Track": track, "Year": "2022",
                       "Genre": "Jazz"}.items():
        tags[key] = value
    tags.save(path)


def formats(d: Path, cover_png: bytes) -> None:
    """One file per container koel accepts beyond MP3, all on the album "Formats"."""
    f = ffmpeg(d / "aac.m4a", "-c:a", "aac", "-b:a", "96k", seconds=1.25)
    m = mp4.MP4(f)
    m.tags = mp4.MP4Tags()
    m.tags.update({"\xa9nam": ["AAC in M4A"], "\xa9ART": [ARTIST], "\xa9alb": ["Formats"], "aART": [ARTIST],
                   "trkn": [(1, 10)], "disk": [(1, 1)], "\xa9day": ["2021"], "\xa9gen": ["Ambient"],
                   "sonm": ["M4A Sort Title"], "covr": [mp4.MP4Cover(cover_png, mp4.MP4Cover.FORMAT_PNG)],
                   "----:com.apple.iTunes:MusicBrainz Album Id": [mp4.MP4FreeForm(MB["album"].encode())]})
    m.save()

    f = ffmpeg(d / "opus.opus", "-c:a", "libopus", "-b:a", "48k", seconds=1.75)
    o = oggopus.OggOpus(f)
    o.update(vorbis_fields("Opus", "Formats", "2"))
    o.save()

    f = ffmpeg(d / "vorbis.ogg", "-c:a", "libvorbis", "-q:a", "2", seconds=2.0)
    o = oggvorbis.OggVorbis(f)
    o.update({**vorbis_fields("Ogg Vorbis", "Formats", "3"), "musicbrainz_trackid": MB["track"],
              "musicbrainz_albumid": MB["album"], "musicbrainz_artistid": MB["artist"],
              "musicbrainz_albumartistid": MB["albumartist"], "albumartist": ARTIST})
    o.save()

    f = ffmpeg(d / "flac.flac", "-c:a", "flac", seconds=1.5)
    fl = flac.FLAC(f)
    fl.update({**vorbis_fields("FLAC", "Formats", "4"), "titlesort": "The FLAC Sort", "lyrics": "FLAC lyrics"})
    pic = flac.Picture()
    pic.type, pic.mime, pic.width, pic.height, pic.depth, pic.data = 3, "image/png", 32, 32, 24, \
        image_bytes(32, 32, "green", "png")
    fl.add_picture(pic)
    fl.save()

    ffmpeg(d / "wav.wav", "-c:a", "pcm_s16le", "-metadata", "title=WAV", "-metadata", f"artist={ARTIST}",
           "-metadata", "album=Formats", "-metadata", "track=5", "-metadata", "genre=Classical", seconds=1.0)

    f = ffmpeg(d / "aiff.aiff", "-c:a", "pcm_s16be", seconds=1.1)
    a = AIFF(f)
    a.add_tags()
    for frame in basic_frames("AIFF", "Formats", "6", genre="Classical"):
        a.tags.add(frame)
    a.save(v2_version=3)

    wav = ffmpeg(d / "_ape.wav", "-c:a", "pcm_s16le", seconds=1.2)
    sh(mac_binary(), wav, d / "ape.ape", "-c2000")
    wav.unlink()
    apev2_tags(d / "ape.ape", "Monkey's Audio", "7")

    wav = ffmpeg(d / "_wv.wav", "-c:a", "pcm_s16le", seconds=1.3)
    sh("wavpack", "-q", "-y", wav, "-o", d / "wavpack.wv")
    wav.unlink()
    apev2_tags(d / "wavpack.wv", "WavPack", "8")

    wav = ffmpeg(d / "_mpc.wav", "-c:a", "pcm_s16le", seconds=1.4)
    sh("mpcenc", "--silent", "--overwrite", wav, d / "musepack.mpc")
    wav.unlink()
    apev2_tags(d / "musepack.mpc", "Musepack", "9")

    f = ffmpeg(d / "wma.wma", "-c:a", "wmav2", "-b:a", "64k", seconds=1.6)
    w = asf.ASF(f)
    w.tags["Title"] = "WMA"
    w.tags["Author"] = ARTIST
    w.tags["WM/AlbumTitle"] = "Formats"
    w.tags["WM/TrackNumber"] = "10"
    w.tags["WM/Year"] = "2023"
    w.tags["WM/Genre"] = "Blues"
    w.save()


def image_bytes(width: int, height: int, color: str, ext: str) -> bytes:
    with tempfile.TemporaryDirectory() as tmp:
        return image(Path(tmp) / f"i.{ext}", width, height, color).read_bytes()


def mp3s(d: Path, cover_jpg: bytes) -> None:
    f = mp3(d / "id3v1-only.mp3", seconds=1.0)
    id3v1(f, b"ID3v1 Only", ARTIST.encode(), b"Tag Versions", b"1999", 3, 17)

    f = mp3(d / "id3v23.mp3", seconds=1.25)
    id3_tags(f, basic_frames("ID3v2.3", "Tag Versions", "1/3", year="2003")
             + [id3.TPOS(encoding=1, text="2/2"), id3.TPE2(encoding=1, text="Tag Album Artist")], version=3)

    f = mp3(d / "id3v24.mp3", seconds=1.5)
    id3_tags(f, basic_frames("ID3v2.4", "Tag Versions", "2/3", year="2004-05-06")
             + [id3.TPE2(encoding=3, text="Tag Album Artist")])

    f = ffmpeg(d / "vbr-no-xing.mp3", "-c:a", "libmp3lame", "-q:a", "2", "-write_xing", "0", "-id3v2_version", "0",
               "-write_id3v1", "0", seconds=3.0, freq=220, channels=2)
    id3_tags(f, basic_frames("VBR Without Xing", "VBR"))

    f = mp3(d / "html-entities.mp3", seconds=1.0)
    id3_tags(f, [id3.TIT2(encoding=3, text="Rock &amp; Roll &#8211; Live"),
                 id3.TPE1(encoding=3, text="Simon &amp; Garfunkel"), id3.TALB(encoding=3, text="Caf&eacute; Sessions"),
                 id3.TCON(encoding=3, text="R&amp;B"), id3.TSOT(encoding=3, text="The &quot;Sort&quot;"),
                 id3.USLT(encoding=3, lang="eng", desc="", text="Fish &amp; chips &lt;3")])

    # getID3 decodes ISO-8859-1 frames as Latin-1; GB18030 bytes there come out as mojibake that TagFixer repairs.
    gb = lambda s: s.encode("gb18030").decode("latin-1")  # noqa: E731
    f = mp3(d / "non-utf8-gb18030.mp3", seconds=1.0)
    id3_tags(f, [id3.TIT2(encoding=0, text=gb("我的歌")), id3.TPE1(encoding=0, text=gb("安妮")),
                 id3.TALB(encoding=0, text=gb("中文专辑")), id3.TCON(encoding=0, text="Pop")], version=3)
    f = mp3(d / "non-utf8-id3v1.mp3", seconds=1.0)
    id3v1(f, "安妮的歌".encode("gb18030"), "Renée Noël".encode("cp1252"), "Café Crème".encode("cp1252"), b"2001",
          1, 13)

    f = mp3(d / "sort-tags.mp3", seconds=1.0)
    id3_tags(f, basic_frames("The Sorted Song", "The Sorted Album")
             + [id3.TSOT(encoding=3, text="Sorted Song, The"), id3.TSOP(encoding=3, text="Artist, Fixture"),
                id3.TSOA(encoding=3, text="Sorted Album, The"), id3.TSO2(encoding=3, text="Album Artist, Sorted")])
    f = mp3(d / "untagged-sort.mp3", seconds=1.0)
    id3_tags(f, basic_frames("The Untagged Sort", "The Sorted Album", "2"))

    f = mp3(d / "musicbrainz.mp3", seconds=1.0)
    id3_tags(f, basic_frames("MusicBrainz", "MusicBrainz Album")
             + [id3.UFID(owner="http://musicbrainz.org", data=MB["track"].encode()),
                id3.TPE2(encoding=3, text="MB Album Artist"),
                id3.TXXX(encoding=3, desc="MusicBrainz Album Id", text=MB["album"]),
                id3.TXXX(encoding=3, desc="MusicBrainz Artist Id", text=MB["artist"]),
                id3.TXXX(encoding=3, desc="MusicBrainz Album Artist Id", text=MB["albumartist"]),
                id3.TXXX(encoding=3, desc="MusicBrainz Release Track Id", text="00000000-0000-0000-0000-000000000000")])

    f = mp3(d / "embedded-cover.mp3", seconds=1.0)
    id3_tags(f, basic_frames("Embedded Cover", "Embedded Cover Album")
             + [id3.APIC(encoding=3, mime="image/jpeg", type=3, desc="Cover", data=cover_jpg)])

    for name, artist, track in [("compilation-1.mp3", "Compilation Artist One", "1"),
                                ("compilation-2.mp3", "Compilation Artist Two", "2")]:
        f = mp3(d / name, seconds=1.0)
        id3_tags(f, basic_frames(name[:-4].title(), "Compilation Without Album Artist", track, artist=artist)
                 + [id3.TCMP(encoding=3, text="1")])


def vinyl(d: Path) -> None:
    for name, track in [("side-b2.mp3", "B2/12"), ("side-a1.mp3", "A1"), ("side-a2.mp3", "A2"),
                        ("side-aa1.mp3", "AA1")]:
        f = mp3(d / name, seconds=1.0)
        id3_tags(f, basic_frames(f"Side {track}", "Vinyl Album", track))


def lyrics(d: Path) -> None:
    # getID3 misreads UTF-8 SYLT text (it loses the first byte of each later line); Latin-1 reads cleanly.
    for name, encoding, track in [("sylt-latin1.mp3", 0, "1"), ("sylt-utf8.mp3", 3, "4")]:
        f = mp3(d / name, seconds=1.0)
        id3_tags(f, basic_frames(f"Synced Lyrics {name[5:-4]}", "Lyrics", track)
                 + [id3.SYLT(encoding=encoding, lang="eng", format=2, type=1, desc="",
                             text=[("First line", 0), ("Second line", 1500), ("Third line", 62_250)]),
                    id3.USLT(encoding=3, lang="eng", desc="", text="Unsynced fallback")])
    f = mp3(d / "uslt.mp3", seconds=1.0)
    id3_tags(f, basic_frames("Unsynced Lyrics", "Lyrics", "2")
             + [id3.USLT(encoding=3, lang="eng", desc="", text="Line one\nLine two")])
    f = mp3(d / "sidecar.mp3", seconds=1.0)
    id3_tags(f, basic_frames("Sidecar Lyrics", "Lyrics", "3"))
    (d / "sidecar.lrc").write_text("[ar:Fixture Artist]\n[00:00.00]Sidecar first line\n[00:01.20]Sidecar second line\n")


def covers(d: Path) -> None:
    f = mp3(d / "folder-jpg" / "track.mp3", seconds=1.0)
    id3_tags(f, basic_frames("Folder JPG", "Folder JPG Album"))
    image(d / "folder-jpg" / "folder.jpg", 80, 60, "blue")
    f = mp3(d / "cover-png" / "track.mp3", seconds=1.0)
    id3_tags(f, basic_frames("Cover PNG", "Cover PNG Album"))
    image(d / "cover-png" / "cover.png", 30, 40, "yellow")


def broken(d: Path) -> None:
    d.mkdir(parents=True, exist_ok=True)
    # getID3 finds a frame sync in these random bytes and accepts the file with a 37 ms length.
    rng = random.Random(106)
    (d / "random-bytes.mp3").write_bytes(bytes(rng.getrandbits(8) for _ in range(4096)))
    # The rest are rejected: no bytes, not audio, and ffmpeg's WavPack (no RIFF header, so getID3 finds no length).
    (d / "empty.mp3").write_bytes(b"")
    (d / "not-audio.flac").write_text("This is not a FLAC file.\n")
    f = ffmpeg(d / "wavpack-ffmpeg.wv", "-c:a", "wavpack", seconds=1.0)
    apev2_tags(f, "WavPack from ffmpeg", "1")


def main() -> None:
    for tool in ["ffmpeg", "mpcenc", "wavpack"]:
        if not shutil.which(tool):
            raise SystemExit(f"{tool} is missing (sudo apt-get install musepack-tools wavpack)")
    shutil.rmtree(OUT, ignore_errors=True)
    OUT.mkdir(parents=True)
    formats(OUT / "formats", image_bytes(48, 64, "purple", "png"))
    mp3s(OUT / "mp3", image_bytes(64, 48, "red", "jpg"))
    vinyl(OUT / "vinyl")
    lyrics(OUT / "lyrics")
    covers(OUT / "covers")
    broken(OUT / "broken")
    total = sum(p.stat().st_size for p in OUT.rglob("*") if p.is_file())
    print(f"wrote {sum(1 for p in OUT.rglob('*') if p.is_file())} files, {total // 1024} KiB, to {OUT}")


if __name__ == "__main__":
    os.umask(0o022)
    main()
