#!/usr/bin/env python3
"""Checks that the environment variables the Rust backend reads are documented.

Compares the variable names read in `rust/` with the rows of
`docs/environment-variables.md` and the keys of `.env.example`, and fails when

- a variable the backend reads is documented in neither file,
- a documented variable is not read (a stale row), or
- `.env.example` sets a variable the backend does not read.

The read set comes from koel's own code under `rust/src`: the `#[env("NAME")]`
attributes, the literal names passed to `env.get(..)`, and direct
`std::env::var(..)` calls. A few names fall outside those patterns and are
listed in EXTRA, each with a check that the source still mentions it. The
variables the framework reads on koel's behalf are listed in FRAMEWORK, one
entry per `from_env(..)` call koel's config files make, and IGNORE holds the
runtime-only names and the framework's own variables, which the docs' Laravel
note covers instead of a table row.

Usage: scripts/check-env-vars.py [repo root], exits non-zero on any problem.
"""

import re
import sys
from pathlib import Path

ROOT = Path(sys.argv[1] if len(sys.argv) > 1 else Path(__file__).resolve().parent.parent)
SRC = ROOT / "rust" / "src"
EXAMPLE = ROOT / ".env.example"
DOCS = ROOT / "docs" / "environment-variables.md"

# koel-read names the extraction patterns below cannot see, as (name, needle):
# the needle must appear verbatim in rust/src, so the check notices when the
# read goes away.
EXTRA = {
    # error_reporting.rs's `php_dsn_env` writes "SENTRY_DSN" into the process
    # environment when SENTRY_LARAVEL_DSN is set but blank, to turn reporting
    # off the way PHP's `env('SENTRY_LARAVEL_DSN', env('SENTRY_DSN'))` does.
    ("SENTRY_DSN", '"SENTRY_DSN"'),
    # config/ai.rs builds `AI_PROVIDERS_<LAB>_MODELS_TEXT_CHEAPEST` in a
    # `format!` over `Lab::ALL` (openai, anthropic, gemini, deepseek, groq,
    # mistral, openrouter, xai). Kept as one normalized name here and in the
    # docs, with `<LAB>` standing for a lab.
    ("AI_PROVIDERS_<LAB>_MODELS_TEXT_CHEAPEST", "AI_PROVIDERS_"),
}

# Variables Laravel Rust reads because koel's config files call the framework's
# `from_env` constructors for them. Each entry names the call site in
# rust/src/config that causes the read.
FRAMEWORK = {
    "QUEUE_CONNECTION": "Queue::from_env in config/queue.rs (the default connection).",
    "DATABASE_URL": "Database::apply_env in config/database.rs, which replaces the DB_* keys of the default connection.",
    "SQS_QUEUE": "SqsQueue::from_env in config/queue.rs.",
    "SQS_PREFIX": "SqsQueue::from_env in config/queue.rs.",
    "SQS_SUFFIX": "SqsQueue::from_env in config/queue.rs.",
    "SERVER_HOST": "Laravel Rust's `serve` command, which koel serves with.",
    "SERVER_PORT": "Laravel Rust's `serve` command, which koel serves with.",
    "APP_URL": "App::from_env in config/app.rs — email links and signed URLs point at it.",
}

# Names the backend touches but that are not koel configuration: runtime
# plumbing, terminal detection, and Laravel Rust's own variables, which the
# docs' framework note covers instead of a table row.
IGNORE = {
    # koel:init's own protocol between the two processes it runs.
    "KOEL_INIT_RESUMED",
    # Terminal detection and program lookup, not configuration.
    "PATH", "COLUMNS", "TERM", "TERM_PROGRAM", "COLORTERM", "ANSICON", "ConEmuANSI",
    # Laravel Rust's own variables. SESSION_* are read but koel forces the
    # cookie driver and the cookie name; the database framework knobs
    # (DB_MAX_CONNECTIONS, read/write splitting) have no effect on koel's
    # single connections; the queue internals are overridden, because every
    # Rust job joins the `koel-rust` queue.
    "APP_ENV", "APP_DEBUG", "APP_KEY", "APP_PREVIOUS_KEYS",
    "APP_CIPHER", "APP_SIGNED_URL_IGNORE", "LARAVEL_CLOUD",
    "SESSION_DRIVER", "SESSION_LIFETIME", "SESSION_EXPIRE_ON_CLOSE", "SESSION_ENCRYPT",
    "SESSION_CONNECTION", "SESSION_TABLE", "SESSION_COOKIE", "SESSION_PATH",
    "SESSION_DOMAIN", "SESSION_SECURE_COOKIE", "SESSION_HTTP_ONLY", "SESSION_SAME_SITE",
    "SESSION_PARTITIONED_COOKIES",
    "FILESYSTEM_DISK",
    "DB_MAX_CONNECTIONS", "DB_TIME_PRECISION", "DB_READ_HOSTS", "DB_WRITE_URL", "DB_STICKY",
    "DB_QUEUE", "DB_QUEUE_CONNECTION", "DB_QUEUE_TABLE", "DB_QUEUE_FAILED_CONNECTION",
    "DB_QUEUE_FAILED_TABLE",
    "REDIS_QUEUE", "REDIS_QUEUE_CONNECTION",
    "CACHE_PREFIX",
    "DB_CACHE_CONNECTION", "DB_CACHE_TABLE", "DB_CACHE_LOCK_CONNECTION", "DB_CACHE_LOCK_TABLE",
    "MAIL_QUEUE", "MAIL_QUEUE_CONNECTION", "MAIL_LOGO_URL",
    "BROADCAST_QUEUE", "BROADCAST_QUEUE_CONNECTION",
    "SCOUT_IDENTIFY", "SCOUT_PREFIX", "SCOUT_QUEUE",
    "AWS_DEFAULT_REGION", "AWS_ENDPOINT_URL_SQS",
    "SERVER_SHUTDOWN_TIMEOUT", "SERVER_MAX_CONNECTIONS", "SERVER_MAX_FILE_UPLOADS",
    "SERVER_MAX_INPUT_VARS",
}

