#!/usr/bin/env python3
"""Records what Postgres 17 makes of values of tsvector and tsquery, for crates/text/tests/oracle/values.tsv.

    export PGORACLE="host=/tmp/pg17 port=5417 user=postgres dbname=postgres"
    python3 scripts/text-values.py <count> [seed [names]] > values.tsv

For each expression in OPERATIONS, or those of these names, <count> random cases, some of them broken,
and with the seeds 1 and 2 some at the limits. A line a case, escaped as COPY
does it: the expression's name, three arguments, and the answer as text, or
`ERROR`, the SQLSTATE and the message.
"""

import os
import pathlib
import random
import subprocess
import sys

# Postgres writes and reads this on its machine.
FILE = f"/tmp/text-values-{os.getpid()}"
ARRAY = "string_to_array(%s, ' ', 'NULL')"
WORDS = ARRAY % "$2"
OPERATIONS = {
    "vector": ("v", "$1::tsvector::text"),
    "vector_send": ("v", "encode(tsvectorsend($1::tsvector), 'hex')"),
    "vector_cmp": ("vV", "sign(tsvector_cmp($1::tsvector, $2::tsvector))::text"),
    "strip": ("v", "strip($1::tsvector)::text"),
    "setweight": ("vw", 'setweight($1::tsvector, $2::"char")::text'),
    "setweight_of": ("vlw", f'setweight($1::tsvector, $3::"char", {WORDS})::text'),
    "ts_delete": ("vl", f"ts_delete($1::tsvector, {WORDS})::text"),
    "ts_filter": ("vW", f'ts_filter($1::tsvector, {WORDS}::"char"[])::text'),
    "concat": ("vV", "($1::tsvector || $2::tsvector)::text"),
    "array_to_tsvector": ("l", f"array_to_tsvector({ARRAY % '$1'})::text"),
    "query": ("q", "$1::tsquery::text"),
    "query_send": ("q", "encode(tsquerysend($1::tsquery), 'hex')"),
    "query_cmp": ("qQ", "sign(tsquery_cmp($1::tsquery, $2::tsquery))::text"),
    "and": ("qQ", "($1::tsquery && $2::tsquery)::text"),
    "or": ("qQ", "($1::tsquery || $2::tsquery)::text"),
    "not": ("q", "(!! $1::tsquery)::text"),
    "phrase": ("qQn", "tsquery_phrase($1::tsquery, $2::tsquery, $3::int)::text"),
    "querytree": ("q", "querytree($1::tsquery)"),
    "contains": ("qQ", "($1::tsquery @> $2::tsquery)::text"),
    "match": ("vq", "($1::tsvector @@ $2::tsquery)::text"),
    "ts_rank": ("vqr", "encode(float4send(ts_rank($1::tsvector, $2::tsquery, $3::int)), 'hex')"),
    "ts_rank_cd": ("vqr", "encode(float4send(ts_rank_cd($1::tsvector, $2::tsquery, $3::int)), 'hex')"),
    "ts_rank_of": ("vqf", "encode(float4send(ts_rank($3::float4[], $1::tsvector, $2::tsquery)), 'hex')"),
    "ts_rank_cd_of": ("vqf", "encode(float4send(ts_rank_cd($3::float4[], $1::tsvector, $2::tsquery)), 'hex')"),
    "vector_receive": ("m", "pg_temp.receive('tsvector', $1)"),
    "vector_asked": ("mq", "pg_temp.received($1, $2::tsquery)"),
    "query_receive": ("M", "pg_temp.receive('tsquery', $1)"),
    "to_tsvector": ("tc", "to_tsvector($2::regconfig, $1)::text"),
    "to_tsquery": ("Tc", "to_tsquery($2::regconfig, $1)::text"),
    "plainto": ("tc", "plainto_tsquery($2::regconfig, $1)::text"),
    "phraseto": ("tc", "phraseto_tsquery($2::regconfig, $1)::text"),
    "websearch": ("sc", "websearch_to_tsquery($2::regconfig, $1)::text"),
    "ts_rewrite": ("RRR", "ts_rewrite($1::tsquery, $2::tsquery, $3::tsquery)::text"),
    "ts_headline": ("HHH", "ts_headline('english', $1, $2::tsquery, $3)"),
}
# Some have their first eight bytes in common.
LEXEMES = "a b c d ab abc b1 é éa z A the abcdefg abcdefgh abcdefghi abcdefghj abcdefghij".split()
QUOTED = ["'x y'", "'it''s'", "'a\\\\b'", "'!&'", "a\\ b", "' '", "'a:1'"]
TEXT = """The cat cats running ran quickly a of to and foo-bar x@y.com 1.5 -3 or OR orä not is
well-known état www.a.com/x?y the the . , ; http://""".split()


