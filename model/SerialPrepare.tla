---------------------------- MODULE SerialPrepare ----------------------------
(***************************************************************************)
(* SERIALIZABLE in a database spread over several groups (decision OQ-79). *)
(* A transaction reads at one snapshot, as at REPEATABLE READ. If it wrote *)
(* anything, every group it read or wrote in prepares: the group looks     *)
(* whether what the transaction read there is still the newest, and holds  *)
(* it so until the outcome. The transactions are then as if each had run   *)
(* at once at its commit timestamp, or at its snapshot if it only read.    *)
(*                                                                         *)
(* Votes, outcomes and their loss are TwoPhase's: here a vote is there at  *)
(* once, an outcome comes to each group at a time of its own, and a group  *)
(* may lose its leader, and with it whatever is not in its log.            *)
(*                                                                         *)
(* Each flag removes one rule (scripts/model-check.sh).                    *)
(***************************************************************************)
EXTENDS Integers, FiniteSets

CONSTANTS
    N,          \* transactions 1..N
    GroupOf,    \* GroupOf[k]: the group of key k
    MaxTs,      \* the last timestamp
    Failures,   \* how many leaders are lost
    ReadersWait,\* a read waits for a prepared write that may be at or below its snapshot
    Validates,  \* a group that prepares looks for newer versions of what was read
    InDoubt,    \* and for others' prepared writes of it
    Holds,      \* nobody prepares a write of what a prepared transaction read
    AsksReaders,\* a group that was only read in prepares too
    LogsReads,  \* a prepare has what was read in its record
    OlderWaits, \* of two in each other's way the one with the older snapshot waits for the outcome,
    YoungerFails\* and the other is refused, once it is prepared somewhere

Two == <<1, 2>>

VARIABLES
    st,     \* "new", "open", "asks", "done" (committed), "failed"
    snap,   \* its snapshot
    reads,  \* reads[t][k]: the timestamp of the version it saw, or None
    writes, \* keys
    com,    \* its commit timestamp
    votes,  \* votes[t][g]: at which timestamp the group prepared, or None
    prep,   \* pairs t, g: prepared there, and the outcome not applied
    held,   \* the same, of those whose reads the group knows
    vers,   \* the versions of the keys: key, timestamp, writer
    clock,  \* the groups' clocks
    lost    \* leaders so far

vars == <<st, snap, reads, writes, com, votes, prep, held, vers, clock, lost>>

T == 1..N
K == DOMAIN GroupOf
G == {GroupOf[k] : k \in K}
None == -1
Max(S) == CHOOSE x \in S : \A y \in S : y <= x
Read(t) == {k \in K : reads[t][k] # None}
In(S, g) == {k \in S : GroupOf[k] = g}
Parts(t) == {GroupOf[k] : k \in writes[t] \cup (IF AsksReaders THEN Read(t) ELSE {})}

Init ==
    /\ st = [t \in T |-> "new"] /\ snap = [t \in T |-> 0] /\ com = [t \in T |-> 0]
    /\ reads = [t \in T |-> [k \in K |-> None]] /\ writes = [t \in T |-> {}]
    /\ votes = [t \in T |-> [g \in G |-> None]] /\ prep = {} /\ held = {}
    /\ vers = {[k |-> k, ts |-> 0, by |-> 0] : k \in K}
    /\ clock = [g \in G |-> 0] /\ lost = 0

\* Any will do: that it is not too old is CommitWait's matter.
Begin(t) ==
    /\ st[t] = "new" /\ st' = [st EXCEPT ![t] = "open"]
    /\ \E s \in 0..MaxTs - 1 : snap' = [snap EXCEPT ![t] = s]
    /\ UNCHANGED <<reads, writes, com, votes, prep, held, vers, clock, lost>>

Follow(g, ts) == clock' = [clock EXCEPT ![g] = Max({@, ts})]

ReadKey(t, k) ==
    /\ st[t] = "open" /\ k \notin Read(t) \cup writes[t]
    /\ ReadersWait => \A u \in T \ {t} :
        ~(<<u, GroupOf[k]>> \in prep /\ k \in writes[u] /\ votes[u][GroupOf[k]] <= snap[t])
    /\ LET seen == {v \in vers : v.k = k /\ v.ts <= snap[t]}
       IN reads' = [reads EXCEPT ![t][k] = Max({v.ts : v \in seen})]
    /\ Follow(GroupOf[k], snap[t])
    /\ UNCHANGED <<st, snap, writes, com, votes, prep, held, vers, lost>>

Locked(t, k) == \E u \in T \ {t} :
    k \in writes[u] /\ (st[u] \in {"open", "asks"} \/ <<u, GroupOf[k]>> \in prep)
Newer(t, k) == \E v \in vers : v.k = k /\ v.by # t /\ v.ts > snap[t]

\* The first updater wins, as at REPEATABLE READ.
WriteKey(t, k) ==
    /\ st[t] = "open" /\ k \notin writes[t] /\ ~Locked(t, k)
    /\ IF Newer(t, k)
        THEN st' = [st EXCEPT ![t] = "failed"] /\ UNCHANGED <<writes, clock>>
        ELSE writes' = [writes EXCEPT ![t] = @ \cup {k}] /\ Follow(GroupOf[k], snap[t]) /\ UNCHANGED st
    /\ UNCHANGED <<snap, reads, com, votes, prep, held, vers, lost>>

Commit(t) ==
    /\ st[t] = "open"
    /\ IF writes[t] = {}
        THEN st' = [st EXCEPT ![t] = "done"] /\ com' = [com EXCEPT ![t] = snap[t]]
        ELSE st' = [st EXCEPT ![t] = "asks"] /\ UNCHANGED com
    /\ UNCHANGED <<snap, reads, writes, votes, prep, held, vers, clock, lost>>

\* Those whose outcome is not known, and matters to t: it writes what t read, or read what t writes.
InTheWay(t, g) ==
    {u \in T \ {t} :
        \/ InDoubt /\ <<u, g>> \in prep /\ writes[u] \cap In(Read(t), g) # {}
        \/ Holds /\ <<u, g>> \in held /\ Read(u) \cap In(writes[t], g) # {}}
Older(t, u) == snap[t] < snap[u] \/ (snap[t] = snap[u] /\ t < u)
\* Nobody waits for one that is prepared nowhere, so it may wait for any.
Waits(t, u) == OlderWaits /\ (Older(t, u) \/ (\A g \in G : votes[t][g] = None) \/ ~YoungerFails)
Overtaken(t, g) == Validates /\ \E k \in In(Read(t), g) : Newer(t, k)
Refused(t, g) == Overtaken(t, g) \/ \E u \in InTheWay(t, g) : ~Waits(t, u)
\* Not yet where it has to wait.
Asked(t, g) ==
    /\ st[t] = "asks" /\ g \in Parts(t) /\ votes[t][g] = None
    /\ Refused(t, g) \/ InTheWay(t, g) = {}

Prepare(t, g) ==
    /\ Asked(t, g)
    /\ IF ~Refused(t, g)
        THEN /\ clock[g] < MaxTs /\ clock' = [clock EXCEPT ![g] = @ + 1]
             /\ votes' = [votes EXCEPT ![t][g] = clock[g] + 1]
             /\ prep' = prep \cup {<<t, g>>} /\ held' = held \cup {<<t, g>>} /\ UNCHANGED st
        ELSE st' = [st EXCEPT ![t] = "failed"] /\ UNCHANGED <<clock, votes, prep, held>>
    /\ UNCHANGED <<snap, reads, writes, com, vers, lost>>

Decided(t) == st[t] = "asks" /\ \A g \in Parts(t) : votes[t][g] # None
Decide(t) ==
    /\ Decided(t)
    /\ st' = [st EXCEPT ![t] = "done"]
    /\ com' = [com EXCEPT ![t] = Max({votes[t][g] : g \in Parts(t)})]
    /\ UNCHANGED <<snap, reads, writes, votes, prep, held, vers, clock, lost>>

New(t, S) == {[k |-> k, ts |-> com[t], by |-> t] : k \in S}

Apply(t, g) ==
    /\ st[t] \in {"done", "failed"} /\ <<t, g>> \in prep
    /\ prep' = prep \ {<<t, g>>} /\ held' = held \ {<<t, g>>}
    /\ IF st[t] = "done"
        THEN vers' = vers \cup New(t, In(writes[t], g)) /\ Follow(g, com[t])
        ELSE UNCHANGED <<vers, clock>>
    /\ UNCHANGED <<st, snap, reads, writes, com, votes, lost>>

\* What was not prepared there is gone. The next leader's clock is not behind.
Lose(g) ==
    /\ lost < Failures /\ lost' = lost + 1
    /\ LET there(t) == g \in {GroupOf[k] : k \in writes[t] \cup Read(t)}
       IN st' = [t \in T |-> IF st[t] \in {"open", "asks"} /\ there(t) /\ votes[t][g] = None
                             THEN "failed" ELSE st[t]]
    /\ held' = IF LogsReads THEN held ELSE {h \in held : h[2] # g}
    /\ UNCHANGED <<snap, reads, writes, com, votes, prep, vers, clock>>

Next ==
    \/ \E t \in T : \/ Begin(t) \/ Commit(t) \/ Decide(t)
                    \/ \E k \in K : ReadKey(t, k) \/ WriteKey(t, k)
                    \/ \E g \in G : Prepare(t, g) \/ Apply(t, g)
    \/ \E g \in G : Lose(g)

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ st \in [T -> {"new", "open", "asks", "done", "failed"}]
    /\ held \subseteq prep /\ \A t \in T : writes[t] \subseteq K

\* All that is committed, in the groups that know of it and in the others.
All == vers \cup UNION {New(t, writes[t]) : t \in {u \in T : st[u] = "done"}}

\* Each saw what it would have seen at its place in the order of the timestamps: nobody else's commit lies
\* between what it read and that.
Serial == \A t \in T : st[t] = "done" =>
    \A k \in Read(t) : ~\E v \in All : v.k = k /\ v.by # t /\ v.ts > reads[t][k] /\ v.ts <= com[t]
\* And the versions of a key are in an order.
OneWriter == \A v, w \in All : v.k = w.k /\ v.ts = w.ts => v = w

\* Nobody waits for ever: while one asks, somebody can go on.
NoneStuck == (\E t \in T : st[t] = "asks") =>
    \E t \in T : \/ Decided(t)
                  \/ \E g \in G : Asked(t, g) \/ (<<t, g>> \in prep /\ st[t] \in {"done", "failed"})
\* Of transactions in each other's way one commits.
OneCommits == lost = 0 => \E t \in T : st[t] # "failed"
=============================================================================
