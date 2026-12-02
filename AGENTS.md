## Migration

Migration Tracker: https://koel-rust-migration--amp.onamp.dev

You are working in https://github.com/jedelstein25/koel, a development fork of https://github.com/koel/koel dedicated to this migration. Make migration changes in this fork, not upstream.

This repository is being migrated: rewrite the full Laravel 13 (PHP) backend on Laravel Rust, the Rust framework Laravel released in beta on December 1, 2026. The Migration Tracker above is the shared record of the brief, the sections, their issues, and the decisions, and the dashboard people read. Every migration thread runs in an orb of this repository's project, which connects the tracker's MCP tools. Call `get_migration` at the start of every turn, because people and other threads change it.

### How the work flows

1. **Intake** (`code-migration:intake`), the only thread the Space starts for a new migration, deploys the tracker and adds this section, writes the brief with people, surveys the codebase, and splits it into sections. It is the only thread where people answer questions directly.
2. **The Space** is people's interface to the migration and coordinates it, following its Space Instructions. It starts every other thread, decides what starts next from the threads' reports, asks people what only they know, and writes the status summaries people read.
3. **The environment thread** (`code-migration:environments`) sets up the repository's orb setup files so every orb builds, tests, and runs both systems, describes the dev stack below, then reports to the Space.
4. **The verification thread** (`code-migration:verification`), started after the environment thread reports, sets up the checks that show the new system behaves like the legacy one, then reports to the Space.
5. **Section planners** (`code-migration:planner`), started after the verification thread reports, each survey one section and write its issues, including the dependencies on other sections' issues, then report to the Space. A planner revises its plan when the Space or a person asks, such as for a blocker inside its section.
6. **Workers** (`code-migration:worker`) each do one issue and report to the Space. A section is done when all its issues are done or won't be done; the worker that closes its last open issue closes it.

Load the skill your first message names before you do anything else. Only the Space starts threads.

### Environment

The environment thread writes here a short description of the dev stack: the commands to build, test, and start each system, the orb services and their ports, and what runs elsewhere. The verification thread writes here how to check the new system against the legacy one and what stays unverified. Every thread takes its commands from here. Change the setup with the `code-migration:environments` skill and the checks with the `code-migration:verification` skill, in the same change as the code that needs it.

`.agents/setup` prepares every orb. It installs PHP 8.4, Composer, MariaDB, PostgreSQL, ffmpeg, rclone, versitygw, and the Rust toolchain pinned in `rust/rust-toolchain.toml` (1.100.1). It then builds both systems.

