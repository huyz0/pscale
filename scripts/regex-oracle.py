#!/usr/bin/env python3
"""Records what Postgres 17 matches, for crates/regex/tests/oracle.

    PGORACLE="host=/tmp/pg17 port=5417 user=postgres dbname=postgres" \\
        python3 scripts/regex-oracle.py ported <test_regex.sql>...
        python3 scripts/regex-oracle.py random <count> [seed]
        python3 scripts/regex-oracle.py syntax <count> [seed]
        python3 scripts/regex-oracle.py again <recorded.tsv>

`ported` runs the calls in Postgres's own src/test/modules/test_regex/sql,
`random` patterns made from a seed, `syntax` pieces of patterns put together
without regard to what is right, `again` the cases of a file, which may be
without results: chosen.tsv is written by hand. All need its test_regex extension
(`make install` in src/test/modules/test_regex). Written to standard
output, a case a line: flags, pattern, text, and what test_regex returned
with positions for text, or the error, with tabs between them and escapes as
COPY has them.
"""

import os
import random
import re
import subprocess
import sys

PROBE = r"""
create extension if not exists test_regex;
create function pg_temp.probe(p text, t text, f text) returns text language plpgsql as $$
declare found text;
begin
  select string_agg(array_to_string(r, ',', '-'), ';' order by n) into found
    from test_regex(p, t, f || '0') with ordinality as x(r, n) where n > 1;
  return coalesce(found, '');
exception when others then return sqlerrm;
end $$;
"""
# What the crate has no use for: partial matches, places that are no start or
# end, and options Postgres has for itself.
OTHER = set("ct!^$s+")


def psql(sql):
    command = ["psql", os.environ["PGORACLE"], "-XqAt", "-v", "ON_ERROR_STOP=1"]
    done = subprocess.run(command, input=sql, capture_output=True, text=True, encoding="utf-8")
    if done.returncode:
        sys.exit(done.stderr)
    return done.stdout


def record(cases):
    """Prints each case, given as SQL for pattern, text and flags."""
    copy = "copy (select f, p, t, pg_temp.probe(p, t, f) from (values {}) v(n, p, t, f) order by n) to stdout;"
    for at in range(0, len(cases), 500):
        rows = ",".join(f"({at + i},{c})" for i, c in enumerate(cases[at : at + 500]))
        sys.stdout.write(psql(PROBE + "set statement_timeout = '60s';" + copy.format(rows)))


def ported(paths):
    cases = []
    literal = r"(E?'(?:[^']|'')*'|\$\$.*?\$\$|repeat\('[^']*', \d+\))"
    call = re.compile(rf"select \* from test_regex\({literal},\s*{literal},\s*{literal}\);", re.S)
    for path in paths:
        text = open(path, encoding="utf-8").read()
        text = "\n".join(line for line in text.split("\n") if not line.startswith("--"))
        found = call.findall(text)
        # Another collation than C, which is the only one there is.
        text = re.sub(r"select [^;]* COLLATE [^;]*;", "", text)
        if len(found) != text.count("from test_regex("):
            sys.exit(f"{path}: {len(found)} calls read of {text.count('from test_regex(')}")
        cases += [f"{p},{t},{f}" for p, t, f in found if not OTHER & set(f.strip("'"))]
    record(cases)


