---------------------------- MODULE CatalogDdl ----------------------------
(* The stored catalog against concurrent sessions (OQ-57): one table with  *)
(* rows that come and go, one index that CREATE INDEX adds to it, one name *)
(* that CREATE TABLE claims, and the cache of catalogs by version.         *)
(*                                                                         *)
(* A writer locks its table in share mode, takes its view and reads the    *)
(* catalog at that view in one step (READ COMMITTED), or has its view from *)
(* the start and maintains the indexes of the newest catalog (REPEATABLE   *)
(* READ). CREATE INDEX locks the table against writers and indexes the     *)
(* newest rows. A commit takes one timestamp; the catalog's version is the *)
(* timestamp of the last commit that changed it.                           *)
(*                                                                         *)
(* IndexExact: the committed index holds exactly the committed rows.       *)
(* SnapshotReads: a query sees the rows of its view, by the index or not.  *)
(* NameOnce: a name is one table.                                          *)
(* CachedIsCommitted: a cached catalog is the one committed as its version.*)
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Sessions, Rows, MaxTs,
          TableLock,       \* writers and CREATE INDEX lock the table
          ViewAfterLock,   \* READ COMMITTED takes its view with the lock held
          NewestIndexes,   \* an old snapshot's write maintains the newest indexes
          BackfillNewest,  \* CREATE INDEX reads the newest rows, not its view's
          HideLater,       \* a query ignores an index newer than its view
          UniqueName,      \* a second creator of a name waits for the first
          VersionIsTs      \* the version is the commit's timestamp, not a counter

VARIABLES
    now,       \* the newest commit
    rows,      \* timestamp -> the rows committed as of it
    ents,      \* timestamp -> the index entries committed as of it
    index,     \* the commit that made the index, 0 if none
    tabs,      \* timestamp -> how many tables have the name
    ver,       \* timestamp -> the catalog's version as of it
    cache,     \* set of [v |-> version, c |-> catalog]
    txn,       \* session -> its transaction
    readOk     \* whether every query saw the rows of its view

vars == <<now, rows, ents, index, tabs, ver, cache, txn, readOk>>

Times == 0..MaxTs
Kinds == {"write", "index", "table", "read"}
Isolations == {"rc", "rr"}

Idle == [at |-> "idle", kind |-> "read", iso |-> "rc", view |-> 0, known |-> FALSE,
         row |-> CHOOSE r \in Rows : TRUE, there |-> FALSE, built |-> {}, ver |-> 0]

Init ==
    /\ now = 0
    /\ rows = [t \in Times |-> {}]
    /\ ents = [t \in Times |-> {}]
    /\ index = 0
    /\ tabs = [t \in Times |-> 0]
    /\ ver = [t \in Times |-> 0]
    /\ cache = {}
    /\ txn = [s \in Sessions |-> Idle]
    /\ readOk = TRUE

\* The catalog as of a commit: whether the index is there, and the tables.
HasIndex(t) == index > 0 /\ index <= t
Catalog(t) == [index |-> HasIndex(t), tabs |-> tabs[t]]

\* What a session that needs the catalog as of `t` gets, and keeps for others.
Hits(t) == {e \in cache : e.v = ver[t]}
Load(t) == IF Hits(t) = {} THEN cache \cup {[v |-> ver[t], c |-> Catalog(t)]} ELSE cache
Seen(t) == IF Hits(t) = {} THEN Catalog(t) ELSE (CHOOSE e \in Hits(t) : TRUE).c

Begin(s) ==
    \E k \in Kinds, i \in Isolations, r \in Rows :
        /\ txn[s].at = "idle"
        /\ now < MaxTs
        /\ k /= "write" => r = Idle.row
        /\ txn' = [txn EXCEPT ![s] =
             [Idle EXCEPT !.at = "begun", !.kind = k, !.iso = i, !.view = now, !.row = r]]
        /\ UNCHANGED <<now, rows, ents, index, tabs, ver, cache, readOk>>

Holds(s, kinds) == txn[s].at \in {"locked", "ready"} /\ txn[s].kind \in kinds

\* The table's lock: shared by writers, against every other for CREATE INDEX.
MayLock(s) ==
    CASE txn[s].kind = "write" -> ~\E o \in Sessions \ {s} : Holds(o, {"index"})
      [] txn[s].kind = "index" -> ~\E o \in Sessions \ {s} : Holds(o, {"index", "write"})
      [] OTHER -> TRUE

Lock(s) ==
    /\ txn[s].at = "begun"
    /\ txn[s].kind \in {"write", "index"}
    /\ TableLock => MayLock(s)
    /\ txn' = [txn EXCEPT ![s].at = "locked"]
    /\ UNCHANGED <<now, rows, ents, index, tabs, ver, cache, readOk>>

\* A write: view and catalog in one step, then the row as it is now, and its
\* entry if the statement knows the index. The row's lock is held to the end.
Changed(r, since) == \E t \in Times : t > since /\ t <= now /\ (r \in rows[t]) /= (r \in rows[t - 1])

