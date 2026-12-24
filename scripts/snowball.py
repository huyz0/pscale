#!/usr/bin/env python3
"""Write crates/text/src/stem/lang/ from the Rust output of Snowball's compiler.

    git clone https://github.com/snowballstem/snowball /tmp/snowball
    git -C /tmp/snowball checkout v2.2.0        # what Postgres 17 has
    make -C /tmp/snowball dist_libstemmer_c && make -C /tmp/snowball check_rust
    python3 scripts/snowball.py /tmp/snowball/rust/src/snowball/algorithms

The compiler writes each algorithm for its own runtime, which copies the word
at each change, in a shape that is several times longer than it has to be.
This keeps the algorithm, statement by statement, over the runtime in
stem/env.rs:

- a loop that runs once becomes a labelled block;
- a change of the word cannot fail, so the test of it goes;
- a chain of comparisons with one number becomes a match;
- names follow Rust's rules, and tables are printed many entries to a line.

Not run by any check: it needs the compiler. The tests compare the result
with words recorded from Postgres.
"""
import pathlib
import re
import shutil
import subprocess
import sys
import unicodedata

LANGUAGES = """arabic armenian basque catalan danish dutch english finnish french
german greek hindi hungarian indonesian irish italian lithuanian nepali norwegian
portuguese romanian russian serbian spanish swedish tamil turkish yiddish""".split()
# A file has at most 500 lines; this leaves room for its head.
LINES = 460
OUT = pathlib.Path(__file__).resolve().parent.parent / "crates/text/src/stem/lang"


def parse(lines, at=0):
    """The statements from `at` to the brace that closes them: a string, or
    [header, body, header, body, ...] for a block and its `else` blocks."""
    out = []
    while at < len(lines):
        line = lines[at].strip()
        at += 1
        if not line:
            continue
        if line.startswith("}"):
            return out, at, line
        if not line.endswith("{"):
            out.append(line)
            continue
        block = [line[:-1].strip()]
        while True:
            body, at, close = parse(lines, at)
            block.append(body)
            if not close.endswith("{"):
                break
            block.append(close[1:-1].strip())
        out.append(block)
        if close == "};":
            out.append(";")
    return out, at, ""


def simplify(body):
    out = []
    for s in body:
        if isinstance(s, str):
            out.append(s)
            continue
        s = [simplify(p) if i % 2 else p for i, p in enumerate(s)]
        head, inner = s[0], s[1]
        change = re.fullmatch(r"if !(env\.slice_(?:del|from)\(.*\))", head)
        label = re.fullmatch(r"('\w+): *(?:loop|for _ in 0\.\.1)", head)
        if change and inner == ["return false;"]:
            out.append(change[1] + ";")
        elif label and (once := run_once(label[1], head, inner)) is not None:
            out += guarded(label[1], once)
        elif label and re.search(r"env\.(slice|insert)|\br_", " ".join(texts(inner))):
            # One that has lost its place would not come to an end.
            out.append([f"{label[1]}: while !env.lost", inner])
        elif re.fullmatch(r"if among_var == [1-9]\d*", head) and len(s) > 2:
            arms = []
            for h, b in zip(s[::2], s[1::2]):
                n = re.fullmatch(r"(?:else )?if among_var == (\d+)", h)
                assert n, h
                arms.append([f"{n[1]} =>", b])
            arms.append(["_ =>", []])
            out.append(["match among_var", arms])
        else:
            out.append(s)
    return out


def settle(body, results):
    """Makes the last arm of a match the one for all else, where the table that
    was searched has no other result."""
    known = None
    for n, s in enumerate(body):
        if isinstance(s, str):
            if m := re.match(r"among_var = env\.find_among(?:_b)?\((A_\d+),", s):
                after = body[n + 1]
                left = after[0] == "if among_var == 0" and re.match("return|break", after[1][-1])
                known = results[m[1]] if left else None
            continue
        if s[0] == "match among_var" and known is not None:
            arms = s[1]
            if known == {int(a[0].split()[0]) for a in arms[:-1]}:
                arms.pop()
                arms[-1][0] = "_ =>"
        for part in s[1::2]:
            settle(part, results)


def called(function):
    return re.search(r"fn (\w+)", function[0])[1]


def trust(body, sure):
    """Takes away the tests of routines that do not fail."""
    out = []
    for s in body:
        if not isinstance(s, str):
            s = [trust(p, sure) if i % 2 else p for i, p in enumerate(s)]
            call = re.fullmatch(r"if !((r_\w+)\(env, context\))", s[0])
            if call and call[2] in sure and len(s) == 2:
                s = call[1] + ";"
        out.append(s)
    return out


