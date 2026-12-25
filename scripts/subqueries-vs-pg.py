#!/usr/bin/env python3
"""Runs random queries with subqueries, `LATERAL` and recursions on pscale and on Postgres 17, and prints those answered otherwise.

    PSCALE="host=127.0.0.1 port=5499 user=postgres password=secret dbname=postgres" \\
    PGORACLE="host=/tmp/pg17 port=5417 user=postgres dbname=postgres" \\
    python3 scripts/subqueries-vs-pg.py [seed] [seconds]

A seed gives the same tables and queries again. Rows are compared without
their order, errors by their SQLSTATE; a statement that pscale refuses with
`0A000`, or that takes either over four seconds, counts apart. A query draws a
random number only where its count of distinct ones is asked for.
"""

import importlib.util
import os
import pathlib
import random
import sys
import time
from collections import Counter

LIMITED = " limit 1"
OPS = ["=", "=", "=", "<", ">", "<=", ">=", "<>"]


class Queries:
    """Random statements over three tables of small numbers and nulls."""

    def __init__(self, seed):
        self.r = random.Random(seed)
        p = f"sq{seed}_"
        self.tables = {p + "a": ["x", "y", "z"], p + "b": ["x", "y", "w"], p + "c": ["k", "v"]}
        self.a, self.b, self.c = self.tables
        self.names = 0

    def setup(self):
        r = self.r

        def some(m):
            return "null" if r.random() < .12 else str(r.randrange(m))

        def rows(n, f):
            return ",".join("(" + ",".join(f(i)) + ")" for i in range(n))

        yield from (f"drop table if exists {t}" for t in self.tables)
        yield f"create table {self.a}(x int primary key, y int, z int)"
        yield f"create table {self.b}(x int, y int, w int)"
        yield f"create table {self.c}(k int primary key, v int)"
        yield f"create index on {self.b}(x)"
        yield f"create index on {self.a}(y)"
        yield f"insert into {self.a} values " + rows(25, lambda i: (str(i), some(8), some(5)))
        yield f"insert into {self.b} values " + rows(40, lambda _: (some(20), some(8), some(6)))
        yield f"insert into {self.c} values " + rows(12, lambda i: (str(i * 2), some(9)))

    def alias(self):
        self.names += 1
        return f"t{self.names}"

    def column(self, scopes):
        """One of the innermost query's columns, or sometimes of those around it."""
        levels = [s for s in scopes if s]
        if not levels:
            return str(self.r.randrange(8))
        i = len(levels) - 1
        while i > 0 and self.r.random() < .35:
            i -= 1
        return self.r.choice(levels[i])

    def number(self, scopes, depth):
        r, x = self.r, self.r.random()
        deeper = lambda: self.number(scopes, depth - 1)
        if x < .55 or depth <= 0:
            return str(r.randrange(12)) if x > .5 else self.column(scopes)
        if x < .65:
            return f"({deeper()} {r.choice('+-')} {deeper()})"
        if x < .72:
            return f"case when {self.test(scopes, depth - 1)} then {deeper()} else {deeper()} end"
        if x < .76:
            return f"coalesce({deeper()}, {deeper()})"
        if x < .94:
            return f"({self.aggregate(scopes, depth - 1)})"
        return f"({self.select(scopes, depth - 1, 1, ordered=True)}{LIMITED})"

    def aggregate(self, scopes, depth):
        text, columns = self.tables_of(scopes, depth)
        c = self.r.choice(columns)
        call = self.r.choice(["count(*)", f"sum({c})", f"max({c})", f"min({c})", f"count({c})",
                              f"count(distinct {c})"])
        return f"select {call} from {text}{self.where(scopes + [columns], depth)}"

    def test(self, scopes, depth):
        r, x = self.r, self.r.random()
        number = lambda: self.number(scopes, depth - 1)
        rows = lambda n: self.select(scopes, depth - 1, n)
        if depth <= 0 or x < .35:
            return f"{number()} {r.choice(OPS)} {number()}"
        if x < .45:
            both = self.test(scopes, depth - 1), self.test(scopes, depth - 1)
            return f"({r.choice([' and ', ' or ']).join(both)})"
        if x < .52:
            return f"not ({self.test(scopes, depth - 1)})"
        if x < .56:
            return f"{number()} is {r.choice(['', 'not '])}null"
        if x < .72:
            q = rows(1) if r.random() < .5 else self.aggregate(scopes, depth - 1)
            return f"{r.choice(['', 'not '])}exists ({q}{r.choice(['', '', LIMITED, ' offset 1'])})"
        if x < .86:
            return f"{number()} {r.choice(['', 'not '])}in ({rows(1)})"
        if x < .95:
            how = f"{r.choice(['=', '<>', '<', '>='])} {r.choice(['any', 'all'])}"
            return f"{number()} {how} ({rows(1)})"
        how = r.choice(["in", "not in", "= any", "<> any", "<> all", "= all"])
        return f"({number()}, {number()}) {how} ({rows(2)})"

    def where(self, scopes, depth):
        tests = [self.test(scopes, depth) for _ in range(self.r.choice([0, 1, 1, 2]))]
        return " where " + " and ".join(tests) if tests else ""

    def tables_of(self, scopes, depth):
        """What a `FROM` says, and its columns."""
        r, text, columns = self.r, "", []
        for i in range(r.choice([1, 1, 1, 2, 2, 3] if depth > 0 else [1, 1, 2])):
            a, x = self.alias(), r.random()
            if depth > 0 and x < .3:
                lateral, n = i > 0 and r.random() < .75, r.choice([1, 2])
                ordered = r.random() < .3
                q = self.select(scopes + [columns] if lateral else scopes, depth - 1, n, ordered)
                q += f" limit {r.randrange(1, 4)}" if ordered and r.random() < .6 else ""
                new = [f"{a}.c{k}" for k in range(n)]
                item = f"({q}) {a}({', '.join(f'c{k}' for k in range(n))})"
                item = "lateral " + item if lateral else item
            elif depth > 0 and x < .36 and i > 0:
                item, new = f"generate_series(1, {r.choice(columns)} % 4) {a}(g)", [f"{a}.g"]
            else:
                t = r.choice(list(self.tables))
                item, new = f"{t} {a}", [f"{a}.{c}" for c in self.tables[t]]
            if i == 0:
                text = item
            elif r.random() < .2:
                text += f" cross join {item}"
            else:
                on = f"{r.choice(columns)} = {r.choice(new)}"
                if r.random() < .3:
                    on = self.test(scopes + [columns + new], depth - 1)
                text += f" {r.choice(['', 'left '])}join {item} on {on}"
            columns = columns + new
        return text, columns

    def select(self, scopes, depth, n, ordered=False):
        """A query of `n` columns."""
        r, x = self.r, self.r.random()
        text, columns = self.tables_of(scopes, depth)
        inner = scopes + [columns]
        if x < .15 and n <= 2:
            by = r.choice(columns)
            q = f"select {', '.join([by, 'count(*)'][:n])} from {text}{self.where(inner, depth)} group by {by}"
            q += f" having count(*) > {r.randrange(3)}" if r.random() < .3 else ""
        elif x < .22 and depth > 0:
            two = [self.select(scopes, depth - 1, n) for _ in range(2)]
            how = r.choice([" union ", " union all ", " intersect ", " except "])
            q = f"select * from ({how.join(two)}) {self.alias()}"
        elif x < .27 and depth > 0:
            w = self.alias()
            kept = r.choice(["", "materialized "])
            names = ", ".join(f"c{k}" for k in range(n))
            q = (f"with {w}({names}) as {kept}({self.select(scopes, depth - 1, n)}) "
                 f"select {names} from {w} where c0 >= {self.column(scopes)}")
        elif x < .32 and depth > 0 and n == 1:
            q = self.recursion(scopes, depth - 1)
        else:
            what = [self.number(inner, depth) for _ in range(n)]
            distinct = "distinct " if r.random() < .08 else ""
            q = f"select {distinct}{', '.join(what)} from {text}{self.where(inner, depth)}"
        return q + (" order by " + ", ".join(str(k + 1) for k in range(n)) if ordered else "")

    def recursion(self, scopes, depth):
        """Numbers up to a few, whose step asks subqueries."""
        w, r = self.alias(), self.r
        start = self.column(scopes)
        own = scopes + [[f"{w}.n"]]
        step = r.choice([
            f"select {w}.n + 1 from {w} where {w}.n < 6 and {self.test(own, depth)}",
            f"select l.n from (values (1), (2)) s(d), lateral (select {w}.n + s.d as n from {w} "
            f"where {w}.n < 6 offset 0) l",
            f"select l.n from {self.c} o, lateral (select o.k + 1 as n from (select distinct n from {w}) i "
            f"where i.n = o.k offset 0) l where l.n < 9",
        ])
        return (f"with recursive {w}(n) as (select {start} union {step}) "
                f"select n from {w}")

    def draws(self):
        """How many different numbers come of a subquery that draws one each time it runs."""
        within = self.r.choice([
            "(select random() + t.x % 2)",
            "(with c as materialized (select random() + t.x % 2 as r) select r from c)",
            f"(select max(l.r) from {self.c} o, lateral (select random() + o.k as r offset 0) l "
            "where o.k > t.x % 2)",
        ])
        if self.r.random() < .5:
            return f"select count(distinct r), count(*) from (select {within} as r from {self.a} t) q"
        how = self.r.choice([", lateral {} l", " left join lateral {} l on true"])
        q = how.format(f"(select random() as r from {self.c} o where o.k < t.x)")
        return f"select count(distinct r), count(*) from {self.a} t{q}"

    def statement(self):
        self.names = 0
        r, x, depth = self.r, self.r.random(), self.r.choice([1, 2, 2, 3])
        a, b = ([f"{t}.{c}" for c in self.tables[t]] for t in (self.a, self.b))
        if x < .03:
            return self.draws()
        if x < .88:
            return self.select([], depth, r.choice([1, 2, 3]))
        if x < .94:
            return (f"update {self.a} set {r.choice('yz')} = ({self.aggregate([a], depth - 1)}) "
                    f"where {self.test([a], depth)} returning x, y, z, {self.number([a], 1)}")
        if x < .97:
            return f"delete from {self.b} where {self.test([b], depth)} returning x, y, w"
        return (f"insert into {self.b} select * from ({self.select([], depth, 3)}) q "
                f"returning x, y, w, {self.number([b], 1)}")


