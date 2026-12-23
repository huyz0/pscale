---------------------------- MODULE RecoveryClaims ----------------------------
(***************************************************************************)
(* Racing recoveries of one txlog group, message by message (OQ-50). The    *)
(* TxlogRecovery model makes adopting the chosen log and the CAS one step;  *)
(* here every promise, adoption and install is its own step, may come late, *)
(* twice or never, and a recoverer may stop anywhere (a step that is never  *)
(* taken).                                                                  *)
(*                                                                         *)
(* A run of a recovery reads the config record, CLAIMS the next epoch in it *)
(* by CAS, collects promises of that epoch with the promisers' logs, has    *)
(* the best log adopted, CASes the new configuration over its own claim and *)
(* installs it. A claim makes every earlier run's CAS fail, so a survivor   *)
(* that adopted for an earlier run is free to promise the new epoch.        *)
(*                                                                         *)
(* A leader of the recovered group that hears of a voter bound by a later   *)
(* promise writes the record again, and then releases the voter: no run    *)
(* that claimed before can install, and the voter never promises that      *)
(* epoch again, since what the run sent may still arrive.                  *)
(*                                                                         *)
(* The old configuration is out of the model: enough promises fence it      *)
(* (TxlogRecovery). A leader exists only once installed; the epoch stands   *)
(* for the term.                                                            *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    N,           \* survivors, 1..N, of six voters
    Runs,        \* recoveries tried, 1..Runs
    Min,         \* design: 3 promises
    ClaimFirst,  \* design: TRUE; FALSE promises at once, at the record's epoch plus one
    ClaimByCas,  \* design: TRUE; FALSE writes the claim whatever the record's version
    Bound,       \* design: TRUE; an adoption only from the run last promised, before its install
    KeepClaim,   \* design: TRUE; a leader's own change of the record keeps the claim in it
    Frees,       \* a leader frees bound voters; FALSE only to keep the run from the beginning small
    FreeByCas,   \* design: TRUE; FALSE releases a voter without writing the record
    Led,         \* the first run is over, and node 1 leads what it installed
    Remember     \* design: TRUE; FALSE forgets the released promise, which may be asked for again

VARIABLES
    rec,       \* the config record: [epoch, claimed, ver, voters]
    epoch,     \* node -> the epoch it is installed in
    promised,  \* node -> the epoch it has promised
    to,        \* node -> the run it promised, 0 none
    adopted,   \* node -> it adopted for that run
    log,       \* node -> sequence of the epochs its entries were written in
    leads,     \* node -> it was installed as the leader of its epoch
    run,       \* run -> its state
    acked,     \* acknowledged entries, [idx, ep]
    heard,     \* node -> the promise a voter told it of, as its leader; 0 none
    released   \* sent: [ep, upto], to the voters of epoch ep

vars == <<rec, epoch, promised, to, adopted, log, leads, run, acked, heard, released>>
none == <<heard, released>>

Nodes == 1..N
Idle == [phase |-> "idle", ver |-> 0, ep |-> 0, base |-> {}, reports |-> <<>>,
         best |-> 0, chosen |-> <<>>, surv |-> {}, adopts |-> {}, won |-> FALSE]
Last(l) == IF l = <<>> THEN 0 ELSE l[Len(l)]
UpToDate(a, b) == Last(a) > Last(b) \/ (Last(a) = Last(b) /\ Len(a) >= Len(b))
Majority(S) == {Q \in SUBSET S : 2 * Cardinality(Q) > Cardinality(S)}
Holds(n, e) == Len(log[n]) >= e.idx /\ log[n][e.idx] = e.ep

\* Entry 1, of the old configuration, is acknowledged and survives on node 1; node 2 holds one
\* more that is not. If the group is Led, every node adopted the log of node 1.
Init ==
    LET e == IF Led THEN 1 ELSE 0 IN
    /\ rec = [epoch |-> e, claimed |-> e, ver |-> 2 * e, voters |-> Nodes]
    /\ epoch = [n \in Nodes |-> e]
    /\ promised = [n \in Nodes |-> e]
    /\ to = [n \in Nodes |-> 0]
    /\ adopted = [n \in Nodes |-> FALSE]
    /\ log = [n \in Nodes |-> IF Led \/ n = 1 THEN <<0>> ELSE IF n = 2 THEN <<0, 0>> ELSE <<>>]
    /\ leads = [n \in Nodes |-> Led /\ n = 1]
    /\ run = [r \in 1..Runs |->
                IF Led /\ r = 1
                THEN [Idle EXCEPT !.phase = "end", !.ep = 1, !.base = Nodes, !.surv = Nodes,
                                  !.best = 1, !.chosen = <<0>>, !.ver = 1, !.won = TRUE]
                ELSE Idle]
    /\ acked = {[idx |-> 1, ep |-> 0]}
    /\ heard = [n \in Nodes |-> 0]
    /\ released = {}

\* ---- a run ------------------------------------------------------------------------------

Read(r) ==
    /\ run[r].phase = "idle"
    /\ r > 1 => run[r - 1].phase # "idle"        \* runs are alike: start them in order
    /\ run' = [run EXCEPT ![r].phase = IF ClaimFirst THEN "claim" ELSE "promise",
                          ![r].ver = rec.ver,
                          ![r].base = rec.voters,
                          ![r].ep = (IF ClaimFirst THEN rec.claimed ELSE rec.epoch) + 1]
    /\ UNCHANGED <<rec, epoch, promised, to, adopted, log, leads, acked, none>>

Claim(r) ==
    /\ run[r].phase = "claim"
    /\ IF rec.ver = run[r].ver \/ ~ClaimByCas
       THEN /\ rec' = [rec EXCEPT !.claimed = run[r].ep, !.ver = @ + 1]
            /\ run' = [run EXCEPT ![r].phase = "promise", ![r].ver = rec.ver + 1]
       ELSE /\ run' = [run EXCEPT ![r].phase = "end", ![r].ep = 0]   \* it asks nobody
            /\ UNCHANGED rec
    /\ UNCHANGED <<epoch, promised, to, adopted, log, leads, acked, none>>

\* The run goes on with any reports it has got, so the others may be late or lost.
Choose(r, S, b) ==
    /\ run[r].phase = "promise"
    /\ S \subseteq DOMAIN run[r].reports /\ Cardinality(S) >= Min /\ b \in S
    /\ \A s \in S : UpToDate(run[r].reports[b], run[r].reports[s])
    /\ run' = [run EXCEPT ![r].phase = "adopt", ![r].surv = S, ![r].best = b,
                          ![r].chosen = run[r].reports[b]]
    /\ UNCHANGED <<rec, epoch, promised, to, adopted, log, leads, acked, none>>

Commit(r) ==
    /\ run[r].phase = "adopt" /\ run[r].adopts = run[r].surv
    /\ IF rec.ver = run[r].ver
       THEN /\ rec' = [epoch |-> run[r].ep, claimed |-> run[r].ep, ver |-> rec.ver + 1,
                       voters |-> run[r].surv]
            /\ run' = [run EXCEPT ![r].phase = "end", ![r].won = TRUE]
       ELSE /\ run' = [run EXCEPT ![r].phase = "end"]
            /\ UNCHANGED rec
    /\ UNCHANGED <<epoch, promised, to, adopted, log, leads, acked, none>>

