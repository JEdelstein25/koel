"""Section #10 starter: app shell, settings, license and demo. #203 adds window.KOEL and demo-mode checks."""

from parity import Case

CASES = [
    Case("/api/demo/credits", name="demo credits"),
    Case("/api/settings/branding", method="PUT", json={"name": "Parity Koel"}, name="set branding",
         rows={"settings": []}),
    Case("/api/settings/branding", method="PUT", auth="alice", json={"name": "Nope"},
         name="set branding as a regular user"),
    Case("/api/licenses/activate", method="POST", auth="alice", json={"key": "nope"},
         name="activate a license as a regular user"),
]
