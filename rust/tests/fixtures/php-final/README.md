# Databases created by the last PHP release

What the legacy koel app (frozen at `b5a0069bc`, PHP 8.4) writes on SQLite, MariaDB and
PostgreSQL. The Rust app's upgrade checks load these to prove that a database created by
PHP keeps working, and they need no PHP to run.

| File | What it is |
| --- | --- |
| `koel.sqlite` | SQLite database |
| `mariadb.sql` | `mariadb-dump` plain SQL (MariaDB 11.8) |
| `postgres.sql` | `pg_dump --no-owner --no-privileges` plain SQL (PostgreSQL 17) |
| `snapshot.fresh.<engine>.json` | Normalized schema and seed rows right after `php artisan migrate --force` and `db:seed` on an empty database |
| `snapshot.dump.<engine>.json` | The same snapshot taken after loading the dump into an empty database |
| `fixture.env` | The `APP_KEY` the encrypted values were written with. It is a test key, not a secret |

## What the dumps contain

All three were made the same way by [`scripts/php-final-fixtures/build.sh`](../../../../scripts/php-final-fixtures/build.sh):
a fresh migrate and seed, then [`populate.php`](../../../../scripts/php-final-fixtures/populate.php),
which goes through the legacy app's own services:

- `admin@koel.test` / `admin-password` (admin, owner of the default organization) and
  `user@koel.test` / `user-password` (user), with bcrypt (`$2y$10$`) password hashes.
- In both users' `preferences`, `lastfm_session_key` and `listenbrainz_token` are Crypt-encrypted
  (`lastfm-session-key-of-admin`, `listenbrainz-token-of-user`, and so on). `subsonic_api_key` is
  encrypted too, and `subsonic_api_key_hash` is set.
- Songs scanned by `koel:scan` from the legacy worktree's `tests/songs`, owned by the admin. The scanner
  accepts 5 of its files, as it does for the dev database. Their `path` values and the `media_path` setting
  are absolute paths under `/home/user/workspace/koel-legacy/tests/songs`.
- "Fixture Playlist" with 3 songs, owned by the admin, with the user as a collaborator who joined
  through a collaboration token.
- Favorites (two songs and an album), one play-count interaction, "Fixture Radio" (public), and
  "Fixture Podcast" with one episode, subscribed by both users. `addPodcast()` fetches the feed from the
  internet, so the podcast and episode come from the legacy model factories instead.

Decrypt with Laravel's encrypter: AES-256-CBC with the key in `fixture.env`, after dropping its `base64:` prefix.

## Snapshots

[`scripts/db-snapshot.py`](../../../../scripts/db-snapshot.py) prints the snapshot of any live database.
It needs Python 3 and the `mariadb` (or `mysql`) and `psql` clients, and no PHP. It records tables, columns
(type, nullability, default, plus collation on MariaDB and identity on PostgreSQL), indexes, foreign keys and
check constraints. It also records the rows of `migrations`, `organizations`, `permissions`, `role_has_permissions`,
`roles` and `settings`, without `created_at` or `updated_at`, and with ULIDs replaced by `<ulid-N>`.

```sh
scripts/db-snapshot.py sqlite:///path/to/koel.sqlite
scripts/db-snapshot.py mariadb://koel:koel@127.0.0.1:3306/koel
scripts/db-snapshot.py postgres://koel:koel@127.0.0.1:5432/koel
```

The `tables` part of each engine's fresh and dump snapshots is identical. Their `seed_rows` differ in two rows only:
the populated database's organization has an `owner_id`, and its `media_path` setting is set.

## Checking and rebuilding

`scripts/php-final-fixtures/check.sh [engine...]` loads each dump into an empty database and compares its snapshot
with `snapshot.dump.<engine>.json`, and compares the dump's schema with the fresh one. When PHP and the legacy checkout
are present, it also migrates an empty database with the legacy app and compares that with `snapshot.fresh.<engine>.json`.
`scripts/php-final-fixtures/build.sh [engine...]` regenerates everything here and needs PHP. Both default to the orb's
MariaDB and PostgreSQL (`koel`/`koel` on 127.0.0.1) and take `MARIADB_*` and `PG*` variables to point elsewhere.

Two lines are removed from the dumps so that older clients can load them: the sandbox-mode line `mariadb-dump` 11 puts
first, which the MySQL client rejects, and the `\restrict` lines that `pg_dump` 17.6 and later add, which older `psql`
rejects.
