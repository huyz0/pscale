----------------------------- MODULE HelperJob -----------------------------
(* One query on several threads (OQ-70): the rows of a scan are cut into   *)
(* parts, helpers come and leave after any batch, and the query's thread   *)
(* hands the batches out in the scan's order. It works too, and sleeps     *)
(* only while others run all it could work on.                             *)
(*                                                                         *)
(* A helper that leaves inside a part puts it down, and the next thread    *)
(* goes on where it stopped. A batch may fail: the query then gives the    *)
(* batches before it and the error. The state of the parts is behind a     *)
(* lock, that of the batches kept behind another.                          *)
(*                                                                         *)
(* Alone: one thread works on a part at a time.                            *)
(* Bounded: what is kept ahead of the reader has a bound.                  *)
(* Whole: the query ends having given every batch before the failure.      *)
(* Quiet: nobody works for a query that has ended.                         *)
(* Ends: the query ends, though helpers may never come, and leave at will. *)
EXTENDS Naturals, FiniteSets

CONSTANTS Reader, Helpers, Parts, Batches, Ahead,
          TellOnLeave,    \* a thread that puts its part down wakes the reader
          OnlyNext,       \* with much kept, the reader works on the next part only
          Dismiss         \* the query's end waits for its helpers

None == 0
Threads == Helpers \cup {Reader}
All == 1..Parts

VARIABLES
    part,     \* part -> new, down, run, over or gone (after a failure)
    made,     \* part -> batches made
    ended,    \* the parts whose end the reader may see
    at,       \* the part being handed out
    given,    \* batches handed out of it
    fails,    \* the part that fails after its first batch, or None
    failed,   \* the part that failed, or None
    on,       \* thread -> the part it works on, or None
    pc,       \* thread -> what it does next
    held      \* the reader holds the lock, about to sleep

vars == <<part, made, ended, at, given, fails, failed, on, pc, held>>

Kept == LET left[p \in 0..Parts] ==
              IF p = 0 THEN 0
              ELSE left[p-1] + (IF p > at THEN made[p] ELSE IF p = at THEN made[p] - given ELSE 0)
        IN left[Parts]
Room == Kept < Ahead \/ Kept = 0
Ready == at \in All /\ (made[at] > given \/ at \in ended)

With(s) == {p \in All : part[p] = s}
Least(S) == CHOOSE p \in S : \A q \in S : p <= q
\* The part a thread takes up: one put down, the lowest, before a new one.
Next1 == IF With("down") # {} THEN Least(With("down"))
         ELSE IF With("new") # {} THEN Least(With("new")) ELSE None
Running == {t \in Threads : pc[t] \in {"step", "made", "tell"}}

Init ==
    /\ part = [p \in All |-> IF p = 1 THEN "down" ELSE "new"]
    /\ made = [p \in All |-> 0]
    /\ ended = {}
    /\ at = 1
    /\ given = 0
    /\ fails \in {None} \cup All
    /\ failed = None
    /\ on = [t \in Threads |-> None]
    /\ pc = [t \in Threads |-> IF t = Reader THEN "look" ELSE "away"]
    /\ held = FALSE

Go(t, to) == pc' = [pc EXCEPT ![t] = to]
\* Wakes the reader if it sleeps: it looks again at what it waits for.
Wake(p) == IF p[Reader] = "sleep" THEN [p EXCEPT ![Reader] = "wait"] ELSE p

TakeUp(t, p) ==
    /\ part' = [part EXCEPT ![p] = "run"]
    /\ on' = [on EXCEPT ![t] = p]
    /\ Go(t, "step")

\* A batch, the end of the part, or its failure; the last takes away all parts
\* that nobody has begun and those put down after it.
Step(t) ==
    LET p == on[t] IN
    /\ pc[t] = "step"
    /\ UNCHANGED <<at, given, fails, held>>
    /\ \/ /\ failed # None /\ p >= failed /\ ~held
          /\ part' = [part EXCEPT ![p] = "gone"]
          /\ on' = [on EXCEPT ![t] = None]
          /\ Go(t, "leave")
          /\ UNCHANGED <<made, ended, failed>>
       \/ /\ ~(failed # None /\ p >= failed)
          /\ made[p] < Batches /\ ~(fails = p /\ made[p] = 1)
          /\ made' = [made EXCEPT ![p] = @ + 1]
          /\ Go(t, "made")
          /\ UNCHANGED <<part, ended, on, failed>>
       \/ /\ ~(failed # None /\ p >= failed)
          /\ made[p] = Batches /\ fails # p
          /\ ended' = ended \cup {p}
          /\ part' = [part EXCEPT ![p] = "over"]
          /\ on' = [on EXCEPT ![t] = None]
          /\ Go(t, "made")
          /\ UNCHANGED <<made, failed>>
       \/ /\ ~(failed # None /\ p >= failed)
          /\ made[p] = 1 /\ fails = p /\ ~held
          /\ failed' = p
          /\ part' = [q \in All |-> IF q = p \/ part[q] = "new" \/ (part[q] = "down" /\ q > p)
                                    THEN "gone" ELSE part[q]]
          /\ on' = [on EXCEPT ![t] = None]
          /\ Go(t, "leave")
          /\ UNCHANGED <<made, ended>>

\* Under the lock: the part is put down, and the reader told.
LayDown(t, to) ==
    LET p == on[t] IN
    /\ ~held
    /\ part' = IF p = None THEN part
               ELSE [part EXCEPT ![p] = IF failed # None /\ p >= failed THEN "gone" ELSE "down"]
    /\ on' = [on EXCEPT ![t] = None]
    /\ LET q == [pc EXCEPT ![t] = to] IN pc' = IF TellOnLeave THEN Wake(q) ELSE q
    /\ UNCHANGED <<made, ended, at, given, fails, failed, held>>

Come(h) ==
    /\ pc[h] = "away" /\ ~held /\ Room /\ Next1 # None
    /\ pc[Reader] # "done"
    /\ TakeUp(h, Next1)
    /\ UNCHANGED <<made, ended, at, given, fails, failed, held>>

\* It may leave after any batch, and must with too much kept or nothing to begin.
Leave(h) ==
    /\ pc[h] \in {"made", "leave"}
    /\ LayDown(h, "away")

Stay(h) ==
    /\ pc[h] = "made" /\ Room
    /\ UNCHANGED <<made, ended, at, given, fails, failed, held>>
    /\ IF on[h] # None
       THEN Go(h, IF Ready THEN "tell" ELSE "step") /\ UNCHANGED <<part, on>>
       ELSE /\ ~held /\ Next1 # None
            /\ part' = [part EXCEPT ![Next1] = "run"]
            /\ on' = [on EXCEPT ![h] = Next1]
            /\ Go(h, IF Ready THEN "tell" ELSE "step")

\* Without the lock, so that the reader, about to sleep, may miss it: it is told
\* again after the next batch, and when the helper leaves.
Tell(h) ==
    /\ pc[h] = "tell"
    /\ pc' = Wake([pc EXCEPT ![h] = "step"])
    /\ UNCHANGED <<part, made, ended, at, given, fails, failed, on, held>>

\* The reader hands out what is next, or works.
Look ==
    /\ pc[Reader] = "look"
    /\ UNCHANGED <<part, made, ended, fails, failed, on, held>>
    /\ IF at \in All /\ made[at] > given
       THEN given' = given + 1 /\ UNCHANGED <<at, pc>>
       ELSE IF at \in ended
       THEN at' = at + 1 /\ given' = 0 /\ UNCHANGED pc
       ELSE Go(Reader, "turn") /\ UNCHANGED <<at, given>>

Upto == IF Room \/ ~OnlyNext THEN Parts ELSE at

Turn ==
    /\ pc[Reader] = "turn"
    /\ UNCHANGED <<made, ended, at, given, fails, failed, held>>
    /\ IF Next1 # None /\ Next1 <= Upto
       THEN TakeUp(Reader, Next1)
       ELSE /\ UNCHANGED <<part, on>>
            /\ Go(Reader, IF Running # {} THEN "wait"
                          ELSE IF Next1 # None \/ Ready THEN "look" ELSE "finish")

ReaderMade ==
    /\ pc[Reader] \in {"made", "leave"}
    /\ LayDown(Reader, "look")

\* It takes the lock and looks whether there is a reason to wait, then sleeps,
\* which gives the lock back.
Wait ==
    /\ pc[Reader] = "wait"
    /\ UNCHANGED <<part, made, ended, at, given, fails, failed, on>>
    /\ IF Running # {} /\ ~Ready /\ ~(With("down") # {} /\ Least(With("down")) <= Upto)
       THEN held' = TRUE /\ Go(Reader, "doze")
       ELSE Go(Reader, "look") /\ UNCHANGED held
Doze ==
    /\ pc[Reader] = "doze"
    /\ held' = FALSE
    /\ Go(Reader, "sleep")
    /\ UNCHANGED <<part, made, ended, at, given, fails, failed, on>>

Finish ==
    /\ pc[Reader] = "finish"
    /\ Dismiss => Running = {} /\ \A h \in Helpers : pc[h] = "away"
    /\ Go(Reader, "done")
    /\ UNCHANGED <<part, made, ended, at, given, fails, failed, on, held>>

\* The reader of a LIMIT, or of a session that ends, goes at any time: as if the
\* first part had failed before its first batch.
GiveUp ==
    /\ pc[Reader] = "look"
    /\ failed' = 1
    /\ part' = [p \in All |-> IF part[p] \in {"new", "down"} THEN "gone" ELSE part[p]]
    /\ fails' = 1
    /\ given' = 0 /\ at' = 1 /\ made' = [p \in All |-> 0] /\ ended' = {}
    /\ Go(Reader, "finish")
    /\ UNCHANGED <<on, held>>

ReaderStep == Look \/ Turn \/ Step(Reader) \/ ReaderMade \/ Wait \/ Doze \/ Finish
HelperStep(h) == Step(h) \/ Leave(h) \/ Stay(h) \/ Tell(h)
Next == ReaderStep \/ GiveUp \/ \E h \in Helpers : Come(h) \/ HelperStep(h)

\* Nobody has to come. Who is at work goes on, and may stay for ever only as
\* long as there is work.
Spec == Init /\ [][Next]_vars /\ WF_vars(ReaderStep)
             /\ \A h \in Helpers : WF_vars(HelperStep(h))

Alone == \A t, u \in Threads : t # u /\ on[t] # None => on[t] # on[u]
Bounded == Kept <= Ahead + Cardinality(Threads)
Whole == pc[Reader] = "done" =>
    IF failed = None THEN at = Parts + 1
    ELSE at = failed /\ given = made[failed]
Quiet == pc[Reader] = "done" => \A h \in Helpers : pc[h] = "away"
Ends == <>(pc[Reader] = "done")
=============================================================================
