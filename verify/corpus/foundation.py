"""Section #1: what the Rust front door must pass through unchanged (#64 runs these with --strict).

Web pages, guests, errors, cookies, gzip, redirects, a Range request, a multipart upload and signed URLs, then
every legacy route (Subsonic endpoints included) as the admin and as a guest.
"""

import re

from parity import RUST_FRAMEWORK_HEADERS, TICKETMASTER_ENV, Case, legacy_routes, same_length

# Laravel Boost (a dev dependency) injects its browser logger into PHP's HTML pages in local development.
BOOST_LOGGER = r'(?s)<script id="browser-logger-active">.*?</script>\s*'
# The same, for pages only PHP injects it into: the pattern matches both sides' </head>.
BOOST_HEAD = r'(?s)(<script id="browser-logger-active">.*?</script>\s*)?</head>'

CASES = [
    # Rust serves the pages and manifests (#195): byte for byte, without the frameworks' headers.
    Case("/", auth=None, name="index page", scrub=[BOOST_HEAD], ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case("/remote", auth=None, name="remote page", scrub=[BOOST_HEAD], ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case("/manifest.json", auth=None, name="manifest", ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case("/manifest-remote.json", auth=None, name="remote manifest", ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case("/api/ping", auth=None, name="api ping"),
    Case("/up", auth=None, name="health check", known_diff="Laravel Rust's /up health route; PHP has none"),
    # Rust serves GET api/me (#174), so --strict leaves out the headers only the frameworks differ in.
    Case("/api/me", auth=None, name="guest gets 401", ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case("/api/does-not-exist", name="unknown api route 404"),
    # Rust's fallback answers unknown web paths (#204): koel's 404 page, without the frameworks' headers.
    Case("/does-not-exist", auth=None, name="unknown web route 404", scrub=[BOOST_HEAD],
         ignore_headers=RUST_FRAMEWORK_HEADERS),
    # Rust serves GET api/songs/{song} (#214); its 404 runs as in production, without PHP's debug trace.
    Case("/api/songs/00000000-0000-0000-0000-000000000000", name="unknown model 404",
         env={"APP_DEBUG": "false"}, ignore_headers=RUST_FRAMEWORK_HEADERS),
    # Rust serves GET api/data (#225), api/podcasts (#92), api/radio/stations (#96) and, since #97, the radio
    # now-playing route, so the gzip probe asks Rust for JSON with PHP's Accept-Encoding header.
    Case("/api/radio/stations/{{radio.admin_public}}/now-playing", name="gzip response",
         headers={"Accept-Encoding": "gzip"}, ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case("/sanctum/csrf-cookie", auth=None, name="set-cookie"),
    # Rust serves it (#184).
    Case("/auth/google/redirect", auth=None, name="redirect", location="path", scrub=[r"state=\w+"],
         ignore_headers=RUST_FRAMEWORK_HEADERS),
    Case("/api/me", method="PUT", name="validation error 422", json={"name": ""}, rows=["users"],
         ignore_headers=RUST_FRAMEWORK_HEADERS),
    # Rust streams it (#36).
    Case("/play/{{song.file.full}}", query={"t": "{{audio.admin}}"}, headers={"Range": "bytes=0-1"},
         compare="bytes", name="range request on a stream", ignore_headers=RUST_FRAMEWORK_HEADERS),
    # Rust serves it (#115).
    Case("/api/upload", method="POST", files={"file": "verify/fixtures/upload.mp3"}, name="multipart upload",
         ignore_headers=RUST_FRAMEWORK_HEADERS,
         ignore=["id", "**.id", "**.album_id", "**.artist_id", "**.created_at", "**.album_cover",
                 "**.album_artist_id"],
         rows={"songs": ["id", "album_id", "artist_id", "path", "path_hash", "mtime", "folder_id"]}),
    Case("/api/songs/{{song.file.full}}/play-url", name="signed play url", ignore_headers=RUST_FRAMEWORK_HEADERS,
         # The expiry is "now + 1 year" in seconds, so the two sides differ when a second passes between them.
         scrub=[r"expires=\d+", r"signature=\w+"]),
]

# Rust serves GET dropbox/authorize/{key} (#110): Plus redirects to Dropbox with the key as it came, Community
# answers koel's 404 (run with and without --plus). An encoded slash and the other methods go to PHP. JSON 404s
# and the 405 run as in production, since PHP's debug mode adds the trace.
NO_DEBUG = {"APP_DEBUG": "false"}
CASES += [
    Case(f"/dropbox/authorize/{key}", method=method, auth=auth, headers=headers, env=env, compare="exact",
         ignore_headers=RUST_FRAMEWORK_HEADERS, scrub=[BOOST_LOGGER], name=f"dropbox/authorize/{name}/{auth or 'guest'}")
    for key, name in [("foo", "plain"), ("a%20b", "encoded space"), ("%D0%BA%D0%BB%D1%8E%D1%87", "non-ascii"),
                      ("a%2Fb", "encoded slash"), ("a&b=c+d", "query characters"), ("a%3Fb%23c", "encoded ? and #")]
    for method, auth, headers, env in [("GET", None, {}, None),
                                       ("GET", "admin", {"Accept": "application/json"}, NO_DEBUG)]
] + [
    Case("/dropbox/authorize/foo", method="HEAD", auth=None, compare="exact", ignore_headers=RUST_FRAMEWORK_HEADERS,
         name="dropbox/authorize/head"),
    Case("/dropbox/authorize/foo", method="POST", auth=None, env=NO_DEBUG, compare="exact",
         scrub=[BOOST_LOGGER], name="dropbox/authorize/post (PHP's 405)"),
    Case("/dropbox/authorize", auth=None, compare="exact", scrub=[BOOST_HEAD], ignore_headers=RUST_FRAMEWORK_HEADERS,
         name="dropbox/authorize/no key"),
]

# Every legacy route, as the seeded admin and as a guest. Route parameters take a seeded model where one
# exists and an unknown ID otherwise, so these also pass through 404s, 401s and 422s; writes send an empty
# JSON body. With --strict this is the passthrough check (#64): Rust must hand back PHP's exact response.
PARAMS = {
    "album": "{{album.sigur}}", "artist": "{{artist.motor}}", "song": "{{song.sigur}}",
    "songId": "{{song.file.full}}", "playlist": "{{playlist.regular}}",
    "playlist_folder": "{{playlist_folder.admin}}", "playlistFolder": "{{playlist_folder.admin}}",
    "podcast": "{{podcast.subscribed}}", "radioStation": "{{radio.admin_public}}",
    "station": "{{radio.admin_public}}", "theme": "{{theme.admin}}", "user": "{{user.alice.public_id}}",
    "genre": "{{genre.rock}}", "embed": "{{embed.song}}", "options": "{{embed.options}}",
}
UNKNOWN_ID = "00000000-0000-0000-0000-000000000000"
# Subsonic endpoints that write. They are GET requests, so mark them to restore the snapshot around them.
SUBSONIC_WRITES = re.compile(r"rest/(create|delete|update|save|star|unstar|scrobble|setRating|refresh)")
# Per-route overrides of the generated cases, keyed by "METHOD uri" or, for one of the two, "METHOD uri/admin".
OVERRIDES: dict[str, dict] = {
    "GET embeds/{embed}/stream/{song}/{options}": {
        "path": "/embeds/{{embed.song}}/stream/{{song.file.full}}/default",
        "query": {"signature": "{{embed.stream_signature}}"}, "compare": "bytes"},
    # PHP picks these at random or generates them fresh on every request.
    "GET api/albums/random": {"compare": "shape"},
    "GET api/artists/random": {"compare": "shape"},
    # PHP picks an artist's album_cover arbitrarily among unplayed albums (ArtistBuilder::withAlbumCover has no
    # tiebreaker; the scanned "Koel" artist has two albums with the same created_at). Section #3's decision.
    "GET api/artists": {"ignore": ["**.album_cover"]},
    "GET api/artists/{artist}": {"ignore": ["**.album_cover"]},
    "GET api/overview": {"compare": "shape"},
    # Random songs carry different optional keys (year, genre), so only the count is stable.
    "GET rest/getRandomSongs{format?}/admin": {"compare": "status",
                                               "check": same_length("subsonic-response.randomSongs.song")},
    "GET api/me/passkey-login-options": {"scrub": [r'"(challenge|login_token)":"[^"]+"']},
    "GET api/me/passkeys/confirmation-options": {"scrub": [r'"challenge":"[^"]+"']},
    "POST api/me/subsonic-api-key/regenerate": {"scrub": [r'"subsonic_api_key":"[^"]+"']},
    "POST api/me/two-factor": {"scrub": [r"secret=\w+"]},
    "GET api/one-time-token": {"scrub": [r'"token":"[^"]+"']},
    "GET auth/google/redirect": {"scrub": [r"state=\w+"]},
    # Its embed_stream_url expires "now + 1 day" in seconds, so the sides differ when a second passes.
    "GET api/embeds/{embed}/{options}": {"scrub": [r"expires=\d+", r"signature=\w+"]},
    # Signed audio URLs expire a fixed time after "now" in seconds, so these differ too when a second passes.
    **{route: {"scrub": [r"expires=\d+", r"signature=\w+"]}
       for route in ["GET api/songs/{song}/play-url", "GET api/songs/{song}/download-url",
                     "GET api/radio/stations/{radioStation}/stream-url"]},
    "POST api/playlists/{playlist}/collaborators/invite": {"scrub": [r'"token":"[^"]+"']},
    # SSO isn't configured, so PHP answers these with its debug error page, which lists query timings and the
    # request headers (a proxy's X-Forwarded-* headers change it); compare the status only.
    "GET auth/oidc/redirect": {"compare": "status"},
    "GET auth/oidc/callback": {"compare": "status"},
    "GET auth/google/callback": {"compare": "status"},
    # Rust serves it (#129); its 501 runs as in production, since PHP's debug mode adds the trace to the JSON.
    "GET api/lastfm/authorization-url/admin": {"env": {"APP_DEBUG": "false"}},
    # Rust serves the media browser (#216), themes (#161), hidden songs (#156), the AI settings (#142), song
    # visibility (#218) and playlist collaboration (#165): without Plus, PHP's debug mode adds the trace to the 404
    # (and with it, to accept's TypeError 500 for a missing token).
    **{f"{route}/admin": {"env": {"APP_DEBUG": "false"}}
       for route in ["GET api/browse/folders", "GET api/browse/songs", "GET api/songs/in-folder",
                     "POST api/songs/by-folders", "GET api/themes", "POST api/themes",
                     "DELETE api/themes/{theme}", "GET api/songs/hidden", "POST api/songs/hide",
                     "POST api/songs/unhide", "PUT api/settings/ai", "PUT api/songs/publicize",
                     "PUT api/songs/privatize", "POST api/playlists/{playlist}/collaborators/invite",
                     "POST api/playlists/collaborators/accept", "GET api/playlists/{playlist}/collaborators",
                     "DELETE api/playlists/{playlist}/collaborators",
                     "POST api/ai/prompt"]},
    # Rust serves them (#198): without a path PHP fails with a TypeError, and without Plus branding is a 404, whose
    # traces debug mode adds.
    **{f"PUT api/settings/{route}/admin": {"env": {"APP_DEBUG": "false"}} for route in ["media-path", "branding"]},
    # Rust serves it (#42); PHP's debug mode adds the trace of RestrictPlusFeatures' or the missing analysis' 404.
    "GET api/songs/{song}/waveform/admin": {"env": {"APP_DEBUG": "false"}},
    # Rust serves it (#215); without `limit` PHP fails with a TypeError, whose trace debug mode adds.
    "GET api/genres/{genre?}/songs/queue/admin": {"env": {"APP_DEBUG": "false"}},
    # Rust serves it (#138): Community's 404 carries PHP's debug trace, and Plus asks the fake Ticketmaster.
    "GET api/artists/{artist}/events/admin": {"env": {"APP_DEBUG": "false", **TICKETMASTER_ENV}},
    # Rust serves them (#134). MusicBrainz is on by default and would be asked for real, and each side caches the
    # entry, so the snapshot is restored before each side and MusicBrainz is off (the integrations corpus fakes
    # Last.fm for these routes).
    **{f"GET api/{route}/information/admin": {"env": {"USE_MUSICBRAINZ": "false"}, "write": True}
       for route in ["albums/{album}", "artists/{artist}"]},
    # Rust serves it (#176); its 401 runs as in production, since PHP's debug mode adds the trace to the JSON.
    "POST api/me/otp": {"env": {"APP_DEBUG": "false"}},
    # Rust serves them (#118); without `appKey` PHP aborts with 401, whose trace debug mode adds.
    **{f"{route}/{auth}": {"env": {"APP_DEBUG": "false"}}
       for route in ["POST api/os/s3/song", "DELETE api/os/s3/song"] for auth in ["admin", "guest"]},
    # Rust serves it (#180); PHP's debug mode adds the trace to the invalid signature's 403.
    **{f"POST api/email-change/confirm/{{user}}/{auth}": {"env": {"APP_DEBUG": "false"}} for auth in ["admin", "guest"]},
    # Rust serves it (#178); PHP's debug mode adds the trace to the unknown passkey's 404.
    "DELETE api/me/passkeys/{passkey}/admin": {"env": {"APP_DEBUG": "false"}},
    # Rust serves it (#92); unsubscribing the last subscriber is PHP's 404, whose trace debug mode adds, when the
    # deletion runs inline on both sides, as on the legacy app's sync queue.
    "DELETE api/podcasts/{podcast}/subscriptions/admin": {"env": {"APP_DEBUG": "false", "QUEUE_CONNECTION": "sync"}},
    # Rust answers them (#36, #40): Laravel's errors.401 page, into which Laravel Boost (a PHP dev dependency)
    # injects its browser logger on PHP's side.
    **{f"GET {route}/guest": {"scrub": [r'(?s)\s*(<script id="browser-logger-active">.*?</script>\s*)?</head>']}
       for route in ["play/{songId}/{transcode?}/{bitRate?}", "download/songs",
                     "radio/stream/{radioStation}"]},
}
# Routes Rust serves aren't passed through, so --strict leaves out the headers only the frameworks differ in.
for route in ["GET api/lastfm/authorization-url", "POST api/lastfm/session-key", "DELETE api/lastfm/disconnect",
              "GET lastfm/callback", "GET itunes/song/{album}", "POST api/broadcasting/auth",
              "PUT api/settings/youtube", "PUT api/settings/ai", "GET api/youtube/search/song/{song}", "GET api/me",
              # #145: the AI assistant endpoint.
              "POST api/ai/prompt",
              # #198: the media path and branding settings.
              "PUT api/settings/media-path", "PUT api/settings/branding",
              "GET api/me/library-statistics", "GET api/data", "GET api/browse/folders", "GET api/browse/songs",
              # #158: listening statistics.
              "GET api/me/listening-statistics",
              "GET api/songs/in-folder", "POST api/songs/by-folders", "POST api/songs/{song}/scrobble",
              "POST api/listenbrainz/token", "DELETE api/listenbrainz/token",
              # #215: album, artist and genre browsing.
              "GET api/albums", "GET api/albums/random", "GET api/albums/{album}", "GET api/artists",
              "GET api/artists/random", "GET api/artists/{artist}", "GET api/artists/{artist}/albums",
              "GET api/artists/{artist}/events",
              # #134: album and artist information.
              "GET api/albums/{album}/information", "GET api/artists/{artist}/information",
              # #92: podcasts.
              "GET api/podcasts", "POST api/podcasts", "GET api/podcasts/{podcast}",
              "GET api/podcasts/{podcast}/episodes", "DELETE api/podcasts/{podcast}/subscriptions",
              # #223: search.
              "GET api/search", "GET api/search/songs", "GET api/search/albums", "GET api/search/artists",
              # #93: podcast ratings.
              "PUT api/podcasts/{podcast}/rating",
              "GET api/genres", "GET api/genres/{genre}", "GET api/genres/{genre?}/songs",
              "GET api/genres/{genre?}/songs/queue",
              "PUT api/songs/{song}/rating", "PUT api/albums/{album}/rating", "PUT api/artists/{artist}/rating",
              # #157: play registration and recently played.
              "POST api/interaction/play", "GET api/songs/recently-played",
              # #161: themes.
              "GET api/themes", "POST api/themes", "DELETE api/themes/{theme}",
              # #42
              "GET api/songs/{song}/waveform",
              # #162: playlist folders.
              "GET api/playlist-folders", "POST api/playlist-folders", "PUT api/playlist-folders/{playlist_folder}",
              "DELETE api/playlist-folders/{playlist_folder}", "POST api/playlist-folders/{playlist_folder}/playlists",
              "DELETE api/playlist-folders/{playlistFolder}/playlists",
              # #156: hidden songs.
              "GET api/songs/hidden", "POST api/songs/hide", "POST api/songs/unhide",
              # #43: embed options.
              "POST api/embed-options",
              # #44: embed resolve, payload and stream.
              "POST api/embeds/resolve", "GET api/embeds/{embed}/{options}",
              "GET embeds/{embed}/stream/{song}/{options}",
              # #154: favorites and the deprecated likes.
              "POST api/favorites/toggle", "POST api/favorites/move", "POST api/favorites", "DELETE api/favorites",
              "POST api/interaction/like", "POST api/interaction/batch/like", "POST api/interaction/batch/unlike",
              "GET api/songs/favorite", "GET api/songs/favorites",

              # #176: password login, one-time tokens, logout and the password change.
              "POST api/me", "POST api/me/otp", "DELETE api/me", "GET api/one-time-token", "PUT api/me/password",
              "DELETE api/me/sessions/others",
              # #179: forgot and reset password.
              "POST api/forgot-password", "POST api/reset-password",
              # #220: album and artist editing.
              "PUT api/albums/{album}", "PUT api/artists/{artist}",
              # #16: regenerating the Subsonic API key.
              "POST api/me/subsonic-api-key/regenerate",
              # #214: song lists and lookups.
              "GET api/songs", "GET api/songs/{song}", "POST api/songs/by-ids", "GET api/queue/fetch",
              "GET api/albums/{album}/songs", "GET api/artists/{artist}/songs",
              # #37
              "GET api/songs/{song}/play-url", "GET api/songs/{song}/download-url",
              # #118: the S3 Lambda song routes.
              "POST api/os/s3/song", "DELETE api/os/s3/song",
              # #197: license activation.
              "POST api/licenses/activate",
              # #180: profile, preferences and email change.
              "PUT api/me", "PATCH api/me/preferences", "POST api/email-change/confirm/{user}",
              # #36: streaming local songs.
              "GET play/{songId}/{transcode?}/{bitRate?}",
              # #40: downloading songs.
              "GET download/songs",
              # #159: queue state and playback status.
              "GET api/queue/state", "PUT api/queue/state", "PUT api/queue/playback-status",
              # #110: Dropbox authorization.
              "GET dropbox/authorize/{key}",
              # #163: playlists.
              "GET api/playlists", "POST api/playlists", "PUT api/playlists/{playlist}",
              "DELETE api/playlists/{playlist}",
              # #164: playlist songs.
              "GET api/playlists/{playlist}/songs", "POST api/playlists/{playlist}/songs",
              "DELETE api/playlists/{playlist}/songs", "POST api/playlists/{playlist}/songs/move",
              # #184: Google and OpenID Connect sign-in.
              "GET auth/google/redirect", "GET auth/google/callback", "GET auth/oidc/redirect",
              "GET auth/oidc/callback",
              # #165: playlist collaboration.
              "POST api/playlists/{playlist}/collaborators/invite", "POST api/playlists/collaborators/accept",
              "GET api/playlists/{playlist}/collaborators", "DELETE api/playlists/{playlist}/collaborators",
              # #177: two-factor authentication.
              "POST api/me/two-factor-challenge", "POST api/me/two-factor", "POST api/me/two-factor/confirm",
              "POST api/me/two-factor/recovery-codes", "DELETE api/me/two-factor",
              # #218: song editing and visibility.
              "PUT api/songs", "PUT api/songs/publicize", "PUT api/songs/privatize",
              # #219: song deletion.
              "DELETE api/songs",
              # #182: user management and invitations.
              "GET api/users", "POST api/users", "PUT api/users/{user}", "GET api/user", "POST api/user",
              "PUT api/user/{user}", "GET api/invitations", "POST api/invitations", "DELETE api/invitations",
              "POST api/invitations/accept",
              # #183: user deletion.
              "DELETE api/users/{user}", "DELETE api/user/{user}",
              # #178: passkeys.
              "GET api/me/passkey-login-options", "POST api/me/passkey-login", "GET api/me/passkeys",
              "POST api/me/passkeys", "GET api/me/passkeys/confirmation-options",
              "POST api/me/passkeys/registration-options", "DELETE api/me/passkeys/{passkey}",
              # #160: equalizer presets.
              "POST api/me/equalizer-presets", "DELETE api/me/equalizer-presets/{id}",
              # #195: the pages that boot the Vue app and their manifests.
              "GET /", "GET remote", "GET manifest.json", "GET manifest-remote.json",
              # #196: demo mode's own routes.
              "GET demo/new-session", "GET api/demo/credits",
              # #96: radio stations.
              "GET api/radio/stations", "POST api/radio/stations", "PUT api/radio/stations/{station}",
              "DELETE api/radio/stations/{station}",
              # #97: now playing, the stream URL and the ICY proxy.
              "GET api/radio/stations/{radioStation}/now-playing", "GET api/radio/stations/{radioStation}/stream-url",
              "GET radio/stream/{radioStation}",
              # #115: uploads.
              "POST api/upload",
              # #117: presigned uploads.
              "POST api/upload/presign", "POST api/upload/complete",
              # #115: duplicate uploads.
              "GET api/duplicate-uploads", "POST api/duplicate-uploads", "DELETE api/duplicate-uploads",
              "POST api/duplicate-uploads/{duplicateUpload}", "DELETE api/duplicate-uploads/{duplicateUpload}"]:
    OVERRIDES.setdefault(route, {})["ignore_headers"] = RUST_FRAMEWORK_HEADERS
for route, options in [
    # #115: a POST creates a duplicate upload, whose id and created_at the sides generate separately.
    ("POST api/duplicate-uploads", {"ignore": ["**.song.id", "**.song.created_at"]}),
    # #115: PHP's debug-mode 404 of an unknown duplicate carries the exception trace.
    ("POST api/duplicate-uploads/{duplicateUpload}", {"env": {"APP_DEBUG": "false"}}),
    ("DELETE api/duplicate-uploads/{duplicateUpload}", {"env": {"APP_DEBUG": "false"}}),
]:
    OVERRIDES.setdefault(route, {}).update(options)
for route in ["GET /", "GET remote"]:
    OVERRIDES[route]["scrub"] = [BOOST_HEAD]


def route_case(route: dict, auth: str | None) -> Case:
    method = route["method"].split("|")[0]
    uri = route["uri"]

    def param(m: re.Match) -> str:
        name = m.group(1)
        if name == "format?":
            return ".view"
        if name.endswith("?") and name[:-1] not in PARAMS:
            return ""  # leave optional segments out, with their slash
        return m.group(0)[:-len(name) - 2] + PARAMS.get(name.rstrip("?"), UNKNOWN_ID)

    path = "/" + re.sub(r"/?\{([^}]+)\}", param, uri)
    key = f"{method} {uri}"
    middleware = " ".join(route["middleware"])
    if "ThrottleRequests" in middleware:
        # Rate-limit headers count requests, so each side starts from the snapshot's empty counters.
        write = True
    elif auth is None and "Authenticate" in middleware:
        write = False  # a guest is turned away before anything is written
    else:
        write = True if SUBSONIC_WRITES.match(uri) else None  # None: writes are the methods but GET
    options: dict = {"json": None if method == "GET" else {}, "write": write}
    if uri.startswith("rest/"):
        # The Subsonic dispatch authenticates with query parameters: the admin's API key, or none for a guest.
        options.update(json=None, query={"v": "1.16.1", "c": "parity", "f": "json",
                                         **({"apiKey": "{{subsonic.admin}}"} if auth else {})})
        # Rust reads and authenticates every Subsonic request (#14), so it answers the guests' errors itself.
        options["ignore_headers"] = RUST_FRAMEWORK_HEADERS
    options.update(OVERRIDES.get(key, {}), **OVERRIDES.get(f"{key}/{auth or 'guest'}", {}))
    path = options.pop("path", path)
    return Case(path, method=method, auth=None if uri.startswith("rest/") else auth,
                name=f"route/{key}/{auth or 'guest'}", **options)


CASES += [route_case(route, auth) for route in legacy_routes() for auth in ("admin", None)]
