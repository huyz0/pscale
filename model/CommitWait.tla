------------------------------ MODULE CommitWait ------------------------------
(***************************************************************************)
(* Real-time order in a database spread over groups (decision OQ-65): one  *)
(* writer and two readers one after the other, each on a node whose clock  *)
(* is within Err of true time and says so. What a client learned before it *)
(* began, from the writer's answer or from the first reader's, it still    *)
(* sees.                                                                   *)
(*                                                                         *)
(* A clock reading r at true time t gives an interval [r - Err, r + Err]   *)
(* that holds t. Timestamps and snapshots are its upper end. A commit at c *)
(* waits until the lower end of its node's interval passes c: before its   *)
(* client is answered, and before anyone may read it.                      *)
(*                                                                         *)
(* Each flag removes one rule (scripts/model-check.sh). TwoPhase covers    *)
(* what happens between prepare and commit; here a commit is one step.     *)
(***************************************************************************)
EXTENDS Integers

CONSTANTS
    MaxTime, Err,
    WaitToAnswer,   \* the client is answered only after the wait
    WaitToShow,     \* readers wait for it too
    ReadLatest      \* a snapshot is the upper end of the interval, not the reading

VARIABLES
    t,        \* true time
    c,        \* the writer's commit timestamp, 0 before
    shown,    \* readers may see it
    told,     \* its client has the answer
    r1, r2    \* readers: [s: snapshot (-1 before), saw: "no" (not done), "old", "new"]

vars == <<t, c, shown, told, r1, r2>>

Readings == {r \in (t - Err)..(t + Err) : r >= 0}
Fresh == [s |-> -1, saw |-> "no"]

Init ==
    /\ t = 1 /\ c = 0 /\ shown = FALSE /\ told = FALSE
    /\ r1 = Fresh /\ r2 = Fresh

Tick == t < MaxTime /\ t' = t + 1 /\ UNCHANGED <<c, shown, told, r1, r2>>

Write ==
    /\ c = 0
    /\ \E r \in Readings : c' = r + Err
    /\ UNCHANGED <<t, shown, told, r1, r2>>

Passed == \E r \in Readings : r - Err > c

Show ==
    /\ c # 0 /\ ~shown /\ (WaitToShow => Passed)
    /\ shown' = TRUE
    /\ UNCHANGED <<t, c, told, r1, r2>>

Answer ==
    /\ c # 0 /\ ~told /\ (WaitToAnswer => Passed)
    /\ told' = TRUE
    /\ UNCHANGED <<t, c, shown, r1, r2>>

Snapshot(r) == IF ReadLatest THEN r + Err ELSE r

\* A read at or above the commit waits until it is shown; one below it does not see it.
Done(r) == [r EXCEPT !.saw = IF c # 0 /\ c <= r.s THEN "new" ELSE "old"]
CanRead(r) == r.s >= 0 /\ r.saw = "no" /\ (c # 0 /\ c <= r.s => shown)

Begin1 ==
    /\ r1.s = -1
    /\ \E r \in Readings : r1' = [r1 EXCEPT !.s = Snapshot(r)]
    /\ UNCHANGED <<t, c, shown, told, r2>>
Read1 == CanRead(r1) /\ r1' = Done(r1) /\ UNCHANGED <<t, c, shown, told, r2>>

\* The second reader begins knowing of the write.
Begin2 ==
    /\ r2.s = -1 /\ (told \/ r1.saw = "new")
    /\ \E r \in Readings : r2' = [r2 EXCEPT !.s = Snapshot(r)]
    /\ UNCHANGED <<t, c, shown, told, r1>>
Read2 == CanRead(r2) /\ r2' = Done(r2) /\ UNCHANGED <<t, c, shown, told, r1>>

Next == Tick \/ Write \/ Show \/ Answer \/ Begin1 \/ Read1 \/ Begin2 \/ Read2
Spec == Init /\ [][Next]_vars

TypeOK == t \in 1..MaxTime /\ c \in 0..(MaxTime + 2 * Err) /\ shown \in BOOLEAN /\ told \in BOOLEAN

RealTime == r2.saw # "old"
===============================================================================
