"""asyncpg and psycopg: types, cursors, COPY and errors as each driver asks for them."""

import asyncio
import sys

import asyncpg
import psycopg

from steps import step

url = sys.argv[1]


def of_asyncpg(name, run):
    async def go():
        c = await asyncpg.connect(url)
        try:
            return await run(c)
        finally:
            await c.close()

    step("asyncpg", name, lambda: asyncio.run(go()))


async def values(c):
    query = "select $1::int[], $2::jsonb, $3::text[], date '2024-02-29', interval '1 day'"
    return [tuple(r) for r in await c.fetch(query, [1, None], '{"a": 1}', ["x", None])]


async def copied(c):
    await c.execute("create table copied (a int, b text)")
    said = await c.copy_records_to_table("copied", records=[(n, None if n % 2 else "x") for n in range(500)])
    async with c.transaction():
        seen = [r[0] async for r in c.cursor("select a from copied order by a", prefetch=50)]
    many = await c.executemany("update copied set b = $2 where a = $1", [(n, str(n)) for n in range(9)])
    return said, len(seen), many, await c.fetchval("select count(b) from copied")


async def composite(c):
    return tuple(await c.fetchval("select t from copied t where a = 3"))


async def enum(c):
    await c.execute("create type mood as enum ('sad', 'ok')")
    return await c.fetchval("select 'ok'::mood")


of_asyncpg("values", values)
of_asyncpg("copy and cursor", copied)
of_asyncpg("a row as a value", composite)
of_asyncpg("enum", enum)


def of_psycopg(name, run):
    def go():
        with psycopg.connect(url) as c, c.cursor() as cur:
            return run(c, cur)

    step("psycopg", name, go)


def bound(_, cur):
    cur.execute("select %s::int + 1, %s, %s::jsonb", (1, ["a", "b"], '{"k": [1]}'))
    return cur.fetchall()


def with_copy(_, cur):
    cur.execute("create table loaded (a int primary key, b text)")
    with cur.copy("copy loaded from stdin") as copy:
        for n in range(1000):
            copy.write_row((n, f"row\t{n}"))
    with cur.copy("copy (select a from loaded order by a limit 3) to stdout") as copy:
        return [r for r in copy.rows()]


def named(c, _):
    with c.cursor(name="far", scrollable=True) as cur:
        cur.execute("select a from loaded order by a")
        cur.scroll(500)
        return cur.fetchmany(2)


def pipelined(c, cur):
    with c.pipeline():
        cur.execute("insert into loaded values (5000, 'x')")
        cur.execute("select count(*) from loaded")
    return cur.fetchone()


def refused(_, cur):
    try:
        cur.execute("insert into loaded values (1, 'again')")
    except psycopg.errors.UniqueViolation as e:
        return e.sqlstate, e.diag.constraint_name, e.diag.table_name, e.diag.message_detail


for name, run in [("values", bound), ("copy", with_copy), ("named cursor", named),
                  ("pipeline", pipelined), ("error", refused)]:
    of_psycopg(name, run)