Write(s) ==
    LET t == txn[s]
        view == IF t.iso = "rc" /\ ViewAfterLock THEN now ELSE t.view
        from == IF t.iso = "rr" /\ NewestIndexes THEN now ELSE view
    IN  /\ t.at = "locked" /\ t.kind = "write"
        /\ ~\E o \in Sessions \ {s} :
              txn[o].at = "ready" /\ txn[o].kind = "write" /\ txn[o].row = t.row
        /\ t.iso = "rr" => ~Changed(t.row, t.view)
        /\ cache' = Load(from)
        /\ txn' = [txn EXCEPT ![s] = [t EXCEPT
             !.at = "ready", !.view = view, !.known = Seen(from).index,
             !.there = t.row \notin rows[now]]]
        /\ UNCHANGED <<now, rows, ents, index, tabs, ver, readOk>>

\* The counter that a version would be if it were not a timestamp.
NextVersion == ver[now] + 1

Build(s) ==
    /\ txn[s].at = "locked" /\ txn[s].kind = "index"
    /\ index = 0
    /\ txn' = [txn EXCEPT ![s].at = "ready", ![s].ver = NextVersion,
         ![s].built = rows[IF BackfillNewest THEN now ELSE txn[s].view]]
    /\ UNCHANGED <<now, rows, ents, index, tabs, ver, cache, readOk>>

Claim(s) ==
    /\ txn[s].at = "begun" /\ txn[s].kind = "table"
    /\ UniqueName => ~\E o \in Sessions \ {s} : Holds(o, {"table"})
    /\ tabs[now] = 0
    /\ txn' = [txn EXCEPT ![s].at = "ready", ![s].ver = NextVersion]
    /\ UNCHANGED <<now, rows, ents, index, tabs, ver, cache, readOk>>

\* A query plans on the index only if its view has all of its entries.
Read(s) ==
    LET t == txn[s]
        view == IF t.iso = "rc" THEN now ELSE t.view
        from == IF t.iso = "rr" THEN now ELSE view
        uses == Seen(from).index /\ (HideLater => index <= view)
        found == IF uses THEN ents[view] ELSE rows[view]
    IN  /\ t.at = "begun" /\ t.kind = "read"
        /\ cache' = Load(from)
        /\ readOk' = (readOk /\ found = rows[view])
        /\ txn' = [txn EXCEPT ![s] = Idle]
        /\ UNCHANGED <<now, rows, ents, index, tabs, ver>>

\* The state as of `t` and all that follow, until the next commit sets those.
From(f, t, x) == [u \in Times |-> IF u >= t THEN x ELSE f[u]]
Put(set, r, there) == IF there THEN set \cup {r} ELSE set \ {r}

Commit(s) ==
    LET t == txn[s]
        at == now + 1
        defines == t.kind \in {"index", "table"}
    IN  /\ t.at = "ready"
        /\ now < MaxTs
        /\ now' = at
        /\ rows' = IF t.kind = "write" THEN From(rows, at, Put(rows[now], t.row, t.there)) ELSE rows
        /\ ents' = CASE t.kind = "write" /\ t.known -> From(ents, at, Put(ents[now], t.row, t.there))
                     [] t.kind = "index" -> From(ents, at, t.built)
                     [] OTHER -> ents
        /\ index' = IF t.kind = "index" THEN at ELSE index
        /\ tabs' = IF t.kind = "table" THEN From(tabs, at, tabs[now] + 1) ELSE tabs
        /\ ver' = IF defines THEN From(ver, at, IF VersionIsTs THEN at ELSE t.ver) ELSE ver
        /\ txn' = [txn EXCEPT ![s] = Idle]
        /\ UNCHANGED <<cache, readOk>>

\* Whatever it got to; also the end of one that can go no further.
Abort(s) ==
    /\ txn[s].at /= "idle"
    /\ txn' = [txn EXCEPT ![s] = Idle]
    /\ UNCHANGED <<now, rows, ents, index, tabs, ver, cache, readOk>>

Next == \E s \in Sessions :
    Begin(s) \/ Lock(s) \/ Write(s) \/ Build(s) \/ Claim(s) \/ Read(s) \/ Commit(s) \/ Abort(s)

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ now \in Times
    /\ rows \in [Times -> SUBSET Rows]
    /\ ents \in [Times -> SUBSET Rows]
    /\ index \in Times
    /\ \A e \in cache : e.v \in Times /\ e.c.index \in BOOLEAN
    /\ readOk \in BOOLEAN

IndexExact == \A t \in Times : HasIndex(t) => ents[t] = rows[t]
SnapshotReads == readOk
NameOnce == \A t \in Times : tabs[t] <= 1
CachedIsCommitted == \A e \in cache, t \in Times :
    t <= now /\ ver[t] = e.v => e.c = Catalog(t)

\* Which session is which never matters.
SameSessions == Permutations(Sessions)
===========================================================================
