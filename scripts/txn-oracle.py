#!/usr/bin/env python3
"""Records what interleaved transactions do on Postgres 17, for crates/store/tests/postgres.rs.

  scripts/txn-oracle.py <host> <port> <out directory>

Writes `hermitage.txt`, the matrix of github.com/ept/hermitage (postgres.md) at each isolation
level, and `random.txt`, histories of up to four sessions drawn from fixed seeds. The driver is
scripts/txn-oracle.sh.

A transcript is a header `# <name>`, then one line a step: `<session> <statement> -> <outcome>`.
Every history starts from the rows `<k> <k>0` for k = 0 to 7. An outcome is what the statement
returned: the rows `k=v` it read, the number of rows it changed, `ok`, or a SQLSTATE; or `wait`,
when a lock of another session held it up. A later line `<session> . -> <outcome>` gives the end
of a statement that waited, in the place where it came.

Histories that timing decides are left out: a deadlock, whose victim is the one whose timer fires
first, and an INSERT or a changed key waiting beside another session for one row, which races it
once woken: a unique check takes no place in the row's queue. So is a shared lock that waits
behind waiters alone. Of two that wait for a row somebody then updates, Postgres lets each run for
the new version, and the first to come mostly gets it (9 in 10): a history in which the other did
is run again. SERIALIZABLE is in the matrix alone: Postgres locks
whole index pages of a small table, so which of its failures are false differs. Also left out is a history in
which a REPEATABLE READ session inserts a key whose row, deleted since, its snapshot still shows:
Postgres then shows it two rows with one primary key, and pscale its own.
"""
import ctypes
import random
import sys
import time
from pathlib import Path

HISTORIES = 600
KEYS = 8
ISO = {"rc": "READ COMMITTED", "rr": "REPEATABLE READ", "ser": "SERIALIZABLE"}
LOCKS = {"update": "UPDATE", "nokey": "NO KEY UPDATE", "share": "SHARE", "keyshare": "KEY SHARE"}


class Undecided(Exception):
    """The history is one to leave out."""


class Overtaken(Exception):
    """A waiter got a row ahead of one that waited longer, by chance."""


class Session:
    """One connection, whose statements are sent without waiting for them."""

    lib = None

    def __init__(self, conninfo):
        if Session.lib is None:
            lib = ctypes.CDLL("libpq.so.5")
            vp, cp, ci = ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int
            for fn, res, args in [
                ("PQconnectdb", vp, [cp]), ("PQstatus", ci, [vp]), ("PQsendQuery", ci, [vp, cp]),
                ("PQconsumeInput", ci, [vp]), ("PQisBusy", ci, [vp]), ("PQgetResult", vp, [vp]),
                ("PQresultStatus", ci, [vp]), ("PQresultErrorField", cp, [vp, ci]),
                ("PQntuples", ci, [vp]), ("PQnfields", ci, [vp]), ("PQcmdTuples", cp, [vp]),
                ("PQgetvalue", cp, [vp, ci, ci]), ("PQclear", None, [vp]),
                ("PQbackendPID", ci, [vp]), ("PQerrorMessage", cp, [vp]),
            ]:
                f = getattr(lib, fn)
                f.restype, f.argtypes = res, args
            Session.lib = lib
        self.conn = self.lib.PQconnectdb(conninfo.encode())
        if self.lib.PQstatus(self.conn) != 0:
            sys.exit(self.lib.PQerrorMessage(self.conn).decode())
        self.pid = self.lib.PQbackendPID(self.conn)
        self.waiting = False

    def send(self, sql):
        assert self.lib.PQsendQuery(self.conn, sql.encode()) == 1

    def done(self):
        self.lib.PQconsumeInput(self.conn)
        return not self.lib.PQisBusy(self.conn)

    def result(self):
        """The rows, a count of rows changed, or a SQLSTATE."""
        lib, out = self.lib, None
        while r := lib.PQgetResult(self.conn):
            status = lib.PQresultStatus(r)
            if status == 2:
                rows = range(lib.PQntuples(r))
                out = [tuple(lib.PQgetvalue(r, i, c).decode() for c in range(lib.PQnfields(r)))
                       for i in rows]
            elif status == 1:
                out = lib.PQcmdTuples(r).decode() or "ok"
            else:
                out = lib.PQresultErrorField(r, ord("C")).decode()
            lib.PQclear(r)
        return out

    def run(self, sql):
        self.send(sql)
        return self.result()


