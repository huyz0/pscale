------------------------------- MODULE PartLocks -------------------------------
(***************************************************************************)
(* Locks of the partitions of one table, each at some leader (decision     *)
(* OQ-102). A writer locks a partition when it comes to it, with the       *)
(* catalog that it took before, and then a row there. A definition wants   *)
(* some partitions, or all, for itself. It tries each at once. If one is   *)
(* held it gives back what it has, waits for that one alone while others   *)
(* pass it, and tries again; after some rounds it takes them in turn and   *)
(* keeps what it has.                                                      *)
(*                                                                         *)
(* That a wait lets others pass for the length of deadlock_timeout only is *)
(* not modelled: after that the definition stands in line there, still     *)
(* without a lock of another partition.                                    *)
(*                                                                         *)
(* Each flag removes one rule (scripts/model-check.sh).                    *)
(***************************************************************************)
EXTENDS Integers, FiniteSets

CONSTANTS
    Writers,    \* 1..Writers
    Parts,      \* 1..Parts
    Visits,     \* how many rows a writer writes at most
    Defs,       \* how many definitions there are, one after the other
    Rounds,     \* how often one gives back what it has
    GiveBack,   \* it holds no partition while it waits for another
    Aside,      \* its wait stops nobody
    Compare,    \* a writer compares its catalog with the partition's definition
    Fences      \* a definition leaves its time beside the lock

VARIABLES
    pc,     \* of a writer: "run", "lock", "row", or "end"
    to,     \* the partition and the row that it comes to
    cat,    \* the version of its catalog
    has,    \* the partitions that it has a lock of
    rows,   \* the rows that it wrote
    left,   \* the visits that it may still make
    dpc,    \* of the definition: "none", "try", "wait", "turn"
    want,   \* the partitions that it is of
    held,   \* those that it has
    at,     \* the one that it waits for, 0 if none
    round,  \* the rounds so far
    defs,   \* the definitions so far
    ver,    \* the version of the catalog
    def,    \* the version in which each partition was defined
    beside, \* what stands beside its lock
    bad     \* a row was written by an old definition

writer == <<pc, to, cat, has, rows, left>>
definer == <<dpc, want, held, at, round, defs>>
vars == <<writer, definer, ver, def, beside, bad>>

W == 1..Writers
P == 1..Parts
D == 0

Init ==
    /\ pc = [w \in W |-> "run"] /\ to = [w \in W |-> <<1, 1>>] /\ cat = [w \in W |-> 0]
    /\ has = [w \in W |-> {}] /\ rows = [w \in W |-> {}] /\ left = [w \in W |-> Visits]
    /\ dpc = "none" /\ want = {} /\ held = {} /\ at = 0 /\ round = 0 /\ defs = 0
    /\ ver = 0 /\ def = [p \in P |-> 0] /\ beside = [p \in P |-> 0] /\ bad = FALSE

\* Whether the definition keeps w from the lock of p.
Stops(w, p) ==
    /\ p \notin has[w]
    /\ \/ p \in held
       \/ at = p /\ (dpc = "turn" \/ ~Aside)

RowOf(p, r) == {w \in W : <<p, r>> \in rows[w]}

\* Whom each waits for.
Blocks(x) ==
    IF x = D THEN IF at = 0 THEN {} ELSE {w \in W : at \in has[w]}
    ELSE CASE pc[x] = "lock" /\ Stops(x, to[x][1]) -> {D}
           [] pc[x] = "row" -> RowOf(to[x][1], to[x][2]) \ {x}
           [] OTHER -> {}

RECURSIVE From(_, _)
From(xs, k) == IF k = 0 THEN xs ELSE From(xs \cup UNION {Blocks(x) : x \in xs}, k - 1)
InCycle(x) == x \in From(Blocks(x), Writers + 1)

(* Writers *)

Begins(w) ==
    /\ pc[w] = "run" /\ left[w] > 0
    /\ \E p \in P, r \in 1..2 : to' = [to EXCEPT ![w] = <<p, r>>]
    /\ pc' = [pc EXCEPT ![w] = "lock"]
    \* Each visit is a statement of its own, or more of the one before.
    /\ \E c \in {cat[w], ver} : cat' = [cat EXCEPT ![w] = c]
    /\ left' = [left EXCEPT ![w] = @ - 1]
    /\ UNCHANGED <<has, rows, definer, ver, def, beside, bad>>

Leaves(w) ==
    /\ pc' = [pc EXCEPT ![w] = "end"]
    /\ has' = [has EXCEPT ![w] = {}] /\ rows' = [rows EXCEPT ![w] = {}]
    /\ left' = [left EXCEPT ![w] = 0]
    /\ UNCHANGED <<to, cat, definer, ver, def, beside, bad>>

