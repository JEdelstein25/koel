"""Section #8: the routes of the music metadata integrations.

Last.fm's connect flow (#129): the authorization URL, setting and forgetting a session key, and the callback
Last.fm sends the user back to. The callback's success page needs a real Last.fm session key exchange, so it is
checked in rust/tests/it/lastfm_connect.rs instead (PHP's rendered view against Rust's response, byte for byte);
here it covers the validation, the unknown state and the error pages.

itunes/song (#136) is checked on every answer that doesn't reach iTunes: the guest's redirect, the token checks,
validation, and unknown albums. A lookup that reaches iTunes (the redirect to the store, and the 404 when iTunes
finds nothing) calls the real API, so rust/tests/it/itunes.rs covers it with fakes instead.
"""

from parity import RUST_FRAMEWORK_HEADERS, Case

LASTFM = {"LASTFM_API_KEY": "parity-lastfm-key", "LASTFM_API_SECRET": "parity-lastfm-secret"}
# Error cases run as in production: PHP's debug mode adds the exception and its trace to a JSON error.
NO_DEBUG = {"APP_DEBUG": "false"}
# Laravel Boost (a dev dependency) injects its browser logger into PHP's HTML pages in local development.
BOOST = [r'(?s)\s*(<script id="browser-logger-active">.*?</script>\s*)?</head>']
# The encrypted session key differs on every write; the rest of users.preferences must match.
SESSION_KEY = [r'lastfm_session_key\\*":\\*"[A-Za-z0-9+/=]+']
USERS = {"users": ["password", "remember_token"]}
JSON = {"Accept": "application/json"}

CASES = [
    Case("/api/lastfm/authorization-url", name="lastfm/authorization-url/not-configured", env=NO_DEBUG),
    Case("/api/lastfm/authorization-url", auth=None, name="lastfm/authorization-url/guest"),
    Case("/api/lastfm/authorization-url", name="lastfm/authorization-url/admin", env=LASTFM,
         scrub=[r"state%3D[A-Za-z0-9]{40}"]),
    Case("/api/lastfm/authorization-url", auth="alice", name="lastfm/authorization-url/alice", env=LASTFM,
         scrub=[r"state%3D[A-Za-z0-9]{40}"]),

    Case("/api/lastfm/session-key", method="POST", json={"key": "parity-session-key"},
         name="lastfm/session-key/admin", rows=USERS, scrub=SESSION_KEY),
    Case("/api/lastfm/session-key", method="POST", json={"key": "Ünïcödé key/1"}, auth="alice",
         name="lastfm/session-key/alice", rows=USERS, scrub=SESSION_KEY),
    Case("/api/lastfm/session-key", method="POST", form={"key": "from-a-form"}, name="lastfm/session-key/form",
         rows=USERS, scrub=SESSION_KEY),
    Case("/api/lastfm/session-key", method="POST", json={}, name="lastfm/session-key/missing", rows=USERS),
    Case("/api/lastfm/session-key", method="POST", json={"key": ""}, name="lastfm/session-key/empty", rows=USERS),
    Case("/api/lastfm/session-key", method="POST", json={"key": "x"}, auth=None, name="lastfm/session-key/guest",
         rows=USERS),

    Case("/api/lastfm/disconnect", method="DELETE", name="lastfm/disconnect/admin", rows=USERS),
    Case("/api/lastfm/disconnect", method="DELETE", auth="gina", name="lastfm/disconnect/guest-role", rows=USERS),
    Case("/api/lastfm/disconnect", method="DELETE", auth=None, name="lastfm/disconnect/guest", rows=USERS),

    # A browser that leaves a parameter out is sent back (to Referer, else home); a JSON client gets a 422.
    Case("/lastfm/callback", auth=None, name="lastfm/callback/no-params"),
    Case("/lastfm/callback", query={"token": "t"}, auth=None, name="lastfm/callback/no-state",
         headers={"Referer": "http://parity.koel.test/#/settings"}),
    Case("/lastfm/callback", query={"token": " ", "state": ""}, auth=None, name="lastfm/callback/blank/json",
         headers=JSON),
    Case("/lastfm/callback", query={"state": "s"}, auth=None, name="lastfm/callback/no-token/json", headers=JSON),
    Case("/lastfm/callback", query={"token": "t", "state": "unknown"}, auth=None,
         name="lastfm/callback/unknown-state", scrub=BOOST),
    Case("/lastfm/callback", query={"token": "t", "state": "unknown"}, auth=None,
         name="lastfm/callback/unknown-state/json", headers=JSON, env=NO_DEBUG),
    Case("/lastfm/callback", query={"token": "t", "state": "unknown"}, name="lastfm/callback/unknown-state/env",
         env={**LASTFM, **NO_DEBUG}, scrub=BOOST),
]



