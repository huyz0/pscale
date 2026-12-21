---------------------------- MODULE PlanCache ----------------------------
(* The plan cache and prepared statements of pscale-sql (OQ-52), against   *)
(* concurrent DDL. Each DDL commit changes one table and moves the catalog *)
(* version. A transaction takes a catalog snapshot when it begins; every   *)
(* statement it runs plans against that snapshot. The text cache keys      *)
(* entries by catalog version (with the text); a prepared statement keeps  *)
(* the versions of the tables it read and replans when one differs.        *)
(*                                                                         *)
(* NoStalePlan: no execution runs a plan built from table definitions      *)
(* other than its transaction's snapshot.                                  *)
EXTENDS Naturals, FiniteSets

CONSTANTS Sessions, Tables, MaxDdl,
          KeyByVersion,   \* the text cache's key holds the catalog version
          CheckTables     \* a prepared statement compares its tables' versions

VARIABLES
    tables,    \* the committed catalog: table -> its definition's version
    version,   \* the committed catalog version
    inTxn,     \* session -> whether a transaction is open
    snap,      \* session -> its transaction's snapshot
    cache,     \* set of cached plans: [ver |-> catalog version keyed, defs |-> tables at build]
    hasPrep,   \* session -> whether it has a prepared statement
    prepared,  \* session -> the definitions its prepared plan was built from
    ran        \* session -> whether its last execution's plan matched its snapshot

vars == <<tables, version, inTxn, snap, cache, hasPrep, prepared, ran>>

Defs == [Tables -> 0..MaxDdl]
Snapshot == [t : Defs, v : 0..MaxDdl]
Zero == [t \in Tables |-> 0]

TypeOK ==
    /\ tables \in Defs
    /\ version \in 0..MaxDdl
    /\ snap \in [Sessions -> Snapshot]
    /\ prepared \in [Sessions -> Defs]
    /\ cache \subseteq [ver : 0..MaxDdl, defs : Defs]
    /\ ran \in [Sessions -> BOOLEAN]

Init ==
    /\ tables = Zero
    /\ version = 0
    /\ inTxn = [s \in Sessions |-> FALSE]
    /\ snap = [s \in Sessions |-> [t |-> Zero, v |-> 0]]
    /\ cache = {}
    /\ hasPrep = [s \in Sessions |-> FALSE]
    /\ prepared = [s \in Sessions |-> Zero]
    /\ ran = [s \in Sessions |-> TRUE]

Ddl(t) ==
    /\ version < MaxDdl
    /\ tables' = [tables EXCEPT ![t] = @ + 1]
    /\ version' = version + 1
    /\ UNCHANGED <<inTxn, snap, cache, hasPrep, prepared, ran>>

Begin(s) ==
    /\ ~inTxn[s]
    /\ inTxn' = [inTxn EXCEPT ![s] = TRUE]
    /\ snap' = [snap EXCEPT ![s] = [t |-> tables, v |-> version]]
    /\ UNCHANGED <<tables, version, cache, hasPrep, prepared, ran>>

Commit(s) ==
    /\ inTxn[s]
    /\ inTxn' = [inTxn EXCEPT ![s] = FALSE]
    /\ UNCHANGED <<tables, version, snap, cache, hasPrep, prepared, ran>>

\* A simple query: an entry whose key matches, else a plan from the snapshot,
\* which is then cached under the snapshot's version.
Usable(e, s) == IF KeyByVersion THEN e.ver = snap[s].v ELSE TRUE

SimpleQuery(s) ==
    /\ inTxn[s]
    /\ IF \E e \in cache : Usable(e, s)
         THEN \E e \in cache :
                /\ Usable(e, s)
                /\ ran' = [ran EXCEPT ![s] = (e.defs = snap[s].t)]
                /\ UNCHANGED cache
         ELSE /\ cache' = cache \cup {[ver |-> snap[s].v, defs |-> snap[s].t]}
              /\ ran' = [ran EXCEPT ![s] = TRUE]
    /\ UNCHANGED <<tables, version, inTxn, snap, hasPrep, prepared>>

Evict(e) ==
    /\ cache' = cache \ {e}
    /\ UNCHANGED <<tables, version, inTxn, snap, hasPrep, prepared, ran>>

Prepare(s) ==
    /\ inTxn[s]
    /\ hasPrep' = [hasPrep EXCEPT ![s] = TRUE]
    /\ prepared' = [prepared EXCEPT ![s] = snap[s].t]
    /\ UNCHANGED <<tables, version, inTxn, snap, cache, ran>>

\* Every table counts as read by the statement.
Standing(s) == IF CheckTables THEN prepared[s] = snap[s].t ELSE TRUE

Execute(s) ==
    /\ inTxn[s]
    /\ hasPrep[s]
    /\ IF Standing(s)
         THEN /\ ran' = [ran EXCEPT ![s] = (prepared[s] = snap[s].t)]
              /\ UNCHANGED prepared
         ELSE /\ prepared' = [prepared EXCEPT ![s] = snap[s].t]
              /\ ran' = [ran EXCEPT ![s] = TRUE]
    /\ UNCHANGED <<tables, version, inTxn, snap, hasPrep, cache>>

Next ==
    \/ \E t \in Tables : Ddl(t)
    \/ \E s \in Sessions : Begin(s) \/ Commit(s) \/ SimpleQuery(s) \/ Prepare(s) \/ Execute(s)
    \/ \E e \in cache : Evict(e)

Spec == Init /\ [][Next]_vars

NoStalePlan == \A s \in Sessions : ran[s]

\* The cache never holds two plans for one version that disagree.
OnePlanPerVersion ==
    \A e1, e2 \in cache : e1.ver = e2.ver => e1.defs = e2.defs
=============================================================================
