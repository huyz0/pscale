----------------------------- MODULE Compaction -----------------------------
(***************************************************************************)
(* Compaction of one bucket's SSTs against concurrent folds, commits and a *)
(* moving GC horizon: decision OQ-54.                                      *)
(*                                                                         *)
(* A commit is a version (key, ts, kind) or a range tombstone over every   *)
(* key; commits may be logged out of timestamp order, so a fold, which     *)
(* moves any set of unfolded commits into a new L0 SST, may bring a        *)
(* version older than one already in an SST. Reads at a snapshot merge    *)
(* the memtable and every SST by timestamp. `hist` is every commit ever    *)
(* made: the oracle a read must agree with.                                *)
(*                                                                         *)
(* A compaction picks input SSTs from the manifest, computes its output    *)
(* from them and the horizon it saw (the GC rules below), and later        *)
(* replaces its inputs by the output with a conditional write of the       *)
(* manifest. The rules, each a flag turned off by scripts/model-check.sh:  *)
(*   KeepNewestBelow    a version is dropped only once a newer version or  *)
(*                      tombstone at or below the horizon shadows it       *)
(*   DeletesAtBottom    a delete at or below the horizon is dropped only   *)
(*                      when the compaction is at the bottom               *)
(*   BottomCoversAll    "bottom" means the inputs are every SST that       *)
(*                      overlaps, newer ones included, not only the older  *)
(*   CapHorizon         the horizon never passes an unfolded commit        *)
(*   UseTsFloor         no commit is made at or below the horizon          *)
(*   UseCas             the manifest edit removes the inputs from the      *)
(*                      current manifest, not from the one it read         *)
(* The invariant SnapshotStable: at every snapshot at or above the         *)
(* horizon, every key reads as `hist` says.                                *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Keys, MaxTs, MaxSsts,
    KeepNewestBelow,   \* design: TRUE
    DeletesAtBottom,   \* design: TRUE
    BottomCoversAll,   \* design: TRUE
    CapHorizon,        \* design: TRUE
    UseTsFloor,        \* design: TRUE
    UseCas             \* design: TRUE

All == "*"                    \* the key of a range tombstone over every key
Ts == 1..MaxTs
Commit == [key: Keys, ts: Ts, kind: {"put", "del"}] \cup [key: {All}, ts: Ts, kind: {"range"}]

VARIABLES
    hist,      \* every commit made
    mem,       \* commits not yet folded
    ssts,      \* the manifest: a set of [id, vers]
    nextId,    \* ids order L0 by age: higher is newer
    horizon,   \* the GC horizon
    jobs       \* compactions between their pick and their manifest edit

vars == <<hist, mem, ssts, nextId, horizon, jobs>>

Stored == mem \cup UNION {s.vers : s \in ssts}

\* What a read at snapshot `s` returns for key `k` over the commits `V`: the
\* timestamp of the visible put (it stands for the value), or 0 for no row.
Read(V, k, s) ==
    LET c == {v \in V : (v.key = k \/ v.key = All) /\ v.ts <= s}
    IN IF c = {} THEN 0
       ELSE LET n == CHOOSE v \in c : \A w \in c : w.ts <= v.ts
            IN IF n.kind = "put" THEN n.ts ELSE 0

\* The oldest commit in `V` that shadows `v` (a newer version of its key or a
\* newer tombstone), or MaxTs + 1 when none does.
Shadow(V, v) ==
    LET n == {w.ts : w \in {w \in V : (w.key = v.key \/ w.key = All) /\ w.ts > v.ts}}
    IN IF n = {} THEN MaxTs + 1 ELSE CHOOSE t \in n : \A u \in n : t <= u

\* The compaction's output: the GC rules of OQ-54 over the merged inputs.
Gc(V, h, bottom) ==
    { v \in V :
        LET needed == IF v.kind = "range" THEN TRUE
                      ELSE IF KeepNewestBelow THEN Shadow(V, v) > h ELSE v.ts > h
            delete == v.kind # "put"
            droppable == delete /\ v.ts <= h /\ (DeletesAtBottom => bottom)
        IN needed /\ ~droppable }

TypeOK ==
    /\ hist \subseteq Commit
    /\ mem \subseteq hist
    /\ \A s \in ssts : s.vers \subseteq hist
    /\ horizon \in 0..MaxTs

Init ==
    /\ hist = {}
    /\ mem = {}
    /\ ssts = {}
    /\ nextId = 1
    /\ horizon = 0
    /\ jobs = {}

\* A transaction commits at a timestamp no other commit has, logged in any
\* order relative to other timestamps.
Write(c) ==
    /\ c.ts \notin {v.ts : v \in hist}
    /\ UseTsFloor => c.ts > horizon
    /\ hist' = hist \cup {c}
    /\ mem' = mem \cup {c}
    /\ UNCHANGED <<ssts, nextId, horizon, jobs>>

\* A fold moves some unfolded commits into a new, newest L0 SST.
Fold(S) ==
    /\ S # {}
    /\ Cardinality(ssts) < MaxSsts
    /\ ssts' = ssts \cup {[id |-> nextId, vers |-> S]}
    /\ mem' = mem \ S
    /\ nextId' = nextId + 1
    /\ UNCHANGED <<hist, horizon, jobs>>

\* The horizon moves up; with CapHorizon, never past an unfolded commit.
Advance(h) ==
    /\ h > horizon
    /\ CapHorizon => \A v \in mem : v.ts > h
    /\ horizon' = h
    /\ UNCHANGED <<hist, mem, ssts, nextId, jobs>>

\* A compaction reads the manifest and computes its output; two may be in
\* flight at once, on overlapping inputs.
Pick(S) ==
    /\ Cardinality(jobs) < 2
    /\ S # {}
    /\ LET bottom == IF BottomCoversAll THEN S = ssts
                     ELSE \A o \in ssts \ S : \A i \in S : o.id > i.id
           out == Gc(UNION {i.vers : i \in S}, horizon, bottom)
       IN jobs' = jobs \cup {[inputs |-> S, out |-> out, base |-> ssts,
                  id |-> CHOOSE n \in {i.id : i \in S} : \A i \in S : n >= i.id]}
    /\ UNCHANGED <<hist, mem, ssts, nextId, horizon>>

\* The manifest edit. With UseCas it applies only if every input is still
\* listed, and edits the current manifest; without, it writes back the
\* manifest it read, minus its inputs.
Install(job) ==
    /\ UseCas => job.inputs \subseteq ssts
    /\ LET from == IF UseCas THEN ssts ELSE job.base
           out == IF job.out = {} THEN {} ELSE {[id |-> job.id, vers |-> job.out]}
       IN ssts' = (from \ job.inputs) \cup out
    /\ jobs' = jobs \ {job}
    /\ UNCHANGED <<hist, mem, nextId, horizon>>

\* A compaction whose inputs another compaction replaced gives up.
Abort(job) ==
    /\ ~(job.inputs \subseteq ssts)
    /\ jobs' = jobs \ {job}
    /\ UNCHANGED <<hist, mem, ssts, nextId, horizon>>

Next ==
    \/ \E c \in Commit : Write(c)
    \/ \E S \in SUBSET mem : Fold(S)
    \/ \E h \in Ts : Advance(h)
    \/ \E S \in SUBSET ssts : Pick(S)
    \/ \E j \in jobs : Install(j)
    \/ \E j \in jobs : Abort(j)

Spec == Init /\ [][Next]_vars

SnapshotStable ==
    \A k \in Keys : \A s \in horizon..MaxTs : Read(Stored, k, s) = Read(hist, k, s)
=============================================================================