def itunes(name: str, path: str = "/itunes/song/{{album.sigur}}", **kwargs) -> Case:
    kwargs.setdefault("auth", None)
    return Case(path, name=f"itunes/song/{name}", scrub=BOOST, **kwargs)


CASES += [
    # The token comes from the query, or from the bearer header...
    itunes("guest", query={"q": "Hoppípolla", "api_token": "nope"}),
    itunes("guest/json", query={"q": "Hoppípolla"}, headers=JSON),
    itunes("audio token", query={"q": "Hoppípolla", "api_token": "{{audio.admin}}"}),
    itunes("unknown query token with bearer", query={"q": "Hoppípolla", "api_token": "nope"}, auth="admin"),
    # Route model binding comes before validation...
    itunes("unknown album", path="/itunes/song/00000000000000000000000000",
           query={"q": "Hoppípolla", "api_token": "{{token.alice}}"}),
    itunes("unknown album/bearer", path="/itunes/song/nope", auth="alice"),
    itunes("missing q", query={"api_token": "{{token.admin}}"}),
    itunes("blank q", query={"q": "   ", "api_token": "{{token.admin}}"}),
    itunes("missing q/referer", query={"api_token": "{{token.admin}}"},
           headers={"Referer": "http://parity.koel.test/#/albums"}),
    itunes("missing api_token/bearer", query={"q": "Hoppípolla"}, auth="admin"),
    itunes("missing both/json", auth="admin", headers=JSON),
]


# YouTube (#137): the search answers `{}` without an API key; a search with one calls the real API, so
# rust/tests/it/youtube.rs covers it with fakes. Each settings write diffs `settings`, with the encrypted key
# scrubbed (it differs on every write); has_api_key and enabled tell whether it was stored.
YOUTUBE_KEY = [r'eyJpdiI6[A-Za-z0-9+/=]+']
SETTINGS = {"settings": []}


def youtube_settings(name: str, **kwargs) -> Case:
    kwargs.setdefault("env", NO_DEBUG)
    return Case("/api/settings/youtube", method="PUT", name=f"youtube/settings/{name}", rows=SETTINGS,
                scrub=YOUTUBE_KEY, **kwargs)


CASES += [
    Case("/api/youtube/search/song/{{song.sigur}}", name="youtube/search/no-key"),
    Case("/api/youtube/search/song/{{song.sigur}}", query={"pageToken": "CAEQAA"}, auth="alice",
         name="youtube/search/no-key/page-token"),
    Case("/api/youtube/search/song/{{episode.1}}", name="youtube/search/episode"),
    Case("/api/youtube/search/song/00000000-0000-0000-0000-000000000000", name="youtube/search/unknown-song",
         headers=JSON, env=NO_DEBUG),
    Case("/api/youtube/search/song/nope", name="youtube/search/unknown-song/html", scrub=BOOST, env=NO_DEBUG,
         headers={"Accept": "text/html"}),
    Case("/api/youtube/search/song/{{song.sigur}}", auth=None, name="youtube/search/guest"),

    youtube_settings("save", json={"api_key": "parity-youtube-key"}),
    youtube_settings("save/with-install-key", json={"api_key": "parity-youtube-key"},
                     env={**NO_DEBUG, "YOUTUBE_API_KEY": "install-key"}),
    youtube_settings("remove", json={"api_key": None}),
    youtube_settings("remove/with-install-key", json={"api_key": ""},
                     env={**NO_DEBUG, "YOUTUBE_API_KEY": "install-key"}),
    youtube_settings("missing", json={}),
    youtube_settings("form", form={"api_key": "  from a form  "}),
    youtube_settings("too long", json={"api_key": "k" * 501}),
    youtube_settings("longest", json={"api_key": "k" * 500}),
    youtube_settings("not a string", json={"api_key": 123}),
    youtube_settings("non-admin", json={"api_key": "nope"}, auth="alice"),
    youtube_settings("non-admin invalid", json={"api_key": "k" * 501}, auth="alice"),
    youtube_settings("other organization", json={"api_key": "carol-key"}, auth="carol"),
    youtube_settings("guest", json={"api_key": "nope"}, auth=None),
]

# Rust serves these routes, so --strict leaves out the headers only the frameworks differ in.
for case in CASES:
    case.ignore_headers = RUST_FRAMEWORK_HEADERS