def statement(op):
    """The SQL of a step."""
    match op.split():
        case ["begin", iso, *ro]:
            return f"BEGIN ISOLATION LEVEL {ISO[iso]}" + (" READ ONLY" if ro else "")
        case ["read", k]:
            return f"SELECT k, v FROM kv WHERE k = {k}"
        case ["scan", lo, hi]:
            return f"SELECT k, v FROM kv WHERE k >= {lo} AND k < {hi} ORDER BY k"
        case ["lock", k, mode]:
            return f"SELECT k, v FROM kv WHERE k = {k} FOR {LOCKS[mode]}"
        case ["update", k, v]:
            return f"UPDATE kv SET v = '{v}' WHERE k = {k}"
        case ["delete", k]:
            return f"DELETE FROM kv WHERE k = {k}"
        case ["insert", k, v]:
            return f"INSERT INTO kv VALUES ({k}, '{v}')"
        case ["move", k, to]:
            return f"UPDATE kv SET k = {to} WHERE k = {k}"
        case ["save"]:
            return "SAVEPOINT s"
        case ["back"]:
            return "ROLLBACK TO s"
        case ["commit" | "rollback" as end]:
            return end.upper()
    raise ValueError(op)


class Recorder:
    def __init__(self, conninfo):
        self.admin = Session(conninfo)
        self.sessions = [Session(conninfo) for _ in range(4)]
        for s in self.sessions:
            s.run("SET deadlock_timeout = '1h'")
            s.run("SET enable_seqscan = off")
        self.admin.run("CREATE TABLE kv (k int PRIMARY KEY, v text) WITH (autovacuum_enabled = off)")

    def blocked(self, s):
        got = self.admin.run(f"SELECT cardinality(pg_blocking_pids({s.pid}))")
        return got != [("0",)]

    def settle(self, s):
        """Waits until the statement of `s` is over or held up; true if it is over."""
        for _ in range(20_000):
            if s.done():
                return True
            if self.blocked(s) and not s.done() and self.blocked(s):
                return False
            time.sleep(0.0005)
        sys.exit("a statement neither ends nor waits")

    @staticmethod
    def shown(got):
        if isinstance(got, list):
            return " ".join(f"{k}={v}" for k, v in got) or "none"
        return got

    def history(self, name, draw):
        """Runs what `draw` gives, a generator of `(session, op)` that is sent each outcome."""
        for left in reversed(range(20)):
            try:
                return self.once(name, draw(), left > 0)
            except Overtaken:
                # Said, so that an order Postgres prefers is not taken for a rare one.
                print(f"txn-oracle: {name}: a later waiter went first, run again")

    def once(self, name, steps, retry):
        self.admin.run("TRUNCATE kv")
        self.admin.run(f"INSERT INTO kv SELECT k, k || '0' FROM generate_series(0, {KEYS - 1}) k")
        out, waiting, overtaken = [f"# {name}"], [], False
        self.key, self.predicates = {}, set()
        answer = None
        try:
            while True:
                try:
                    n, op = steps.send(answer)
                except StopIteration:
                    break
                s = self.sessions[n]
                if op.startswith("begin"):
                    (self.predicates.add if "ser" in op else self.predicates.discard)(s)
                s.send(statement(op))
                over = self.settle(s)
                answer = self.shown(s.result()) if over else "wait"
                out.append(f"{n} {op} -> {answer}")
                if not over:
                    waiting.append(n)
                    s.waiting = True
                    verb, *keys = op.split()
                    self.key[n] = verb, keys[:2] if verb == "move" else keys[:1]
                    here = [self.key[w][0] for w in waiting
                            if set(self.key[w][1]) & set(self.key[n][1])]
                    if len(here) > 1 and {"insert", "move"} & set(here):
                        raise Undecided
                    if self.passed_over(op, n, waiting):
                        raise Undecided
                    if all(x.waiting for x in self.sessions if x in self.open):
                        raise Undecided
                if over:
                    self.twice(n, op.split(), answer)
                # Whom that let go on; one may let another.
                again = True
                while again:
                    again = False
                    for w in list(waiting):
                        if w != n or over:
                            if self.settle(self.sessions[w]):
                                got = self.shown(self.sessions[w].result())
                                if self.overtakes(w, waiting):
                                    overtaken = True
                                out.append(f"{w} . -> {got}")
                                waiting.remove(w)
                                self.sessions[w].waiting = False
                                self.told(w, got)
                                self.twice(w, [self.key[w][0], *self.key[w][1]], got)
                                again = True
                self.cycle(waiting)
        except Undecided:
            for w in waiting:
                self.admin.run(f"SELECT pg_cancel_backend({self.sessions[w].pid})")
            for s in self.sessions:
                s.result() if s.waiting else None
                s.waiting = False
                s.run("ROLLBACK")
            return None
        assert not waiting, out
        if overtaken and retry:
            raise Overtaken
        rows = self.shown(self.admin.run("SELECT k, v FROM kv ORDER BY k"))
        return "\n".join([*out, f"= {rows}", ""])

    def twice(self, n, op, got):
        """Fails on two rows with one key, after an INSERT. Not at SERIALIZABLE, where a read
        counts."""
        if op[0] in ("insert", "move") and got == "1" and self.sessions[n] not in self.predicates:
            if len(self.sessions[n].run(statement(f"read {op[-1 if op[0] == 'move' else 1]}"))) != 1:
                raise Undecided

    def passed_over(self, op, n, waiting):
        """Whether a shared lock waits only behind others that wait. Postgres mostly grants it
        ahead of them, but not after an updater of the row aborted, which pscale does not tell."""
        if op.split()[0] != "lock" or op.split()[2] not in ("share", "keyshare"):
            return False
        got = self.admin.run(f"SELECT unnest(pg_blocking_pids({self.sessions[n].pid}))")
        return {int(p) for (p,) in got} <= {self.sessions[w].pid for w in waiting}

    def overtakes(self, w, waiting):
        """Whether `w` goes on before one that came earlier for the same row."""
        earlier = waiting[:waiting.index(w)]
        return any(set(self.key[e][1]) & set(self.key[w][1]) for e in earlier)

    def cycle(self, waiting):
        """Fails on a circle of waiting sessions."""
        pids = {self.sessions[w].pid: w for w in waiting}
        edges = {}
        for w in waiting:
            got = self.admin.run(f"SELECT unnest(pg_blocking_pids({self.sessions[w].pid}))")
            edges[w] = [pids[int(p)] for (p,) in got if int(p) in pids]
        def reach(a, b, seen):
            return any(c == b or c not in seen and reach(c, b, seen | {c}) for c in edges[a])
        if any(reach(w, w, set()) for w in waiting):
            raise Undecided

    # What a history's steps depend on.
    def told(self, n, outcome):
        self.outcomes[n] = outcome

    def drawn(self, seed):
        """Random steps. A session whose statement failed rolls back; a waiting one waits."""
        rng = random.Random(seed)
        levels = [rng.choice(["rc", "rr"]) for _ in range(4)]
        state = ["idle"] * 4
        self.outcomes = {}
        self.open = []
        left = rng.randrange(15, 45)
        saved = [False] * 4
        value = 0
        def failed(got):
            return len(got) == 5 and got[:2] in ("40", "23", "25")
        while left > 0 or any(s != "idle" for s in state):
            left -= 1
            for n, got in self.outcomes.items():
                state[n] = "failed" if failed(got) else "open"
            self.outcomes = {}
            free = [n for n in range(4) if state[n] != "wait"]
            if left <= 0:
                free = [n for n in free if state[n] != "idle"]
            if not free:
                return  # All idle, and nothing left to begin.
            n = rng.choice(free)
            value += 1
            k = rng.randrange(KEYS) if rng.random() < 0.5 else rng.randrange(2)
            if state[n] == "idle":
                op = f"begin {levels[n]}" + (" ro" if rng.random() < 0.15 else "")
            elif state[n] == "failed":
                op = "back" if saved[n] and rng.random() < 0.8 else "rollback"
            elif left <= 0 or rng.random() < 0.2:
                op = "commit" if rng.random() < 0.85 else "rollback"
            else:
                op = rng.choice([
                    f"read {k}", f"scan {min(k, 5)} {KEYS}", f"scan 0 {k + 1}",
                    f"update {k} {value}", f"update {k} {value}", f"delete {k}",
                    f"insert {k} {value}", f"insert {k} {value}",
                    f"lock {k} {rng.choice(list(LOCKS))}",
                    f"move {k} {(k + rng.randrange(1, KEYS + 2)) % (KEYS + 2)}",
                    "save",
                    "back" if saved[n] else "save",
                ])
            if op.startswith("begin"):
                self.open.append(self.sessions[n])
            if op in ("commit", "rollback"):
                self.open.remove(self.sessions[n])
            got = yield n, op
            if op.startswith("begin"):
                state[n] = "open"
            elif op in ("commit", "rollback"):
                state[n], saved[n] = "idle", False
            elif op in ("save", "back"):
                state[n], saved[n] = "open", True
            elif got == "wait":
                state[n] = "wait"
            elif failed(got):
                state[n] = "failed"