def word(r):
    return r.choice(LEXEMES) if r.random() < 0.9 else r.choice(QUOTED)


def place(r, top):
    return f"{r.randint(1 - (r.random() < 0.02), top)}{r.choice(['', '', 'A', 'b', 'C', 'd', '*'])}"


def places(r):
    top = r.choice([5, 12, 40, 16385, 70000])
    return ":" + ",".join(place(r, top) for _ in range(r.choice([1, 1, 2, 3, 6])))


def vector(r):
    bare = r.choice([0, 0, 0, 0.3, 1])
    words = (word(r) + ("" if r.random() < bare else places(r)) for _ in range(r.choice([0, 1, 2, 4, 9])))
    return broken(r, r.choice([" ", " ", "  ", "\n"]).join(words))


def query(r, depth=None):
    if depth is None:
        return broken(r, query(r, r.choice([0, 1, 2, 3, 4])) if r.random() < 0.98 else "")
    if depth == 0 or r.random() < 0.15:
        flags = "".join(r.sample(["a", "B", "c", "D", "*"], r.choice([1, 1, 2])))
        return word(r) + (":" + flags if r.random() < 0.25 else "")
    if r.random() < 0.2:
        return "!" + query(r, depth - 1)
    by = r.choice(["&", "&", "|", "|", "<->", "<->", "<2>", "<0>", "<3>", "<16384>" if r.random() < 0.1 else "&"])
    space = r.choice(["", " "])
    both = f"{query(r, depth - 1)}{space}{by}{space}{query(r, depth - 1)}"
    return f"({both})" if r.random() < 0.5 else both


def similar(r, text):
    """The same with a few other words or operators."""
    changes = [("a", "b"), ("b", "ab"), ("c", "d"), ("&", "|"), ("|", "&"), ("<->", "<2>"), ("<2>", "<->"), ("!", "")]
    for old, new in r.sample(changes, r.choice([0, 1, 1, 2])):
        text = text.replace(old, new, r.choice([1, -1]))
    return text


def broken(r, text):
    while r.random() < 0.08:
        at = r.randint(0, len(text))
        part = r.choice(["!", "&", "|", "(", ")", "<", ">", "-", ":", ",", "'", '"', "\\", " ", "1", "0", "*", "<->",
                         "<16385>", "<99999999999999999999>", "\x01", "\t"])
        text = text[:at] + part + text[at + (r.random() < 0.3):]
    return text


def prose(r, by=" "):
    return by.join(r.choice(TEXT) for _ in range(r.choice([0, 1, 2, 3, 5, 9])))


def web(r):
    text = prose(r)
    for _ in range(r.choice([0, 1, 2, 3])):
        at = r.randint(0, len(text))
        text = text[:at] + r.choice(['"', '"', "-", " -", " or ", " OR ", "|", "(", ":", "'", "\\", "&", "!"]) + text[at:]
    return text


def asked(r):
    text = query(r)
    for lexeme in ("a", "b", "c", "d"):
        if r.random() < 0.5:
            text = text.replace(lexeme, r.choice(["the", "cats", "'foo-bar the x'", "'a'", "of", "running", lexeme]))
    return text


def message(r, parts):
    """A binary value in hexadecimal, some broken."""
    count = len(parts) + (r.choice([-1, 1]) if r.random() < 0.05 else 0)
    data = bytearray(max(count, 0).to_bytes(4) + b"".join(parts))
    while data and r.random() < 0.3:
        at = r.randrange(len(data))
        match r.randrange(4):
            case 0:
                data[at] = r.choice([0, 1, 2, 3, 4, 5, 0x80, 0xc3, 0xff])
            case 1:
                data[at:at + 1] = b""
            case 2:
                data.insert(at, r.choice([0, 1, 2, 0xe2]))
            case _:
                del data[max(at, 1):]
    return data.hex()


