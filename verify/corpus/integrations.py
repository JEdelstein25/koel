"""Section #8: the routes of the music metadata integrations.

Last.fm's connect flow (#129): the authorization URL, setting and forgetting a session key, and the callback
Last.fm sends the user back to. The callback's success page needs a real Last.fm session key exchange, so it is
checked in rust/tests/lastfm_connect.rs instead (PHP's rendered view against Rust's response, byte for byte);
here it covers the validation, the unknown state and the error pages.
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

# Rust serves these routes, so --strict leaves out the headers only the frameworks differ in.
for case in CASES:
    case.ignore_headers = RUST_FRAMEWORK_HEADERS
