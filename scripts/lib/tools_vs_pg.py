"""For scripts/tools-vs-pg.sh: the recorded queries of tools as psql scripts, and what psql says of their time.

    tools_vs_pg.py schema                     the statements that make the schema
    tools_vs_pg.py tools                      the tools, a line each
    tools_vs_pg.py script <tool> <runs> <ids> its queries, each so many times; <ids> holds `name|oid` lines
    tools_vs_pg.py report <directory>         compares <tool>.postgres and <tool>.pscale of each tool
"""
import pathlib
import re
import sys

DATA = pathlib.Path(__file__).resolve().parents[2] / "crates/gateway/tests/tools"


def queries() -> list[tuple[int, str, str, str]]:
    """The number, tool, parameters and text of each."""
    out = []
    text = (DATA / "queries.sql").read_text(encoding="utf-8")
    for i, one in enumerate(text.split("--# ")[1:]):
        head, sql = one.split("\n", 1)
        tool, _, params = head.partition(" ")
        out.append((i, tool, params, sql.strip()))
    return out


def script(tool: str, runs: int, ids: dict[str, str]) -> None:
    def put(s: str) -> str:
        return re.sub(r"@(\w+)@", lambda m: ids[m.group(1)], s)

    print("\\timing on\n\\o /dev/null")
    for i, of, params, sql in queries():
        if of != tool:
            continue
        # psql would take `:x` for a variable of its own, but it has none of these names.
        end = f"\\bind {put(params).replace('null', chr(39) * 2)} \\g" if params else ";"
        print(f"\\echo query {i}")
        print("\n".join([put(sql) + "\n" + end] * runs))


def times(path: pathlib.Path) -> dict[int, float]:
    """The median time of each query, in milliseconds, without its first runs."""
    all_runs: dict[int, list[float]] = {}
    at = -1
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.startswith("query "):
            at = int(line[6:])
        elif m := re.match(r"Time: ([\d.]+) ms", line):
            all_runs.setdefault(at, []).append(float(m.group(1)))
    return {i: sorted(t[len(t) // 4:])[len(t) * 3 // 8] for i, t in all_runs.items()}


def report(directory: pathlib.Path) -> int:
    slow = []
    print(f"{'tool':<12}{'queries':>8}{'pg_ms':>9}{'ps_ms':>9}{'ratio':>7}{'over 1 ms':>10}")
    for tool in dict.fromkeys(q[1] for q in queries()):
        theirs, ours = (times(directory / f"{tool}.{s}") for s in ("postgres", "pscale"))
        a, b = sum(theirs.values()), sum(ours.values())
        print(f"{tool:<12}{len(ours):>8}{a:>9.2f}{b:>9.2f}{b / a:>7.2f}{sum(t > 1 for t in ours.values()):>10}")
        slow += [(ours[i], theirs[i], i, tool) for i in ours if ours[i] > theirs[i]]
    print("\nslower than Postgres, the slowest first:")
    texts = {q[0]: " ".join(q[3].split()) for q in queries()}
    for b, a, i, tool in sorted(slow, reverse=True)[:40]:
        print(f"{i:>4} {tool:<11}{a:>8.2f}{b:>8.2f}  {texts[i][:90]}")
    print(f"{len(slow)} of {len(texts)} are slower")
    return 0


def main() -> int:
    match sys.argv[1:]:
        case ["schema"]:
            lines = (DATA / "schema.sql").read_text(encoding="utf-8").splitlines()
            print("\n".join(f"{line};" for line in lines if not line.startswith("--")))
        case ["tools"]:
            print("\n".join(dict.fromkeys(q[1] for q in queries())))
        case ["script", tool, runs, ids]:
            rows = (line.split("|", 1) for line in pathlib.Path(ids).read_text(encoding="utf-8").splitlines())
            script(tool, int(runs), dict(rows))
        case ["report", directory]:
            return report(pathlib.Path(directory))
        case _:
            print(__doc__, file=sys.stderr)
            return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
