#!/usr/bin/env python3
"""Records what Postgres 17's text search makes of texts, for crates/text/tests/oracle.

    export PGORACLE="host=/tmp/pg17 port=5417 user=postgres dbname=postgres"
    python3 scripts/text-oracle.py tokens <count> [seed] > tokens.tsv
    python3 scripts/text-oracle.py stems <words> <algorithms> <count> [seed] > stems.tsv
    python3 scripts/text-oracle.py again <recorded.tsv> > chosen.tsv
    python3 scripts/text-oracle.py lexemes <words> <algorithms> <count> [seed] > lexemes.tsv

`tokens` takes texts apart that are made of what the parser's states tell apart.
`stems` stems words: one for each ending in the tables of the algorithm
(<algorithms> is what scripts/snowball.py reads), and per language <count>
others, some of them broken. `again` stems the words of a file like its output,
whose stems may be missing: chosen.tsv holds words that between them reach each
branch of the algorithms that any of four million reached. `lexemes` puts words together to texts and runs
them through every configuration.

The words are Snowball's (a clone of its snowball-data) where they are under
its own licence. Many of its lists are under others, GPL and CC BY-SA among
them: no word of those may be in this repository, so for these languages words
are made of the letters and endings of the algorithm. With ANY_LICENCE=1 in the
environment all lists are used, for a recording that is compared and thrown
away. A case a line, escaped as COPY does it:

    tokens   text, `kind length` for each token, with commas between them
    stems    language, word, stem
    lexemes  configuration, text, to_tsvector's answer as `lexeme:positions`
             with spaces between them, sorted by the first position
"""

import gzip
import os
import pathlib
import random
import re
import subprocess
import sys

LANGUAGES = """arabic armenian basque catalan danish dutch english finnish french
german greek hindi hungarian indonesian irish italian lithuanian nepali norwegian
portuguese romanian russian serbian spanish swedish tamil turkish yiddish""".split()
PIECES = [*"abzAEex019 .-_/@:;<>&#!?'\"\\=~+%$", *"""é 日 ा \u0301 \t \n www.a.com http:// <script>
</script> <style </style &amp; &#x1F; &# <!-- --> <?xml 1.5 -12 +3.4e-5 10.2.3 foo-bar /usr/lib ../ ~/
a@b.com :80 <br/> <!DOC wow-1a é1- \\x""".split(), *"\t\n\r\v\f\b\x01\x7f"]


def psql(sql):
    command = ["psql", os.environ["PGORACLE"], "-XqAt", "-v", "ON_ERROR_STOP=1"]
    done = subprocess.run(command, input=sql.encode(), capture_output=True)
    if done.returncode:
        sys.exit(done.stderr.decode())
    sys.stdout.buffer.write(done.stdout)


def escaped(text):
    for a, b in (("\\", "\\\\"), ("\t", "\\t"), ("\n", "\\n"), ("\r", "\\r")):
        text = text.replace(a, b)
    return text


def answer(rows, columns, answers):
    """Prints `answers`, SQL over the rows' columns, for each row."""
    lines = "".join(f"{n}\t" + "\t".join(map(escaped, row)) + "\n" for n, row in enumerate(rows))
    psql(f"set client_min_messages = error; create temp table t (n int, "
         + ", ".join(f"{c} text" for c in columns)
         + f");\ncopy t from stdin;\n{lines}\\.\ncopy (select {answers} from t order by n) to stdout;\n")


def tokens(count, seed=1):
    r = random.Random(int(seed))

    def text():
        some = r.sample(PIECES, min(len(PIECES), r.choice([3, 6, 60])))
        return "".join(r.choice(some) for _ in range(r.randint(1, r.choice([3, 6, 12, 30]))))

    texts = sorted({text() for _ in range(int(count))})
    # Addresses in addresses. The crate looks 200 deep, which shows in no answer known.
    texts += [part * n + end for part in ("a1@", "e@1") for n in (199, 200, 201, 401) for end in ("", "x.com")]
    answer([[t] for t in texts], ["text"], """text, (select coalesce(string_agg(tokid || ' ' ||
        octet_length(token), ',' order by o), '') from ts_parse('default', text) with ordinality
        p(tokid, token, o))""")


def endings(algorithms, language):
    """The strings an algorithm looks for, most of them endings."""
    source = (pathlib.Path(algorithms) / f"{language}_stemmer.rs").read_text()
    found = re.findall(r'(?:Among\(|eq_s(?:_b)?\(&)"(.*?)"', source)
    return sorted({re.sub(r"\\u\{(\w+)\}", lambda m: chr(int(m[1], 16)), e) for e in found} - {""})


