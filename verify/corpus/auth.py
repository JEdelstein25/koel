"""Section #2 starter: sign-in, accounts and permissions. #186 grows this into every route."""

from parity import Case

CASES = [
    Case("/api/me", method="POST", auth=None, json={"email": "{{user.admin.email}}", "password": "{{password.admin}}"},
         name="log in", ignore=["token", "audio-token"],
         rows={"personal_access_tokens": ["id", "token", "tokenable_id"]}),
    Case("/api/me", method="POST", auth=None, json={"email": "{{user.admin.email}}", "password": "wrong"},
         name="log in with a wrong password"),
    Case("/api/me", name="current user"),
    Case("/api/me", auth="gina", name="current user with the guest role"),
    Case("/api/users", name="users as admin"),
    Case("/api/users", auth="alice", name="users as a regular user"),
    Case("/api/me/preferences", method="PATCH", json={"key": "volume", "value": 7}, name="set a preference",
         rows={"users": ["password", "remember_token"]}),
]
