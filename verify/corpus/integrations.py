"""Section #8: the routes of the music metadata integrations.

Last.fm's connect flow (#129): the authorization URL, setting and forgetting a session key, and the callback
Last.fm sends the user back to. The callback's success page needs a real Last.fm session key exchange, so it is
checked in rust/tests/it/lastfm_connect.rs instead (PHP's rendered view against Rust's response, byte for byte);
here it covers the validation, the unknown state and the error pages.

itunes/song (#136) is checked on every answer that doesn't reach iTunes: the guest's redirect, the token checks,
validation, and unknown albums. A lookup that reaches iTunes (the redirect to the store, and the 404 when iTunes
finds nothing) calls the real API, so rust/tests/it/itunes.rs covers it with fakes instead.
"""

from parity import (LASTFM_ENV, LISTENBRAINZ_ENV, LISTENBRAINZ_GOOD_TOKEN, RUST_FRAMEWORK_HEADERS, TICKETMASTER_ENV,
                    Case)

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
# scrubbed (it differs on every write; JSON-escaped in `settings` and again in `audits`); has_api_key and enabled
# tell whether it was stored.
ENCRYPTED = [r'eyJpdiI6[A-Za-z0-9+/=\\]+']
SETTINGS = {"settings": [], "audits": []}


def youtube_settings(name: str, **kwargs) -> Case:
    kwargs.setdefault("env", NO_DEBUG)
    return Case("/api/settings/youtube", method="PUT", name=f"youtube/settings/{name}", rows=SETTINGS,
                scrub=ENCRYPTED, **kwargs)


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



# AI settings (#142): `PUT api/settings/ai` is Plus only (404 without it), validates before checking
# MANAGE_SETTINGS, and keeps the key encrypted in the organization's `ai` setting. Cases that need a stored key
# save one through the route first, on each side's own backend. Writes diff `settings` and `audits` as YouTube's do.
AI_STORED = Case("/api/settings/ai", method="PUT", expect=200,
                 json={"enabled": True, "provider": "openai", "api_key": "sk-stored"})


def ai_settings(name: str, stored: bool = False, **kwargs) -> Case:
    kwargs.setdefault("env", NO_DEBUG)
    if stored:
        kwargs.update(steps=[AI_STORED], plus=True)
    return Case("/api/settings/ai", method="PUT", name=f"ai/settings/{name}", rows=SETTINGS, scrub=ENCRYPTED,
                **kwargs)


CASES += [
    ai_settings("save", json={"enabled": True, "provider": "anthropic", "api_key": "sk-ant-parity"}),
    ai_settings("save/off", json={"enabled": False, "provider": "gemini", "api_key": "gm-parity"}),
    ai_settings("form", form={"enabled": "1", "provider": " openai ", "api_key": "  from a form  "}),
    ai_settings("first time without key", json={"enabled": True, "provider": "openai"}),
    ai_settings("first time without key/off", json={"enabled": False, "provider": "openai"}),
    ai_settings("first time empty key", json={"enabled": True, "provider": "openai", "api_key": ""}),
    ai_settings("stored/keep key", stored=True, json={"enabled": False, "provider": "openai"}),
    ai_settings("stored/same provider", stored=True, json={"enabled": True, "provider": "openai", "api_key": None}),
    ai_settings("stored/new key", stored=True, json={"enabled": True, "provider": "openai", "api_key": "sk-new"}),
    ai_settings("stored/provider change without key", stored=True, json={"enabled": True, "provider": "anthropic"}),
    ai_settings("stored/provider change drops key", stored=True, json={"enabled": False, "provider": "anthropic"}),
    ai_settings("stored/provider change with key", stored=True,
                json={"enabled": True, "provider": "anthropic", "api_key": "sk-ant"}),
    *[ai_settings(f"provider/{provider}", json={"enabled": True, "provider": provider, "api_key": "k-parity"})
      for provider in ["openai", "gemini", "deepseek", "groq", "mistral", "openrouter", "xai"]],
    ai_settings("provider/ollama", json={"enabled": True, "provider": "ollama", "api_key": "x"}),
    ai_settings("provider/wrong case", json={"enabled": True, "provider": "OpenAI", "api_key": "x"}),
    ai_settings("provider/number", json={"enabled": True, "provider": 1, "api_key": "x"}),
    ai_settings("provider/array", json={"enabled": True, "provider": ["openai"], "api_key": "x"}),
    ai_settings("empty", json={}),
    ai_settings("enabled/text true", json={"enabled": "true", "provider": "openai"}),
    ai_settings("enabled/float", json={"enabled": 1.0, "provider": "openai", "api_key": "x"}),
    ai_settings("enabled/zero", json={"enabled": 0, "provider": "openai", "api_key": "x"}),
    ai_settings("enabled/array", json={"enabled": [], "provider": "openai", "api_key": "x"}),
    ai_settings("api_key/number", json={"enabled": False, "provider": "openai", "api_key": 123}),
    ai_settings("api_key/array", json={"enabled": True, "provider": "openai", "api_key": []}),
    ai_settings("api_key/too long", json={"enabled": True, "provider": "openai", "api_key": "k" * 501}),
    ai_settings("api_key/longest", json={"enabled": True, "provider": "openai", "api_key": "k" * 500}),
    ai_settings("user", json={"enabled": True, "provider": "openai", "api_key": "nope"}, auth="alice"),
    ai_settings("user/invalid", json={"enabled": True, "provider": "ollama"}, auth="alice"),
    ai_settings("manager", json={"enabled": True, "provider": "openai", "api_key": "nope"}, auth="bob"),
    ai_settings("guest role", json={"enabled": True, "provider": "openai", "api_key": "nope"}, auth="gina"),
    ai_settings("other organization", json={"enabled": True, "provider": "xai", "api_key": "carol-key"},
                auth="carol"),
    ai_settings("guest", json={"enabled": True, "provider": "openai", "api_key": "nope"}, auth=None),
]