class Maker:
    """Makes patterns over few characters, so that they often match."""

    TEXTS = ["ab", "aaabbc", "aB b", "abcé€\n x1"]
    FEW = list("aaabbbc") + [".", ".", "\\w", "[ab]", "[^a]"]
    ONES = FEW + ["é", "\\s", "\\d", "\\W", "[a-c]", "[[:alpha:]b]", "[^\\s]", "€", "\\n", "x"]
    PLACES = ["^", "$", "\\m", "\\M", "\\y", "\\Y", "\\A", "\\Z", "[[:<:]]", "[[:>:]]"]
    TIMES = ["*", "+", "?", "*", "+", "?", "{2}", "{1,2}", "{0,2}", "{2,}", "{0}", "{1}", "{1,3}"]

    def __init__(self, seed):
        self.r = random.Random(seed)

    def atom(self, depth):
        r = self.r.random()
        if depth == 0 or r < 0.5:
            return self.r.choice(self.ones)
        if r < 0.78:
            self.groups += 1
            return f"({self.pattern(depth - 1)})"
        if r < 0.88:
            return f"(?:{self.pattern(depth - 1)})"
        if r < 0.95 and self.groups and self.refs:
            return f"\\{self.r.randint(1, min(self.groups, 9))}"
        if self.arounds:
            groups, self.groups, refs, self.refs = self.groups, 0, self.refs, False
            inner = self.pattern(depth - 1)
            self.groups, self.refs = groups, refs
            return f"({self.r.choice(['?=', '?!', '?<=', '?<!'])}{inner})"
        return self.r.choice(self.ones)

    def branch(self, depth):
        out = ""
        for _ in range(self.r.choice([1, 1, 2, 2, 3])):
            if self.r.random() < 0.07:
                out += self.r.choice(self.PLACES)
            atom = self.atom(depth)
            out += atom
            if self.r.random() < 0.4 and not atom.startswith(("(?=", "(?!", "(?<")):
                out += self.r.choice(self.TIMES) + ("?" if self.r.random() < 0.3 else "")
        return out

    def pattern(self, depth):
        branches = self.r.choice([1, 1, 1, 2, 3])
        made = [self.branch(depth) for _ in range(branches)]
        return "|".join(made) + ("|" if self.r.random() < 0.03 else "")

    def case(self):
        self.groups = 0
        self.refs = self.r.random() < 0.4
        self.arounds = self.r.random() < 0.3
        self.ones = self.FEW if self.r.random() < 0.7 else self.ONES
        pattern = self.pattern(self.r.choice([1, 2, 2, 3]))
        text = "".join(self.r.choices(self.r.choice(self.TEXTS), k=self.r.randint(0, 16)))
        flags = "".join(f for f in "ginpwo" if self.r.random() < (0.6 if f == "g" else 0.12))
        return self.sql(pattern, text, flags)


    PIECES = (
        "a a b ab ( ( ) ) (?: (?= (?<! [ [ [^ ] ] - a-b b-a \\] [. .] [= =] [: :] alpha space nope hyphen NUL { } {1 {1,2} {2,1} "
        "{,2} {256} {1,} , ^ $ . * + ? *? +? ?? | || \\ \\\\ \\( \\) \\{ \\} \\{1\\} \\( \\) \\1 \\2 \\10 \\0 \\01 \\x \\x61 "
        "\\u0061 \\u61 \\U00000061 \\cA \\a \\b \\B \\e \\f \\n \\r \\t \\v \\d \\D \\s \\S \\w \\W \\A \\Z \\m \\M \\y \\Y \\< \\> "
        "\\q \\z \\é é [[:<:]] [[:>:]] [[:alpha:]] [[:word:]] [^[:space:]b] [[.a.]] [[=a=]] [[.hyphen.]-b] [a\\d] [\\w-a] [a-\\d] # (?#x) (?# "
        "(?i) (?x) (?q) (?b) (?e) (?n) (?p) (?w) (?s) (?ix) (?j) ***= ***: ***? *** ***:(?i)"
    ).split(" ") + [" ", "\n", "# a\n"]

    def syntax(self):
        pieces = self.r.choices(self.PIECES, k=self.r.choice([1, 2, 2, 3, 3, 4, 5, 6]))
        if self.r.random() < 0.1:
            pieces.insert(0, self.r.choice(self.PIECES[-20:]))
        text = "".join(self.r.choices(["a", "b", "ab", "A", "é", "1", " ", "\n", "\\", "-", "]", ")", "{"], k=5))
        flags = "".join(f for f in "gbeqinpwxo" if self.r.random() < 0.12)
        return self.sql("".join(pieces), text, flags)

    def sql(self, *of):
        return ",".join("E'" + s.replace("\\", "\\\\").replace("\n", "\\n") + "'" for s in of)


def again(path):
    """The cases of a file, whose escapes are those of a literal."""
    cases = [line.rstrip("\n").split("\t")[:3] for line in open(path, encoding="utf-8", newline="\n")]
    record([",".join("E'" + s.replace("'", "''") + "'" for s in (p, t, f)) for f, p, t in cases])


def main():
    match sys.argv[1:]:
        case ["ported", *paths] if paths:
            ported(paths)
        case ["random" | "syntax" as what, count, *seed]:
            maker = Maker(int(seed[0]) if seed else 17)
            case = maker.case if what == "random" else maker.syntax
            record([case() for _ in range(int(count))])
        case ["again", path]:
            again(path)
        case _:
            sys.exit(__doc__)


if __name__ == "__main__":
    main()
