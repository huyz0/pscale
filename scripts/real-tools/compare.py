"""Compares what the tools' steps gave on the two servers with the list of those that differ."""

import sys


def steps(path):
    lines = open(path, encoding="utf-8").read().splitlines()
    return dict(line.split(": ", 1) for line in lines if ": " in line)


ours, theirs = steps(sys.argv[1]), steps(sys.argv[2])
rows = [row.split("\t") for row in open(sys.argv[3], encoding="utf-8").read().splitlines()]
listed = {row[0]: row[1:] for row in rows if len(row) == 3}
bad = 0


def wrong(name, what):
    global bad
    bad += 1
    print(f"{name}: {what}")


for name in dict.fromkeys([*theirs, *ours]):
    gave = ours.get(name, "it was not reached")
    theirs_gave = theirs.get(name, "it was not reached")
    if name not in theirs or theirs_gave.startswith("ERROR"):
        wrong(name, f"not as the step is meant: ours {gave[:300]}, Postgres's {theirs_gave[:300]}")
    elif name in listed:
        error, lacks = listed.pop(name)
        if gave != f"ERROR {error}":
            wrong(name, f"is listed with another answer than {gave[:300]}: take it off the list?")
        else:
            print(f"{name}: refused, as listed: {lacks}")
    elif gave != theirs_gave:
        wrong(name, f"\n  ours   {gave[:1500]}\n  theirs {theirs_gave[:1500]}")
ran = {name.split()[0] for name in theirs}
for name in listed:
    if name.split()[0] in ran:
        wrong(name, "is listed, and there is no such step")
print(f"real-tools: {len(theirs)} steps, {bad} not as listed")
sys.exit(bad != 0 or not theirs)
