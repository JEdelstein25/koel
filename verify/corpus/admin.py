"""Section #10 (#203): the app shell, settings, license activation and demo mode.

The index and remote pages compare what the Vue app boots from, not the page byte for byte: window.KOEL (the base
globals, index's extra globals and its demo_account or auth_token), the page title, and the list of <script>,
<link> and <meta> tags (koel_page()). They run for community and Plus (--plus), for the log, reverb and pusher
broadcasters, with a CDN and a mailer, with clean URLs on and off (the fallback route), with proxy auth (Plus) and
in demo mode. Demo mode also covers /demo/new-session (the same email from the same client IP, crawlers get
demo@koel.dev, a second visit reuses the user) and a sample of the routes HandleDemoMode restricts.

Real license activation calls Lemon Squeezy, which can't be faked for PHP (its URL is hard-coded), so only the
answers that don't reach it are compared here: a non-admin, an admin when already Plus, and validation.
"""

from __future__ import annotations

import json
import re
from typing import Callable

from parity import Case, Response, RUST_FRAMEWORK_HEADERS

# Error cases run as in production: PHP's debug mode adds the exception and its trace to a JSON error.
NO_DEBUG = {"APP_DEBUG": "false"}
# Laravel Boost (a dev dependency) injects its browser logger into PHP's HTML pages in local development.
BOOST = [r'(?s)\s*(<script id="browser-logger-active">.*?</script>\s*)?</head>']
PNG = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEUlEQVR4nGP4z8DA8B+MgBgAHfAD/dPQfSYAAAAASUVORK5CYII="
# Stored images get random names.
IMAGE_NAME = r"\b[0-9a-z]{26}\.(avif|webp|png|jpe?g)"  # ULIDs
SETTINGS = {"settings": [], "audits": []}

REVERB = {"BROADCAST_CONNECTION": "reverb", "REVERB_APP_ID": "parity", "REVERB_APP_KEY": "parity-reverb-key",
          "REVERB_APP_SECRET": "parity-reverb-secret", "REVERB_HOST": "ws.parity.test", "REVERB_PORT": "443",
          "REVERB_SCHEME": "https"}
# Pusher, a CDN for static assets, and a real mailer.
PUSHER = {"BROADCAST_CONNECTION": "pusher", "PUSHER_APP_ID": "parity", "PUSHER_APP_KEY": "parity-pusher-key",
          "PUSHER_APP_SECRET": "parity-pusher-secret", "PUSHER_APP_CLUSTER": "eu", "CDN_URL": "https://cdn.parity.test/",
          "MAIL_MAILER": "smtp", "MAIL_HOST": "127.0.0.1", "MAIL_PORT": "1025"}
CLEAN_URLS = {"CLEAN_URLS_ENABLED": "true"}
DEMO = {"KOEL_DEMO": "true"}
OIDC = {"SSO_OIDC_ISSUER": "http://127.0.0.1:8114", "SSO_OIDC_CLIENT_ID": "parity",
        "SSO_OIDC_CLIENT_SECRET": "parity-oidc-secret", "SSO_OIDC_BUTTON_LABEL": "Parity SSO"}
PROXY_AUTH = {"PROXY_AUTH_ENABLED": "true", "PROXY_AUTH_ALLOW_LIST": "127.0.0.0/8"}


# ------------------------------------------------------------------------------------------ page extraction

_DECODER = json.JSONDecoder()


def koel_globals(html: str) -> dict:
    """window.KOEL as the browser ends up with it: the base assignment, then Object.assign and key assignments."""
    out: dict = {}
    for m in re.finditer(r"window\.KOEL\s*=\s*|Object\.assign\(window\.KOEL,\s*|window\.KOEL\.(\w+)\s*=\s*", html):
        value, _ = _DECODER.raw_decode(html, m.end())
        if m.group(1):
            out[m.group(1)] = value
        else:
            out.update(value)
    return out


