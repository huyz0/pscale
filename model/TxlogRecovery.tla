---------------------------- MODULE TxlogRecovery ----------------------------
(***************************************************************************)
(* One txlog group: Raft replication on six voters with a majority commit, *)
(* and the S3-fenced recovery that restores the group after AZ+1           *)
(* (docs/design/az-safety-and-reliability.md section 2, decision OQ-12).   *)
(*                                                                         *)
(* Raft is abstracted the usual way: an election and a log copy are each   *)
(* one atomic step. Failures: any node may be lost for good, within the    *)
(* fault budget of the current configuration (a majority minus one, so     *)
(* three of six, one of three). Recovery may start on suspicion alone, so  *)
(* the nodes it leaves out may be alive and partitioned: that is the       *)
(* returning old leader. Two recoverers may race. A node left out of the  *)
(* new configuration is never told of it, the worst case.                  *)
(*                                                                         *)
(* Recovery, as the design states it:                                      *)
(*   prepare: >= MinRecoverers voters of the current configuration each    *)
(*            persist a promise to refuse the old configuration, then      *)
(*            report their logs;                                           *)
(*   commit:  every reporter persists the most up-to-date reported log,    *)
(*            then the recoverer installs the new configuration (the       *)
(*            reporters) by CAS on the S3 config record, with a term above *)
(*            every reported term, and makes the reporter whose log that   *)
(*            was its leader. Atomic here: nothing else can reach the      *)
(*            reporters in between, because they have promised.            *)
(*                                                                         *)
(* The flags exist to prove the checks can fail: each one, set the wrong   *)
(* way, removes one rule of the design, and TLC must then find a lost      *)
(* acknowledged commit (scripts/model-check.sh runs both).                 *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    Nodes,          \* the six voters of the initial configuration
    MaxTerm,        \* bounds for the state space
    MaxLog,
    MaxVal,
    MaxEpoch,       \* configuration epochs, that is, recoveries
    MaxLost,        \* nodes lost in total
    MinRecoverers,  \* design: 3
    UsePromise,     \* design: TRUE
    WeakQuorum,     \* design: FALSE; TRUE commits on half, 3 of 6
    AdoptBest,      \* design: TRUE; every reporter persists the chosen log
    CurrentTermCommit, \* Raft: TRUE; a leader acks only an entry of its own term
    SharePromises   \* TRUE: racing recoverers may share survivors; FALSE keeps
                    \* them disjoint, a smaller state space for CI

VARIABLES
    term,       \* node -> current term
    role,       \* node -> "F" or "L"
    log,        \* node -> sequence of [term, val]
    epoch,      \* node -> configuration epoch it operates under
    voters,     \* node -> voter set of that configuration
    promised,   \* node -> epoch it has promised; it refuses anything older
    lost,       \* nodes gone for good
    s3,         \* the config record on S3: [epoch, voters]
    pending,    \* prepared recoveries: [base, S, logs, maxTerm]
    acked,      \* commits acknowledged to a client: [idx, term, val]
    nextVal

vars == <<term, role, log, epoch, voters, promised, lost, s3, pending, acked, nextVal>>

Alive == Nodes \ lost
Majority(S) == Cardinality(S) \div 2 + 1
CommitSize(S) == IF WeakQuorum THEN Cardinality(S) \div 2 ELSE Majority(S)
Quorums(S) == {Q \in SUBSET S : Cardinality(Q) >= CommitSize(S)}
\* Elections use the smallest quorums only, to keep the state space
\* checkable. That is the adversarial choice: the nodes a larger quorum
\* would also depose stay free to act on their old term.
MinQuorums(S) == {Q \in SUBSET S : Cardinality(Q) = CommitSize(S)}
\* Losses the configuration tolerates: a majority minus one, so that the
\* survivors still meet every majority (4 + 3 > 6; 2 + 2 > 3).
Tolerance(S) == Majority(S) - 1

LastTerm(l) == IF l = <<>> THEN 0 ELSE l[Len(l)].term
UpToDate(a, b) == LastTerm(a) > LastTerm(b) \/ (LastTerm(a) = LastTerm(b) /\ Len(a) >= Len(b))
Entry(l, i) == [idx |-> i, term |-> l[i].term, val |-> l[i].val]
InLog(e, n) == Len(log[n]) >= e.idx /\ log[n][e.idx].term = e.term /\ log[n][e.idx].val = e.val
\* A node accepts a message from a sender's configuration only if it has not
\* promised a newer one.
Accepts(m, ep) == ~UsePromise \/ promised[m] <= ep

Init ==
    /\ term = [n \in Nodes |-> 0]
    /\ role = [n \in Nodes |-> "F"]
    /\ log = [n \in Nodes |-> <<>>]
    /\ epoch = [n \in Nodes |-> 0]
    /\ voters = [n \in Nodes |-> Nodes]
    /\ promised = [n \in Nodes |-> 0]
    /\ lost = {}
    /\ s3 = [epoch |-> 0, voters |-> Nodes]
    /\ pending = {}
    /\ acked = {}
    /\ nextVal = 1

\* An election, atomically: a quorum of n's configuration grants n its vote
\* at some term t above all of theirs. A candidate may have timed out
\* several times first, so t may skip terms: that is what lets a later
\* leader overwrite an entry an earlier one counted.
Elect(n, Q) ==
    /\ n \in Alive /\ role[n] = "F" /\ n \in voters[n]
    /\ Q \in MinQuorums(voters[n]) /\ n \in Q /\ Q \subseteq Alive
    /\ \E t \in (term[n] + 1)..MaxTerm :
        /\ \A q \in Q : /\ term[q] < t
                        /\ epoch[q] = epoch[n]
                        /\ Accepts(q, epoch[n])
                        /\ UpToDate(log[n], log[q])
        /\ term' = [q \in Nodes |-> IF q \in Q THEN t ELSE term[q]]
    /\ role' = [q \in Nodes |-> IF q = n THEN "L" ELSE IF q \in Q THEN "F" ELSE role[q]]
    /\ UNCHANGED <<log, epoch, voters, promised, lost, s3, pending, acked, nextVal>>

ClientWrite(n) ==
    /\ n \in Alive /\ role[n] = "L" /\ Accepts(n, epoch[n])
    /\ Len(log[n]) < MaxLog /\ nextVal <= MaxVal
    /\ log' = [log EXCEPT ![n] = Append(@, [term |-> term[n], val |-> nextVal])]
    /\ nextVal' = nextVal + 1
    /\ UNCHANGED <<term, role, epoch, voters, promised, lost, s3, pending, acked>>

\* AppendEntries from leader n to m, accepted in full: m adopts n's log.
Replicate(n, m) ==
    /\ n \in Alive /\ m \in Alive /\ n # m
    /\ role[n] = "L" /\ m \in voters[n]
    /\ term[m] <= term[n] /\ epoch[m] <= epoch[n] /\ Accepts(m, epoch[n])
    /\ log[m] # log[n]
    /\ log' = [log EXCEPT ![m] = log[n]]
    /\ term' = [term EXCEPT ![m] = term[n]]
    /\ role' = [role EXCEPT ![m] = "F"]
    /\ UNCHANGED <<epoch, voters, promised, lost, s3, pending, acked, nextVal>>

\* The leader acknowledges entry i of its own term once a quorum of its own
\* term holds it: a node already in a later term would refuse its appends,
\* so it does not count.
Ack(n, i) ==
    /\ n \in Alive /\ role[n] = "L" /\ Accepts(n, epoch[n])
    /\ i \in 1..Len(log[n]) /\ (CurrentTermCommit => log[n][i].term = term[n])
    /\ Entry(log[n], i) \notin acked
    /\ \E Q \in Quorums(voters[n]) :
          /\ Q \subseteq Alive
          /\ \A q \in Q : term[q] = term[n] /\ Len(log[q]) >= i /\ log[q][i] = log[n][i]
    /\ acked' = acked \cup {Entry(log[n], i)}
    /\ UNCHANGED <<term, role, log, epoch, voters, promised, lost, s3, pending, nextVal>>

Lose(n) ==
    /\ n \in Alive /\ Cardinality(lost) < MaxLost
    /\ Cardinality((lost \cup {n}) \cap s3.voters) <= Tolerance(s3.voters)
    /\ lost' = lost \cup {n}
    /\ UNCHANGED <<term, role, log, epoch, voters, promised, s3, pending, acked, nextVal>>

MaxOf(S) == CHOOSE x \in S : \A y \in S : x >= y

RecoverPrepare(S) ==
    /\ s3.epoch < MaxEpoch
    /\ S \subseteq Alive \cap s3.voters
    /\ Cardinality(S) >= MinRecoverers
    \* With SharePromises a survivor may promise to several racing
    \* recoverers of one epoch; the S3 CAS picks one. The promise is
    \* recorded either way; only UsePromise makes it refuse the old
    \* configuration (Accepts).
    /\ \A s \in S : promised[s] <= s3.epoch + (IF SharePromises THEN 1 ELSE 0)
    /\ promised' = [n \in Nodes |-> IF n \in S THEN s3.epoch + 1 ELSE promised[n]]
    /\ pending' = pending \cup {[base |-> s3.epoch, S |-> S,
                                 logs |-> [s \in S |-> log[s]],
                                 maxTerm |-> MaxOf({term[s] : s \in S})]}
    /\ UNCHANGED <<term, role, log, epoch, voters, lost, s3, acked, nextVal>>

