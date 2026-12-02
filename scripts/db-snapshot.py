#!/usr/bin/env python3
"""Print a normalized snapshot of a koel database's schema and seed rows as JSON.

Usage:
    scripts/db-snapshot.py sqlite:///absolute/path/koel.sqlite
    scripts/db-snapshot.py mariadb://user:password@127.0.0.1:3306/koel   (mysql:// works too)
    scripts/db-snapshot.py postgres://user:password@127.0.0.1:5432/koel
    scripts/db-snapshot.py <url> -o snapshot.json

The snapshot has no dependency on PHP: it needs Python 3 and, for MariaDB/MySQL and
PostgreSQL, the `mariadb` (or `mysql`) and `psql` command line clients.

It records, per table: columns (type, nullability, default, plus engine specifics),
indexes, foreign keys and other constraints. It also records the rows of the seed
tables, without created_at/updated_at and with ULIDs (such as the default
organization's random ID) replaced by stable placeholders, so two databases migrated
at different times by the same code give identical snapshots.
"""

import argparse
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
from pathlib import Path
from urllib.parse import unquote, urlparse

SEED_TABLES = ["migrations", "organizations", "permissions", "role_has_permissions", "roles", "settings"]
VOLATILE_COLUMNS = {"created_at", "updated_at"}
ULID = re.compile(r"^[0-9a-hjkmnp-tv-z]{26}$", re.IGNORECASE)


def snapshot_sqlite(path):
    db = sqlite3.connect(f"{Path(path).resolve().as_uri()}?mode=ro", uri=True)
    db.row_factory = sqlite3.Row
    q = lambda sql, *args: [dict(r) for r in db.execute(sql, args)]

    tables = {}
    for (name,) in db.execute(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name"
    ):
        sql = db.execute("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?", (name,)).fetchone()[0]
        columns = {
            c["name"]: {
                "type": c["type"].lower(),
                "nullable": not c["notnull"],
                "default": c["dflt_value"],
                "primary_key_position": c["pk"] or None,
            }
            for c in q(f'PRAGMA table_info("{name}")')
        }
        indexes = {}
        for i in q(f'PRAGMA index_list("{name}")'):
            cols = [c["name"] for c in sorted(q(f'PRAGMA index_info("{i["name"]}")'), key=lambda c: c["seqno"])]
            indexes[i["name"]] = {
                "unique": bool(i["unique"]),
                "origin": i["origin"],
                "partial": bool(i["partial"]),
                "columns": cols,
            }
        fks = {}
        for f in q(f'PRAGMA foreign_key_list("{name}")'):
            fk = fks.setdefault(
                f["id"],
                {"columns": [], "references_table": f["table"], "references_columns": [],
                 "on_update": f["on_update"], "on_delete": f["on_delete"]},
            )
            fk["columns"].append(f["from"])
            fk["references_columns"].append(f["to"])
        tables[name] = {
            "columns": columns,
            "indexes": indexes,
            "foreign_keys": sorted(fks.values(), key=lambda fk: json.dumps(fk, sort_keys=True)),
            "autoincrement": "autoincrement" in (sql or "").lower(),
        }

    seed_rows = {t: q(f'SELECT * FROM "{t}"') for t in SEED_TABLES if t in tables}
    return tables, seed_rows


class CliClient:
    """Runs queries through a database CLI; each query returns one JSON object per row."""

    def __init__(self, argv, env):
        self.argv, self.env = argv, env

    def rows(self, sql):
        out = subprocess.run(self.argv + [sql], env=self.env, check=True, capture_output=True, text=True).stdout
        return [json.loads(line) for line in out.splitlines() if line.strip()]


def mariadb_client(url):
    binary = shutil.which("mariadb") or shutil.which("mysql")
    if not binary:
        sys.exit("needs the mariadb or mysql command line client")
    env = dict(os.environ, MYSQL_PWD=unquote(url.password or ""))
    argv = [binary, "--batch", "--raw", "--skip-column-names", "--default-character-set=utf8mb4",
            "-h", url.hostname or "127.0.0.1", "-P", str(url.port or 3306), "-u", unquote(url.username or "root"),
            url.path.lstrip("/"), "-e"]
    return CliClient(argv, env)