def page_tags(html: str) -> list[str]:
    """<title> and every <script>, <link> and <meta> opening tag, in page order, whitespace and `/>` normalized."""
    html = re.sub(BOOST[0], "</head>", html)
    tags = [re.sub(r"\s*/?>$", ">", re.sub(r"\s+", " ", t)) for t in re.findall(r"<(?:script|link|meta)\b[^>]*>", html)]
    title = re.search(r"<title>(.*?)</title>", html, re.S)
    return [f"<title>{title.group(1).strip() if title else None}</title>", *tags]


def _get(data: dict, path: str):
    for key in path.split("."):
        data = data.get(key) if isinstance(data, dict) else None
    return data


def koel_page(mask: list[str] | None = None, require: list[str] | None = None) -> Callable[[Response, Response], list[str]]:
    """A check for the index and remote pages: Content-Type, window.KOEL and the page's tags must match. `mask`
    lists dotted window.KOEL paths compared only as present or not (fresh tokens); `require` lists paths side A
    must have a non-empty value at, so the case keeps testing what it names."""
    def masked(data: dict) -> dict:
        for path in mask or []:
            *parents, last = path.split(".")
            node = _get(data, ".".join(parents)) if parents else data
            if isinstance(node, dict) and node.get(last) is not None:
                node[last] = "<set>"
        return data

    def check(a: Response, b: Response) -> list[str]:
        problems = []
        if a.header("content-type") != b.header("content-type"):
            problems.append(f"content-type: A {a.header('content-type')}, B {b.header('content-type')}")
        ha, hb = a.decoded_body().decode(), b.decoded_body().decode()
        ka, kb = masked(koel_globals(ha)), masked(koel_globals(hb))
        if not ka:
            problems.append("side A has no window.KOEL")
        problems.extend(f"A's window.KOEL has no {path}" for path in require or [] if not _get(ka, path))
        if ka != kb:
            for key in sorted(set(ka) | set(kb)):
                if key not in kb:
                    problems.append(f"window.KOEL.{key}: missing on B (A {json.dumps(ka[key])})")
                elif key not in ka:
                    problems.append(f"window.KOEL.{key}: missing on A (B {json.dumps(kb[key])})")
                elif ka[key] != kb[key]:
                    problems.append(f"window.KOEL.{key}: A {json.dumps(ka[key])}, B {json.dumps(kb[key])}")
        ta, tb = page_tags(ha), page_tags(hb)
        if ta != tb:
            problems.append("tags: A " + json.dumps(ta) + "\n  B " + json.dumps(tb))
        return problems
    return check


def page(path: str, name: str, *, mask: list[str] | None = None, require: list[str] | None = None, **kwargs) -> Case:
    kwargs.setdefault("auth", None)
    return Case(path, name=name, compare="status", check=koel_page(mask, require), **kwargs)


def shell(suffix: str, **kwargs) -> list[Case]:
    """The index and remote pages and both manifests under one configuration."""
    return [
        page("/", f"index/{suffix}", **kwargs),
        page("/remote", f"remote/{suffix}", **kwargs),
        Case("/manifest.json", auth=None, name=f"manifest/{suffix}", **kwargs),
        Case("/manifest-remote.json", auth=None, name=f"manifest-remote/{suffix}", **kwargs),
    ]


AUTH_TOKEN = ["auth_token.token", "auth_token.audio-token"]
USERS = {"users": ["password", "remember_token", "public_id", "subsonic_api_key", "subsonic_api_key_hash"]}
# The demo user's email is the first 8 hex digits of sha1(APP_KEY . client IP) at demo.koel.dev.
DEMO_EMAIL = re.compile(r"^[0-9a-f]{8}@demo\.koel\.dev$")


def demo_account(email: re.Pattern | str) -> Callable[[Response, Response], list[str]]:
    """Side A's page must carry a demo_account with that email (so the case tests what it says)."""
    def check(a: Response, b: Response) -> list[str]:
        account = koel_globals(a.decoded_body().decode()).get("demo_account") or {}
        got = account.get("email", "")
        ok = email.match(got) if isinstance(email, re.Pattern) else got == email
        return [] if ok and account.get("password") == "demo" else [f"A's demo_account is {account}"]
    return check