\* ---- a survivor: each message, once sent, may arrive at any later time ----------------------

WouldPromise(n, r, ep) ==
    /\ ep > epoch[n]
    /\ \/ ep > promised[n]
       \/ ep = promised[n] /\ to[n] # 0 /\ (to[n] = r \/ ~adopted[n] \/ ~Bound)

Promise(n, r) ==
    /\ run[r].phase \notin {"idle", "claim"} /\ run[r].ep > 0 /\ n \in run[r].base
    /\ run[r].ver > 0 \/ ~ClaimFirst
    /\ WouldPromise(n, r, run[r].ep)
    /\ promised' = [promised EXCEPT ![n] = run[r].ep]
    /\ to' = [to EXCEPT ![n] = r]
    /\ adopted' = [adopted EXCEPT ![n] = @ /\ promised[n] = run[r].ep /\ to[n] = r]
    /\ leads' = [leads EXCEPT ![n] = FALSE]
    /\ run' = [run EXCEPT ![r].reports =
                 [m \in DOMAIN @ \cup {n} |-> IF m = n THEN log[n] ELSE @[m]]]
    /\ UNCHANGED <<rec, epoch, log, acked, none>>

BoundTo(n, r) ==
    IF Bound THEN promised[n] = run[r].ep /\ to[n] = r /\ epoch[n] < run[r].ep
             ELSE promised[n] = run[r].ep

Adopt(n, r) ==
    /\ n \in run[r].surv /\ BoundTo(n, r)
    /\ log' = [log EXCEPT ![n] = run[r].chosen]
    /\ adopted' = [adopted EXCEPT ![n] = TRUE]
    /\ run' = [run EXCEPT ![r].adopts = @ \cup {n}]
    /\ UNCHANGED <<rec, epoch, promised, to, leads, acked, none>>

Install(n, r) ==
    /\ run[r].won /\ n \in run[r].surv /\ BoundTo(n, r) /\ epoch[n] < run[r].ep
    /\ epoch' = [epoch EXCEPT ![n] = run[r].ep]
    /\ to' = [to EXCEPT ![n] = 0]
    /\ adopted' = [adopted EXCEPT ![n] = FALSE]
    /\ leads' = [leads EXCEPT ![n] = (n = run[r].best)]
    /\ UNCHANGED <<rec, promised, log, run, acked, none>>