def run_once(label, head, inner):
    """The body without its last `break`, if the loop cannot go round."""
    if "0..1" in head:
        return inner
    if f"continue {label};" in flat(inner):
        return None
    if inner[-1] == f"break {label};":
        return inner[:-1]
    return inner if re.match(r"(break|continue|return)\b", str(inner[-1])) else None


def guarded(label, body):
    """The block, as an `if` when it is left only by conditions at its start."""
    n = 0
    while n < len(body) and not isinstance(body[n], str) and len(body[n]) == 2 and (
            body[n][1] == [f"break {label};"]):
        n += 1
    rest = body[n:]
    if any(label in s for s in flat(rest)):
        return [[f"{label}:", body]]
    if n == 0:
        return rest if not any(s.startswith("let") for s in rest if isinstance(s, str)) else (
            [["", rest]])
    return [["if " + " && ".join(opposite(s[0]) for s in body[:n]), rest]]


def opposite(condition):
    condition = condition.removeprefix("if ")
    if condition.startswith("!(") and condition.endswith(")"):
        return condition[2:-1]
    if condition.startswith("!"):
        return condition[1:]
    for a, b in ((" == ", " != "), (" >= ", " < "), (" <= ", " > "), (" < ", " >= "),
                 (" > ", " <= ")):
        if a in condition:
            assert "&&" not in condition
            return condition.replace(a, b)
    return "!" + condition


def texts(body):
    """Statements and conditions."""
    for s in body:
        yield from [s] if isinstance(s, str) else s[::2]
        for part in [] if isinstance(s, str) else s[1::2]:
            yield from texts(part)


def flat(body):
    for s in body:
        if isinstance(s, str):
            yield s
        else:
            for part in s[1::2]:
                yield from flat(part)


def show(body):
    out = []
    for s in body:
        if isinstance(s, str):
            out.append(s)
        else:
            text = ""
            for head, inner in zip(s[::2], s[1::2]):
                if head.endswith("=>") and len(inner) == 1 and str(inner[0]).startswith("env.sl"):
                    text += f"{head} {inner[0][:-1]},"
                    continue
                text += ("" if not text else " ") + head + " {\n" + show(inner) + "\n}"
            out.append(text)
    return "\n".join(out)


def letter(m):
    """Letters written from left to right show as themselves."""
    c = chr(int(m[1], 16))
    plain = unicodedata.category(c) in ("Ll", "Lu") and unicodedata.bidirectional(c) == "L"
    return c if plain else m[0]


def table(name, kind, items, start="&[", end="]"):
    lines, line = [], "   "
    for item in items:
        if len(line) + len(item) > 118:
            lines.append(line)
            line = "   "
        line += f" {item},"
    lines.append(line)
    inner = "\n".join(lines)
    return f"#[rustfmt::skip]\nstatic {name}: {kind} = {start}\n{inner}\n{end};\n"