def both(*checks: Callable[[Response, Response], list[str]]) -> Callable[[Response, Response], list[str]]:
    return lambda a, b: [p for c in checks for p in c(a, b)]


CRAWLER = {"User-Agent": "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)"}

CASES = [
    # ------------------------------------------------------------------ app shell
    *shell("default"),
    *shell("reverb", env=REVERB),  # window.KOEL.reverb is null on the log broadcaster
    *shell("pusher-cdn-mail", env=PUSHER),
    page("/", "index/signed-in", auth="admin"),  # a bearer doesn't change the page
    page("/", "index/plus/oidc", env=OIDC, plus=True, require=["sso_providers"]),
    page("/", "index/plus/branding", plus=True, write=True, scrub=[IMAGE_NAME], require=["branding.logo"], steps=[
        Case("/api/settings/branding", method="PUT", json={"name": "Parity Koel", "logo": PNG, "cover": PNG},
             expect=204)]),
    page("/remote", "remote/plus/branding", plus=True, write=True, scrub=[IMAGE_NAME], steps=[
        Case("/api/settings/branding", method="PUT", json={"name": "Parity Koel", "logo": PNG}, expect=204)]),
    Case("/manifest.json", auth=None, name="manifest/plus/branding", plus=True, write=True, steps=[
        Case("/api/settings/branding", method="PUT", json={"name": "Parity Ünï", "logo": None}, expect=204)]),
    # Proxy auth (Plus only) signs the proxied user in and puts their tokens in window.KOEL.
    page("/", "index/plus/proxy-auth", plus=True, env=PROXY_AUTH, write=True, mask=AUTH_TOKEN, require=AUTH_TOKEN,
         headers={"remote-user": "{{user.alice.email}}"}),
    page("/", "index/plus/proxy-auth/new-user", plus=True, env=PROXY_AUTH, write=True, mask=AUTH_TOKEN, require=AUTH_TOKEN,
         headers={"remote-user": "proxied@parity.test", "remote-preferred-name": "Proxied Pat"},
         rows={"users": ["password", "remember_token", "public_id", "id", "subsonic_api_key", "subsonic_api_key_hash"]}),
    page("/", "index/plus/proxy-auth/no-header", plus=True, env=PROXY_AUTH),
    # logUserIn refuses a user pending deletion: AuthenticationException, which sends a browser to /.
    Case("/", auth=None, name="index/plus/proxy-auth/pending-deletion", plus=True, env=PROXY_AUTH, write=True,
         headers={"remote-user": "{{user.alice.email}}"}, compare="status", expect=302,
         sql=["UPDATE users SET deletion_requested_at = '2026-01-01 00:00:00' WHERE email = '{{user.alice.email}}'"],
         check=lambda a, b: [] if a.header("location") == b.header("location")
         else [f"location: A {a.header('location')}, B {b.header('location')}"]),
    page("/", "index/community/proxy-auth", plus=False, env=PROXY_AUTH, headers={"remote-user": "{{user.alice.email}}"}),

    # Clean URLs: the fallback renders the app for any non-API path; off, it is koel's 404 page.
    page("/", "index/clean-urls", env=CLEAN_URLS, require=["clean_urls"]),
    page("/home", "fallback/clean-urls", env=CLEAN_URLS),
    page("/playlists/some/deep/path", "fallback/clean-urls/deep", env=CLEAN_URLS),
    page("/api", "fallback/clean-urls/api-root", env=CLEAN_URLS),
    Case("/api/nope", name="fallback/clean-urls/api", env={**CLEAN_URLS, **NO_DEBUG}),
    Case("/albums/123", auth=None, method="HEAD", name="fallback/clean-urls/head", env=CLEAN_URLS,
         compare="exact", ignore_headers=RUST_FRAMEWORK_HEADERS),
    page("/albums/123", "fallback/clean-urls/proxy-auth", plus=True, env={**CLEAN_URLS, **PROXY_AUTH},
         write=True, mask=AUTH_TOKEN, require=AUTH_TOKEN, headers={"remote-user": "{{user.alice.email}}"}),
    Case("/albums/123", auth=None, name="fallback/clean-urls/demo/new-visitor",
         env={**CLEAN_URLS, **DEMO}, expect=302),
    Case("/albums/123", auth=None, name="fallback/clean-urls/demo/account", env={**CLEAN_URLS, **DEMO},
         write=True, compare="status", headers=CRAWLER,
         steps=[Case("/demo/new-session", auth=None, headers=CRAWLER, expect=302)],
         check=both(koel_page(), demo_account("demo@koel.dev"))),
    Case("/home", auth=None, name="fallback/off", scrub=BOOST, env=NO_DEBUG),
    Case("/home", auth=None, name="fallback/off/json", headers={"Accept": "application/json"}, env=NO_DEBUG),

    # ------------------------------------------------------------------ demo mode
    Case("/", auth=None, name="demo/index/new-visitor", env=DEMO),
    Case("/demo/new-session", auth=None, name="demo/new-session", env=DEMO, rows=USERS, write=True, expect=302),
    Case("/demo/new-session", auth=None, name="demo/new-session/crawler", env=DEMO, rows=USERS, write=True,
         headers=CRAWLER),
    Case("/demo/new-session", auth=None, name="demo/new-session/again", env=DEMO, rows=USERS, write=True,
         steps=[Case("/demo/new-session", auth=None, expect=302)]),
    Case("/", auth=None, name="demo/index/demo-account", env=DEMO, write=True, compare="status",
         steps=[Case("/demo/new-session", auth=None, expect=302)],
         check=both(koel_page(), demo_account(DEMO_EMAIL))),
    Case("/", auth=None, name="demo/index/demo-account/crawler", env=DEMO, write=True, compare="status",
         headers=CRAWLER, steps=[Case("/demo/new-session", auth=None, headers=CRAWLER, expect=302)],
         check=both(koel_page(), demo_account("demo@koel.dev"))),
    # The session's demo_account is flashed: a second load redirects to a new session again.
    Case("/", auth=None, name="demo/index/after-flash", env=DEMO, write=True,
         steps=[Case("/demo/new-session", auth=None, expect=302), Case("/", auth=None, expect=200)]),
    Case("/demo/new-session", auth=None, name="demo/new-session/off", scrub=BOOST, env=NO_DEBUG),
    # `#[RequiresDemo]` lets an admin through, so outside demo mode the admin's token still gets a demo user.
    Case("/demo/new-session", auth="admin", name="demo/new-session/off/admin", env=NO_DEBUG, rows=USERS, write=True),
    # The demo email hashes the client address as Symfony's getClientIp() spells it: the right-most untrusted
    # X-Forwarded-For entry as written (the harness calls from 127.0.0.1, a trusted private address).
    *[Case("/demo/new-session", auth=None, name=f"demo/new-session/forwarded/{label}", env=DEMO, rows=USERS,
           write=True, headers={"X-Forwarded-For": forwarded})
      for label, forwarded in [
          ("ipv6-upper", "2001:DB8::1"),
          ("ipv6-lower", "2001:db8::1"),
          ("ipv6-uncompressed", "2001:0DB8:0000:0000:0000:0000:0000:0001"),
          ("ipv6-zeros", "2001:db8:0:0:0:0:0:1"),
          ("ipv4-mapped", "::FFFF:203.0.113.7"),
          ("ipv6-bracketed-port", "[2001:DB8::1]:443"),
          ("ipv4-port", "203.0.113.7:8080"),
          ("chain", "2001:DB8::1, 198.51.100.9, 10.0.0.5"),
          ("invalid-entries", "2001:DB8::1, garbage, fe80::1%eth0, 01.2.3.4"),
          ("mapped-private-proxy", "2001:DB8::1, ::ffff:10.0.0.5"),
          ("only-proxies", "10.0.0.5, FD00::1"),
      ]],
    # Laravel's TRUSTED_PROXIES=* trusts every address, so the first valid forwarded entry is the client.
    Case("/demo/new-session", auth=None, name="demo/new-session/forwarded/trust-any", env={**DEMO, "TRUSTED_PROXIES": "*"},
         rows=USERS, write=True, headers={"X-Forwarded-For": "garbage, 2001:DB8::1, 198.51.100.9"}),
    # A demo user made with a token goes into that user's organization (`getCurrentOrganization()`).
    Case("/demo/new-session", auth="carol", name="demo/new-session/other-organization", env=DEMO, rows=USERS,
         write=True),
    page("/remote", "demo/remote", env=DEMO),
    Case("/manifest.json", auth=None, name="demo/manifest", env=DEMO),
    Case("/api/demo/credits", name="demo/credits/demo-mode", env=DEMO),
    # A sample of HandleDemoMode's restrictions: 403 (or the attribute's code) unless an admin.
    Case("/api/me", method="PUT", auth="alice", name="demo/restricted/profile", env={**DEMO, **NO_DEBUG},
         json={"name": "Renamed", "email": "{{user.alice.email}}", "current_password": "{{password.others}}"},
         rows=USERS),
    Case("/api/me/password", method="PUT", auth="alice", name="demo/restricted/password", env={**DEMO, **NO_DEBUG},
         json={"current_password": "{{password.others}}", "new_password": "N3w-parity-pass!"}, rows=USERS),
    Case("/api/radio/stations", method="POST", auth="alice", name="demo/restricted/radio", env={**DEMO, **NO_DEBUG},
         json={"name": "Nope", "url": "https://radio.parity.test/stream"}, rows={"radio_stations": []}),
    Case("/api/radio/stations/{{radio.admin_public}}", method="DELETE", name="demo/restricted/radio/admin",
         env={**DEMO, **NO_DEBUG}, rows={"radio_stations": []}),
    Case("/api/podcasts", method="POST", auth="alice", name="demo/restricted/podcast", env={**DEMO, **NO_DEBUG},
         json={"url": "https://podcast.parity.test/feed.xml"}),
    Case("/api/forgot-password", method="POST", auth=None, name="demo/restricted/forgot-password",
         env={**DEMO, **NO_DEBUG}, json={"email": "{{user.alice.email}}"}),
    Case("/api/upload", method="POST", auth="alice", name="demo/restricted/upload", env={**DEMO, **NO_DEBUG},
         files={"file": "tests/songs/full.mp3"}),

    # ------------------------------------------------------------------ settings
    Case("/api/demo/credits", name="demo credits"),
    Case("/api/demo/credits", auth=None, name="demo credits/guest"),
    Case("/api/settings/media-path", method="PUT", json={"path": "{{media_path}}"}, name="media-path/same",
         rows={**SETTINGS, "songs": [], "folders": []}),
    Case("/api/settings/media-path", method="PUT", json={"path": "{{media_path}}//subdir/"},
         name="media-path/subdir", rows={**SETTINGS, "songs": [], "folders": []}),
    # The audit row records the client address as Symfony's getClientIp() spells it (PostgreSQL's inet column
    # normalizes it on both sides; MariaDB and SQLite keep the text).
    *[Case("/api/settings/media-path", method="PUT", json={"path": "{{media_path}}//subdir/"},
           name=f"media-path/audit-ip/{label}", rows=SETTINGS, headers={"X-Forwarded-For": forwarded})
      for label, forwarded in [
          ("ipv6-upper", "2001:DB8::1"),
          ("ipv6-uncompressed", "2001:0DB8:0000:0000:0000:0000:0000:0001"),
          ("ipv4-mapped", "::FFFF:203.0.113.7"),
          ("chain", "[2001:DB8::2]:443, 198.51.100.9, FD00::1"),
      ]],
    # A file without a song row becomes a new public song of the admin, with getID3's length (#244); the new UUID
    # is scrubbed.
    Case("/api/settings/media-path", method="PUT", json={"path": "{{media_path}}/subdir//"}, name="media-path/new-song",
         sql=["DELETE FROM songs WHERE path LIKE '%/subdir/no-name.mp3'"],
         scrub=[r'[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}'],
         rows={**SETTINGS, "songs": ["id", "mtime"], "folders": ["id"], "albums": ["id"], "artists": ["id"]}),
    # A modified file is rescanned. Its getID3 length (10.083265306122449) has more than the 14 digits PDO stores,
    # so Eloquent counts it as changed and the audit lists it even when the stored digits stay the same (#244);
    # with other stored digits, the audit's new value is still the full one.
    *[Case("/api/settings/media-path", method="PUT", json={"path": "{{media_path}}"},
           name=f"media-path/rescan/{name}",
           sql=[f"UPDATE songs SET mtime = mtime - 1{extra} WHERE path LIKE '%/full-vorbis-comments.flac'"],
           rows={**SETTINGS, "songs": [], "folders": []})
      for name, extra in [("same length digits", ""), ("other length", ", length = 10")]],
    Case("/api/settings/media-path", method="PUT", json={"path": "/nonexistent/parity"}, name="media-path/missing-dir",
         rows=SETTINGS, env=NO_DEBUG),
    Case("/api/settings/media-path", method="PUT", json={}, name="media-path/no-path", rows=SETTINGS, env=NO_DEBUG),
    Case("/api/settings/media-path", method="PUT", json={"path": 42}, name="media-path/number", rows=SETTINGS,
         env=NO_DEBUG),
    # Odd input: blank text is null after TrimStrings and ConvertEmptyStringsToNull, which both rules refuse;
    # `is_dir` of a non-empty list is PHP's TypeError.
    *[Case("/api/settings/media-path", method="PUT", json={"path": path}, name=f"media-path/odd/{name}", rows=SETTINGS,
           env=NO_DEBUG)
      for name, path in [("blank", "  "), ("null", None), ("empty list", []), ("list", ["/tmp"]), ("true", True)]],
    Case("/api/settings/media-path", method="PUT", form={"path": "{{media_path}}"}, name="media-path/form",
         rows={**SETTINGS, "songs": [], "folders": []}),
    Case("/api/settings/media-path", method="PUT", auth="alice", json={"path": "{{media_path}}"},
         name="media-path/regular-user", rows=SETTINGS, env=NO_DEBUG),
    Case("/api/settings/media-path", method="PUT", auth="bob", json={"path": "{{media_path}}"},
         name="media-path/manager", rows=SETTINGS, env=NO_DEBUG),
    Case("/api/settings/media-path", method="PUT", auth=None, json={"path": "{{media_path}}"},
         name="media-path/guest", rows=SETTINGS),

    # Branding is Plus only: 404 in community.
    Case("/api/settings/branding", method="PUT", json={"name": "Parity Koel"}, name="set branding",
         rows=SETTINGS, plus=False, env=NO_DEBUG),
    Case("/api/settings/branding", method="PUT", auth="alice", json={"name": "Nope"},
         name="set branding as a regular user", plus=False, env=NO_DEBUG),
    Case("/api/settings/branding", method="PUT", json={"name": "Parity Koel", "logo": PNG, "cover": PNG},
         name="branding/plus/images", plus=True, rows=SETTINGS, scrub=[IMAGE_NAME]),
    Case("/api/settings/branding", method="PUT", json={"name": "Parity Koel", "logo": None, "cover": None},
         name="branding/plus/no-images", plus=True, rows=SETTINGS),
    Case("/api/settings/branding", method="PUT", form={"name": "From a form"}, name="branding/plus/form",
         plus=True, rows=SETTINGS),
    # Keeping the current logo sends its URL back, which skips ValidImageData.
    Case("/api/settings/branding", method="PUT", name="branding/plus/keep-logo", plus=True, rows=SETTINGS,
         scrub=[IMAGE_NAME],
         steps=[Case("/api/settings/branding", method="PUT", json={"name": "First", "logo": PNG}, expect=204),
                Case("/", auth=None, expect=200,
                     save={"logo": lambda r: koel_globals(r.decoded_body().decode())["branding"]["logo"]})],
         json=lambda v: {"name": "Second", "logo": v["logo"]}),
    Case("/api/settings/branding", method="PUT", json={"name": "Parity", "logo": "not an image"},
         name="branding/plus/bad-logo", plus=True, rows=SETTINGS, env=NO_DEBUG),
    # Odd input: blank and non-text names, a number as the logo (PHP's base64_decode reads "42" as a byte, so only
    # `string` fails), a list as the cover, and blank images, which remove them.
    Case("/api/settings/branding", method="PUT", json={"name": "  ", "logo": 42, "cover": ["x"]},
         name="branding/plus/odd/blank name", plus=True, rows=SETTINGS, env=NO_DEBUG),
    Case("/api/settings/branding", method="PUT", json={"name": 7, "logo": {"a": 1}, "cover": True},
         name="branding/plus/odd/number name", plus=True, rows=SETTINGS, env=NO_DEBUG),
    Case("/api/settings/branding", method="PUT", json={"name": "Blank Images", "logo": "  ", "cover": ""},
         name="branding/plus/odd/blank images", plus=True, rows=SETTINGS),
    Case("/api/settings/branding", method="PUT", json={"logo": PNG}, name="branding/plus/no-name", plus=True,
         rows=SETTINGS, env=NO_DEBUG),
    Case("/api/settings/branding", method="PUT", auth="alice", json={"name": "Nope"},
         name="branding/plus/regular-user", plus=True, rows=SETTINGS, env=NO_DEBUG),
    Case("/api/settings/branding", method="PUT", auth="carol", json={"name": "Carol's Koel"},
         name="branding/plus/other-organization", plus=True, rows=SETTINGS),
    Case("/api/settings/branding", method="PUT", auth=None, json={"name": "Nope"}, name="branding/guest",
         rows=SETTINGS),

    # ------------------------------------------------------------------ licenses
    Case("/api/licenses/activate", method="POST", auth="alice", json={"key": "nope"},
         name="activate a license as a regular user", env=NO_DEBUG),
    Case("/api/licenses/activate", method="POST", auth="bob", json={"key": "nope"}, name="license/activate/manager",
         env=NO_DEBUG),
    Case("/api/licenses/activate", method="POST", json={}, name="license/activate/no-key", env=NO_DEBUG,
         rows={"licenses": []}),
    Case("/api/licenses/activate", method="POST", json={"key": ["x"]}, name="license/activate/not-a-string",
         env=NO_DEBUG),
    Case("/api/licenses/activate", method="POST", json={"key": "another-key"}, name="license/activate/already-plus",
         plus=True, env=NO_DEBUG, rows={"licenses": []}),
    Case("/api/licenses/activate", method="POST", auth=None, json={"key": "nope"}, name="license/activate/guest"),
    # Rust serves the route (#197): the 422s come before the policy's 403, and other methods stay PHP's.
    *[Case("/api/licenses/activate", method="POST", auth="alice", json=body, name=f"license/activate/{name}",
           env=NO_DEBUG, rows={"licenses": []})
      for name, body in [("null-key", {"key": None}), ("blank-key", {"key": "  "}), ("number-key", {"key": 42}),
                         ("object-key", {"key": {"a": "b"}})]],
    Case("/api/licenses/activate", method="POST", auth="alice", form={"key": ""}, name="license/activate/form-body",
         env=NO_DEBUG),
    *[Case("/api/licenses/activate", method=method, json={"key": "nope"},
           name=f"license/activate/other methods/{method}", env=NO_DEBUG) for method in ["GET", "PUT", "DELETE"]],
]