def vector_message(r):
    def part():
        # A place 0 is taken, though no text has one.
        some = sorted(r.sample(range(r.random() > 0.1, r.choice([9, 16384])), r.choice([0, 1, 2, 5])))
        if r.random() < 0.05:
            some.reverse()
        places = b"".join((at | r.randrange(4) << 14).to_bytes(2) for at in some)
        return r.choice(LEXEMES).encode() + b"\0" + len(some).to_bytes(2) + places
    return message(r, [part() for _ in range(r.choice([0, 1, 2, 5, 7, 12, 50]))])


def query_message(r):
    def parts(depth):
        if depth == 0 or r.random() < 0.2:
            weights = r.choice([0, 0, 1, 8, 15, 16 if r.random() < 0.1 else 3])
            return [bytes([1, weights, r.choice([0, 0, 1, 2])]) + r.choice(LEXEMES).encode() + b"\0"]
        by = r.choice([1, 2, 3, 4])
        apart = r.choice([0, 1, 2, 16384, 16385 if r.random() < 0.1 else 3]).to_bytes(2) if by == 4 else b""
        return [bytes([2, by]) + apart] + parts(depth - 1) + (parts(depth - 1) if by > 1 else [])
    return message(r, parts(r.choice([0, 1, 2, 3])) if r.random() < 0.95 else [])


def rewritten(r):
    """A query, a part of it as it may be written too, and what is to be there."""
    def tree(depth):
        if depth == 0 or r.random() < 0.2:
            return r.choice("aabbcd") + r.choice([""] * 8 + [":*", ":A", ":b"])
        by = r.choice("&&&|||<<!")
        if by == "!":
            return [by, tree(depth - 1)]
        if by == "<":
            return [r.choice(["<->", "<2>"]), tree(depth - 1), tree(depth - 1)]
        return [by] + [tree(depth - 1) for _ in range(r.choice([2, 2, 3, 3, 4, 5, 8]))]

    def written(t):
        if isinstance(t, str):
            return t
        if t[0] == "!":
            return f"!({written(t[1])})"
        sides = [written(side) for side in t[1:]]
        while len(sides) > 1:
            at = r.randrange(len(sides) - 1) if t[0] in "&|" else 0
            sides[at:at + 2] = [f"({sides[at]} {t[0]} {sides[at + 1]})"]
        return sides[0]

    def shuffled(t):
        if isinstance(t, str) or t[0] not in "&|":
            return t if isinstance(t, str) else [t[0], *map(shuffled, t[1:])]
        sides = [shuffled(side) for side in t[1:]]
        some = r.sample(sides, r.choice([len(sides), r.randint(2, len(sides))]))
        return [t[0], *some]

    def part(t):
        while not isinstance(t, str) and r.random() < 0.6:
            t = r.choice(t[1:])
        return shuffled(t)

    all = tree(r.choice([0, 1, 2, 3]))
    old = part(all) if r.random() < 0.9 else tree(r.choice([0, 1]))
    new = r.choice(["", "z", written(tree(1)), written(tree(2)), written(old)])
    return [written(all), written(old) if r.random() < 0.98 else "", new]


