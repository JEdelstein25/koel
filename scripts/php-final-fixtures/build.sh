#!/usr/bin/env bash
# Rebuilds rust/tests/fixtures/php-final from the legacy PHP app. Needs PHP and the legacy
# checkout, so it only runs while the PHP app still exists. Usage: build.sh [engine...]
#
# For each engine it migrates and seeds an empty database with the legacy app, snapshots
# it (snapshot.fresh.<engine>.json), adds representative data with populate.php, dumps it,
# then loads the dump into another empty database and snapshots that (snapshot.dump.<engine>.json).

source "$(dirname "$0")/lib.sh"
MEDIA_PATH=$LEGACY/tests/songs

mkdir -p "$FIXTURES"
if [[ ! -f $FIXTURES/fixture.env ]]; then
  printf '# Test key the fixtures were encrypted with. Not a secret.\nAPP_KEY=base64:%s\n' \
    "$(head -c 32 /dev/urandom | base64)" > "$FIXTURES/fixture.env"
fi

for engine in "${@:-${ENGINES[@]}}"; do
  echo "== $engine"
  empty_db "$engine" koel_php_final
  legacy_migrate "$engine" koel_php_final
  "$SNAPSHOT" "$(db_url "$engine" koel_php_final)" -o "$FIXTURES/snapshot.fresh.$engine.json"

  legacy_php "$engine" koel_php_final "$REPO/scripts/php-final-fixtures/populate.php" "$LEGACY" "$MEDIA_PATH"

  case $engine in
    sqlite)
      python3 -c 'import sqlite3, sys; sqlite3.connect(sys.argv[1]).execute("VACUUM")' "$WORK/koel_php_final.sqlite"
      cp "$WORK/koel_php_final.sqlite" "$(dump_file sqlite)"
      ;;
    mariadb)
      # mariadb-dump 11 starts with a sandbox-mode line that the MySQL client rejects; drop it.
      MYSQL_PWD=$MARIADB_PASSWORD "$(command -v mariadb-dump || command -v mysqldump)" \
        -h "$MARIADB_HOST" -P "$MARIADB_PORT" -u "$MARIADB_USER" \
        --single-transaction --no-tablespaces --skip-dump-date koel_php_final |
        sed '1{/enable the sandbox mode/d}' > "$(dump_file mariadb)"
      ;;
    postgres)
      # pg_dump 17.6+ wraps the dump in \restrict lines that older psql clients reject; drop them.
      pg_dump --no-owner --no-privileges koel_php_final | sed '/^\\\(un\)\?restrict /d' > "$(dump_file postgres)"
      ;;
  esac

  load_dump "$engine" koel_php_final_check
  "$SNAPSHOT" "$(db_url "$engine" koel_php_final_check)" -o "$FIXTURES/snapshot.dump.$engine.json"
  "$SNAPSHOT" "$(db_url "$engine" koel_php_final)" | diff -u "$FIXTURES/snapshot.dump.$engine.json" - \
    || { echo "the reloaded $engine dump differs from the database it was dumped from" >&2; exit 1; }
done

echo "Fixtures written to $FIXTURES"