# ListenBrainz and scrobbling (#128). Both apps talk to parity.py's fake ListenBrainz API, which accepts only
# LISTENBRAINZ_GOOD_TOKEN; an endpoint nothing listens on is the unreachable service. The token is stored
# encrypted in users.preferences, so the payload is scrubbed (it differs on every write). Scrobbles run inline in
# both apps (BROADCAST_CONNECTION=log), so a connected user's scrobble reaches the fake API on each side.
LB = {**NO_DEBUG, **LISTENBRAINZ_ENV}
LB_TOKEN = [r'listenbrainz_token\\*":\\*"[A-Za-z0-9+/=]+']


def listenbrainz_token(name: str, method: str = "POST", **kwargs) -> Case:
    kwargs.setdefault("env", LB)
    return Case("/api/listenbrainz/token", method=method, name=f"listenbrainz/token/{name}", rows=USERS,
                scrub=LB_TOKEN, **kwargs)


def scrobble(name: str, song: str = "{{song.sigur}}", **kwargs) -> Case:
    kwargs.setdefault("env", LB)
    kwargs.setdefault("json", {"timestamp": 1764547200})
    kwargs["scrub"] = LB_TOKEN + kwargs.get("scrub", [])
    return Case(f"/api/songs/{song}/scrobble", method="POST", name=f"scrobble/{name}", rows=USERS, **kwargs)


CONNECT = [Case("/api/listenbrainz/token", method="POST", json={"token": LISTENBRAINZ_GOOD_TOKEN}, expect=204)]