def headline(r):
    """A text, a query that finds some of it, and how it is to look."""
    words = r.sample(["the", "of", "cat", "cats", "running", "run", "dog", "fish", "bird", "stone", "river", "to", "a", "it",
                      "x@y.com", "1.5", "42", "-3", "foo-bar", "well-known", "www.a.com/x?y", "http://b.org/z", "<b>", "<br/>",
                      "&amp;", "état", "10.2.3", "3e5"], r.choice([3, 6, 12, 28]))
    text = "".join(r.choice(words) + r.choice([" "] * 8 + [", ", ". ", "\n", "-", ""])
                   for _ in range(r.choice([0, 1, 3, 10, 40, 40, 100, 250])))

    def asked(depth):
        if depth == 0 or r.random() < 0.2:
            some = {"cats": "cat", "running": "run", "the": "cat", "of": "c:*", "to": "'r':*", "foo-bar": "bar", "well-known": "known",
                    "http://b.org/z": "b.org", "état": "'é':*", "<b>": "b", "-3": "dog:*", "stone": "stone:A"}
            word = r.choice(words) if r.random() < 0.8 else r.choice(["cat", "fish", "42", "1.5"])
            return "'" + word + "'" if word not in some else some[word]
        if r.random() < 0.1:
            return "!" + asked(depth - 1)
        return f"({asked(depth - 1)} {r.choice(['&', '&', '|', '|', '<->', '<2>', '<3>'])} {asked(depth - 1)})"

    options = [r.choice([
        f"MaxWords={r.choice([1, 2, 3, 5, 8, 20, 100, 0, -1])}", f"MinWords={r.choice([1, 2, 3, 5, 14, 40, 0])}",
        f"ShortWord={r.choice([0, 1, 3, 5, 20, -1])}", f"MaxFragments={r.choice([0, 1, 2, 3, 10, -1])}",
        f"MaxFragments={r.choice([1, 2, 5])}", f"MaxWords={r.choice([4, 7, 9])}, MinWords={r.choice([1, 2, 3])}",
        "HighlightAll=" + r.choice(["true", "on", "off", "TRUE", "1", "yes", "01", "tru"]), "StartSel=<, StopSel=>",
        "StartSel='<<', StopSel=\"it's\"", "startsel = 007 , stopsel=+5", "FragmentDelimiter='##'", 'fragmentdelimiter=" | "'])
        for _ in range(r.choice([0, 1, 1, 2, 3]))]
    options = r.choice([", ", ",", " "]).join(options)
    if r.random() < 0.1:
        at = r.randint(0, len(options))
        options = options[:at] + r.choice(list("'\",= \\Ex\n0") + ["''", '""', "\\\\", "= E'a'", "x=1", "MaxWords=9999999999",
                                                            "MaxWords=0x10", "MaxWords=1_0", '"MaxWords"=30']) + options[at:]
    return [text, asked(r.choice([0, 0, 1, 1, 2, 3])) if r.random() < 0.98 else "", options]


# Those whose arguments depend on each other.
TOGETHER = {"R": rewritten, "H": headline}
KINDS = {
    "m": vector_message, "M": query_message,
    "v": vector, "V": vector, "q": query, "Q": query, "t": prose, "T": asked, "s": web,
    "w": lambda r: r.choice("ABCDabcdDCBA" + ("e%é " if r.random() < 0.2 else "A")),
    "W": lambda r: " ".join(r.choice(["A", "B", "c", "D"] + ["x", "NULL"] * (r.random() < 0.05)) for _ in range(r.choice([0, 1, 2]))),
    "l": lambda r: " ".join(r.choice([*LEXEMES, *(["NULL", ""] if r.random() < 0.1 else [])]) for _ in range(r.randint(0, 5))),
    "n": lambda r: str(r.choice([0, 1, 2, 5, 16384, 16385, -1])),
    "r": lambda r: str(r.choice([0, 0, 1, 2, 4, 8, 16, 32, 63, r.randint(0, 127), -1])),
    "f": lambda r: "{" + ",".join(r.choice(["0.1", "0.5", "1", "-1", "0", "0.33"] + ["1.5", "NaN"] * (r.random() < 0.05)) for _ in range(4)) + "}",
    "c": lambda r: r.choice(["english", "simple", "french"]),
}