Locks(w) ==
    /\ pc[w] = "lock" /\ ~Stops(w, to[w][1])
    /\ LET p == to[w][1] IN
       IF Compare /\ beside[p] > cat[w]
       THEN IF rows[w] = {} THEN \* It begins again.
                /\ cat' = [cat EXCEPT ![w] = ver] /\ has' = [has EXCEPT ![w] = @ \cup {p}]
                /\ UNCHANGED <<pc, to, rows, left, definer, ver, def, beside, bad>>
            ELSE Leaves(w)
       ELSE /\ has' = [has EXCEPT ![w] = @ \cup {p}] /\ pc' = [pc EXCEPT ![w] = "row"]
            /\ UNCHANGED <<to, cat, rows, left, definer, ver, def, beside, bad>>

Writes(w) ==
    /\ pc[w] = "row" /\ Blocks(w) = {}
    /\ rows' = [rows EXCEPT ![w] = @ \cup {to[w]}]
    /\ pc' = [pc EXCEPT ![w] = "run"]
    /\ bad' = (bad \/ def[to[w][1]] > cat[w])
    /\ UNCHANGED <<to, cat, has, left, definer, ver, def, beside>>

Ends(w) == pc[w] = "run" /\ Leaves(w)

Victim(w) == InCycle(w) /\ Leaves(w)

(* The definition *)

Defines ==
    /\ dpc = "none" /\ defs < Defs
    /\ \E s \in {{p} : p \in P} \cup {P} : want' = s
    /\ dpc' = "try" /\ defs' = defs + 1 /\ round' = 0
    /\ UNCHANGED <<writer, held, at, ver, def, beside, bad>>

IsHeld(p) == \E w \in W : p \in has[w]
Next1 == CHOOSE p \in want \ held : \A q \in want \ held : p <= q

Tries ==
    /\ dpc = "try" /\ want # held
    /\ LET p == Next1 IN
       IF ~IsHeld(p) THEN held' = held \cup {p} /\ UNCHANGED <<at, dpc, round>>
       ELSE /\ held' = IF GiveBack THEN {} ELSE held
            /\ round' = round + 1
            /\ IF round' = Rounds THEN dpc' = "turn" /\ at' = 0 ELSE dpc' = "wait" /\ at' = p
    /\ UNCHANGED <<writer, want, defs, ver, def, beside, bad>>

Waited ==
    /\ dpc = "wait" /\ ~IsHeld(at)
    /\ held' = held \cup {at} /\ at' = 0 /\ dpc' = "try"
    /\ UNCHANGED <<writer, want, round, defs, ver, def, beside, bad>>

InTurn ==
    /\ dpc = "turn" /\ want # held
    /\ IF at = 0 THEN at' = Next1 /\ held' = held
       ELSE ~IsHeld(at) /\ held' = held \cup {at} /\ at' = 0
    /\ UNCHANGED <<writer, dpc, want, round, defs, ver, def, beside, bad>>

Commits ==
    /\ dpc \in {"try", "turn"} /\ want = held
    /\ ver' = ver + 1
    /\ def' = [p \in P |-> IF p \in want THEN ver + 1 ELSE def[p]]
    /\ beside' = [p \in P |-> IF p \in want /\ Fences THEN ver + 1 ELSE beside[p]]
    /\ dpc' = "none" /\ held' = {} /\ want' = {} /\ at' = 0
    /\ UNCHANGED <<writer, round, defs, bad>>

\* It gives up, in its turn.
Fails ==
    /\ dpc = "turn" /\ InCycle(D)
    /\ dpc' = "none" /\ held' = {} /\ want' = {} /\ at' = 0
    /\ UNCHANGED <<writer, round, defs, ver, def, beside, bad>>

Next ==
    \/ \E w \in W : Begins(w) \/ Locks(w) \/ Writes(w) \/ Ends(w) \/ Victim(w)
    \/ Defines \/ Tries \/ Waited \/ InTurn \/ Commits \/ Fails

Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

(* What holds *)

\* A row is written only by who knows how its partition is defined.
Knows == ~bad

Exclusive == \A w \in W : has[w] \cap held = {}

\* No deadlock comes of a definition before it waits in its turn.
NoneOfIt == dpc # "turn" => ~InCycle(D)

\* Whoever deadlocks is told, and all come to an end.
AllEnd == <>[](\A w \in W : pc[w] = "end") /\ <>[](dpc = "none")
================================================================================
