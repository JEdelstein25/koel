"""Section #7 starter: podcasts and radio. #98 adds the feed and ICY fixture servers and every route."""

from parity import Case

CASES = [
    Case("/api/podcasts", name="podcasts"),
    Case("/api/podcasts/{{podcast.subscribed}}", name="podcast"),
    Case("/api/podcasts/{{podcast.subscribed}}/episodes", name="episodes"),
    Case("/api/podcasts/{{podcast.unsubscribed}}", name="unsubscribed podcast"),
    Case("/api/radio/stations", name="radio stations"),
    Case("/api/radio/stations", auth="alice", name="radio stations seen by alice"),
    # GET /api/radio/stations/{station} is registered by apiResource but the legacy controller has no show
    # action, so PHP answers 500. #96 decides what Rust does there.
]