CASES += [
    listenbrainz_token("set", json={"token": LISTENBRAINZ_GOOD_TOKEN}),
    listenbrainz_token("set/padded", json={"token": f"  {LISTENBRAINZ_GOOD_TOKEN}  "}, auth="alice"),
    listenbrainz_token("set/form", form={"token": LISTENBRAINZ_GOOD_TOKEN}, auth="gina"),
    listenbrainz_token("rejected", json={"token": "parity-bad-token"}),
    listenbrainz_token("unreachable", json={"token": LISTENBRAINZ_GOOD_TOKEN},
                       env={**NO_DEBUG, "LISTENBRAINZ_API_ENDPOINT": "http://127.0.0.1:9"}),
    listenbrainz_token("missing", json={}),
    listenbrainz_token("blank", json={"token": "   "}),
    listenbrainz_token("not a string", json={"token": ["not", "a", "string"]}),
    listenbrainz_token("number", json={"token": 123}),
    listenbrainz_token("guest", json={"token": LISTENBRAINZ_GOOD_TOKEN}, auth=None),
    listenbrainz_token("delete", method="DELETE", steps=CONNECT),
    listenbrainz_token("delete/not connected", method="DELETE", auth="bob"),
    listenbrainz_token("delete/guest", method="DELETE", auth=None),

    scrobble("not connected"),
    scrobble("connected", steps=CONNECT),
    scrobble("connected/text timestamp", steps=CONNECT, json={"timestamp": "1764547200.5"}),
    scrobble("connected/episode", song="{{episode.1}}", steps=CONNECT),
    # In the Community edition every song is accessible; in Plus another user's private song is a 403.
    scrobble("connected/private song of another user", song="{{song.bob_private}}", auth="alice",
             steps=[Case("/api/listenbrainz/token", method="POST", auth="alice",
                         json={"token": LISTENBRAINZ_GOOD_TOKEN}, expect=204)], plus=False, expect=204),
    scrobble("connected/private song of another user/plus", song="{{song.bob_private}}", auth="alice",
             steps=[Case("/api/listenbrainz/token", method="POST", auth="alice",
                         json={"token": LISTENBRAINZ_GOOD_TOKEN}, expect=204)], plus=True, expect=403),
    scrobble("missing timestamp", json={}),
    scrobble("non-numeric timestamp", json={"timestamp": "yesterday"}),
    scrobble("form", json=None, form={"timestamp": "1764547200"}),
    scrobble("unknown song", song="00000000-0000-0000-0000-000000000000", json={}, headers=JSON),
    scrobble("unknown song/html", song="00000000-0000-0000-0000-000000000000", scrub=BOOST,
             headers={"Accept": "text/html"}),
    scrobble("not a uuid", song="nope", headers=JSON),
    scrobble("not a uuid/guest", song="NOPE", auth=None, headers=JSON),
    scrobble("guest", auth=None, headers=JSON),
]

# Artist events (#138): Ticketmaster through IPinfo's country of the client, both faked by parity.py's
# fake_ticketmaster() (whose docstring says what it answers). The client is the harness on 127.0.0.1, a trusted
# proxy, so X-Forwarded-For picks its country. Every case restores the snapshot before each side, so neither
# reads the events or the country the other backend (or an earlier case) remembered.
TM = {**NO_DEBUG, **TICKETMASTER_ENV}
DE, JP, FAILING = {"X-Forwarded-For": "84.124.22.13"}, {"X-Forwarded-For": "1.2.3.4"}, {"X-Forwarded-For": "9.9.9.9"}


def events(name: str, artist: str = "{{artist.sigur}}", **kwargs) -> Case:
    kwargs.setdefault("env", TM)
    kwargs.setdefault("plus", True)
    kwargs["headers"] = {**JSON, **kwargs.get("headers", {})}
    return Case(f"/api/artists/{artist}/events", name=f"artist-events/{name}", write=True, **kwargs)


CASES += [
    events("guest", auth=None, plus=None),
    events("community", plus=False),
    events("community/html", plus=False, headers={"Accept": "text/html"}, scrub=BOOST),
    events("unknown artist", artist="01HZZZZZZZZZZZZZZZZZZZZZZZ", plus=None),
    events("unknown artist/html", artist="01HZZZZZZZZZZZZZZZZZZZZZZZ", plus=None, headers={"Accept": "text/html"},
           scrub=BOOST),
    events("nearby", headers=DE),
    events("nearby/alice", auth="alice", headers=DE),
    events("none nearby, so anywhere", headers=JP),
    events("bogon client, so the default country", ),
    events("TICKETMASTER_DEFAULT_COUNTRY_CODE", headers={"X-Forwarded-For": "10.1.2.3"},
           env={**TM, "TICKETMASTER_DEFAULT_COUNTRY_CODE": "DE"}),
    events("sparse event", artist="{{artist.motor}}", headers=DE),
    events("events fail", artist="{{artist.bob_public}}", headers=DE),
    events("unreadable time", artist="{{artist.sakamoto}}", headers=DE),
    events("no attraction", artist="{{artist.noyear}}", headers=DE),
    events("unknown artist name", artist="{{artist.unknown}}", headers=DE),
    events("various artists", artist="{{artist.various}}", headers=DE),
    events("ipinfo fails", headers=FAILING),
    events("no keys", headers=DE, env={**NO_DEBUG, **{k: "" for k in TICKETMASTER_ENV}}),
    events("another organization", artist="{{artist.carol}}", headers=DE),
    events("another organization/carol", auth="carol", headers=DE),
    events("private artist of another user", artist="{{artist.alice_private}}", auth="bob", headers=DE),
]