RecoverCommit(p, l) ==
    /\ p \in pending
    /\ s3.epoch = p.base                      \* the If-Match CAS
    /\ p.maxTerm < MaxTerm
    /\ l \in p.S /\ l \in Alive
    /\ \A s \in p.S : UpToDate(p.logs[l], p.logs[s])
    /\ s3' = [epoch |-> p.base + 1, voters |-> p.S]
    /\ pending' = pending \ {p}
    /\ term' = [n \in Nodes |-> IF n \in p.S THEN p.maxTerm + 1 ELSE term[n]]
    /\ role' = [n \in Nodes |-> IF n = l THEN "L" ELSE IF n \in p.S THEN "F" ELSE role[n]]
    /\ log' = [n \in Nodes |-> IF n \in p.S /\ AdoptBest THEN p.logs[l]
                              ELSE IF n = l THEN p.logs[l] ELSE log[n]]
    /\ epoch' = [n \in Nodes |-> IF n \in p.S THEN p.base + 1 ELSE epoch[n]]
    /\ voters' = [n \in Nodes |-> IF n \in p.S THEN p.S ELSE voters[n]]
    /\ UNCHANGED <<promised, lost, acked, nextVal>>

\* A recovery whose CAS lost the race is abandoned.
RecoverAbandon(p) ==
    /\ p \in pending /\ s3.epoch # p.base
    /\ pending' = pending \ {p}
    /\ UNCHANGED <<term, role, log, epoch, voters, promised, lost, s3, acked, nextVal>>