def special():
    """Cases at the limits."""
    long = "x" * 2047
    # Which of equal words and places comes first shows how Postgres sorts.
    r = random.Random(7)
    for size in (6, 7, 8, 40, 41, 100, 600):
        for some in (3, 20, 700):
            text = " ".join(f"w{r.randint(1, some)}:{r.randint(16000, 17000)}{r.choice('ABCD')}" for _ in range(size))
            yield "vector", text, "", ""
            yield "vector", "a:" + ",".join(f"{r.randint(16000, 17000)}{r.choice('ABCD')}" for _ in range(size)), "", ""
            asks = " | ".join(f"w{r.randint(1, some)}{r.choice(['', ':*'])}" for _ in range(size))
            yield "ts_rank", text, asks, "0"
    many = " ".join(f"w{n}:1" for n in range(300))
    yield from (("vector", v, "", "") for v in [
        long, long + "y", "a:" + ",".join(map(str, range(1, 400))), "a:" + ",".join(map(str, range(400, 0, -1))),
        "a:16383,16384,16383A", "a:4294967297", "a:4294967296", "a:2147483648", "a:2147483649", "a:9999999999999999999999"])
    yield from (("concat", a, b, "") for a in ["a:16380", "a:" + ",".join(map(str, range(1, 256)))]
                for b in ["a:1,2,3,4,5", "a:1A,16383", "b:3,4", "b a"])
    yield from (("query", q, "", "") for q in [
        long, long + "y", "!" * 32 + "a", "!" * 33 + "a", "(" * 50 + "a" + ")" * 50, "&".join("abcdefgh" * 40),
        "|".join("a&b" for _ in range(200)), "a<->(b<->(c<->(d<->e)))", ")", "(", "()", "(a", "a)", "a <->", "a<1>", "a <-> "])
    yield from (("match", many, q, "") for q in ["w1 & w299", "w1:*", "w5 <0> w7", "w:* <-> w:*", "!w1 <-> w2"])
    long = "78" * 2047
    one = "0000000178"
    yield from (("vector_receive", m, "", "") for m in [
        "00100000", "ffffffff", "00000001" + long + "000000", "00000001" + long + "78000000",
        one + "000100" + "0001" * 256, one + "000101" + "0001" * 257, one + "000100" + "".join(f"{n:04x}" for n in range(1, 257)),
        "0000000261000000" + "61000000"])
    yield from (("query_receive", m, "", "") for m in [
        "05555556", "ffffffff", "00000001010000" + long + "00", "00000001010000" + long + "7800", "000000010201", "0000000201000061000100006200", "00000002020201000061" + "00"])
    for op in ("to_tsvector", "plainto", "phraseto"):
        yield (op, "cat " * 300 + "dog", "english", "")
        yield (op, " ".join(f"w{n}" for n in range(40)), "simple", "")
        yield (op, long + "yz the " + long, "simple", "")


