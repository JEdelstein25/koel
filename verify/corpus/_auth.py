"""Helpers for verify/corpus/auth.py: TOTP codes, a software passkey authenticator, and step shortcuts.

Not a corpus file (the leading underscore keeps parity.py from loading it as one).
"""

from __future__ import annotations

import base64
import hashlib
import hmac
import json
import struct
import subprocess
import tempfile
import time
import urllib.parse
from pathlib import Path
from typing import Any, Callable

from parity import HOST, Case, Response

ORIGIN = f"http://{HOST}"  # APP_URL, the origin koel's passkey config allows


def totp(secret: str, at: float | None = None) -> str:
    """RFC 6238 code (SHA-1, 30 s, 6 digits), what RobThree\\Auth\\TwoFactorAuth verifies."""
    key = base64.b32decode(secret.upper() + "=" * (-len(secret) % 8))
    mac = hmac.new(key, struct.pack(">Q", int((at or time.time()) // 30)), hashlib.sha1).digest()
    offset = mac[-1] & 0x0F
    return f"{(struct.unpack('>I', mac[offset:offset + 4])[0] & 0x7FFFFFFF) % 1_000_000:06d}"


def b64u(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).decode().rstrip("=")


def unb64u(text: str) -> bytes:
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


def cbor(value: Any) -> bytes:
    """The CBOR subset WebAuthn needs: ints, byte and text strings, and maps."""
    def head(major: int, n: int) -> bytes:
        if n < 24:
            return bytes([major << 5 | n])
        for info, fmt in ((24, ">B"), (25, ">H"), (26, ">I"), (27, ">Q")):
            if n < 1 << (8 * struct.calcsize(fmt)):
                return bytes([major << 5 | info]) + struct.pack(fmt, n)
        raise ValueError(n)
    if isinstance(value, int):
        return head(0, value) if value >= 0 else head(1, -1 - value)
    if isinstance(value, bytes):
        return head(2, len(value)) + value
    if isinstance(value, str):
        return head(3, len(value.encode())) + value.encode()
    if isinstance(value, dict):
        return head(5, len(value)) + b"".join(cbor(k) + cbor(v) for k, v in value.items())
    raise TypeError(type(value))


class Authenticator:
    """A software passkey (ES256, "none" attestation) whose key is made on first use with openssl, so no key is
    committed. One instance serves a whole run, so a credential registered in a step signs in later steps."""

    def __init__(self, credential_id: bytes):
        self.credential_id = credential_id
        self._dir: Path | None = None

    @property
    def key(self) -> Path:
        if self._dir is None:
            self._dir = Path(tempfile.mkdtemp(prefix="parity-passkey-"))
            subprocess.run(["openssl", "ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out",
                            str(self._dir / "key.pem")], check=True, capture_output=True)
        return self._dir / "key.pem"

    def _public_xy(self) -> tuple[bytes, bytes]:
        der = subprocess.run(["openssl", "ec", "-in", str(self.key), "-pubout", "-outform", "DER"], check=True,
                             capture_output=True).stdout
        point = der[-65:]  # uncompressed: 04 || x || y
        return point[1:33], point[33:]

    def _sign(self, data: bytes) -> bytes:
        return subprocess.run(["openssl", "dgst", "-sha256", "-sign", str(self.key)], input=data, check=True,
                              capture_output=True).stdout

    @staticmethod
    def _client_data(kind: str, challenge: str) -> bytes:
        return json.dumps({"type": kind, "challenge": challenge, "origin": ORIGIN, "crossOrigin": False},
                          separators=(",", ":")).encode()

    def cose_key(self, **changes: Any) -> dict[Any, Any]:
        """The credential's COSE key, with entries changed by label (`alg=..` for 3, `x=..` for -2, ...);
        None removes one."""
        x, y = self._public_xy()
        labels = {"kty": 1, "alg": 3, "crv": -1, "x": -2, "y": -3}
        key: dict[Any, Any] = {1: 2, 3: -7, -1: 1, -2: x, -3: y}
        for name, value in changes.items():
            key[labels[name]] = value
        return {label: value for label, value in key.items() if value is not None}

    def register(self, options: dict[str, Any], cose_key: dict[Any, Any] | None = None) -> dict[str, Any]:
        """The credential navigator.credentials.create() returns for these registration options, optionally
        with another COSE key."""
        cose = cbor(cose_key if cose_key is not None else self.cose_key())
        auth_data = (hashlib.sha256(options["rp"]["id"].encode()).digest() + bytes([0x45]) + struct.pack(">I", 0)
                     + bytes(16) + struct.pack(">H", len(self.credential_id)) + self.credential_id + cose)
        attestation = cbor({"fmt": "none", "attStmt": {}, "authData": auth_data})
        return {"id": b64u(self.credential_id), "rawId": b64u(self.credential_id), "type": "public-key",
                "response": {"clientDataJSON": b64u(self._client_data("webauthn.create", options["challenge"])),
                             "attestationObject": b64u(attestation), "transports": ["internal"]}}

    def sign_in(self, options: dict[str, Any], user_handle: str, counter: int = 1,
                signature: Callable[[bytes], bytes] | None = None) -> dict[str, Any]:
        """The credential navigator.credentials.get() returns for these request options; `signature` turns the
        DER signature into another."""
        client_data = self._client_data("webauthn.get", options["challenge"])
        auth_data = hashlib.sha256(options["rpId"].encode()).digest() + bytes([0x05]) + struct.pack(">I", counter)
        signature = (signature or (lambda der: der))(self._sign(auth_data + hashlib.sha256(client_data).digest()))
        return {"id": b64u(self.credential_id), "rawId": b64u(self.credential_id), "type": "public-key",
                "response": {"clientDataJSON": b64u(client_data), "authenticatorData": b64u(auth_data),
                             "signature": b64u(signature), "userHandle": user_handle}}


def bracketed(name: str, value: Any) -> dict[str, Any]:
    """`value` as the `name[key][...]` query parameters PHP's `parse_str` nests back into it."""
    if isinstance(value, dict):
        return {k: v for key, item in value.items() for k, v in bracketed(f"{name}[{key}]", item).items()}
    if isinstance(value, list):
        return {k: v for index, item in enumerate(value) for k, v in bracketed(f"{name}[{index}]", item).items()}
    return {name: value}


def mail(to: str, **save: Any) -> Case:
    """A step that reads the newest message to `to` from Mailpit (the case needs env=MAIL_ENV)."""
    return Case("", mail=to, name=f"mail to {to}", expect=200, save=save)


def link_param(pattern: str, param: str):
    """A save function: the query parameter `param` of the first URL in a mail body that contains `pattern`."""
    def get(res: Response) -> str:
        for word in res.body.decode().replace("(", " ").replace(")", " ").split():
            if pattern in word:
                return urllib.parse.parse_qs(urllib.parse.urlsplit(word).query)[param][0]
        raise ValueError(f"no link with {pattern!r} in the mail: {res.body[:500]!r}")
    return get


def location_param(param: str):
    """A save function: the query parameter `param` of the response's Location header."""
    return lambda res: urllib.parse.parse_qs(urllib.parse.urlsplit(res.header("location") or "").query)[param][0]


def bearer(name: str) -> dict[str, str]:
    """An Authorization header with a token saved by an earlier step under `name`."""
    return {"Authorization": f"Bearer {{{{{name}}}}}"}