def convert(text):
    """The tables, the context with its uses, and the functions."""
    text = re.sub(r"\\u\{(\w+)\}", letter, text.split("use snowball::Among;", 1)[1])
    tables = []

    def among(m):
        items = []
        for word, link, result, call in re.findall(
                r'Among\("(.*?)", (-?\d+), (-?\d+), (None|Some\(&\w+\))\)', m[2]):
            if call == "None":
                items.append(f'w("{word}", {link}, {result})')
            else:
                items.append(f'tested("{word}", {link}, {result}, {call[6:-1]})')
        assert len(items) == m[2].count("Among("), m[1]
        tables.append(table(m[1], "Table<Context>", items, "Table::new(&[", "])"))
        return ""

    def group(m):
        tables.append(table(m[1], "&[u8]", m[2].split(", ")))
        return ""

    text = re.sub(r"static (A_\d+): [^=]*= &\[\n(.*?)\n\];", among, text, flags=re.S)
    text = re.sub(r"static (G_\w+): [^=]*= &\[(.*?)\];", group, text)
    assert "static" not in text
    head, code = re.match(r"(.*?struct Context \{.*?\n\})(.*)", text, re.S).groups()
    functions, _, _ = parse(code.splitlines())
    results = {name: set(re.findall(r"w\(\"[^\"]*\", -?\d+, (-?\d+)|tested\(\"[^\"]*\", -?\d+, (-?\d+)", t))
               for t in tables if (name := re.search(r"static (\w+)", t)[1]).startswith("A_")}
    results = {name: {int(a or b) for a, b in found} for name, found in results.items()}
    for f in functions:
        f[1] = simplify(f[1])
        settle(f[1], results)
    sure = set()
    while more := {called(f) for f in functions if "return false;" not in flat(f[1])} - sure:
        sure |= more
        for f in functions:
            f[1] = trust(f[1], sure)
    for f in functions:
        assert f[1][-1] == "return true;"
        last = f[1][-2]
        if not isinstance(last, str) and len(last) == 2 and last[1] == ["return false;"]:
            f[1][-2:] = [opposite(last[0])]
        else:
            f[1][-1] = "true"
    code = "\0".join(show([f]) for f in functions)
    code = code.replace("env.current.chars().count() as i32", "env.chars()")
    code = re.sub(r"\(env\.chars\(\)\)", "env.chars()", code)
    code = re.sub(r'(eq_s(?:_b)?)\(&("[^"]*")\)', r"\1(\2)", code)
    code = code.replace("let mut context = &mut Context", "let context = &mut Context")
    code = re.sub(r"!\((env\.chars\(\)) > (\d+)\)", r"\1 <= \2", code)
    code = re.sub(r"!\((env\.chars\(\)) >= (\d+)\)", r"\1 < \2", code)
    code = re.sub(r"!\((context\.\w+) <= env\.cursor\)", r"\1 > env.cursor", code)
    code = re.sub(r"let mut among_var;\n", "", code)
    code = re.sub(r"\((A_\d+), ", r"(&\1, ", code)
    code = re.sub(r"\bamong_var = ", "let among_var = ", code)
    text = "\1".join(tables) + "\0" + head.replace("#[derive(Clone)]\n", "") + "\0" + code
    text = text.replace("String::new()", "Kept::default()").replace(": String", ": Kept")
    text = text.replace("&context.S_", "context.S_").replace("SnowballEnv", "Env")
    text = text.replace("pub fn stem", "pub(in crate::stem) fn stem")
    names = set(re.findall(r"\b(?:r_\w+|G_\w+|[bisS]_\w+)\b", text))
    new = {n: n.upper() if n.startswith("G_") else n.lower() for n in names}
    assert len(set(new.values())) == len(new)
    text = re.sub(r"\b(?:r_\w+|G_\w+|[bisS]_\w+)\b", lambda m: new[m[0]], text)
    tables, context, *functions = text.split("\0")
    return tables, context.strip(), functions


def formatted(text):
    return subprocess.run(["rustfmt", "--edition", "2024"], input=text, text=True, check=True,
                          capture_output=True).stdout


def split(functions):
    """The functions in as few files as hold them."""
    parts, size = [[]], 0
    for f in functions:
        n = formatted(f).count("\n") + 1
        if parts[-1] and size + n > LINES:
            parts.append([])
            size = 0
        parts[-1].append(f)
        size += n
    return parts


def write(path, language, text):
    names = [n for n in ("Env", "Kept", "Table", "tested", "w") if re.search(rf"\b{n}\b", text)]
    head = f"// Written by scripts/snowball.py from Snowball 2.2.0's {language}.sbl.\n"
    path.parent.mkdir(parents=True, exist_ok=True)
    uses = f"use crate::stem::env::{{{', '.join(names)}}};\n" if names else ""
    path.write_text(formatted(f"{head}{uses}{text}\n"))


def main():
    source = pathlib.Path(sys.argv[1])
    shutil.rmtree(OUT, ignore_errors=True)
    for language in LANGUAGES:
        tables, context, functions = convert((source / f"{language}_stemmer.rs").read_text())
        path = OUT / f"{language}.rs"
        tables = tables.split("\1")
        whole = "\n\n".join([*tables, context, *functions])
        if formatted(whole).count("\n") <= LINES:
            write(path, language, whole)
            continue
        # `stem` comes last, and stays with the context.
        *parts, last = split(functions)
        files = {}
        for part, name in zip(split(tables), ("tables", "more_tables", "last_tables")):
            files[name] = re.sub(r"^static", "pub(super) static", "\n".join(part), flags=re.M)
        for part, name in zip(parts, ("first", "second", "third", "fourth")):
            files[name] = re.sub(r"^fn", "pub(super) fn", "\n\n".join(part), flags=re.M)
        for name, text in files.items():
            up = "use super::*;\n\n" if re.search(r"context|: Table", text) else ""
            write(OUT / language / f"{name}.rs", language, up + text)
        uses = "".join(f"mod {n};\n" for n in files) + "".join(f"use {n}::*;\n" for n in files)
        write(path, language, "\n\n".join([uses, context, *last]))


main()