def snapshot_mariadb(url):
    db = mariadb_client(url)
    schema = "TABLE_SCHEMA = DATABASE()"

    tables = {
        r["name"]: {"engine": r["engine"], "collation": r["collation"],
                    "columns": {}, "indexes": {}, "foreign_keys": [], "checks": {}}
        for r in db.rows(
            "SELECT JSON_OBJECT('name', TABLE_NAME, 'engine', ENGINE, 'collation', TABLE_COLLATION) "
            f"FROM information_schema.TABLES WHERE {schema} AND TABLE_TYPE = 'BASE TABLE'"
        )
    }
    for r in db.rows(
        "SELECT JSON_OBJECT('table', TABLE_NAME, 'name', COLUMN_NAME, 'type', COLUMN_TYPE, "
        "'nullable', IS_NULLABLE = 'YES', 'default', COLUMN_DEFAULT, 'extra', EXTRA, "
        "'collation', COLLATION_NAME) "
        f"FROM information_schema.COLUMNS WHERE {schema}"
    ):
        table, name = r.pop("table"), r.pop("name")
        tables[table]["columns"][name] = {**r, "nullable": bool(r["nullable"])}
    for r in db.rows(
        "SELECT JSON_OBJECT('table', TABLE_NAME, 'name', INDEX_NAME, 'unique', NON_UNIQUE = 0, "
        "'seq', SEQ_IN_INDEX, 'column', COLUMN_NAME, 'sub_part', SUB_PART, 'type', INDEX_TYPE) "
        f"FROM information_schema.STATISTICS WHERE {schema} ORDER BY TABLE_NAME, INDEX_NAME, SEQ_IN_INDEX"
    ):
        index = tables[r["table"]]["indexes"].setdefault(
            r["name"], {"unique": bool(r["unique"]), "type": r["type"], "columns": []}
        )
        index["columns"].append(r["column"] if r["sub_part"] is None else f'{r["column"]}({r["sub_part"]})')
    fks = {}
    for r in db.rows(
        "SELECT JSON_OBJECT('table', k.TABLE_NAME, 'name', k.CONSTRAINT_NAME, 'column', k.COLUMN_NAME, "
        "'ref_table', k.REFERENCED_TABLE_NAME, 'ref_column', k.REFERENCED_COLUMN_NAME, "
        "'on_update', c.UPDATE_RULE, 'on_delete', c.DELETE_RULE) "
        "FROM information_schema.KEY_COLUMN_USAGE k JOIN information_schema.REFERENTIAL_CONSTRAINTS c "
        "ON c.CONSTRAINT_SCHEMA = k.TABLE_SCHEMA AND c.CONSTRAINT_NAME = k.CONSTRAINT_NAME "
        "AND c.TABLE_NAME = k.TABLE_NAME "
        "WHERE k.TABLE_SCHEMA = DATABASE() ORDER BY k.TABLE_NAME, k.CONSTRAINT_NAME, k.ORDINAL_POSITION"
    ):
        fk = fks.setdefault((r["table"], r["name"]), {
            "name": r["name"], "columns": [], "references_table": r["ref_table"], "references_columns": [],
            "on_update": r["on_update"], "on_delete": r["on_delete"],
        })
        fk["columns"].append(r["column"])
        fk["references_columns"].append(r["ref_column"])
    for (table, _), fk in sorted(fks.items()):
        tables[table]["foreign_keys"].append(fk)
    for r in db.rows(
        "SELECT JSON_OBJECT('table', TABLE_NAME, 'name', CONSTRAINT_NAME, 'clause', CHECK_CLAUSE) "
        "FROM information_schema.CHECK_CONSTRAINTS WHERE CONSTRAINT_SCHEMA = DATABASE()"
    ):
        tables[r["table"]]["checks"][r["name"]] = r["clause"]

    seed_rows = {}
    for t in SEED_TABLES:
        if t in tables:
            pairs = ", ".join(f"'{c}', `{c}`" for c in sorted(tables[t]["columns"]))
            seed_rows[t] = db.rows(f"SELECT JSON_OBJECT({pairs}) FROM `{t}`")
    return tables, seed_rows