def vocabulary(r, words, algorithms, language):
    path = pathlib.Path(words) / language / "voc.txt"
    if (path.parent / "COPYING").exists() and "ANY_LICENCE" not in os.environ:
        parts = endings(algorithms, language)
        letters = sorted(set("".join(parts)))
        some = ("".join(r.choices(letters, k=r.randint(1, 6))) + r.choice(parts) for _ in range(5000))
        return sorted(set(some))
    data = path.read_bytes() if path.exists() else gzip.open(f"{path}.gz").read()
    return sorted({w for w in data.decode().split("\n") if w})


def broken(r, words, letters):
    word = r.choice(words)
    at = r.randrange(len(word))
    match r.randrange(5):
        case 0:
            return word[at:]
        case 1:
            return word[:at] + r.choice(letters) + word[at:]
        case 2:
            return word + r.choice(words)[-r.randint(1, 5):]
        case 3:
            return "".join(r.choice(letters) for _ in range(r.randint(1, 11)))
        case _:
            return word[:at] + word[at + 1:] or word


def stems(words, algorithms, count, seed=1):
    r = random.Random(int(seed))
    rows = []
    for language in LANGUAGES:
        known = vocabulary(r, words, algorithms, language)
        letters = sorted(set("".join(known)))
        chosen = {r.choice(known) for _ in range(int(count) // 2)}
        chosen |= {broken(r, known, letters) for _ in range(int(count) // 2)}
        whole = "\n".join(r.sample(known, min(len(known), 50000))) + "\n"
        for ending in endings(algorithms, language):
            found = re.search(rf".*{re.escape(ending)}\n", whole)
            chosen.add(found[0][:-1] if found else r.choice(known) + ending)
        rows += [(language, w) for w in sorted(chosen) if len(w.encode()) <= 1000]
    stem(rows)


def again(path):
    lines = pathlib.Path(path).read_text().splitlines()
    stem([line.split("\t")[:2] for line in lines])


def stem(rows):
    # Without a list of stop words, so that every word is stemmed.
    psql("set client_min_messages = error;" + "".join(
        f"drop text search dictionary if exists bare_{x}; create text search dictionary "
        f"bare_{x} (template = snowball, language = {x});" for x in LANGUAGES))
    answer(rows, ["language", "word"],
           "language, word, (ts_lexize(('bare_' || language)::regdictionary, word))[1]")


def lexemes(words, algorithms, count, seed=1):
    r = random.Random(int(seed))
    lists = {x: vocabulary(r, words, algorithms, x) for x in LANGUAGES}
    stops = pathlib.Path(__file__).resolve().parent.parent / "crates/text/src/stop"
    for x in LANGUAGES:
        if (path := stops / f"{x}.stop").exists():
            # As frequent as they are in a text.
            stop = [w for line in path.read_text().splitlines() for w in line.split()[:1]]
            lists[x] += r.choices(stop, k=len(lists[x]) // 2)
    rows = []
    for language in ["simple", *LANGUAGES]:
        own = lists.get(language, lists["english"])
        for _ in range(int(count)):
            text = ""
            for _ in range(r.randint(1, 25)):
                word = r.choice(own if r.random() < 0.8 else lists[r.choice(LANGUAGES)])
                match r.randrange(12):
                    case 0:
                        word = word.capitalize()
                    case 1:
                        word = word.upper()
                    case 2:
                        word += "-" + r.choice(own)
                    case 3:
                        word = "".join(r.choice(PIECES) for _ in range(5))
                text += word + r.choice([" ", " ", " ", ", ", ". ", "\n"])
            rows.append((language, text))
    # Words as long as a stemmer takes and as a lexeme may be, and one byte more.
    for language, part in (("simple", "aB"), ("english", "ying"), ("turkish", "ların"),
                           ("finnish", "ään")):
        size = len(part.encode())
        for n in (1000, 1001, 2047, 2048):
            word = part * (n // size) + "s" * (n % size)
            rows.append((language, f"one {word} two"))
    answer(rows, ["config", "text"], """config, text, (select coalesce(string_agg(lexeme || ':' ||
        array_to_string(positions, ','), ' ' order by positions[1], lexeme collate "C"), '')
        from unnest(to_tsvector(config::regconfig, text)))""")


if len(sys.argv) < 3 or sys.argv[1] not in ("tokens", "stems", "again", "lexemes"):
    sys.exit(__doc__)
globals()[sys.argv[1]](*sys.argv[2:])