# Hermitage's rows 1 and 2 are keys 1 and 2 here. Its predicates are scans of the whole table.
HERMITAGE = {
    "g0": "0 begin L|1 begin L|0 update 1 11|1 update 1 12|0 update 2 21|0 commit",
    "g1a": "0 begin L|1 begin L|0 update 1 101|1 scan 0 8|0 rollback|1 scan 0 8|1 commit",
    "g1b": "0 begin L|1 begin L|0 update 1 101|1 scan 0 8|0 update 1 11|0 commit|1 scan 0 8|1 commit",
    "g1c": "0 begin L|1 begin L|0 update 1 11|1 update 2 22|0 read 2|1 read 1|0 commit|1 commit",
    "otv": "0 begin L|1 begin L|2 begin L|0 update 1 11|0 update 2 19|1 update 1 12|0 commit|"
           "2 read 1",
    "pmp": "0 begin L|1 begin L|0 scan 3 8|1 insert 9 30|1 commit|0 scan 3 10|0 commit",
    "pmp-write": "0 begin L|1 begin L|0 update 1 20|0 update 2 30|1 scan 0 8|1 delete 2|0 commit",
    "p4": "0 begin L|1 begin L|0 read 1|1 read 1|0 update 1 11|1 update 1 11|0 commit",
    "g-single": "0 begin L|1 begin L|0 read 1|1 read 1|1 read 2|1 update 1 12|1 update 2 18|"
                "1 commit|0 read 2|0 commit",
    "g-single-write": "0 begin L|1 begin L|0 read 1|1 scan 0 8|1 update 1 12|1 update 2 18|"
                      "1 commit|0 delete 2",
    "g2-item": "0 begin L|1 begin L|0 read 1|0 read 2|1 read 1|1 read 2|0 update 1 11|"
               "1 update 2 21|0 commit|1 commit",
    "g2": "0 begin L|1 begin L|0 scan 0 20|1 scan 0 20|0 insert 13 30|1 insert 14 42|0 commit|"
          "1 commit",
}