# Album and artist information (#134): entries from Last.fm, faked by parity.py's fake_lastfm() (whose docstring
# says what it answers), with MusicBrainz off; and the empty entries of the null encyclopedia without Last.fm.
# Every case restores the snapshot before each side, so neither reads the entry the other backend cached (PHP's
# Last.fm answers go to the encyclopedia store both backends share), and diffs albums and artists, which an
# information request may give a cover or image. MusicBrainz, Wikidata, Wikipedia, the Cover Art Archive and
# Spotify are left to rust/tests/it/encyclopedia_service.rs: PHP fixes their endpoints.
INFO = {**NO_DEBUG, **LASTFM_ENV}
NO_ENCYCLOPEDIA = {**NO_DEBUG, "USE_MUSICBRAINZ": "false"}
LIBRARY_ROWS = {"albums": [], "artists": []}


def information(kind: str, name: str, model: str, **kwargs) -> Case:
    kwargs.setdefault("env", INFO)
    kwargs["headers"] = {**JSON, **kwargs.get("headers", {})}
    return Case(f"/api/{kind}s/{model}/information", name=f"information/{kind}/{name}", write=True,
                rows=LIBRARY_ROWS, **kwargs)


def described(table: str, key: str) -> list[str]:
    return [f"UPDATE {table} SET description = '<p>My <b>own</b> words</p><script>alert(1)</script>' "
            f"WHERE id = '{{{{{key}}}}}'"]


CASES += [
    information("album", "found", "{{album.sigur}}"),
    information("album", "found/alice", "{{album.sigur}}", auth="alice"),
    information("album", "single track", "{{album.motor}}"),
    information("album", "not found", "{{album.noyear}}"),
    information("album", "lastfm fails", "{{album.bob_public}}"),
    information("album", "compilation", "{{album.various}}"),
    information("album", "own description", "{{album.sigur}}", sql=described("albums", "album.sigur")),
    information("album", "no cover", "{{album.sigur}}",
                sql=["UPDATE albums SET cover = '' WHERE id = '{{album.sigur}}'"]),
    information("album", "unknown album name", "{{album.sigur}}",
                sql=["UPDATE albums SET name = 'Unknown Album' WHERE id = '{{album.sigur}}'"]),
    information("album", "unknown album name, own description", "{{album.sigur}}",
                sql=["UPDATE albums SET name = 'Unknown Album' WHERE id = '{{album.sigur}}'",
                     *described("albums", "album.sigur")]),
    information("album", "without lastfm", "{{album.sigur}}", env=NO_ENCYCLOPEDIA),
    information("album", "without lastfm, no cover", "{{album.no_cover}}", env=NO_ENCYCLOPEDIA),
    information("album", "another organization", "{{album.carol}}"),
    information("album", "private album of another user", "{{album.alice_private}}", auth="bob", plus=True),
    information("album", "private album of another user/community", "{{album.alice_private}}", auth="bob",
                plus=False),
    information("album", "unknown", "01HZZZZZZZZZZZZZZZZZZZZZZZ"),
    information("album", "unknown/html", "01HZZZZZZZZZZZZZZZZZZZZZZZ", headers={"Accept": "text/html"},
                scrub=BOOST),
    information("album", "guest", "{{album.sigur}}", auth=None),

    information("artist", "found", "{{artist.sigur}}"),
    information("artist", "found/alice", "{{artist.sigur}}", auth="alice"),
    information("artist", "markup", "{{artist.motor}}"),
    information("artist", "not found", "{{artist.noyear}}"),
    information("artist", "lastfm fails", "{{artist.bob_public}}"),
    information("artist", "unknown artist name", "{{artist.unknown}}"),
    information("artist", "various artists", "{{artist.various}}"),
    information("artist", "various artists, own description", "{{artist.various}}",
                sql=described("artists", "artist.various")),
    information("artist", "own description", "{{artist.sigur}}", sql=described("artists", "artist.sigur")),
    information("artist", "no image", "{{artist.sigur}}",
                sql=["UPDATE artists SET image = '' WHERE id = '{{artist.sigur}}'"]),
    information("artist", "without lastfm", "{{artist.sigur}}", env=NO_ENCYCLOPEDIA),
    information("artist", "another organization", "{{artist.carol}}"),
    information("artist", "private artist of another user", "{{artist.alice_private}}", auth="bob", plus=True),
    information("artist", "unknown", "01HZZZZZZZZZZZZZZZZZZZZZZZ"),
    information("artist", "guest", "{{artist.sigur}}", auth=None),
]