# Any variable whose name starts with one of these prefixes is ignored.
IGNORE_PREFIXES = (
    # OpenTelemetry's standard variables; the traces go to Sentry's endpoint
    # unless one of these names an endpoint of its own (error_reporting.rs).
    "OTEL_",
)


def read_names() -> set[str]:
    names: set[str] = set()
    for path in SRC.rglob("*.rs"):
        text = path.read_text()
        for match in re.finditer(r'#\[env\(([^]]*)\]', text):
            # Drop named arguments (`default = "x"`, `separator = ","`) so only
            # the positional variable names remain.
            args = re.sub(r'[a-z_]+\s*=\s*"[^"]*"', '', match.group(1))
            names.update(re.findall(r'"([A-Z][A-Z0-9_]+)"', args))
        for match in re.finditer(r'\.get(?:::[^)]+)?\(\s*"([A-Z][A-Z0-9_]+)"', text):
            names.add(match.group(1))
        for match in re.finditer(r'(?:std::env::)?var(?:_os)?\(\s*"([A-Z][A-Z0-9_]+)"', text):
            names.add(match.group(1))
    for name, needle in EXTRA:
        if not any(needle in path.read_text() for path in SRC.rglob("*.rs")):
            raise SystemExit(f"EXTRA name {name} is no longer referenced in rust/src")
    names.update(name for name, _ in EXTRA)
    return names


def docs_names() -> set[str]:
    """Backticked names in the first column of the docs' tables."""
    names: set[str] = set()
    for line in DOCS.read_text().splitlines():
        row = line.strip()
        if not (row.startswith("| `") or row.startswith("| _")):
            continue
        cell = row[1:].split("|", 1)[0]
        names.update(re.findall(r'`([A-Z][A-Z0-9_<>]+)`', cell))
    return names


def example_names() -> set[str]:
    names: set[str] = set()
    for line in EXAMPLE.read_text().splitlines():
        match = re.match(r'^([A-Z][A-Z0-9_]+)=', line.strip())
        if match:
            names.add(match.group(1))
    return names


def ignored(name: str) -> bool:
    return name in IGNORE or name.startswith(IGNORE_PREFIXES)


def main() -> int:
    read = read_names()
    docs = docs_names()
    example = example_names()
    accounted = (read | set(FRAMEWORK)) - {n for n in read | set(FRAMEWORK) if ignored(n)}

    problems = []
    missing = sorted(accounted - docs)
    if missing:
        problems.append(f"read but undocumented in {DOCS.relative_to(ROOT)}:\n  " + "\n  ".join(missing))
    stale = sorted(docs - accounted)
    if stale:
        problems.append(f"documented but not read:\n  " + "\n  ".join(stale))
    unread_example = sorted(n for n in example - accounted if not ignored(n))
    if unread_example:
        problems.append(f"in {EXAMPLE.name} but not read:\n  " + "\n  ".join(unread_example))

    not_in_example = sorted(accounted - example)
    print(f"{len(read)} koel-read variables, {len(FRAMEWORK)} framework variables, "
          f"{len(docs)} documented, {len(example)} in .env.example")
    if not_in_example:
        print("documented but not in .env.example (fine when .env.example need not offer them):")
        print("  " + "\n  ".join(not_in_example))
    if problems:
        print("\n".join(problems), file=sys.stderr)
        return 1
    print("OK: every read variable is documented, and nothing documented or in .env.example is unread")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
