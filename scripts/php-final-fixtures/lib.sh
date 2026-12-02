# Shared helpers for build.sh and check.sh. Source it; do not run it.
#
# Connection settings (defaults match the orb's dev servers):
#   MARIADB_HOST MARIADB_PORT MARIADB_USER MARIADB_PASSWORD
#   PGHOST PGPORT PGUSER PGPASSWORD
# KOEL_LEGACY points at the legacy PHP checkout (default: the orb's frozen worktree).

set -euo pipefail

REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
FIXTURES=$REPO/rust/tests/fixtures/php-final
SNAPSHOT=$REPO/scripts/db-snapshot.py
LEGACY=${KOEL_LEGACY:-/home/user/workspace/koel-legacy}
ENGINES=(sqlite mariadb postgres)

MARIADB_HOST=${MARIADB_HOST:-127.0.0.1}
MARIADB_PORT=${MARIADB_PORT:-3306}
MARIADB_USER=${MARIADB_USER:-koel}
MARIADB_PASSWORD=${MARIADB_PASSWORD:-koel}
export PGHOST=${PGHOST:-127.0.0.1} PGPORT=${PGPORT:-5432} PGUSER=${PGUSER:-koel} PGPASSWORD=${PGPASSWORD:-koel}

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

mariadb_cli() { MYSQL_PWD=$MARIADB_PASSWORD "$(command -v mariadb || command -v mysql)" -h "$MARIADB_HOST" -P "$MARIADB_PORT" -u "$MARIADB_USER" "$@"; }

# empty_db <engine> <name>: create an empty database, replacing any with that name.
empty_db() {
  case $1 in
    sqlite) rm -f "$WORK/$2.sqlite" && touch "$WORK/$2.sqlite" ;;
    mariadb) mariadb_cli -e "DROP DATABASE IF EXISTS \`$2\`; CREATE DATABASE \`$2\`" ;;
    postgres) dropdb --if-exists --force "$2" && createdb "$2" ;;
  esac
}

# db_url <engine> <name>: the URL db-snapshot.py takes.
db_url() {
  case $1 in
    sqlite) echo "sqlite://$WORK/$2.sqlite" ;;
    mariadb) echo "mariadb://$MARIADB_USER:$MARIADB_PASSWORD@$MARIADB_HOST:$MARIADB_PORT/$2" ;;
    postgres) echo "postgres://$PGUSER:$PGPASSWORD@$PGHOST:$PGPORT/$2" ;;
  esac
}

# dump_file <engine>: the committed dump for an engine.
dump_file() {
  case $1 in
    sqlite) echo "$FIXTURES/koel.sqlite" ;;
    mariadb) echo "$FIXTURES/mariadb.sql" ;;
    postgres) echo "$FIXTURES/postgres.sql" ;;
  esac
}

# load_dump <engine> <name>: load the committed dump into an empty database.
load_dump() {
  empty_db "$1" "$2"
  case $1 in
    sqlite) cp "$(dump_file sqlite)" "$WORK/$2.sqlite" ;;
    mariadb) mariadb_cli "$2" < "$(dump_file mariadb)" ;;
    postgres) psql -X -q -v ON_ERROR_STOP=1 -d "$2" -f "$(dump_file postgres)" > /dev/null ;;
  esac
}

# legacy_php <engine> <name> <args...>: run PHP in the legacy app against a database, with
# the fixture's APP_KEY and no shared cache or search index.
legacy_php() {
  local engine=$1 name=$2
  shift 2
  local db
  case $engine in
    sqlite) db=(DB_CONNECTION=sqlite "DB_DATABASE=$WORK/$name.sqlite") ;;
    mariadb) db=(DB_CONNECTION=mysql "DB_HOST=$MARIADB_HOST" "DB_PORT=$MARIADB_PORT" "DB_DATABASE=$name"
      "DB_USERNAME=$MARIADB_USER" "DB_PASSWORD=$MARIADB_PASSWORD") ;;
    postgres) db=(DB_CONNECTION=pgsql "DB_HOST=$PGHOST" "DB_PORT=$PGPORT" "DB_DATABASE=$name"
      "DB_USERNAME=$PGUSER" "DB_PASSWORD=$PGPASSWORD") ;;
  esac
  (cd "$LEGACY" && env "${db[@]}" "$(grep '^APP_KEY=' "$FIXTURES/fixture.env")" \
    CACHE_STORE=array CACHE_DRIVER=array SCOUT_DRIVER=null QUEUE_CONNECTION=sync php "$@")
}

# legacy_migrate <engine> <name>: what a new install of the last PHP release runs.
legacy_migrate() {
  legacy_php "$1" "$2" artisan migrate --force --no-interaction > "$WORK/$1-$2-migrate.log"
  legacy_php "$1" "$2" artisan db:seed --force --no-interaction >> "$WORK/$1-$2-migrate.log"
}
