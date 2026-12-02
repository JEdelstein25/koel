#!/usr/bin/env bash
# Checks the committed fixtures in rust/tests/fixtures/php-final. Usage: check.sh [engine...]
#
# For each engine:
#   1. loads the dump into an empty database and compares its snapshot with snapshot.dump.<engine>.json;
#   2. checks that the dump's schema equals the schema of a fresh PHP install (snapshot.fresh.<engine>.json);
#   3. when PHP and the legacy checkout exist, migrates an empty database with the legacy app
#      and compares its snapshot with snapshot.fresh.<engine>.json.
# Steps 1 and 2 need no PHP. Exits non-zero on the first difference.

source "$(dirname "$0")/lib.sh"

with_php=false
if command -v php > /dev/null && [[ -f $LEGACY/artisan ]]; then with_php=true; fi

for engine in "${@:-${ENGINES[@]}}"; do
  load_dump "$engine" koel_php_final_check
  "$SNAPSHOT" "$(db_url "$engine" koel_php_final_check)" | diff -u "$FIXTURES/snapshot.dump.$engine.json" -
  echo "ok $engine: the reloaded dump matches snapshot.dump.$engine.json"

  diff -u <(jq .tables "$FIXTURES/snapshot.fresh.$engine.json") <(jq .tables "$FIXTURES/snapshot.dump.$engine.json")
  echo "ok $engine: the dump's schema matches a fresh PHP install"

  if $with_php; then
    empty_db "$engine" koel_php_final_check
    legacy_migrate "$engine" koel_php_final_check
    "$SNAPSHOT" "$(db_url "$engine" koel_php_final_check)" | diff -u "$FIXTURES/snapshot.fresh.$engine.json" -
    echo "ok $engine: a database freshly migrated by the legacy app matches snapshot.fresh.$engine.json"
  else
    echo "skipped $engine: no PHP or legacy checkout, so the fresh-migration check did not run"
  fi
done
