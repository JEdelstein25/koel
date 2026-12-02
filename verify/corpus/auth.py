"""Section #2 (#186): sign-in, accounts and permissions, every route the section owns.

Multi-step cases send their setup requests on each side first (see `steps` on Case in parity.py). Cross-backend
cases (`cross/...`) do one half on the side's own backend and the other half on the other side's (`on="other"`),
on the same database: with PHP as A and Rust as B, side A's run issues on PHP and uses on Rust, and side B's run
the reverse. Mail cases read the reset, email-change and invitation links from Mailpit (MAIL_ENV); SSO cases sign
in against a fake OpenID Connect provider that parity.py starts (OIDC_ENV).
"""

import base64
import hashlib
import re

from corpus._auth import Authenticator, bearer, bracketed, location_param, mail, totp
from parity import MAIL_ENV, OIDC_ENV, Case, Response, oidc_code

# Columns that differ on every write (random salts, IVs, tokens) or hold the current time: null vs set only.
USERS = ["password", "remember_token", "two_factor_secret", "two_factor_recovery_codes", "two_factor_confirmed_at",
         "public_id", "invitation_token", "invited_at", "invitation_accepted_at", "subsonic_api_key",
         "deletion_requested_at", "subsonic_api_key_hash"]
TOKENS = ["token"]
ROWS = {"users": USERS, "personal_access_tokens": TOKENS}
# User writes also diff their audits (#182): a created audit lists the attributes in the order PHP's create set them,
# so the values that differ on every write are blanked inside the JSON, keeping its keys and their order, and the
# times keep their format (PHP writes the Carbon it set as ISO 8601 with microseconds; Rust's have none).
USER_AUDIT_SCRUB = [*(rf'(?<={key}\\":)[^,}}]+' for key in
                      ["public_id", "subsonic_api_key", "subsonic_api_key_hash"]),
                    *(rf'(?<={key}\\":\\")\d{{4}}-\d\d-\d\d' for key in ["invited_at", "invitation_accepted_at"]),
                    r"(?<=<scrubbed>[ T])\d\d:\d\d:\d\d", r"(?<=<scrubbed>\.)\d{6}(?=Z)"]


def audited(rows: dict) -> dict:
    return {**rows, "audits": ["id", "auditable_id"]}
LOGIN = ["token", "audio-token"]  # fresh tokens in a login response
NEW_PASSWORD = "Parity-New-Password-2026!"
AVATAR_PNG = ("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAgAAAAIAQMAAAD+wSzIAAAABlBMVEX///+/v7+jQ3Y5AAAADklEQVQI12P4"
              "AIX8EAgALgAD/aNpbtEAAAAASUVORK5CYII")
# PHP's debug mode adds the exception and its trace to JSON errors, which Rust doesn't; cases of routes Rust serves
# whose answer is an error run as in production.
NO_DEBUG = {"APP_DEBUG": "false"}
# Laravel Boost (a dev dependency) injects its browser logger before PHP's `</head>`, such as the SSO callback page's;
# this blanks it with the `</head>` both sides have.
BOOST_LOGGER = r'(?s)(<script id="browser-logger-active">.*?</script>\s*)?</head>'

ADMIN = {"email": "{{user.admin.email}}", "password": "{{password.admin}}"}
ERIN = {"email": "{{user.erin.email}}", "password": "{{password.others}}"}
ERIN_TOTP = lambda v: {"code": totp(v["totp_secret.erin"])}  # noqa: E731

PASSKEY = Authenticator(b"parity-passkey-credential-0001")


def login(creds: dict, **kw) -> Case:
    return Case("/api/me", method="POST", auth=None, json=creds, expect=200, name="log in", **kw)


REGENERATE = "/api/me/subsonic-api-key/regenerate"
SUBSONIC_KEY = r'"subsonic_api_key":"[^"]+"'


def regenerated() -> Case:
    """Step: alice regenerates her Subsonic API key; saves it as k and its token for the salt paritysalt as t."""
    return Case(REGENERATE, method="POST", auth="alice", expect=200,
                save={"k": "subsonic_api_key",
                      "t": lambda r: hashlib.md5((r.json()["subsonic_api_key"] + "paritysalt").encode()).hexdigest()})


def subsonic_answer(code: int | None = None):
    """A check that both sides' Subsonic response is ok, or the error with this code: a ping both sides fail the
    same way would otherwise compare equal."""
    def check(a: Response, b: Response) -> list[str]:
        def answer(res: Response):
            body = res.json()["subsonic-response"]
            return body.get("error", {}).get("code") if body["status"] == "failed" else None
        return [f"{side}: Subsonic error {got}, expected {code or 'ok'}"
                for side, res in (("A", a), ("B", b)) if (got := answer(res)) != code]
    return check


def erin_challenge(on: str = "self") -> list[Case]:
    """Steps: erin signs in with her password and gets a two-factor login token."""
    return [login(ERIN, on=on, save={"login_token": "login_token"})]


def passkey_registered(auth: str = "admin") -> list[Case]:
    """Steps: register PASSKEY for a seed user (password confirmation, then the attestation)."""
    password = "{{password.admin}}" if auth == "admin" else "{{password.others}}"
    return [
        Case("/api/me/passkeys/registration-options", method="POST", auth=auth, json={"password": password},
             expect=200, save={"reg": lambda r: r.json(), "handle": "user.id"}),
        Case("/api/me/passkeys", method="POST", auth=auth, expect=201, save={"passkey": "id"},
             json=lambda v: {"name": "Parity key", "credential": PASSKEY.register(v["reg"])}),
    ]


def passkey_login_options(on: str = "self") -> Case:
    """Step: options to sign in with a passkey, and their login token."""
    return Case("/api/me/passkey-login-options", auth=None, expect=200, on=on,
                save={"login_options": lambda r: r.json()["options"], "login_token": "login_token"})


def passkey_with_key(**changes) -> list[Case]:
    """Steps: register PASSKEY for admin with its COSE key changed in a way registration accepts (it reads
    only the key's type and algorithm), then get options to sign in."""
    return [passkey_registered()[0],
            Case("/api/me/passkeys", method="POST", expect=201, save={"passkey": "id"},
                 json=lambda v: {"name": "Parity key", "credential": PASSKEY.register(v["reg"], PASSKEY.cose_key(**changes))}),
            passkey_login_options()]


def der_with_padding(der: bytes) -> bytes:
    """A DER signature with two bytes after `s` inside the sequence, which cose-lib's reader ignores."""
    return bytes([der[0], der[1] + 2]) + der[2:] + b"\0\0"


def email_change_path(res: Response) -> str:
    """The signed API path in a ConfirmEmailChange mail: #/email-change/<base64 of 'email-change/confirm/...'>."""
    return base64.b64decode(after(res, "email-change/")).decode()


def reset_token(res: Response) -> str:
    """The token in a reset-password mail: #/reset-password/<base64 of 'email|token'>."""
    return base64.b64decode(after(res, "reset-password/")).decode().split("|", 1)[1]


def after(res: Response, marker: str) -> str:
    text = res.body.decode()
    start = text.index(marker) + len(marker)
    end = start
    while end < len(text) and text[end] not in " \r\n)]>\"'":
        end += 1
    return text[start:end]


def deleted_user_approved(a: Response, b: Response) -> list[str]:
    """#186's approved difference: PHP fails to delete a user with favorites (500, row kept), Rust deletes it.
    Every other user row must still match."""
    dave = a.manifest["user.dave"]
    problems = []
    if b.status != 204:
        problems.append(f"B answered {b.status}, not 204")
    if any(r["id"] == dave for r in b.rows["users"]):
        problems.append("B kept dave's user row")
    if any(r["user_id"] == dave for r in b.rows["favorites"]):
        problems.append("B kept dave's favorites")
    others = lambda rows: sorted(str({k: v for k, v in r.items() if k not in USERS + ["updated_at"]})  # noqa: E731
                                 for r in rows if r["id"] != dave)
    if others(a.rows["users"]) != others(b.rows["users"]):
        problems.append("other users' rows differ")
    return problems


