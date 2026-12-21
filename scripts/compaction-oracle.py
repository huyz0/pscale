#!/usr/bin/env python3
"""Records the compaction oracle's transcripts from a running Postgres 17 (AC-104).

Each seed runs 400 transactions of INSERT, UPDATE, DELETE, TRUNCATE and DROP TABLE over three
databases of two tables, some rolled back, and reads every table of the transaction's database
after it. A transcript line per change is the transaction's net effect on one row as
Postgres's own reads show it, and a hash line per table is the rows Postgres returned:

    T <ts> <db>                 transaction <ts> ran in database <db> (rolled back: no lines)
    R <db> <table>              TRUNCATE: a range tombstone over the table at <ts>
    P <db> <table> <k> <v>      the row k holds v from <ts>
    D <db> <table> <k>          the row k is gone from <ts>
    X <db> <table>              DROP TABLE at <ts>
    H <db> <table> <n> <sha>    Postgres's n rows after <ts>: sha256 of "k=v\\n" in k order

crates/fold/tests/oracle.rs replays them through folds and compactions and compares its reads
at every timestamp from the horizon on with the H lines. Usage:
    compaction-oracle.py <host> <port> <out-dir> <seed>...
"""

import hashlib
import random
import subprocess
import sys

DBS = (1, 2, 3)
TABLES = (0, 1)
KEYS = 40
TXNS = 400


def psql(host, port, db, sql):
    r = subprocess.run(
        ["psql", "-h", host, "-p", port, "-U", "postgres", "-d", db, "-X", "-q", "-A", "-t",
         "-F", "|", "-v", "ON_ERROR_STOP=1"],
        input=sql, capture_output=True, text=True, check=False)
    if r.returncode != 0:
        sys.exit(f"psql failed on {db}: {r.stderr}\n{sql}")
    return r.stdout


def statement(rng, table):
    kind = rng.choices(["ins", "upd", "del", "trunc"], [5, 4, 2, 0.4])[0]
    t = f"t{table}"
    if kind == "ins":
        # One key twice in one upsert is an error, so the keys are distinct.
        ks = rng.sample(range(KEYS), rng.randint(1, 4))
        rows = ", ".join(f"({k}, 'v{rng.randrange(10**6)}')" for k in ks)
        if rng.random() < 0.5:
            return f"INSERT INTO {t} VALUES {rows} ON CONFLICT (k) DO NOTHING"
        return f"INSERT INTO {t} VALUES {rows} ON CONFLICT (k) DO UPDATE SET v = excluded.v"
    if kind == "upd":
        m = rng.randint(3, 9)
        return (f"UPDATE {t} SET v = 'u{rng.randrange(10**6)}' || k "
                f"WHERE k % {m} = {rng.randrange(m)}")
    if kind == "del":
        a = rng.randrange(KEYS)
        return f"DELETE FROM {t} WHERE k BETWEEN {a} AND {a + rng.randint(0, 3)}"
    return f"TRUNCATE {t}"


def digest(rows):
    h = hashlib.sha256()
    for k in sorted(rows):
        h.update(f"{k}={rows[k]}\n".encode())
    return h.hexdigest()


def run_seed(host, port, seed, out):
    rng = random.Random(seed)
    for db in DBS:
        psql(host, port, "postgres", f"DROP DATABASE IF EXISTS oracle{db}")
        psql(host, port, "postgres", f"CREATE DATABASE oracle{db}")
        psql(host, port, f"oracle{db}",
             "".join(f"CREATE TABLE t{t} (k int PRIMARY KEY, v text);" for t in TABLES))
    state = {(db, t): {} for db in DBS for t in TABLES}
    dropped = set()
    lines = [f"# compaction oracle, seed {seed}, {TXNS} transactions, Postgres "
             + psql(host, port, "postgres", "SHOW server_version").strip()]
    for ts in range(1, TXNS + 1):
        db = rng.choice(DBS)
        live = [t for t in TABLES if (db, t) not in dropped]
        rollback = rng.random() < 0.05
        stmts, truncated, drops = [], set(), set()
        for _ in range(rng.randint(1, 4)):
            if not live:
                break
            t = rng.choice(live)
            if rng.random() < 0.006:
                stmts.append(f"DROP TABLE t{t}")
                drops.add(t)
                live.remove(t)
                continue
            s = statement(rng, t)
            if s.startswith("TRUNCATE"):
                truncated.add(t)
            stmts.append(s)
        end = "ROLLBACK" if rollback else "COMMIT"
        after = [t for t in TABLES if (db, t) not in dropped and (rollback or t not in drops)]
        sql = "BEGIN;\n" + "".join(s + ";\n" for s in stmts) + end + ";\n"
        sql += "".join(f"SELECT {t}, k, v FROM t{t} ORDER BY k;\n" for t in after)
        rows = {t: {} for t in after}
        for line in psql(host, port, f"oracle{db}", sql).splitlines():
            if line:
                t, k, v = line.split("|", 2)
                rows[int(t)][int(k)] = v
        lines.append(f"T {ts} {db}")
        if rollback:
            for t in after:
                assert rows[t] == state[(db, t)], "a rolled-back transaction changed a table"
            continue
        for t in TABLES:
            if (db, t) in dropped:
                continue
            if t in drops:
                lines.append(f"X {db} {t}")
                dropped.add((db, t))
                state[(db, t)] = {}
                continue
            old, new = state[(db, t)], rows[t]
            if t in truncated:
                lines.append(f"R {db} {t}")
                old = {}
            for k in sorted(set(old) | set(new)):
                if k not in new:
                    lines.append(f"D {db} {t} {k}")
                elif old.get(k) != new[k]:
                    lines.append(f"P {db} {t} {k} {new[k]}")
            state[(db, t)] = new
            lines.append(f"H {db} {t} {len(new)} {digest(new)}")
    with open(f"{out}/seed-{seed}.txt", "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")


def main():
    host, port, out, *seeds = sys.argv[1:]
    for s in seeds:
        run_seed(host, port, int(s), out)


if __name__ == "__main__":
    main()