def large():
    """More of these, too large for the repository."""
    long = "78" * 2047
    yield "vector_receive", "00000201" + (long + "000000") * 513, "", ""
    yield "vector_receive", "00000200" + (long + "000000") * 512, "", ""
    yield "query_receive", "00000403" + "0202" * 513 + ("010000" + long + "00") * 514, "", ""
    yield "vector", " ".join(f"{n:05}" + "x" * 2042 for n in range(513)), "", ""
    yield "vector", ("x" * 2047 + " ") * 514, "", ""
    yield "query", " & ".join(["x" * 2047] * 514), "", ""
    yield "to_tsvector", " ".join(f"w{n}" for n in range(200000)), "simple", ""
    yield "plainto", " ".join(f"w{n}" for n in range(17000)), "simple", ""
    yield "phraseto", " ".join(f"w{n}" for n in range(17000)), "simple", ""
    many = " ".join(f"w{n % 7000}" for n in range(20000))
    for q in ("w1 & w6999", "w5999 <-> w6000", "w16 <-> w6000", "(w1 & w2) | (w3 & w4) | (w5 <2> w7)", "w:*", "w1 & !w2"):
        yield "ts_headline", many, q, ""
        yield "ts_headline", many, q, "MaxFragments=20, MaxWords=9, MinWords=2"
    yield "ts_headline", many, "w1", "HighlightAll=1"
    yield "ts_headline", "x" * 2048 + " " * 2100 + "a cat" + "y" * 2047, "cat", ""
    yield "ts_headline", "a cat", "cat", "StartSel=" + "x" * 32767
    yield "ts_headline", "a cat", "cat", "StopSel=" + "x" * 32768
    most = " | ".join(f"(a <-> b{n})" for n in range(500))
    # As large as may be, and a byte more: crates/text/tests/edges.rs has these too.
    full = [f"{n:05}" + "x" * 2041 for n in range(512)]
    for last in ("x" * 1023, "x" * 1024):
        for more in ([], ["y"], ["y", "z"]):
            words = [*full, last, *more]
            yield "vector", " ".join(words), "", ""
            yield "vector_receive", (len(words).to_bytes(4) + b"".join(w.encode() + bytes(3) for w in words)).hex(), "", ""
    for last in ("x" * 510, "x" * 511):
        words = [*full, last, "y"]
        yield "query", " & ".join(words), "", ""
        parts = b"".join(b"\1\0\0" + w.encode() + b"\0" for w in words)
        if len(last) > 510:
            # The other one does not fit in the table that these are read into.
            yield "query_receive", ((2 * len(words) - 1).to_bytes(4) + b"\2\2" * (len(words) - 1) + parts).hex(), "", ""
    for count in (0xfffff, 0x100000):
        yield "vector_receive", count.to_bytes(4).hex(), "", ""
    yield "query_receive", (0x3fffffff // 12 + 1).to_bytes(4).hex(), "", ""
    for n in (2046, 2047):
        yield "array_to_tsvector", "x" * n, "", ""
        yield "vector_receive", "00000001" + "78" * n + "000000", "", ""
        yield "query_receive", "00000001010000" + "78" * n + "00", "", ""
    for n in (255, 256, 257):
        yield "vector_receive", "000000016100" + n.to_bytes(2).hex() + "".join((at + 1).to_bytes(2).hex() for at in range(n)), "", ""
    yield "ts_rewrite", most, "a", " & ".join("x" * 2047 for _ in range(2))
    yield "ts_rewrite", most, "b7", "a & b"
    yield "ts_rewrite", most, "a", "z:*A"


def escaped(text):
    for a, b in (("\\", "\\\\"), ("\t", "\\t"), ("\n", "\\n"), ("\r", "\\r")):
        text = text.replace(a, b)
    return text


def main(count, seed=1, *only):
    r = random.Random(int(seed))
    rows = [] if only else [*special()] if int(seed) == 1 else [*large()] if int(seed) == 2 else []
    for name in only or OPERATIONS:
        kinds = OPERATIONS[name][0]
        cases = set()
        for _ in range(int(count) * (4 if name in ("match", "query_cmp") else 1)):
            together = TOGETHER.get(kinds[0])
            case = together(r) if together else [KINDS[k](r) for k in kinds] + [""] * (3 - len(kinds))
            if kinds in ("vV", "qQ") and r.random() < 0.5:
                case[1] = similar(r, case[0])
            cases.add(tuple(case))
        rows += [(name, *case) for case in sorted(cases)]
    lines = "".join(f"{n}\t" + "\t".join(map(escaped, row)) + "\n" for n, row in enumerate(rows))
    names = ", ".join("('" + name + "', $e$" + sql + "$e$)" for name, (_, sql) in OPERATIONS.items())
    script = f"""set client_min_messages = error;
set max_stack_depth = '7MB';
create temp table t (n int, op text, a text, b text, c text);
create temp table o (op text primary key, expression text);
insert into o values {names};
copy t from stdin;
{lines}\\.
create function pg_temp.answer(e text, a text, b text, c text) returns text language plpgsql as $f$
declare answer text;
begin
  execute 'select ' || e into answer using a, b, c;
  return answer;
exception when others then return 'ERROR ' || sqlstate || ' ' || sqlerrm;
end $f$;
create function pg_temp.receive(type text, message text) returns text language plpgsql as $f$
declare answer text;
begin
  -- A bytea is its bytes, so a file of these is read as another type.
  execute format('copy (select decode(%L, ''hex'')) to %L (format binary)', message, '{FILE}');
  create temp table if not exists vectors (tsvector tsvector);
  create temp table if not exists queries (tsquery tsquery);
  if type = 'tsvector' then
    truncate vectors;
    copy vectors from '{FILE}' (format binary);
    select tsvector::text into answer from vectors;
  else
    truncate queries;
    copy queries from '{FILE}' (format binary);
    select tsquery::text into answer from queries;
  end if;
  return answer;
end $f$;
create function pg_temp.received(message text, q tsquery) returns text language plpgsql as $f$
declare answer text;
begin
  perform pg_temp.receive('tsvector', message);
  select concat_ws(' ', (tsvector @@ q)::text, encode(float4send(ts_rank(tsvector, q)), 'hex'),
                   encode(float4send(ts_rank_cd(tsvector, q)), 'hex')) into answer from vectors;
  return answer;
end $f$;
copy (select op, a, b, c, pg_temp.answer(expression, a, b, c) from t join o using (op) order by n) to stdout;
"""
    command = ["psql", os.environ["PGORACLE"], "-XqAt", "-v", "ON_ERROR_STOP=1"]
    done = subprocess.run(command, input=script.encode(), capture_output=True)
    if done.returncode:
        sys.exit(done.stderr.decode())
    sys.stdout.buffer.write(done.stdout)
    pathlib.Path(FILE).unlink(missing_ok=True)


if len(sys.argv) < 2 or not sys.argv[1].isdigit():
    sys.exit(__doc__)
main(*sys.argv[1:])