# The AI assistant endpoint (#145): Plus only, `throttle:10,1`, and 404 unless the organization's AI
# settings are usable. The seed stores no AI settings, so an authenticated Plus request 404s after
# validation and a Community one 404s at `RequiresPlus`; both bodies carry the debug trace, which
# NO_DEBUG leaves out. The success path calls the real provider, so it isn't a corpus case:
# rust/tests/it/ai_prompt.rs covers it, the provider's key included, with the fake gateway.
CASES += [
    Case("/api/ai/prompt", auth=None, name="ai/prompt/guest"),
    Case("/api/ai/prompt", auth="admin", name="ai/prompt/unusable settings", env=NO_DEBUG,
         json={"prompt": "Play some jazz"}),
    Case("/api/ai/prompt", auth="admin", name="ai/prompt/missing prompt", json={}),
    Case("/api/ai/prompt", auth="admin", name="ai/prompt/prompt too long", json={"prompt": "a" * 501}),
    Case("/api/ai/prompt", auth="admin", name="ai/prompt/prompt not a string", json={"prompt": ["x"]}),
    Case("/api/ai/prompt", auth="admin", name="ai/prompt/current song not a string",
         json={"prompt": "Play some jazz", "current_song_id": 1}),
    Case("/api/ai/prompt", auth="admin", name="ai/prompt/current song array",
         json={"prompt": "Play some jazz", "current_song_id": ["1"]}),
    Case("/api/ai/prompt", auth="admin", name="ai/prompt/radio station not a string",
         json={"prompt": "Play some jazz", "current_radio_station_id": True}),
    Case("/api/ai/prompt", auth="admin", name="ai/prompt/conversation not a string",
         json={"prompt": "Play some jazz", "conversation_id": 1.5}),
    Case("/api/ai/prompt", auth="admin", name="ai/prompt/prompt is a boolean", json={"prompt": True}),
]

# PHP keeps answering the methods Rust doesn't serve on the paths Rust serves (rust/src/http/proxy.rs's
# SERVED_BY_RUST): a GET of a path PHP has only other routes on (its 404), other methods (its 405) and CORS
# preflights (its 204), for the routes of #128, #129, #136, #137, #138 and #142, and broadcasting auth (#67).
PREFLIGHT = {"Origin": "http://elsewhere.test", "Access-Control-Request-Method": "POST"}
for path, name, served in [
    ("/api/listenbrainz/token", "listenbrainz/token", {"POST", "DELETE"}),
    ("/api/songs/{{song.sigur}}/scrobble", "scrobble", {"POST"}),
    ("/api/lastfm/authorization-url", "lastfm/authorization-url", {"GET"}),
    ("/api/lastfm/session-key", "lastfm/session-key", {"POST"}),
    ("/api/lastfm/disconnect", "lastfm/disconnect", {"DELETE"}),
    ("/lastfm/callback", "lastfm/callback", {"GET"}),
    ("/itunes/song/{{album.sigur}}", "itunes/song", {"GET"}),
    ("/api/settings/youtube", "youtube/settings", {"PUT"}),
    ("/api/settings/ai", "ai/settings", {"PUT"}),
    ("/api/ai/prompt", "ai/prompt", {"POST"}),
    ("/api/youtube/search/song/{{song.sigur}}", "youtube/search", {"GET"}),
    ("/api/broadcasting/auth", "broadcasting/auth", {"POST"}),
    ("/api/artists/{{artist.sigur}}/events", "artist-events", {"GET"}),
    ("/api/albums/{{album.sigur}}/information", "information/album", {"GET"}),
    ("/api/artists/{{artist.sigur}}/information", "information/artist", {"GET"}),
]:
    if "GET" not in served:
        CASES.append(Case(path, name=f"{name}/other methods/get", headers=JSON, env=NO_DEBUG))
    other = "PATCH" if "PUT" in served else "PUT"
    CASES += [
        Case(path, method=other, json={}, name=f"{name}/other methods/{other.lower()}", headers=JSON, env=NO_DEBUG),
        Case(path, method="OPTIONS", auth=None, name=f"{name}/other methods/preflight", headers=PREFLIGHT),
    ]

# Rust serves these routes, so --strict leaves out the headers only the frameworks differ in.
for case in CASES:
    case.ignore_headers = RUST_FRAMEWORK_HEADERS
