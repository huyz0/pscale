------------------------------- MODULE LogBase -------------------------------
(***************************************************************************)
(* A log that loses its first entries, and a member that lacks them        *)
(* (decision OQ-58, AC-43 of several nodes).                               *)
(*                                                                         *)
(* The object store has every entry a node drops, so a restart needs only  *)
(* what is left. A leader whose log no longer reaches back to what a       *)
(* member lacks sends no data: it tells the member where its own log       *)
(* begins, and the member drops all it has and begins there too.           *)
(*                                                                         *)
(* An election and an append are one atomic step. What outlives them is    *)
(* what the member once said it holds in a term (acks), which its leader   *)
(* counts whenever it likes, and the order to begin anew (orders), which   *)
(* may arrive late, twice or never. A node forgets its commit index when   *)
(* it restarts, not its log.                                               *)
(*                                                                         *)
(* log[n] is written in full; the first base[n] entries of it are what the *)
(* node takes from the store. The flags remove one rule each, and TLC      *)
(* must then find a violation (scripts/model-check.sh).                    *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    Nodes,
    MaxTerm,
    MaxLog,
    PurgeCommitted, \* design: TRUE; FALSE drops entries that may yet be overwritten
    DropAll,        \* design: TRUE; FALSE keeps what a member has after the new beginning
    HeedCommit,     \* design: TRUE; FALSE obeys an order to begin before the commit index
    HeedTerm        \* design: TRUE; FALSE obeys the leader of an earlier term

VARIABLES
    term, role, log,
    base,       \* node -> how many first entries it dropped
    commit,     \* node -> its commit index
    acks,       \* node -> term -> how much of that term's leader's log it said it holds
    orders,     \* sent: [term, base, last], the entries up to base and the term of the last
    chosen      \* every entry some leader committed: [idx, term]

vars == <<term, role, log, base, commit, acks, orders, chosen>>

Quorums == {Q \in SUBSET Nodes : 2 * Cardinality(Q) > Cardinality(Nodes)}
Min(a, b) == IF a < b THEN a ELSE b
Max(a, b) == IF a > b THEN a ELSE b
LastTerm(l) == IF l = <<>> THEN 0 ELSE l[Len(l)]
UpToDate(a, b) == LastTerm(a) > LastTerm(b) \/ (LastTerm(a) = LastTerm(b) /\ Len(a) >= Len(b))

\* An entry is its term: one leader writes at one index once.
Init ==
    /\ term = [n \in Nodes |-> 0]
    /\ role = [n \in Nodes |-> "F"]
    /\ log = [n \in Nodes |-> <<>>]
    /\ base = [n \in Nodes |-> 0]
    /\ commit = [n \in Nodes |-> 0]
    /\ acks = [n \in Nodes |-> [t \in 1..MaxTerm |-> 0]]
    /\ orders = {}
    /\ chosen = {}

\* The leader appends an entry of its own at once, as Raft's does.
Elect(n, Q) ==
    /\ role[n] = "F" /\ n \in Q /\ Len(log[n]) < MaxLog
    /\ \E t \in (term[n] + 1)..MaxTerm :
        /\ \A q \in Q : term[q] < t /\ UpToDate(log[n], log[q])
        /\ term' = [q \in Nodes |-> IF q \in Q THEN t ELSE term[q]]
        /\ log' = [log EXCEPT ![n] = Append(@, t)]
        /\ acks' = [acks EXCEPT ![n][t] = Len(log[n]) + 1]
    /\ role' = [q \in Nodes |-> IF q = n THEN "L" ELSE IF q \in Q THEN "F" ELSE role[q]]
    /\ UNCHANGED <<base, commit, orders, chosen>>

Write(n) ==
    /\ role[n] = "L" /\ Len(log[n]) < MaxLog
    /\ log' = [log EXCEPT ![n] = Append(@, term[n])]
    /\ acks' = [acks EXCEPT ![n][term[n]] = Len(log[n]) + 1]
    /\ UNCHANGED <<term, role, base, commit, orders, chosen>>

\* m takes n's entries up to k, all after an entry that n still knows the term of.
AppendTo(n, m, k) ==
    /\ role[n] = "L" /\ n # m /\ term[m] <= term[n]
    /\ \E p \in base[n]..(k - 1) :
        /\ Len(log[m]) >= p /\ base[m] <= p
        /\ p > 0 => log[m][p] = log[n][p]
    /\ LET new == SubSeq(log[n], 1, k)
           has == Len(log[m]) >= k /\ SubSeq(log[m], 1, k) = new
       IN log' = [log EXCEPT ![m] = IF has THEN @ ELSE new]
    /\ term' = [term EXCEPT ![m] = term[n]]
    /\ role' = [role EXCEPT ![m] = "F"]
    /\ acks' = [acks EXCEPT ![m][term[n]] = Max(@, k)]
    /\ commit' = [commit EXCEPT ![m] = Max(@, Min(commit[n], k))]
    /\ UNCHANGED <<base, orders, chosen>>

\* A leader commits an entry of its own term that a quorum said it holds.
Commit(n, i) ==
    /\ role[n] = "L" /\ i > commit[n] /\ i <= Len(log[n]) /\ log[n][i] = term[n]
    /\ \E Q \in Quorums : \A q \in Q : acks[q][term[n]] >= i
    /\ commit' = [commit EXCEPT ![n] = i]
    /\ chosen' = chosen \cup {[idx |-> j, term |-> log[n][j]] : j \in (commit[n] + 1)..i}
    /\ UNCHANGED <<term, role, log, base, acks, orders>>

\* What was committed is folded into files, and the log goes up to there.
Purge(n, b) ==
    /\ b > base[n] /\ b <= (IF PurgeCommitted THEN commit[n] ELSE Len(log[n]))
    /\ base' = [base EXCEPT ![n] = b]
    /\ UNCHANGED <<term, role, log, commit, acks, orders, chosen>>

\* The leader does not reach back far enough for somebody.
Order(n) ==
    /\ role[n] = "L" /\ base[n] > 0
    /\ orders' = orders \cup {[term |-> term[n], upto |-> SubSeq(log[n], 1, base[n])]}
    /\ UNCHANGED <<term, role, log, base, commit, acks, chosen>>

Obey(m, o) ==
    LET b == Len(o.upto)
        \* What it dropped itself it has no term of.
        has == base[m] <= b /\ Len(log[m]) >= b /\ log[m][b] = o.upto[b]
        old == b <= commit[m]
        rest == IF DropAll THEN <<>> ELSE SubSeq(log[m], b + 1, Len(log[m]))
        anew == ~has /\ ~(old /\ HeedCommit)
    IN
    /\ o \in orders /\ ~(role[m] = "L" /\ term[m] = o.term)
    /\ HeedTerm => term[m] <= o.term
    /\ term' = [term EXCEPT ![m] = Max(@, o.term)]
    /\ role' = [role EXCEPT ![m] = "F"]
    /\ log' = [log EXCEPT ![m] = IF anew THEN o.upto \o rest ELSE @]
    /\ base' = [base EXCEPT ![m] = IF anew THEN b ELSE @]
    /\ commit' = [commit EXCEPT ![m] = IF HeedCommit THEN Max(@, b) ELSE b]
    /\ acks' = [acks EXCEPT ![m][o.term] = Max(@, Max(b, commit[m]))]
    /\ UNCHANGED <<orders, chosen>>

Restart(n) ==
    /\ commit' = [commit EXCEPT ![n] = base[n]]
    /\ role' = [role EXCEPT ![n] = "F"]
    /\ UNCHANGED <<term, log, base, acks, orders, chosen>>

Next ==
    \/ \E n \in Nodes : Write(n) \/ Order(n) \/ Restart(n)
    \/ \E n \in Nodes, Q \in Quorums : Elect(n, Q)
    \/ \E n, m \in Nodes, k \in 1..MaxLog : k <= Len(log[n]) /\ AppendTo(n, m, k)
    \/ \E n \in Nodes, i \in 1..MaxLog : Commit(n, i) \/ Purge(n, i)
    \/ \E m \in Nodes, o \in orders : Obey(m, o)

Spec == Init /\ [][Next]_vars
Symmetry == Permutations(Nodes)

-----------------------------------------------------------------------------
\* One entry is committed at an index, whoever led.
OneChosen == \A a, b \in chosen : a.idx = b.idx => a = b

\* A leader has every entry committed in an earlier term, in its log or in the store.
LeaderHas ==
    \A n \in Nodes, c \in chosen :
        (role[n] = "L" /\ \A m \in Nodes : term[m] <= term[n])
            => Len(log[n]) >= c.idx /\ log[n][c.idx] = c.term

\* What a node applied, and what it takes from the store, is what was committed.
AppliedIsChosen ==
    \A n \in Nodes : \A i \in 1..Max(commit[n], base[n]) :
        i <= Len(log[n]) /\ [idx |-> i, term |-> log[n][i]] \in chosen

\* No later entry is of an earlier term: what is left in a log followed what is before it.
Ordered == \A n \in Nodes : \A i \in 2..Len(log[n]) : log[n][i - 1] <= log[n][i]

Safe == OneChosen /\ LeaderHas /\ AppliedIsChosen
=============================================================================