Next ==
    \/ \E n \in Nodes, Q \in SUBSET Nodes : Elect(n, Q)
    \/ \E n \in Nodes : ClientWrite(n) \/ Lose(n)
    \/ \E n, m \in Nodes : Replicate(n, m)
    \/ \E n \in Nodes, i \in 1..MaxLog : Ack(n, i)
    \/ \E S \in SUBSET Nodes : RecoverPrepare(S)
    \/ \E p \in pending, l \in Nodes : RecoverCommit(p, l) \/ RecoverAbandon(p)

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------
\* No two different commits are acknowledged at one index.
AckedAgree == \A a, b \in acked : a.idx = b.idx => a = b

\* Every acknowledged commit is held by a live voter of the current
\* configuration, the only nodes that can still carry it forward.
AckSurvives ==
    \A a \in acked : \E n \in Alive \cap s3.voters : epoch[n] = s3.epoch /\ InLog(a, n)

\* A leader of the current configuration, of a later term than a commit,
\* holds that commit: whatever it replicates next cannot erase one.
LeaderComplete ==
    \A n \in Alive :
        (role[n] = "L" /\ epoch[n] = s3.epoch)
            => \A a \in acked : a.term < term[n] => InLog(a, n)

NoLostAck == AckedAgree /\ AckSurvives /\ LeaderComplete

TypeOK ==
    /\ term \in [Nodes -> 0..MaxTerm]
    /\ role \in [Nodes -> {"F", "L"}]
    /\ lost \subseteq Nodes
    /\ s3.epoch \in 0..MaxEpoch
=============================================================================