def main():
    path = pathlib.Path(__file__).with_name("pg-oracle.py")
    spec = importlib.util.spec_from_file_location("pg_oracle", path)
    oracle = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(oracle)
    seed = int(sys.argv[1]) if len(sys.argv) > 1 else 1
    seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 60
    queries = Queries(seed)
    ours, theirs = (oracle.Pq(os.environ[v]) for v in ("PSCALE", "PGORACLE"))
    setup = list(queries.setup())
    for server in (ours, theirs):
        server.must("set client_min_messages = error")
        for sql in setup:
            server.must(sql)
        server.must("set statement_timeout = '4s'")
    theirs.must("analyze")

    def answer(server, sql):
        server.must("begin")
        err, rows = server.run(sql)
        server.must("rollback")
        return err["code"] if err else sorted(rows, key=repr)

    seen, wrong, end = Counter(), 0, time.monotonic() + seconds
    while time.monotonic() < end:
        sql = queries.statement()
        want = answer(theirs, sql)
        got = "57014" if want == "57014" else answer(ours, sql)
        if "57014" in (got, want):
            seen["slow for Postgres" if want == "57014" else "slow for pscale"] += 1
        elif got == "0A000" != want:
            seen["refused"] += 1
        elif got == want:
            seen["the same error" if isinstance(got, str) else "the same rows"] += 1
        else:
            wrong += 1
            if wrong <= 6:
                print(f"{sql}\n  pscale:   {str(got)[:300]}\n  Postgres: {str(want)[:300]}\n", flush=True)
    print(f"seed {seed}: {wrong} answered otherwise; {dict(seen)}")
    for server in (ours, theirs):
        for t in queries.tables:
            server.must(f"drop table {t}")
    sys.exit(wrong > 0)


if __name__ == "__main__":
    main()