def foreign_one_time_token_approved(a: Response, b: Response) -> list[str]:
    """#176's approved difference: a one-time token the other backend issued is unknown, so each side answers what
    PHP answers for an unknown one-time token and issues no token."""
    problems = []
    for side, res in (("A", a), ("B", b)):
        if res.status != 401 or res.json() != {"message": "Invalid credentials"}:
            problems.append(f"{side} answered {res.status} {res.body[:200]!r}, not PHP's unknown one-time token 401")
    ids = lambda res: sorted(r["id"] for r in res.rows["personal_access_tokens"])  # noqa: E731
    if ids(a) != ids(b):
        problems.append("the sides' tokens differ, so one of them issued a token")
    return problems


def foreign_two_factor_login_token_approved(a: Response, b: Response) -> list[str]:
    """#177's approved difference: a two-factor login token the other backend issued is unknown, so each side answers
    what PHP answers for an unknown login token and issues no token. Since #184 the SSO callbacks issue theirs in Rust's
    cache too, so Rust no longer hands a token it doesn't know to PHP."""
    problems = []
    for side, res in (("A", a), ("B", b)):
        if res.status != 401 or res.json() != {"message": "Invalid credentials"}:
            problems.append(f"{side} answered {res.status} {res.body[:200]!r}, not PHP's unknown login token 401")
    ids = lambda res: sorted(r["id"] for r in res.rows["personal_access_tokens"])  # noqa: E731
    if ids(a) != ids(b):
        problems.append("the sides' tokens differ, so one of them issued a token")
    return problems


