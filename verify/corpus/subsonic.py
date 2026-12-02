"""Section #9 starter: the Subsonic API. #12 grows this into all 52 endpoints with per-endpoint names."""

from parity import same_length, subsonic

CASES = [
    *(subsonic("ping", f=f) for f in ("json", None, "jsonp")),
    subsonic("ping", via="token", name="ping/token auth"),
    subsonic("ping", via="password", name="ping/password auth"),
    subsonic("ping", user=None, name="ping/missing credentials"),
    subsonic("ping", {"apiKey": "wrong"}, user=None, name="ping/wrong api key"),
    subsonic("getLicense"),
    subsonic("getMusicFolders"),
    subsonic("getArtists"),
    subsonic("getArtists", f=None),
    subsonic("getAlbum", {"id": "{{album.sakamoto}}"}),
    subsonic("getAlbum", {"id": "does-not-exist"}, name="getAlbum/unknown id"),
    subsonic("getSong", {"id": "{{song.bob_private}}"}, user="alice", name="getSong/private song of another user"),
    subsonic("getLyricsBySongId", {"id": "{{song.sigur}}"}),
    subsonic("getPlaylists"),
    subsonic("getStarred2"),
    subsonic("getInternetRadioStations"),
    subsonic("getPodcasts"),
    subsonic("search3", {"query": "Sigur"}),
    subsonic("getRandomSongs", {"size": 3}, compare="status", check=same_length("subsonic-response.randomSongs.song")),
    subsonic("noSuchEndpoint", name="unknown endpoint"),
    subsonic("stream", {"id": "{{song.file.full}}"}, f=None, compare="bytes", name="stream/whole file"),
    subsonic("stream", {"id": "{{song.file.full}}"}, f=None, compare="bytes", headers={"Range": "bytes=0-1"},
             name="stream/range"),
    subsonic("getCoverArt", {"id": "al-{{album.compilation}}"}, f=None, compare="bytes", name="getCoverArt/album"),
    subsonic("star", {"id": "{{song.motor}}"}, name="star/song", rows={"favorites": ["id"]}, write=True),
]
