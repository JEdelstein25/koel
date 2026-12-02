"""Section #6 starter: playlists, favorites and listening activity. #152 grows this into every route."""

from parity import Case

CASES = [
    Case("/api/songs/favorites", name="favorite songs"),
    Case("/api/songs/recently-played", name="recently played"),
    Case("/api/songs/hidden", name="hidden songs"),
    Case("/api/playlists", name="playlists"),
    Case("/api/playlists/{{playlist.regular}}/songs", name="playlist songs"),
    Case("/api/playlists/{{playlist.smart}}/songs", name="smart playlist songs"),
    Case("/api/playlists/{{playlist.alice_shared}}/songs", name="collaborative playlist songs"),
    Case("/api/playlist-folders", name="playlist folders"),
    Case("/api/queue/state", name="queue state"),
    Case("/api/themes", name="themes"),
    Case("/api/me/listening-statistics", query={"period": "all"}, name="listening statistics"),
    Case("/api/favorites/toggle", method="POST", json={"type": "playable", "id": "{{song.motor}}"},
         name="toggle a favorite", ignore=["created_at"], rows={"favorites": ["id"]}),
    Case("/api/songs/{{song.motor}}/rating", method="PUT", json={"rating": 4}, name="rate a song",
         rows={"ratings": ["id"]}),
    Case("/api/interaction/play", method="POST", json={"song": "{{song.motor}}"}, name="record a play",
         ignore=["**.last_played_at"], rows={"interactions": ["last_played_at"], "plays": ["id", "played_at"]}),
    Case("/api/playlists", method="POST", json={"name": "Parity New", "songs": ["{{song.sigur}}"]},
         name="create a playlist", ignore=["id", "created_at", "cover"],
         rows={"playlists": ["id"], "playlist_user": ["id", "playlist_id"], "playlist_song": ["id", "playlist_id"]}),
]