CASES = [
    # ---------------------------------------------------------------- log in with a password (POST /api/me)
    Case("/api/me", method="POST", auth=None, json=ADMIN, name="log in", expect=200, ignore=LOGIN,
         rows={"personal_access_tokens": ["id", "token", "tokenable_id"]}),
    Case("/api/me", method="POST", auth=None, json={"email": "{{user.alice.email}}", "password": "{{password.others}}"},
         name="log in as a user", expect=200, ignore=LOGIN, rows={"personal_access_tokens": TOKENS}),
    Case("/api/me", method="POST", auth=None, json={"email": "{{user.admin.email}}", "password": "wrong"},
         name="log in with a wrong password", expect=401, env=NO_DEBUG),
    Case("/api/me", method="POST", auth=None, json={"email": "nobody@parity.test", "password": "x"},
         name="log in with an unknown email", expect=401, env=NO_DEBUG),
    Case("/api/me", method="POST", auth=None, json={"email": "not-an-email", "password": "x"},
         name="log in with an invalid email", expect=422),
    Case("/api/me", method="POST", auth=None, json={}, name="log in without credentials", expect=422),
    Case("/api/me", method="POST", auth=None, json={"email": "{{user.pat.email}}", "password": ""},
         name="log in as a pending invitee", expect=422),
    Case("/api/me", method="POST", auth=None, json=ERIN, name="log in with two-factor on", expect=200, ignore=["login_token"],
         rows={"personal_access_tokens": TOKENS}),
    Case("/api/me", method="POST", auth=None, form=ADMIN, name="log in with a form body", expect=200, ignore=LOGIN),

    # ---------------------------------------------------------------- two-factor challenge
    Case("/api/me/two-factor-challenge", method="POST", auth=None, name="two-factor challenge with a TOTP code", expect=200,
         steps=erin_challenge(), json=lambda v: {"login_token": v["login_token"], "code": totp(v["totp_secret.erin"])},
         ignore=LOGIN, rows={"personal_access_tokens": TOKENS}),
    Case("/api/me/two-factor-challenge", method="POST", auth=None, name="two-factor challenge with a recovery code", expect=200,
         steps=erin_challenge(), json={"login_token": "{{login_token}}", "code": "{{recovery_code.erin}}"},
         ignore=LOGIN, rows=ROWS),
    Case("/api/me/two-factor-challenge", method="POST", auth=None, name="two-factor recovery code works once", expect=401,
         steps=[*erin_challenge(),
                Case("/api/me/two-factor-challenge", method="POST", auth=None, expect=200,
                     json={"login_token": "{{login_token}}", "code": "{{recovery_code.erin}}"}),
                login(ERIN, save={"login_token": "login_token"})],
         json={"login_token": "{{login_token}}", "code": "{{recovery_code.erin}}"}, env=NO_DEBUG),
    Case("/api/me/two-factor-challenge", method="POST", auth=None, name="two-factor challenge with a wrong code", expect=401,
         steps=erin_challenge(), json={"login_token": "{{login_token}}", "code": "000000"}, env=NO_DEBUG),
    Case("/api/me/two-factor-challenge", method="POST", auth=None, name="two-factor challenge with an unknown token", expect=401,
         json={"login_token": "unknown", "code": "000000"}, env=NO_DEBUG),
    Case("/api/me/two-factor-challenge", method="POST", auth=None, name="two-factor challenge without fields", expect=422,
         json={}),
    Case("/api/me/two-factor-challenge", method="POST", auth=None, name="two-factor login token works once", expect=401,
         steps=[*erin_challenge(),
                Case("/api/me/two-factor-challenge", method="POST", auth=None, expect=200, json=lambda v: {
                    "login_token": v["login_token"], "code": totp(v["totp_secret.erin"])})],
         json=lambda v: {"login_token": v["login_token"], "code": totp(v["totp_secret.erin"])}, env=NO_DEBUG),

    # ---------------------------------------------------------------- one-time tokens
    Case("/api/one-time-token", name="one-time token", expect=200, ignore=["token"], write=True),
    Case("/api/one-time-token", auth=None, name="one-time token as a guest", expect=401),
    Case("/api/me/otp", method="POST", auth=None, name="log in with a one-time token", expect=200, ignore=LOGIN,
         steps=[Case("/api/one-time-token", auth="alice", expect=200, save={"otp": "token"})],
         json={"token": "{{otp}}"}, rows={"personal_access_tokens": TOKENS}),
    Case("/api/me/otp", method="POST", auth=None, name="one-time token works once", expect=401, env=NO_DEBUG,
         steps=[Case("/api/one-time-token", auth="alice", expect=200, save={"otp": "token"}),
                Case("/api/me/otp", method="POST", auth=None, json={"token": "{{otp}}"}, expect=200)],
         json={"token": "{{otp}}"}),
    Case("/api/me/otp", method="POST", auth=None, name="log in with an unknown one-time token", expect=401,
         json={"token": "unknown"}, env=NO_DEBUG),
    Case("/api/me/otp", method="POST", auth=None, name="log in with an empty one-time token", expect=401, json={},
         env=NO_DEBUG),

    # ---------------------------------------------------------------- log out
    Case("/api/me", method="DELETE", auth=None, name="log out", expect=204, steps=[login(ADMIN, save={"t": "token"})],
         headers=bearer("t"), rows={"personal_access_tokens": TOKENS}),
    Case("/api/me", name="token is rejected after logout", expect=401, auth=None, headers=bearer("t"),
         steps=[login(ADMIN, save={"t": "token"}),
                Case("/api/me", method="DELETE", auth=None, headers=bearer("t"), expect=204)]),
    Case("/api/me", method="DELETE", auth=None, name="log out as a guest", expect=204, rows={"personal_access_tokens": TOKENS}),
    Case("/api/me", method="DELETE", auth=None, headers={"Authorization": "Bearer 999|unknown"},
         name="log out with an unknown token", expect=204, rows={"personal_access_tokens": TOKENS}),
    Case("/api/me/sessions/others", method="DELETE", name="log out other sessions", expect=204,
         steps=[login(ADMIN)], rows={"personal_access_tokens": TOKENS}),
    Case("/api/me/sessions/others", method="DELETE", auth=None, name="log out other sessions as a guest", expect=401),

    # ---------------------------------------------------------------- profile (/api/me)
    Case("/api/me", name="current user", expect=200),
    Case("/api/me", auth="gina", name="current user with the guest role", expect=200),
    Case("/api/me", auth="bob", name="current user with the manager role", expect=200),
    Case("/api/me", auth="erin", name="current user with two-factor on", expect=200),
    Case("/api/me", auth=None, name="current user as a guest", expect=401),
    Case("/api/me", auth=None, headers={"Authorization": "Bearer {{audio.alice}}"},
         name="current user with an audio token", expect=401),
    Case("/api/me", auth=None, headers={"Authorization": "Bearer 1|not-the-token"},
         name="current user with a wrong token", expect=401),
    Case("/api/me", auth=None, query={"api_token": "{{token.alice}}"}, name="current user with a query token", expect=401),
    Case("/api/user", name="current user's alias route as admin", expect=200),

    # ---------------------------------------------------------------- Subsonic API key (#16)
    *[Case(REGENERATE, method="POST", auth=user, name=f"subsonic api key/regenerate as {user}", expect=200,
           scrub=[SUBSONIC_KEY], rows=ROWS) for user in ["alice", "gina"]],
    Case(REGENERATE, method="POST", auth=None, name="subsonic api key/regenerate as a guest", expect=401, rows=ROWS),
    Case(REGENERATE, method="POST", auth=None, headers={"Authorization": "Bearer {{audio.alice}}"},
         name="subsonic api key/regenerate with an audio token", expect=401, rows=ROWS),
    Case("/rest/ping.view", auth=None, name="subsonic api key/new key signs in", expect=200, write=True,
         steps=[regenerated()], query={"f": "json", "apiKey": "{{k}}"}, check=subsonic_answer()),
    Case("/rest/ping.view", auth=None, name="subsonic api key/old key is rejected", expect=200, write=True,
         steps=[regenerated()], query={"f": "json", "apiKey": "{{subsonic.alice}}"}, check=subsonic_answer(40)),
    # PHP's 405 for the methods it has no route for (Rust sends them to PHP), without the debug trace.
    *[Case(REGENERATE, method=method, json={} if method != "GET" else None, name=f"subsonic api key/other methods/{method}",
           env={"APP_DEBUG": "false"}) for method in ["GET", "PUT", "DELETE"]],
    Case("/api/me", method="PUT", auth="alice", json={"name": "Alice Renamed", "email": "{{user.alice.email}}"},
         name="update profile name", expect=200, rows=ROWS),
    Case("/api/me", method="PUT", auth="alice", json={"name": "Alice", "email": "alice-new@parity.test"},
         name="update profile email without a mailer", expect=200, rows=ROWS),
    Case("/api/me", method="PUT", auth="alice", json={"name": "Alice", "email": "{{user.bob.email}}"},
         name="update profile with a taken email", expect=422, rows=ROWS),
    Case("/api/me", method="PUT", auth="alice", json={"name": "", "email": "bad"},
         name="update profile with invalid fields", expect=422),
    Case("/api/me", method="PUT", auth="alice", json={"name": "Alice", "email": "{{user.alice.email}}",
                                                      "avatar": "https://example.com/a.png"},
         name="update profile with a non-data avatar", expect=422),
    Case("/api/me", method="PUT", auth="alice", json={"name": "Alice", "email": "{{user.alice.email}}",
                                                      "avatar": None},
         name="update profile removing the avatar", expect=200, rows=ROWS),
    Case("/api/me", method="PUT", auth="alice", json={"name": "Alice", "email": "{{user.alice.email}}",
                                                      "avatar": AVATAR_PNG},
         scrub=[r"\b[0-9A-Za-z]{26}\.avif\b"], name="update profile with an image avatar", expect=200, rows=ROWS),
    Case("/api/me", method="PUT", auth=None, json={"name": "X", "email": "x@parity.test"},
         name="update profile as a guest", expect=401),
    Case("/api/me", method="PUT", auth="alice", json={"name": "Alice", "email": "ALICE@parity.test"},
         name="update profile email in other letter case", expect=200, rows=ROWS),
    Case("/api/me", method="PUT", auth="alice", form={"name": "Alice Form", "email": "{{user.alice.email}}"},
         name="update profile from a form", expect=200, rows=ROWS),
    Case("/api/me", method="PUT", auth="alice", json={"name": "Alice Demo", "email": "{{user.alice.email}}"},
         env={"KOEL_DEMO": "true"}, name="update profile in demo mode", expect=204, rows=ROWS),
    Case("/api/me", method="PUT", json={"name": "Koel Demo", "email": "{{user.admin.email}}"},
         env={"KOEL_DEMO": "true"}, name="update profile in demo mode as admin", expect=200, rows=ROWS),

    # ---------------------------------------------------------------- password and preferences
    Case("/api/me/password", method="PUT", auth="alice", name="change password", expect=204,
         json={"current_password": "{{password.others}}", "new_password": NEW_PASSWORD}, rows=ROWS),
    Case("/api/me/password", method="PUT", auth="alice", name="change password with a wrong current password", expect=422,
         json={"current_password": "wrong", "new_password": NEW_PASSWORD}, rows=ROWS),
    Case("/api/me/password", method="PUT", auth="alice", name="change password to a weak one", expect=422,
         json={"current_password": "{{password.others}}", "new_password": "short"}),
    Case("/api/me/password", method="PUT", auth="alice", name="change password without the current one", expect=422,
         json={"new_password": NEW_PASSWORD}),
    Case("/api/me", method="POST", auth=None, name="log in after changing password", expect=200, ignore=LOGIN,
         steps=[Case("/api/me/password", method="PUT", auth="alice", expect=204,
                     json={"current_password": "{{password.others}}", "new_password": NEW_PASSWORD})],
         json={"email": "{{user.alice.email}}", "password": NEW_PASSWORD}),
    Case("/api/me/preferences", method="PATCH", json={"key": "volume", "value": 7}, name="set a preference", expect=204,
         rows={"users": ["password", "remember_token"]}),
    Case("/api/me/preferences", method="PATCH", auth="alice", json={"key": "lyrics_zoom_level", "value": 2},
         name="set another preference", expect=204, rows=ROWS),
    Case("/api/me/preferences", method="PATCH", json={"key": "not-a-preference", "value": 1},
         name="set an unknown preference", expect=422, rows=ROWS),
    Case("/api/me/preferences", method="PATCH", json={}, name="set a preference without fields", expect=422),
    Case("/api/me/preferences", method="PATCH", form={"key": "volume", "value": "3.5"}, auth="alice",
         name="set a preference from a form", expect=204, rows=ROWS),
    Case("/api/me/preferences", method="PATCH", json={"key": "repeat_mode"}, auth="alice",
         name="set a preference without a value", expect=204, rows=ROWS),
    Case("/api/me/preferences", method="PATCH", json={"key": "equalizer_presets", "value": []}, auth="alice",
         name="set an uncustomizable preference", expect=422, rows=ROWS),
    Case("/api/me/preferences", method="PATCH", json={"key": "repeat_mode", "value": "REPEAT_SOMETIMES"}, auth="alice",
         name="set a preference to an invalid value", expect=500, env=NO_DEBUG, rows=ROWS),
    Case("/api/me/preferences", method="PATCH", auth=None, json={"key": "volume", "value": 1},
         name="set a preference as a guest", expect=401),

    # ---------------------------------------------------------------- two-factor management
    Case("/api/me/two-factor", method="POST", auth="alice", name="enroll in two-factor", expect=200,
         scrub=[r"secret=[A-Z2-7]+"], rows=ROWS),
    Case("/api/me/two-factor", method="POST", auth="erin", name="enroll in two-factor when already on", expect=422,
         env=NO_DEBUG),
    Case("/api/me/two-factor/confirm", method="POST", auth="alice", name="confirm two-factor", expect=200,
         steps=[Case("/api/me/two-factor", method="POST", auth="alice", expect=200,
                     save={"secret": lambda r: r.json()["provisioning_uri"].split("secret=")[1].split("&")[0]})],
         json=lambda v: {"code": totp(v["secret"])}, ignore=["recovery_codes.*"], rows=ROWS),
    Case("/api/me/two-factor/confirm", method="POST", auth="alice", name="confirm two-factor with a wrong code", expect=422,
         steps=[Case("/api/me/two-factor", method="POST", auth="alice", expect=200)], json={"code": "000000"},
         rows=ROWS),
    Case("/api/me/two-factor/confirm", method="POST", auth="alice", name="confirm two-factor without enrolling", expect=422,
         json={"code": "000000"}),
    Case("/api/me/two-factor", method="DELETE", auth="erin", name="disable two-factor", expect=204, json=ERIN_TOTP, rows=ROWS),
    Case("/api/me/two-factor", method="DELETE", auth="erin", name="disable two-factor with a recovery code", expect=204,
         json={"code": "{{recovery_code.erin}}"}, rows=ROWS),
    Case("/api/me/two-factor", method="DELETE", auth="erin", name="disable two-factor with a wrong code", expect=422,
         json={"code": "000000"}, rows=ROWS),
    Case("/api/me/two-factor", method="DELETE", auth="erin", name="disable two-factor without a code", expect=422, json={}),
    Case("/api/me/two-factor/recovery-codes", method="POST", auth="erin", name="regenerate recovery codes", expect=200,
         json=ERIN_TOTP, ignore=["recovery_codes.*"], rows=ROWS),
    Case("/api/me/two-factor/recovery-codes", method="POST", auth="erin",
         name="regenerate recovery codes with a wrong code", expect=422, json={"code": "000000"}),
    Case("/api/me/two-factor/recovery-codes", method="POST", auth="alice",
         name="regenerate recovery codes without two-factor", expect=422, json={"code": "000000"}),
    Case("/api/me/two-factor/confirm", method="POST", auth="alice", name="confirm two-factor with a number code",
         expect=422, json={"code": 123456}),
    Case("/api/me/two-factor", method="DELETE", auth="erin", name="disable two-factor with a form body", expect=204,
         form={"code": "{{recovery_code.erin}}"}, rows=ROWS),
    Case("/api/me/two-factor", method="PUT", auth="erin", name="two-factor, other methods (PHP's 405)", expect=405,
         json={}, env=NO_DEBUG),
    Case("/api/me/two-factor/recovery-codes", method="GET", auth="erin",
         name="two-factor recovery codes, other methods (PHP's 404)", expect=404, env=NO_DEBUG),
    Case("/api/me/two-factor-challenge", method="GET", auth=None, name="two-factor challenge, other methods (PHP's 404)",
         expect=404, env=NO_DEBUG),
    Case("/api/me/two-factor-challenge", method="POST", auth=None, name="two-factor challenge with number fields",
         expect=422, json={"login_token": 123, "code": 123456}),

    # ---------------------------------------------------------------- passkeys
    Case("/api/me/passkey-login-options", auth=None, name="passkey login options", expect=200, write=True,
         ignore=["options.challenge", "login_token"]),
    Case("/api/me/passkeys", name="passkeys, none", expect=200),
    Case("/api/me/passkeys", auth=None, name="passkeys as a guest", expect=401),
    Case("/api/me/passkeys/confirmation-options", name="passkey confirmation options", expect=200, ignore=["challenge"],
         write=True),
    Case("/api/me/passkeys/registration-options", method="POST", json={"password": "{{password.admin}}"},
         name="passkey registration options", expect=200, ignore=["challenge"]),
    Case("/api/me/passkeys/registration-options", method="POST", json={"password": "wrong"},
         name="passkey registration options with a wrong password", expect=422),
    Case("/api/me/passkeys/registration-options", method="POST", json={},
         name="passkey registration options without a password", expect=422),
    Case("/api/me/passkeys/registration-options", method="POST", auth="erin",
         json={"password": "{{password.others}}"}, name="passkey registration options without the two-factor code", expect=422),
    Case("/api/me/passkeys/registration-options", method="POST", auth="erin", ignore=["challenge"],
         json=lambda v: {"password": v["password.others"], "code": totp(v["totp_secret.erin"])},
         name="passkey registration options with the two-factor code", expect=200),
    Case("/api/me/passkeys", method="POST", name="register a passkey", expect=201, ignore=["created_at"],
         steps=passkey_registered()[:1],
         json=lambda v: {"name": "Parity key", "credential": PASSKEY.register(v["reg"])},
         rows={"passkeys": ["credential"]}),
    Case("/api/me/passkeys", method="POST", name="register a passkey without options", expect=422,
         json=lambda v: {"name": "Parity key", "credential": PASSKEY.register(
             {"rp": {"id": "parity.koel.test"}, "challenge": "AAAA"})}),
    Case("/api/me/passkeys", method="POST", name="register a passkey with an invalid credential", expect=422,
         json={"name": "Parity key", "credential": {"id": "x", "rawId": "x", "type": "public-key", "response": {}}}),
    Case("/api/me/passkeys", method="POST", name="register a passkey without fields", expect=422, json={}),
    Case("/api/me/passkeys", name="passkeys after registering one", expect=200, steps=passkey_registered(),
         ignore=["*.created_at"]),
    Case("/api/me/passkey-login", method="POST", auth=None, name="log in with a passkey", expect=200, ignore=LOGIN,
         steps=[*passkey_registered(),
                Case("/api/me/passkey-login-options", auth=None, expect=200,
                     save={"login_options": lambda r: r.json()["options"], "login_token": "login_token"})],
         json=lambda v: {"login_token": v["login_token"],
                         "credential": PASSKEY.sign_in(v["login_options"], v["handle"])},
         rows={"personal_access_tokens": TOKENS, "passkeys": ["credential"]}),
    Case("/api/me/passkey-login", method="POST", auth=None, name="log in with a passkey and an unknown token", expect=401,
         steps=passkey_registered(), env=NO_DEBUG,
         json=lambda v: {"login_token": "unknown", "credential": PASSKEY.sign_in(
             {"challenge": "AAAA", "rpId": "parity.koel.test"}, v["handle"])}),
    Case("/api/me/passkey-login", method="POST", auth=None, name="log in with a passkey without fields", expect=422, json={}),
    Case("/api/me/passkeys/registration-options", method="POST", name="passkey registration options confirmed by a passkey", expect=200,
         steps=[*passkey_registered(),
                Case("/api/me/passkeys/confirmation-options", expect=200, save={"confirm": lambda r: r.json()})],
         json=lambda v: {"credential": PASSKEY.sign_in(v["confirm"], v["handle"])}, ignore=["challenge"]),
    Case("/api/me/passkeys/{{passkey}}", method="DELETE", name="delete a passkey", expect=204, steps=passkey_registered(),
         rows={"passkeys": ["credential"]}),
    Case("/api/me/passkeys/{{passkey}}", method="DELETE", auth="alice", name="delete another user's passkey", expect=403,
         steps=passkey_registered(), rows={"passkeys": ["credential"]}, env=NO_DEBUG),
    Case("/api/me/passkeys/999999", method="DELETE", name="delete an unknown passkey", expect=404, env=NO_DEBUG),
    # The methods PHP serves on the passkey paths Rust shares with it: its 405s, its 404 for a GET
    # (no GET route matches), and the passkey binding's answer for a DELETE the {passkey} route takes.
    *[Case(path, method=method, json={} if method != "GET" else None, env=NO_DEBUG, expect=status,
           name=f"passkey other methods/{method} {path}")
      for method, path, status in [("DELETE", "/api/me/passkeys", 405),
                                   ("GET", "/api/me/passkeys/999999", 404),
                                   ("GET", "/api/me/passkeys/registration-options", 404),
                                   # 404, or 500 on PostgreSQL, which won't compare the bigint key with text.
                                   ("DELETE", "/api/me/passkeys/confirmation-options", None),
                                   ("GET", "/api/me/passkey-login", 404),
                                   ("POST", "/api/me/passkey-login-options", 405)]],

    # Odd keys, signatures, ids and inputs answer as PHP does. cose-lib rejects a key or signature it can't
    # use with an exception koel doesn't catch (a 500); registration reads only a key's type and algorithm.
    *[Case("/api/me/passkeys", method="POST", name=f"register a passkey with a COSE key {label}", expect=status,
           steps=passkey_registered()[:1], env=NO_DEBUG, ignore=["created_at"], rows={"passkeys": ["credential"]},
           json=lambda v, changes=changes: {"name": "Parity key",
                                            "credential": PASSKEY.register(v["reg"], PASSKEY.cose_key(**changes))})
      for label, changes, status in [("without alg", {"alg": None}, 500),
                                     ("without kty", {"kty": None}, 500),
                                     ("whose alg is text", {"alg": "abc"}, 500),
                                     ("whose alg is a numeric string", {"alg": " -7"}, 201),
                                     ("of another algorithm", {"alg": -8}, 422),
                                     ("with a short x", {"x": b"\1" * 31}, 201)]],
    *[Case("/api/me/passkey-login", method="POST", auth=None, name=f"log in with a passkey whose key {label}",
           expect=status, steps=passkey_with_key(**changes), env=NO_DEBUG, ignore=LOGIN,
           rows={"personal_access_tokens": TOKENS, "passkeys": ["credential"]},
           json=lambda v: {"login_token": v["login_token"],
                           "credential": PASSKEY.sign_in(v["login_options"], v["handle"])})
      for label, changes, status in [("has a numeric string alg", {"alg": "-7"}, 200),
                                     ("has a short x", {"x": b"\1" * 31}, 500),
                                     ("is on another curve", {"crv": 2}, 500),
                                     ("is an RSA key", {"kty": 3}, 500),
                                     ("names its type", {"kty": "EC", "crv": "P-256"}, 200)]],
    *[Case("/api/me/passkey-login", method="POST", auth=None, name=f"log in with a passkey and {label}",
           expect=status, steps=[*passkey_registered(), passkey_login_options()], env=NO_DEBUG, ignore=LOGIN,
           rows={"personal_access_tokens": TOKENS, "passkeys": ["credential"]},
           json=lambda v, signature=signature: {"login_token": v["login_token"], "credential": PASSKEY.sign_in(
               v["login_options"], v["handle"], signature=signature)})
      for label, signature, status in [
          ("a signature that isn't DER", lambda der: b"\x30\x01\x00", 500),
          ("a signature with a negative r", lambda der: b"\x30\x06\x02\x01\x80\x02\x01\x01", 500),
          ("a signature with bytes after the sequence", lambda der: der + b"\0", 500),
          ("a signature with bytes after s", der_with_padding, 200),
          ("a raw signature that doesn't match", lambda der: bytes(range(64)), 422)]],
    Case("/api/me/passkeys/registration-options", method="POST",
         name="passkey registration options confirmed by a passkey with a signature that isn't DER", expect=500,
         steps=[*passkey_registered(),
                Case("/api/me/passkeys/confirmation-options", expect=200, save={"confirm": lambda r: r.json()})],
         json=lambda v: {"credential": PASSKEY.sign_in(v["confirm"], v["handle"], signature=lambda der: b"\x30")},
         env=NO_DEBUG),
    # The {passkey} binding compares the id as text: MariaDB reads "1abc" as 1, SQLite matches nothing, and
    # PostgreSQL won't compare the bigint key with text (500).
    Case("/api/me/passkeys/abc", method="DELETE", name="delete a passkey by a non-numeric id", expect=None,
         env=NO_DEBUG, write=True),
    Case("/api/me/passkeys/{{passkey}}abc", method="DELETE", name="delete a passkey by its id and letters", expect=None,
         steps=passkey_registered(), rows={"passkeys": ["credential"]}, env=NO_DEBUG),
    # Input is `$request->all()`: the body, then the query string for the keys the body doesn't have.
    Case("/api/me/passkeys/registration-options", method="POST", json={}, query={"password": "{{password.admin}}"},
         name="passkey registration options with the password in the query", expect=200, ignore=["challenge"]),
    Case("/api/me/passkeys/registration-options", method="POST", json={"password": "wrong"},
         query={"password": "{{password.admin}}"}, name="passkey registration options with the password in both",
         expect=422),
    Case("/api/me/passkeys/registration-options", method="POST", json={"credential": None},
         name="passkey registration options with a null credential", expect=422),
    Case("/api/me/passkeys/registration-options", method="POST", json={}, query={"credential[type]": "x"},
         name="passkey registration options with a credential in the query", expect=422),
    Case("/api/me/passkeys", method="POST", name="register a passkey named in the query", expect=201,
         ignore=["created_at"], steps=passkey_registered()[:1], query={"name": " Query key "},
         json=lambda v: {"credential": PASSKEY.register(v["reg"])}, rows={"passkeys": ["credential"]}),
    Case("/api/me/passkey-login", method="POST", auth=None, name="log in with a passkey from the query", expect=200,
         ignore=LOGIN, steps=[*passkey_registered(), passkey_login_options()], json={},
         query=lambda v: {"login_token": v["login_token"],
                          **bracketed("credential", PASSKEY.sign_in(v["login_options"], v["handle"]))},
         rows={"personal_access_tokens": TOKENS, "passkeys": ["credential"]}),

    # ---------------------------------------------------------------- forgot and reset password (mail)
    Case("/api/forgot-password", method="POST", auth=None, json={"email": "{{user.alice.email}}"}, env=MAIL_ENV,
         name="forgot password", expect=204, rows={"password_resets": ["token"]}),
    Case("/api/forgot-password", method="POST", auth=None, json={"email": "nobody@parity.test"}, env=MAIL_ENV,
         name="forgot password for an unknown email", expect=204, rows={"password_resets": ["token"]}),
    Case("/api/forgot-password", method="POST", auth=None, json={"email": "bad"}, env=MAIL_ENV,
         name="forgot password with an invalid email", expect=422),
    Case("/api/reset-password", method="POST", auth=None, env=MAIL_ENV, name="reset password", expect=204,
         steps=[Case("/api/forgot-password", method="POST", auth=None, json={"email": "{{user.alice.email}}"},
                     expect=204),
                mail("{{user.alice.email}}", reset=reset_token)],
         json={"email": "{{user.alice.email}}", "password": NEW_PASSWORD, "token": "{{reset}}"},
         rows={**ROWS, "password_resets": ["token"]}),
    Case("/api/reset-password", method="POST", auth=None, env=MAIL_ENV, name="reset password with a wrong token", expect=422,
         json={"email": "{{user.alice.email}}", "password": NEW_PASSWORD, "token": "wrong"}, rows=ROWS),
    Case("/api/reset-password", method="POST", auth=None, env=MAIL_ENV, name="reset password with a weak password", expect=422,
         steps=[Case("/api/forgot-password", method="POST", auth=None, json={"email": "{{user.alice.email}}"},
                     expect=204),
                mail("{{user.alice.email}}", reset=reset_token)],
         json={"email": "{{user.alice.email}}", "password": "short", "token": "{{reset}}"}),
    Case("/api/reset-password", method="POST", auth=None, env=MAIL_ENV, name="reset password without fields", expect=422,
         json={}),

    # ---------------------------------------------------------------- email change (mail)
    Case("/api/me", method="PUT", auth="alice", env=MAIL_ENV, name="request an email change", expect=200,
         json={"name": "Alice Ångström", "email": "alice-new@parity.test"}, rows=ROWS),
    Case("/api/{{confirm}}", method="POST", auth=None, env=MAIL_ENV, name="confirm an email change", expect=204,
         steps=[Case("/api/me", method="PUT", auth="alice", expect=200,
                     json={"name": "Alice Ångström", "email": "alice-new@parity.test"}),
                mail("alice-new@parity.test", confirm=email_change_path)], rows=ROWS),
    Case("/api/{{confirm}}x", method="POST", auth=None, env={**MAIL_ENV, **NO_DEBUG}, name="confirm an email change with a bad signature", expect=403,
         steps=[Case("/api/me", method="PUT", auth="alice", expect=200,
                     json={"name": "Alice Ångström", "email": "alice-new@parity.test"}),
                mail("alice-new@parity.test", confirm=email_change_path)], rows=ROWS),
    Case("/api/{{confirm}}", method="POST", auth=None, env={**MAIL_ENV, **NO_DEBUG}, name="confirm a superseded email change", expect=403,
         steps=[Case("/api/me", method="PUT", auth="alice", expect=200,
                     json={"name": "Alice Ångström", "email": "alice-new@parity.test"}),
                mail("alice-new@parity.test", confirm=email_change_path),
                Case("/api/me", method="PUT", auth="alice", expect=200,
                     json={"name": "Alice Ångström", "email": "alice-newer@parity.test"})], rows=ROWS),
    Case("/api/email-change/confirm/{{user.alice.public_id}}", method="POST", auth=None,
         query={"email": "x@parity.test", "current": "x", "token": "x"},
         name="confirm an email change without a signature", expect=403, env=NO_DEBUG),
    Case("/api/{{confirm}}", method="POST", auth=None, env={**MAIL_ENV, **NO_DEBUG},
         name="confirm an email change to an address taken meanwhile", expect=409,
         steps=[Case("/api/me", method="PUT", auth="alice", expect=200,
                     json={"name": "Alice", "email": "alice-new@parity.test"}),
                mail("alice-new@parity.test", confirm=email_change_path),
                Case("/api/users/{{user.bob.public_id}}", method="PUT", auth="admin", expect=200,
                     json={"name": "Bob", "email": "alice-new@parity.test", "role": "user"})], rows=ROWS),
    Case("/api/{{confirm}}", auth=None, env={**MAIL_ENV, **NO_DEBUG},
         name="confirm an email change by opening the link", expect=404,
         steps=[Case("/api/me", method="PUT", auth="alice", expect=200,
                     json={"name": "Alice", "email": "alice-new@parity.test"}),
                mail("alice-new@parity.test", confirm=email_change_path)], rows=ROWS),
    Case("/api/email-change/confirm/not-a-user", method="POST", auth=None,
         name="confirm an email change of an unknown user", expect=404, env=NO_DEBUG),

    # ---------------------------------------------------------------- invitations
    Case("/api/invitations", auth=None, query={"token": "{{invitation.pat}}"}, name="get an invitation", expect=200, write=True),
    Case("/api/invitations", auth=None, query={"token": "unknown"}, name="get an unknown invitation", env=NO_DEBUG, expect=404, write=True),
    Case("/api/invitations", auth=None, name="get an invitation without a token", expect=422, write=True),
    Case("/api/invitations/accept", method="POST", auth=None, name="accept an invitation", expect=200, ignore=LOGIN,
         json={"token": "{{invitation.pat}}", "name": "Pat", "password": NEW_PASSWORD}, rows=audited(ROWS), scrub=USER_AUDIT_SCRUB),
    Case("/api/invitations/accept", method="POST", auth=None, name="accept an unknown invitation", env=NO_DEBUG, expect=404,
         json={"token": "unknown", "name": "Pat", "password": NEW_PASSWORD}),
    Case("/api/invitations/accept", method="POST", auth=None, name="accept an invitation with a weak password", expect=422,
         json={"token": "{{invitation.pat}}", "name": "Pat", "password": "short"}),
    Case("/api/invitations", method="POST", name="invite users", expect=200, ignore=["*.id"],
         json={"emails": ["new1@parity.test", "new2@parity.test"], "role": "user"},
         rows=audited({**ROWS, "model_has_roles": []}), scrub=USER_AUDIT_SCRUB),
    Case("/api/invitations", method="POST", auth="bob", name="invite users as a manager", env=NO_DEBUG, ignore=["*.id"],
         json={"emails": ["new1@parity.test"], "role": "admin"}, rows=ROWS),
    Case("/api/invitations", method="POST", auth="alice", name="invite users as a regular user", env=NO_DEBUG, expect=403,
         json={"emails": ["new1@parity.test"], "role": "user"}),
    Case("/api/invitations", method="POST", name="invite an existing user", expect=422,
         json={"emails": ["{{user.alice.email}}"], "role": "user"}),
    Case("/api/invitations", method="POST", name="invite with an unknown role", env=NO_DEBUG,
         json={"emails": ["new1@parity.test"], "role": "overlord"}),
    Case("/api/invitations", method="DELETE", name="revoke an invitation", expect=204, json={"email": "{{user.pat.email}}"},
         rows=ROWS),
    Case("/api/invitations", method="DELETE", name="revoke an invitation of a user", env=NO_DEBUG, expect=404,
         json={"email": "{{user.alice.email}}"}, rows=ROWS),
    Case("/api/invitations", method="DELETE", name="revoke an unknown invitation", env=NO_DEBUG, expect=404, json={"email": "no@parity.test"}),
    Case("/api/invitations", method="DELETE", auth="alice", name="revoke an invitation as a regular user", env=NO_DEBUG, expect=403,
         json={"email": "{{user.pat.email}}"}),
    Case("/api/invitations/accept", method="POST", auth=None, env=MAIL_ENV, name="accept a mailed invitation", expect=200,
         ignore=LOGIN,
         steps=[Case("/api/invitations", method="POST", expect=200,
                     json={"emails": ["mailed@parity.test"], "role": "user"}),
                mail("mailed@parity.test", invite=lambda r: after(r, "invitation/accept/"))],
         json={"token": "{{invite}}", "name": "Mailed", "password": NEW_PASSWORD}, rows=audited(ROWS), scrub=USER_AUDIT_SCRUB),

    # ---------------------------------------------------------------- user management (/api/users)
    Case("/api/users", name="users as admin", expect=200),
    Case("/api/users", auth="alice", name="users as a regular user", env=NO_DEBUG, expect=403),
    Case("/api/users", auth="bob", name="users as a manager", expect=200),
    Case("/api/users", auth="carol", name="users as another organization's admin", expect=200),
    Case("/api/users", auth=None, name="users as a guest", expect=401),
    Case("/api/user", name="users' alias route", expect=200),
    Case("/api/users", method="POST", name="create a user", expect=201, ignore=["id"],
         json={"name": "Frank", "email": "frank@parity.test", "password": NEW_PASSWORD, "role": "user"},
         rows=audited({**ROWS, "model_has_roles": []}), scrub=USER_AUDIT_SCRUB),
    Case("/api/users", method="POST", auth="bob", name="create an admin as a manager", env=NO_DEBUG,
         json={"name": "Frank", "email": "frank@parity.test", "password": NEW_PASSWORD, "role": "admin"}, rows=ROWS),
    Case("/api/users", method="POST", auth="bob", name="create a user as a manager", expect=201, ignore=["id"],
         json={"name": "Frank", "email": "frank@parity.test", "password": NEW_PASSWORD, "role": "user"}, rows=audited(ROWS), scrub=USER_AUDIT_SCRUB),
    Case("/api/users", method="POST", auth="alice", name="create a user as a regular user", env=NO_DEBUG, expect=403,
         json={"name": "Frank", "email": "frank@parity.test", "password": NEW_PASSWORD, "role": "user"}),
    Case("/api/users", method="POST", name="create a user with a taken email", expect=422,
         json={"name": "Frank", "email": "{{user.alice.email}}", "password": NEW_PASSWORD, "role": "user"}),
    Case("/api/users", method="POST", name="create a user with invalid fields", env=NO_DEBUG,
         json={"name": "", "email": "bad", "password": "short", "role": "nope"}),
    Case("/api/user", method="POST", name="create a user on the alias route", expect=201, ignore=["id"],
         json={"name": "Frank", "email": "frank@parity.test", "password": NEW_PASSWORD, "role": "user"}, rows=audited(ROWS), scrub=USER_AUDIT_SCRUB),
    # The user forms take no avatar: PHP's UserStoreRequest and UserUpdateRequest leave it out of their DTOs.
    Case("/api/users", method="POST", name="create a user with an image avatar (ignored)", expect=201, ignore=["id"],
         json={"name": "Frank", "email": "frank@parity.test", "password": NEW_PASSWORD, "role": "user",
               "avatar": AVATAR_PNG}, rows=ROWS, images=True),
    Case("/api/users", method="POST", name="create a user with an avatar URL (ignored)", expect=201, ignore=["id"],
         json={"name": "Frank", "email": "frank@parity.test", "password": NEW_PASSWORD, "role": "user",
               "avatar": "https://example.com/a.png"}, rows=ROWS),
    Case("/api/users/{{user.alice.public_id}}", method="PUT", name="update a user with an image avatar (ignored)",
         json={"name": "Alice", "email": "{{user.alice.email}}", "role": "user", "avatar": AVATAR_PNG},
         expect=200, rows=ROWS, images=True),
    Case("/api/users/{{user.alice.public_id}}", method="PATCH", name="update a user removing the avatar (ignored)",
         json={"name": "Alice", "email": "{{user.alice.email}}", "role": "user", "avatar": None}, expect=200, rows=ROWS),
    Case("/api/users/{{user.alice.public_id}}", method="PUT", name="update a user",
         json={"name": "Alice A.", "email": "alice-a@parity.test", "role": "admin"}, expect=200,
         rows=audited({**ROWS, "model_has_roles": []}), scrub=USER_AUDIT_SCRUB),
    Case("/api/users/{{user.alice.public_id}}", method="PUT", name="give a user the manager role (Plus only)", env=NO_DEBUG,
         json={"name": "Alice", "email": "{{user.alice.email}}", "role": "manager"},
         rows=audited({**ROWS, "model_has_roles": []}), scrub=USER_AUDIT_SCRUB),
    Case("/api/users/{{user.alice.public_id}}", method="PATCH", name="update a user's password", expect=200,
         json={"name": "Alice", "email": "{{user.alice.email}}", "password": NEW_PASSWORD, "role": "user"}, rows=audited(ROWS), scrub=USER_AUDIT_SCRUB),
    Case("/api/users/{{user.alice.public_id}}", method="PUT", name="update a user with a taken email", expect=422,
         json={"name": "Alice", "email": "{{user.bob.email}}", "role": "user"}),
    Case("/api/users/{{user.pat.public_id}}", method="PUT", name="update a pending invitee", env=NO_DEBUG, expect=403,
         json={"name": "Pat", "email": "{{user.pat.email}}", "role": "user"}, rows=ROWS),
    Case("/api/users/{{user.admin.public_id}}", method="PUT", auth="bob", name="update an admin as a manager", env=NO_DEBUG,
         json={"name": "Admin", "email": "{{user.admin.email}}", "role": "admin"}, rows=ROWS),
    Case("/api/users/{{user.alice.public_id}}", method="PUT", auth="carol",
         name="update a user of another organization", env=NO_DEBUG, expect=403, json={"name": "A", "email": "a@parity.test", "role": "user"}),
    Case("/api/users/{{user.gina.public_id}}", method="PUT", auth="alice", name="update a user as a regular user", env=NO_DEBUG, expect=403,
         json={"name": "G", "email": "{{user.gina.email}}", "role": "user"}),
    Case("/api/users/unknown-user", method="PUT", name="update an unknown user", env=NO_DEBUG, expect=404,
         json={"name": "X", "email": "x@parity.test", "role": "user"}),
    Case("/api/users/{{user.gina.public_id}}", method="DELETE", name="delete a user", expect=204,
         rows={**ROWS, "favorites": []}),
    Case("/api/user/{{user.gina.public_id}}", method="DELETE", name="delete a user on the alias route", expect=204, rows=ROWS),
    Case("/api/users/{{user.pat.public_id}}", method="DELETE", name="delete a pending invitee", expect=204, rows=ROWS),
    Case("/api/users/{{user.dave.public_id}}", method="DELETE", name="delete a user with favorites", expect=500,
         rows={**ROWS, "favorites": []},
         known_diff="PHP's deletion fails on the favorites foreign key (500) and keeps the user; Rust deletes the "
                    "user and their favorites (approved by Jesse, 2026-12-02; #183, #232)",
         approved=deleted_user_approved),
    Case("/api/users/{{user.admin.public_id}}", method="DELETE", name="delete yourself", expect=403, rows=ROWS, env=NO_DEBUG),
    Case("/api/users/{{user.gina.public_id}}", method="DELETE", auth="alice", name="delete a user as a regular user", expect=403,
         rows=ROWS, env=NO_DEBUG),
    Case("/api/users/{{user.admin.public_id}}", method="DELETE", auth="bob", name="delete an admin as a manager", expect=403,
         rows=ROWS, env=NO_DEBUG),
    Case("/api/users/{{user.alice.public_id}}", method="DELETE", auth="carol",
         name="delete a user of another organization", expect=403, rows=ROWS, env=NO_DEBUG),
    Case("/api/users/unknown-user", method="DELETE", name="delete an unknown user", env=NO_DEBUG, expect=404, rows=ROWS),
    Case("/api/users/{{user.gina.public_id}}", method="DELETE", auth=None, name="delete a user as a guest", expect=401,
         rows=ROWS),
    # PHP keeps the path's other methods (`except('show')`: its 404 for GET).
    Case("/api/users/{{user.gina.public_id}}", name="delete a user's path with GET", env=NO_DEBUG, expect=404),
    Case("/api/me", auth="gina", name="deleted user's token is rejected", expect=401,
         steps=[Case("/api/users/{{user.gina.public_id}}", method="DELETE", expect=204)]),

    # ---------------------------------------------------------------- SSO: OpenID Connect against a fake provider
    Case("/auth/oidc/redirect", auth=None, env=OIDC_ENV, name="OIDC redirect", expect=302, location="path",
         scrub=[r"state=[A-Za-z0-9]+"], write=True),
    Case("/auth/oidc/callback", auth=None, env=OIDC_ENV, plus=True, write=True, name="OIDC callback for a new user", expect=200,
         steps=[Case("/auth/oidc/redirect", auth=None, expect=302, save={"state": location_param("state")})],
         query={"code": oidc_code({"sub": "parity-sso-1", "email": "sso@parity.test", "email_verified": True,
                                   "name": "Sso User", "picture": "https://example.com/sso.png"}),
                "state": "{{state}}"},
         scrub=[r'"(audio-)?token":"[^"]+"', BOOST_LOGGER], rows={**ROWS, "model_has_roles": []}),
    Case("/auth/oidc/callback", auth=None, env=OIDC_ENV, plus=True, write=True, name="OIDC callback for an existing user", expect=200,
         steps=[Case("/auth/oidc/redirect", auth=None, expect=302, save={"state": location_param("state")})],
         query={"code": oidc_code({"sub": "parity-sso-alice", "email": "alice@parity.test", "email_verified": True,
                                   "name": "Alice SSO"}), "state": "{{state}}"},
         scrub=[r'"(audio-)?token":"[^"]+"', BOOST_LOGGER], rows=ROWS),
    Case("/auth/oidc/callback", auth=None, env=OIDC_ENV, plus=True, write=True, name="OIDC callback for a user with two-factor on", expect=200,
         steps=[Case("/auth/oidc/redirect", auth=None, expect=302, save={"state": location_param("state")})],
         query={"code": oidc_code({"sub": "parity-sso-erin", "email": "erin@parity.test", "email_verified": True,
                                   "name": "Erin"}), "state": "{{state}}"},
         scrub=[r'"login_token":"[^"]+"', BOOST_LOGGER], rows=ROWS),
    Case("/api/me/two-factor-challenge", method="POST", auth=None, env=OIDC_ENV, plus=True,
         name="two-factor challenge after an OIDC callback", expect=200,
         steps=[Case("/auth/oidc/redirect", auth=None, expect=302, save={"state": location_param("state")}),
                Case("/auth/oidc/callback", auth=None, expect=200,
                     query={"code": oidc_code({"sub": "parity-sso-erin", "email": "erin@parity.test",
                                               "email_verified": True, "name": "Erin"}), "state": "{{state}}"},
                     save={"login_token": lambda r: re.search(r'"login_token":"([^"]+)"', r.body.decode())[1]})],
         json=lambda v: {"login_token": v["login_token"], "code": totp(v["totp_secret.erin"])}, ignore=LOGIN,
         rows={"personal_access_tokens": TOKENS}),
    Case("/auth/oidc/callback", auth=None, env=OIDC_ENV, plus=True, write=True, name="OIDC callback for a pending invitee", expect=200,
         steps=[Case("/auth/oidc/redirect", auth=None, expect=302, save={"state": location_param("state")})],
         query={"code": oidc_code({"sub": "parity-sso-pat", "email": "pat@parity.test", "email_verified": True,
                                   "name": "Pat SSO"}), "state": "{{state}}"},
         scrub=[r'"(audio-)?token":"[^"]+"', BOOST_LOGGER], rows=ROWS),
    Case("/auth/oidc/callback", auth=None, env=OIDC_ENV, plus=True, write=True, name="OIDC callback with an unverified email",
         steps=[Case("/auth/oidc/redirect", auth=None, expect=302, save={"state": location_param("state")})],
         query={"code": oidc_code({"sub": "parity-sso-2", "email": "unverified@parity.test",
                                   "email_verified": False, "name": "Unverified"}), "state": "{{state}}"},
         compare="status", rows=ROWS),
    Case("/auth/oidc/callback", auth=None, env=OIDC_ENV, plus=True, write=True, name="OIDC callback with a wrong state",
         steps=[Case("/auth/oidc/redirect", auth=None, expect=302)],
         query={"code": oidc_code({"sub": "parity-sso-1", "email": "sso@parity.test", "email_verified": True}),
                "state": "wrong"}, compare="status", rows=ROWS),
    # Rust serves only GET on the SSO paths (#184); the other methods stay PHP's.
    *[Case(f"/auth/{provider}/{step}", method="POST", auth=None, env={**OIDC_ENV, **NO_DEBUG}, expect=405,
           name=f"SSO {provider} {step}, other methods (PHP's 405)")
      for provider in ("google", "oidc") for step in ("redirect", "callback")],

    # ---------------------------------------------------------------- cross-backend
    Case("/api/me", auth=None, name="cross/token issued by one backend works on the other", expect=200,
         steps=[login(ADMIN, save={"t": "token"})], headers=bearer("t"), on="other"),
    Case("/api/me", method="POST", auth=None, name="cross/user created by one backend logs in on the other", expect=200,
         steps=[Case("/api/users", method="POST", expect=201,
                     json={"name": "Frank", "email": "frank@parity.test", "password": NEW_PASSWORD, "role": "user"})],
         json={"email": "frank@parity.test", "password": NEW_PASSWORD}, on="other", ignore=LOGIN,
         rows={"personal_access_tokens": TOKENS}),
    Case("/api/me", auth=None, name="cross/logout on one backend revokes the token on the other", expect=401,
         steps=[login(ADMIN, save={"t": "token"}),
                Case("/api/me", method="DELETE", auth=None, headers=bearer("t"), expect=204)],
         headers=bearer("t"), on="other"),
    Case("/api/me/otp", method="POST", auth=None, name="cross/one-time token issued by one backend works on the other", expect=200,
         steps=[Case("/api/one-time-token", auth="alice", expect=200, save={"otp": "token"})],
         json={"token": "{{otp}}"}, on="other", ignore=LOGIN, rows={"personal_access_tokens": TOKENS}, env=NO_DEBUG,
         known_diff="one-time tokens live in the issuing backend's cache, so the other backend doesn't know them "
                    "(section #2's decision on #176)", approved=foreign_one_time_token_approved),
    Case("/api/me/two-factor-challenge", method="POST", auth=None,
         name="cross/two-factor challenge started on one backend finishes on the other", expect=200, steps=erin_challenge(),
         json=lambda v: {"login_token": v["login_token"], "code": totp(v["totp_secret.erin"])}, on="other",
         ignore=LOGIN, rows={"personal_access_tokens": TOKENS}, env=NO_DEBUG,
         known_diff="two-factor login tokens live in the issuing backend's cache, so the other backend doesn't know "
                    "them (section #2's decision on #177; since #184 the SSO callbacks issue theirs in Rust)",
         approved=foreign_two_factor_login_token_approved),
    Case("/api/me", method="POST", auth=None, name="cross/password changed on one backend logs in on the other", expect=200,
         steps=[Case("/api/me/password", method="PUT", auth="alice", expect=204,
                     json={"current_password": "{{password.others}}", "new_password": NEW_PASSWORD})],
         json={"email": "{{user.alice.email}}", "password": NEW_PASSWORD}, on="other", ignore=LOGIN),
    Case("/api/reset-password", method="POST", auth=None, env=MAIL_ENV,
         name="cross/reset link from one backend works on the other", expect=204,
         steps=[Case("/api/forgot-password", method="POST", auth=None, json={"email": "{{user.alice.email}}"},
                     expect=204),
                mail("{{user.alice.email}}", reset=reset_token)],
         json={"email": "{{user.alice.email}}", "password": NEW_PASSWORD, "token": "{{reset}}"}, on="other",
         rows=ROWS),
    # A key regenerated on one backend signs in on the other with each Subsonic login, so each reads the other's
    # encrypted key and lookup hash.
    *[Case("/rest/ping.view", auth=None, name=f"cross/subsonic api key regenerated on one backend signs in on the other/{via}",
           expect=200, write=True, steps=[regenerated()], query={"f": "json", **query}, on="other",
           check=subsonic_answer())
      for via, query in [("apikey", {"apiKey": "{{k}}"}),
                         ("token", {"u": "{{user.alice.email}}", "t": "{{t}}", "s": "paritysalt"}),
                         ("password", {"u": "{{user.alice.email}}", "p": "{{k}}"})]],
    Case("/api/me/passkey-login", method="POST", auth=None,
         name="cross/passkey registered on one backend signs in on the other", expect=200, ignore=LOGIN,
         steps=[*passkey_registered(),
                Case("/api/me/passkey-login-options", auth=None, expect=200, on="other",
                     save={"login_options": lambda r: r.json()["options"], "login_token": "login_token"})],
         json=lambda v: {"login_token": v["login_token"],
                         "credential": PASSKEY.sign_in(v["login_options"], v["handle"])}, on="other"),
]
