"""Section #3 starter: library browsing and search. #211 grows this into every route, sort and seed state."""

from parity import Case

CASES = [
    Case("/api/data", name="app data"),
    Case("/api/overview", name="overview", compare="shape"),  # its random_* lists change on every call
    Case("/api/songs", query={"sort": "title", "order": "asc", "page": 1}, name="songs by title"),
    Case("/api/songs", query={"sort": "title", "order": "asc", "page": 1}, auth="alice",
         name="songs seen by alice"),
    Case("/api/songs", query={"sort": "title", "order": "asc", "page": 1}, auth="carol",
         name="songs seen by another organization"),
    Case("/api/songs/{{song.sigur}}", name="song with LRC lyrics"),
    Case("/api/songs/{{song.bob_private}}", auth="alice", name="private song of another user"),
    Case("/api/songs/by-ids", method="POST", json={"songs": ["{{song.sigur}}", "{{song.motor}}"]},
         write=False, name="songs by ids"),
    Case("/api/albums", query={"sort": "name", "order": "asc", "page": 1}, name="albums"),
    Case("/api/albums/{{album.sakamoto}}", name="album with non-ASCII name"),
    Case("/api/albums/{{album.sigur}}/songs", name="album songs"),
    Case("/api/albums/random", query={"limit": 3}, name="random albums", compare="shape"),
    # album_cover is the artist's most played album's cover; PHP breaks ties between unplayed albums in no
    # particular order (ArtistBuilder::withAlbumCover), so it can differ between two identical requests.
    Case("/api/artists", query={"sort": "name", "order": "asc", "page": 1}, name="artists",
         ignore=["**.album_cover"]),
    Case("/api/artists/{{artist.motor}}", name="artist"),
    Case("/api/artists/{{artist.motor}}/albums", name="artist albums"),
    Case("/api/genres", name="genres"),
    Case("/api/genres/{{genre.rock}}", name="genre"),
    Case("/api/genres/{{genre.rock}}/songs", query={"sort": "title", "order": "asc", "page": 1},
         name="genre songs"),
    Case("/api/browse/folders", name="folders"),
    Case("/api/me/library-statistics", name="library statistics"),
    Case("/api/search", query={"q": "Ace"}, name="search"),
    Case("/api/search/songs", query={"q": "Sigur"}, name="search songs"),
    Case("/api/songs", method="PUT", json={"songs": ["{{song.motor}}"], "data": {"title": "Ace of Spades (Live)"}},
         name="edit a song", ignore=["**.created_at"], rows={"songs": [], "albums": [], "artists": []}),
]