- **Legacy (PHP).** The legacy app is frozen as a Git worktree at `/home/user/workspace/koel-legacy`, checked out at `b5a0069bc` (the last upstream commit, brief field `environment.legacyCommit`). Treat it as the reference for behavior and never edit it. Its `.env` points at the shared MariaDB database `koel`. Setup runs `koel:init` and scans the fixtures in `tests/songs`. Sign in as the default admin defined by `FIRST_ADMIN_EMAIL` and `FIRST_ADMIN_PASSWORD` in `app/Models/User.php`. Run its tests from that directory with `php artisan test --parallel --processes=2`: 2677 tests, about 3 minutes. They use in-memory SQLite. The PHP code at the repository root is the same code; it stays until the cutover section deletes it.
- **New (Laravel Rust).** The new app lives in `rust/`, its own Cargo package, with `laravel-rust` pinned to `=0.1.4` and `Cargo.lock` committed. Run these from `rust/`: `cargo build`, `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`, and app commands with `cargo run -- <command>`. Its `.env` is created from `rust/.env.example`, with `DATABASE_URL=mariadb://koel:koel@127.0.0.1/koel`. The framework docs for the pinned version are in the crate: from `rust/`, run `../.agents/skills/writing-laravel-rust-apps/scripts/docs-path.sh`. The Laravel Rust agent skills are in `.agents/skills/`.
- **Frontend (Vue, unchanged).** It lives at the repository root. Build it with `pnpm exec vp build` and test it with `pnpm exec vp test --run` (2411 tests, about 4 minutes). The legacy worktree serves the same build through a `public/build` symlink.
- **Services.** `amp orb services ensure` starts the app services below and the storage test servers. `legacy` (port 8100) runs `php artisan serve` in the worktree. `rust` (port 8200) runs `cargo run -- serve` with the health check at `/up`. Each gets a portal. MariaDB (3306, user `koel`, password `koel`, all privileges) and PostgreSQL (5432, role `koel`, password `koel`, CREATEDB) run under systemd; `.agents/resume` restarts them if they are down. The Rust app should proxy routes it doesn't serve yet to the legacy app at `http://127.0.0.1:8100`.
- **Storage test servers.** These hold fixed dev values, not secrets. ffmpeg and ffprobe are in `/usr/bin`. Set `STORAGE_DRIVER` to `s3`, `sftp`, or `webdav` to point the legacy app at one; each passes `php artisan tinker --execute="app(App\Services\SongStorages\SongStorage::class)->testSetup();"`.
  - S3: service `s3` on port 9000 runs [versitygw](https://github.com/versity/versitygw) 1.11.0, with objects stored under `/home/user/workspace/storage-servers/s3`. A PUT with `If-None-Match: *` on an existing key returns 412. MinIO is not used: its open-source binaries are no longer published. Set `AWS_ACCESS_KEY_ID=koel AWS_SECRET_ACCESS_KEY=koel-secret AWS_REGION=us-east-1 AWS_BUCKET=koel AWS_ENDPOINT=http://127.0.0.1:9000 AWS_USE_PATH_STYLE_ENDPOINT=true`.
  - SFTP: service `sftp` runs `rclone serve sftp` on 127.0.0.1:2022, with files under `/home/user/workspace/storage-servers/sftp`. The legacy SFTP config has no port setting and always connects on 22, so `.agents/resume` redirects 127.0.0.2:22 to it. Set `SFTP_HOST=127.0.0.2 SFTP_USERNAME=koel SFTP_PASSWORD=koel-sftp SFTP_ROOT=/`.
  - WebDAV: service `webdav` runs `rclone serve webdav` on port 8300, with files under `/home/user/workspace/storage-servers/webdav`. Set `WEBDAV_BASE_URL=http://127.0.0.1:8300 WEBDAV_USERNAME=koel WEBDAV_PASSWORD=koel-webdav`.
  - Dropbox has no emulator. Test it against a mocked HTTP API only.
- **Mail and Redis.** Both are orb services that `amp orb services ensure` starts; neither app uses them by default.
  - Mailpit 1.34.1 (service `mailpit`) accepts SMTP on 127.0.0.1:1025 with any or no credentials and no TLS, and serves its UI and API on port 8025, with a portal. Set `MAIL_MAILER=smtp MAIL_HOST=127.0.0.1 MAIL_PORT=1025`. Read caught mail with `curl -s localhost:8025/api/v1/messages`, clear it with `curl -X DELETE localhost:8025/api/v1/messages`. Mail is kept in memory until the service restarts.
  - Redis 8 (service `redis`) listens on 127.0.0.1:6379 with no password and no persistence. Set `REDIS_HOST=127.0.0.1 REDIS_PORT=6379`, then `QUEUE_CONNECTION=redis` or `CACHE_DRIVER=redis` as needed. `redis-cli ping` returns PONG. The Debian `redis-server` systemd unit is disabled so it does not take the port.
- **What doesn't run here.** No Meilisearch, Algolia, real S3 or Dropbox, real SMTP server, Reverb or Pusher, Sentry, or third-party metadata, AI, or licensing APIs are set up. The legacy app runs with sync queues, the file cache, TNTSearch, the log mailer, and the log broadcaster. Add a service here when a section needs one.
- **Machine size.** The default orb has 2 CPUs and 3 GB of memory. A cold Rust build takes about 2 minutes and an incremental one a few seconds; avoid running the PHP and frontend suites at the same time.

### Rules for every thread

- Land every change on the trunk, `master`, this way: push directly once checks pass. Run your checks on the latest trunk before you land a change, and never leave the trunk failing.
- Keep your issue current in the tracker as you work: its status, result, PR, and findings. People read the dashboard; nothing acts on these writes.
- When you stop, whether finished, blocked, or waiting on review, report to the Space thread (`spaceThreadID` from `get_migration`) with `send_thread_message`, so people never have to open your thread. Start with one line that says what happened in plain words, then give what is not done, the decisions you made and why, what you recommend happens next, and the tracker issue (https://koel-rust-migration--amp.onamp.dev/issues/N). For a blocker, also say what it holds up, what you tried, and what is needed from whom.
- Decide what you can: work out the options and tradeoffs and choose the one you recommend. Put each decision in your report and on the issue or section it affects, in its body or as a note with `add_notes`. Ask people only for facts or expertise they alone have: send the question to the Space with its options and your evidence, and keep working on what does not depend on it.
- The "Services" note on the migration says how each service runs during development. Ask the Space instead of changing that yourself.
- Credentials come from Amp secrets and never go into the tracker, a commit, or a report.