def hermitage(rec, level):
    """The matrix at one level: each session that is still open at the end commits."""
    for name, script in HERMITAGE.items():
        def steps():
            rec.open, rec.outcomes = [], {}
            state = {}
            def heard():
                for n, got in rec.outcomes.items():
                    state[n] = "failed" if got[:2] in ("40", "23") and len(got) == 5 else "open"
                rec.outcomes = {}
            for line in script.replace("L", level).split("|"):
                n, op = line.split(maxsplit=1)
                n = int(n)
                heard()
                if state.get(n) == "failed":
                    continue
                if op.startswith("begin"):
                    rec.open.append(rec.sessions[n])
                got = yield n, op
                rec.outcomes.setdefault(n, got)
                state[n] = "wait" if got == "wait" else state.get(n, "open")
                heard()
                if got == "wait":
                    state[n] = "wait"
                if op in ("commit", "rollback"):
                    state[n] = "over"
            for n in sorted(state):
                heard()
                if state[n] != "over":
                    yield n, "rollback" if state[n] == "failed" else "commit"
                    state[n] = "over"
        got = rec.history(f"{name} {level}", steps)
        assert got, f"{name} at {level} deadlocked"
        yield got


def main():
    host, port, out = sys.argv[1], sys.argv[2], Path(sys.argv[3])
    rec = Recorder(f"host={host} port={port} user=postgres dbname=postgres "
                   "options=-cclient_min_messages=error")
    out.mkdir(parents=True, exist_ok=True)
    matrix = [h for level in ISO for h in hermitage(rec, level)]
    (out / "hermitage.txt").write_text("\n".join(matrix))
    drawn, left_out = [], 0
    for seed in range(HISTORIES):
        got = rec.history(f"seed {seed}", lambda: rec.drawn(seed))
        drawn.append(got) if got else None
        left_out += got is None
    (out / "random.txt").write_text("\n".join(drawn))
    print(f"txn-oracle: {len(matrix)} of the matrix, {len(drawn)} drawn, {left_out} left out")


if __name__ == "__main__":
    main()