\* ---- the recovered group ----------------------------------------------------------------------

\* A voter released from a promise is bound to nobody.
InForce(n) == promised[n] = epoch[n] \/ to[n] = 0
VotersOf(ep) == IF \E r \in 1..Runs : run[r].won /\ run[r].ep = ep
                THEN run[CHOOSE r \in 1..Runs : run[r].won /\ run[r].ep = ep].surv ELSE {}

Write(n) ==
    /\ leads[n] /\ InForce(n) /\ Last(log[n]) # epoch[n]
    /\ log' = [log EXCEPT ![n] = Append(@, epoch[n])]
    /\ UNCHANGED <<rec, epoch, promised, to, adopted, leads, run, acked, none>>

Replicate(n, m) ==
    /\ n # m /\ leads[n] /\ InForce(n) /\ InForce(m) /\ epoch[m] = epoch[n] /\ log[m] # log[n]
    /\ log' = [log EXCEPT ![m] = log[n]]
    /\ UNCHANGED <<rec, epoch, promised, to, adopted, leads, run, acked, none>>

Ack(n) ==
    /\ leads[n] /\ InForce(n) /\ Last(log[n]) = epoch[n]
    /\ LET e == [idx |-> Len(log[n]), ep |-> epoch[n]] IN
       /\ e \notin acked
       /\ \E Q \in Majority(VotersOf(epoch[n])) :
              \A q \in Q : epoch[q] = epoch[n] /\ InForce(q) /\ Holds(q, e)
       /\ acked' = acked \cup {e}
    /\ UNCHANGED <<rec, epoch, promised, to, adopted, log, leads, run, none>>

\* The leader changes the record for a reason of its own, once in an epoch.
Change(n) ==
    /\ leads[n] /\ InForce(n) /\ rec.epoch = epoch[n]
    /\ rec.ver < 3 * Runs
    /\ rec' = [rec EXCEPT !.ver = @ + 1, !.claimed = IF KeepClaim THEN @ ELSE epoch[n]]
    /\ released' = IF heard[n] = 0 THEN released
                   ELSE released \cup {[ep |-> epoch[n], upto |-> heard[n]]}
    /\ UNCHANGED <<epoch, promised, to, adopted, log, leads, run, acked, heard>>

\* m, bound by its promise, tells its leader so.
Refuse(n, m) ==
    /\ Frees /\ leads[n] /\ InForce(n) /\ epoch[m] = epoch[n] /\ ~InForce(m) /\ heard[n] # promised[m]
    /\ heard' = [heard EXCEPT ![n] = promised[m]]
    /\ released' = IF FreeByCas THEN released
                   ELSE released \cup {[ep |-> epoch[n], upto |-> promised[m]]}
    /\ UNCHANGED <<rec, epoch, promised, to, adopted, log, leads, run, acked>>

Release(m) ==
    /\ ~InForce(m)
    /\ \E r \in released : r.ep = epoch[m] /\ promised[m] <= r.upto
    /\ to' = [to EXCEPT ![m] = 0]
    /\ adopted' = [adopted EXCEPT ![m] = FALSE]
    /\ promised' = [promised EXCEPT ![m] = IF Remember THEN @ ELSE epoch[m]]
    /\ UNCHANGED <<rec, epoch, log, leads, run, acked, heard, released>>

Next ==
    \/ \E r \in 1..Runs : Read(r) \/ Claim(r) \/ Commit(r)
    \/ \E r \in 1..Runs : \E S \in SUBSET Nodes : \E b \in S : Choose(r, S, b)
    \/ \E n \in Nodes, r \in 1..Runs : Promise(n, r) \/ Adopt(n, r) \/ Install(n, r)
    \/ \E n \in Nodes : Write(n) \/ Ack(n) \/ Change(n)
    \/ \E n, m \in Nodes : Replicate(n, m) \/ Refuse(n, m)
    \/ \E m \in Nodes : Release(m)

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------
\* No index has two acknowledged entries.
AckedAgree == \A a, b \in acked : a.idx = b.idx => a = b

\* The leader of the newest epoch holds every acknowledged entry.
LeaderComplete ==
    \A n \in Nodes : leads[n] /\ epoch[n] = rec.epoch /\ InForce(n) => \A a \in acked : Holds(n, a)

\* Whatever Min voters answer the next recovery, one of them holds each acknowledged entry.
AckSurvives ==
    \A S \in SUBSET rec.voters : Cardinality(S) >= Min => \A a \in acked : \E n \in S : Holds(n, a)

\* A recovery that starts now is promised by every voter of the record: none is held by an earlier
\* one, whatever stopped it.
NeverBlocked ==
    \A n \in rec.voters :
        WouldPromise(n, Runs + 1, (IF ClaimFirst THEN rec.claimed ELSE rec.epoch) + 1)
=============================================================================