def snapshot_postgres(url):
    if not shutil.which("psql"):
        sys.exit("needs the psql command line client")
    env = dict(os.environ, PGPASSWORD=unquote(url.password or ""))
    db = CliClient(["psql", "-X", "-A", "-t", "-q", "-v", "ON_ERROR_STOP=1",
                    "-h", url.hostname or "127.0.0.1", "-p", str(url.port or 5432),
                    "-U", unquote(url.username or "postgres"), "-d", url.path.lstrip("/"), "-c"], env)
    in_schema = "n.nspname = current_schema()"

    tables = {
        r["name"]: {"columns": {}, "indexes": {}, "constraints": {}}
        for r in db.rows(
            "SELECT json_build_object('name', c.relname) FROM pg_class c "
            f"JOIN pg_namespace n ON n.oid = c.relnamespace WHERE {in_schema} AND c.relkind IN ('r', 'p')"
        )
    }
    for r in db.rows(
        "SELECT json_build_object('table', c.relname, 'name', a.attname, "
        "'type', format_type(a.atttypid, a.atttypmod), 'nullable', NOT a.attnotnull, "
        "'default', pg_get_expr(d.adbin, d.adrelid), 'identity', NULLIF(a.attidentity, ''), "
        "'generated', NULLIF(a.attgenerated, '')) "
        "FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid "
        "JOIN pg_namespace n ON n.oid = c.relnamespace "
        "LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum "
        f"WHERE {in_schema} AND c.relkind IN ('r', 'p') AND a.attnum > 0 AND NOT a.attisdropped"
    ):
        table, name = r.pop("table"), r.pop("name")
        tables[table]["columns"][name] = r
    for r in db.rows(
        "SELECT json_build_object('table', tablename, 'name', indexname, 'definition', indexdef) "
        "FROM pg_indexes WHERE schemaname = current_schema()"
    ):
        # Drop the schema name, so databases in different schemas compare equal.
        tables[r["table"]]["indexes"][r["name"]] = re.sub(r" ON (ONLY )?\w+\.", r" ON \1", r["definition"], count=1)
    for r in db.rows(
        "SELECT json_build_object('table', c.relname, 'name', k.conname, 'type', k.contype, "
        "'definition', pg_get_constraintdef(k.oid)) "
        "FROM pg_constraint k JOIN pg_class c ON c.oid = k.conrelid "
        f"JOIN pg_namespace n ON n.oid = c.relnamespace WHERE {in_schema} AND k.contype IN ('p', 'u', 'f', 'c', 'x')"
    ):
        tables[r["table"]]["constraints"][r["name"]] = {"type": r["type"], "definition": r["definition"]}

    seed_rows = {t: db.rows(f'SELECT row_to_json(t) FROM "{t}" t') for t in SEED_TABLES if t in tables}
    return tables, seed_rows


def normalize_seed_rows(seed_rows):
    """Drop timestamps, replace ULIDs with placeholders numbered by first appearance, sort rows."""
    ulids = {}

    def placeholder(value):
        if isinstance(value, str) and ULID.match(value):
            return ulids.setdefault(value.lower(), f"<ulid-{len(ulids) + 1}>")
        return value

    def sort_key(row):
        return [str(row.get(k)).zfill(20) if isinstance(row.get(k), int) else str(row.get(k)) for k in ("id", "migration")]

    normalized = {}
    for table in sorted(seed_rows):
        rows = sorted(seed_rows[table], key=sort_key)
        normalized[table] = sorted(
            ({k: placeholder(v) for k, v in row.items() if k not in VOLATILE_COLUMNS} for row in rows),
            key=lambda row: json.dumps(row, sort_keys=True),
        )
    return normalized


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("url", help="sqlite:///path, mariadb://… (or mysql://…), or postgres://…")
    parser.add_argument("-o", "--output", help="write the snapshot here instead of stdout")
    args = parser.parse_args()

    url = urlparse(args.url)
    if url.scheme == "sqlite":
        # sqlite:///abs/path and sqlite:////abs/path both mean /abs/path.
        engine, (tables, seed_rows) = "sqlite", snapshot_sqlite("/" + unquote(url.path).lstrip("/"))
    elif url.scheme in ("mariadb", "mysql"):
        engine, (tables, seed_rows) = "mariadb", snapshot_mariadb(url)
    elif url.scheme in ("postgres", "postgresql", "pgsql"):
        engine, (tables, seed_rows) = "postgres", snapshot_postgres(url)
    else:
        sys.exit(f"unsupported database URL scheme: {url.scheme}")

    snapshot = {"engine": engine, "tables": tables, "seed_rows": normalize_seed_rows(seed_rows)}
    text = json.dumps(snapshot, indent=2, sort_keys=True, ensure_ascii=False) + "\n"
    if args.output:
        with open(args.output, "w", encoding="utf-8") as f:
            f.write(text)
    else:
        sys.stdout.write(text)


if __name__ == "__main__":
    main()
