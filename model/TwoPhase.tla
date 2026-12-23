------------------------------- MODULE TwoPhase -------------------------------
(***************************************************************************)
(* One transaction T that writes in several txlog groups, and a reader R   *)
(* with one snapshot over the same groups (decision OQ-65). Each group is  *)
(* one totally ordered log, which TxlogRecovery justifies: what a leader   *)
(* appends becomes durable only while it leads, and the next leader starts *)
(* from what is durable. A deposed leader does not know it is deposed: it  *)
(* goes on answering messages from its memory.                             *)
(*                                                                         *)
(* The protocol. T has a branch in each group, which lives in the memory   *)
(* of the leader that opened it and is named by that leader's term. The    *)
(* first group, K, decides; the leader K's branch was opened at is T's     *)
(* coordinator.                                                            *)
(*   1. The coordinator asks every group to prepare. A prepare is a log    *)
(*      record with a timestamp above every snapshot the group served.     *)
(*      A write that T did not wait for may come after the question to     *)
(*      prepare: that says how many there are, and waits for them.         *)
(*   2. T is committed once every prepare is durable, at the highest       *)
(*      prepare timestamp. The client is answered then.                    *)
(*   3. K logs the outcome. Only then does it tell the others, each of     *)
(*      which logs it, forgets T and says so. K forgets T once all have.   *)
(*   4. A new leader of K that finds a prepare without an outcome asks     *)
(*      every group. A group without a prepare says no, which ends its     *)
(*      branch; so "no" is final.                                          *)
(*   5. A group left with a prepare asks K. K without a record says abort. *)
(* "No", "abort" and "resolved" follow from having no record of T. They    *)
(* count only from a leader whose term is at least the one T's branch      *)
(* there was opened in, that has a durable record of its own term, and     *)
(* with no record of T on its way: any other may not know.                 *)
(*                                                                         *)
(* Messages are never removed, so each may be lost, late or repeated.      *)
(* Each flag removes one rule (scripts/model-check.sh).                    *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Others,            \* the groups besides K
    MaxTerm,           \* leaders per group
    MaxChanges,        \* leader changes in total
    MaxSnap,           \* R's snapshot is at most this
    MaxSkew,           \* clocks start up to this far apart
    UseMax,            \* commit at the highest prepare timestamp, not K's
    LogFirst,          \* tell the others only once K's outcome is durable
    KeepUntilAcked,    \* K forgets only once every group resolved
    NoEndsBranch,      \* a group that says no ends its branch
    SilentInLog,       \* no answer while the prepare is in the log, not yet durable
    VoteTerm,          \* "no" only from a leader of the branch's term or later
    AckTerm,           \* "resolved" only from such a leader
    InquireTerm,       \* K's "abort" only from such a leader
    AbortDurable,      \* tell the client "aborted" only once that is final
    WaitPrepared,      \* a read at or above a prepare waits for the outcome
    ObserveRead,       \* a group's clock follows the snapshots it serves
    LogAbortFirst,     \* and an abort likewise
    AckLogged,         \* a group says "resolved" only once its outcome is durable
    SilentK,           \* K answers no inquiry while its branch is open or its prepare in the log
    AnswerReady,       \* no, abort and resolved only from a leader with a durable record of its term
    LeaderFloor,       \* and so does its next leader's
    Posted,            \* groups T sends a write to and does not wait for it
    CountWrites        \* a group prepares only once it has all the writes it is told of

K == "k"
Groups == {K} \union Others
Terms == 1..MaxTerm
None == 0

VARIABLES
    late,     \* the groups whose write is still on its way
    due,      \* group -> commit timestamp of the outcome on its way
    ready,    \* group -> term -> that leader has a durable record of its own term
    stray,    \* group -> an earlier leader's prepare that is in too few logs, and may come back
    term,     \* group -> term of its newest leader
    changes,  \* leader changes so far
    mem,      \* group -> term -> what that leader knows of T
    log,      \* group -> what the log says of T: "none", "prepared", "committed"
    pts,      \* group -> T's prepare timestamp there, once logged or on its way
    cts,      \* group -> T's commit timestamp there, once resolved
    out,      \* group -> outcome logged there: "none", "commit", "abort"
    born,     \* group -> term of the leader T's branch was opened at
    hlc,      \* group -> the newest timestamp its leader issued or observed
    served,   \* group -> the highest snapshot it served
    asked,    \* the coordinator has begun the commit
    told,     \* what the client was told
    msgs,     \* every message ever sent
    snap,     \* R's snapshot
    seen      \* group -> what R saw: "no", "old", "new"

vars == <<late, ready, stray, due, term, changes, mem, log, pts, cts, out, born, hlc, served, asked, told, msgs, snap, seen>>

States == {"none", "active", "logging", "prepared", "committed", "dead", "committing", "aborting"}

Msg == [type : {"prepare", "status", "no", "abort", "inquire"}, g : Groups]
  \union [type : {"yes", "commit", "ack"}, g : Groups, ts : 0..(MaxSnap + MaxSkew + 2)]

Init ==
    /\ late = Posted
    /\ due = [g \in Groups |-> 0]
    /\ ready = [g \in Groups |-> [t \in Terms |-> t = 1]]
    /\ stray = [g \in Groups |-> FALSE]
    /\ term = [g \in Groups |-> 1]
    /\ changes = 0
    /\ mem = [g \in Groups |-> [t \in Terms |-> "none"]]
    /\ log = [g \in Groups |-> "none"]
    /\ pts = [g \in Groups |-> None]
    /\ cts = [g \in Groups |-> None]
    /\ out = [g \in Groups |-> "none"]
    /\ born = [g \in Groups |-> None]
    /\ hlc \in [Groups -> 0..MaxSkew]
    /\ served = [g \in Groups |-> 0]
    /\ asked = FALSE
    /\ told = "none"
    /\ msgs = {}
    /\ snap = None
    /\ seen = [g \in Groups |-> "no"]

Max(a, b) == IF a >= b THEN a ELSE b
MaxOf(S) == CHOOSE x \in S : \A y \in S : x >= y

Leads(g, t) == t = term[g]
\* An answer about T from leader t of g counts.
Knows(g, t) == born[g] # None /\ t >= born[g]
\* ... and so does its having no record.
Settled(g, t) == AnswerReady => ready[g][t]
Coordinator == born[K]

Set(g, t, s) == mem' = [mem EXCEPT ![g][t] = s]

---------------------------------------------------------------------------
\* Leadership.

\* A new leader. The old one's record on its way is durable, or in too few logs. A prepare of that
\* kind may still come back with the leader after this one, unless this one makes a record of its
\* own durable first (Raft's figure 8). A lost outcome is decided again, so it is not tracked.
ChangeLeader(g) ==
    /\ changes < MaxChanges /\ term[g] < MaxTerm
    /\ changes' = changes + 1
    /\ term' = [term EXCEPT ![g] = @ + 1]
    /\ \E kept \in BOOLEAN :
        LET m == mem[g][term[g]]
            prep == m = "logging" \/ stray[g]
            l == IF ~kept THEN log[g] ELSE IF prep THEN "prepared"
                 ELSE IF m = "committing" /\ g = K THEN "committed" ELSE "none"
            f == IF l = "prepared" THEN pts[g] ELSE 0
        IN /\ (kept => prep \/ m \in {"committing", "aborting"})
           /\ log' = [log EXCEPT ![g] = l]
           /\ out' = [out EXCEPT ![g] = IF ~kept \/ prep THEN @
                          ELSE IF m = "committing" THEN "commit" ELSE "abort"]
           /\ cts' = [cts EXCEPT ![g] = IF kept /\ m = "committing" THEN due[g] ELSE @]
           /\ mem' = [mem EXCEPT ![g][term[g] + 1] = l]
           /\ stray' = [stray EXCEPT ![g] = prep /\ ~kept]
           /\ hlc' = [hlc EXCEPT ![g] = IF LeaderFloor THEN Max(f, served[g]) ELSE f]
    /\ UNCHANGED <<late, ready, due, pts, born, served, asked, told, msgs, snap, seen>>

\* A record of the new leader's own term is durable, and with it all before it.
BecomeReady(g) ==
    /\ ~ready[g][term[g]]
    /\ ready' = [ready EXCEPT ![g][term[g]] = TRUE]
    /\ stray' = [stray EXCEPT ![g] = FALSE]
    /\ UNCHANGED <<late, due, term, changes, mem, log, pts, cts, out, born, hlc, served, asked, told, msgs, snap, seen>>

\* The outcome a leader logged is durable.
DurableOut(g) ==
    /\ LET m == mem[g][term[g]] IN
       /\ m \in {"committing","aborting"}
       /\ log' = [log EXCEPT ![g] = IF m = "committing" /\ g = K THEN "committed" ELSE "none"]
       /\ Set(g, term[g], IF m = "aborting" THEN "dead" ELSE IF g = K THEN "committed" ELSE "none")
       /\ out' = [out EXCEPT ![g] = IF m = "committing" THEN "commit" ELSE "abort"]
       /\ cts' = [cts EXCEPT ![g] = IF m = "committing" THEN due[g] ELSE @]
    /\ UNCHANGED <<late, ready, stray, due, term, changes, pts, born, hlc, served, asked, told, msgs, snap, seen>>

---------------------------------------------------------------------------
\* The transaction's statements, all at leaders.

Open(g) ==
    /\ ~asked /\ born[g] = None /\ ready[g][term[g]]
    /\ (g # K => born[K] # None)
    /\ born' = [born EXCEPT ![g] = term[g]]
    /\ Set(g, term[g], "active")
    /\ UNCHANGED <<late, ready, stray, due, term, changes, log, pts, cts, out, hlc, served, asked, told, msgs, snap, seen>>

\* A write that nobody waited for, which goes another way than the messages. Where the branch is
\* gone, or is prepared without it, it changes nothing.
Arrive(g) ==
    /\ g \in late /\ born[g] # None
    /\ Leads(g, born[g]) /\ mem[g][born[g]] = "active"
    /\ late' = late \ {g}
    /\ UNCHANGED <<ready, stray, due, term, changes, mem, log, pts, cts, out, born, hlc, served, asked, told, msgs, snap, seen>>

BeginCommit ==
    /\ ~asked /\ \A g \in Groups : born[g] # None
    /\ mem[K][Coordinator] = "active"
    /\ asked' = TRUE
    /\ msgs' = msgs \union {[type |-> "prepare", g |-> g] : g \in Groups}
    /\ UNCHANGED <<late, ready, stray, due, term, changes, mem, log, pts, cts, out, born, hlc, served, told, snap, seen>>

---------------------------------------------------------------------------
\* Preparing, in any group.

Prepare(g) ==
    /\ [type |-> "prepare", g |-> g] \in msgs
    /\ Leads(g, born[g]) /\ mem[g][born[g]] = "active"
    /\ (CountWrites => g \notin late)
    /\ Set(g, born[g], "logging")
    /\ pts' = [pts EXCEPT ![g] = hlc[g] + 1]
    /\ hlc' = [hlc EXCEPT ![g] = @ + 1]
    /\ UNCHANGED <<late, ready, stray, due, term, changes, log, cts, out, born, served, asked, told, msgs, snap, seen>>

Durable(g) ==
    /\ mem[g][term[g]] = "logging"
    /\ Set(g, term[g], "prepared")
    /\ log' = [log EXCEPT ![g] = "prepared"]
    /\ UNCHANGED <<late, ready, stray, due, term, changes, pts, cts, out, born, hlc, served, asked, told, msgs, snap, seen>>

\* A leader answers a prepare, or a new leader of K that asks. No prepare here: no, for good.
Vote(g, t) ==
    /\ \/ [type |-> "prepare", g |-> g] \in msgs
       \/ [type |-> "status", g |-> g] \in msgs
    /\ t <= term[g] /\ (VoteTerm => Knows(g, t))
    /\ \/ /\ mem[g][t] = "prepared"
          /\ msgs' = msgs \union {[type |-> "yes", g |-> g, ts |-> pts[g]]}
          /\ UNCHANGED mem
       \/ /\ mem[g][t] = "active"
          /\ [type |-> "status", g |-> g] \in msgs
          /\ msgs' = msgs \union {[type |-> "no", g |-> g]}
          /\ Set(g, t, IF NoEndsBranch THEN "dead" ELSE "active")
       \/ /\ Settled(g, t)
          /\ mem[g][t] \in {"none", "dead"} \union (IF SilentInLog THEN {} ELSE {"logging"})
          /\ msgs' = msgs \union {[type |-> "no", g |-> g]}
          /\ UNCHANGED mem
    /\ UNCHANGED <<late, ready, stray, due, term, changes, log, pts, cts, out, born, hlc, served, asked, told, snap, seen>>

\* A branch that hears nothing for long, or fails: any group may end one it has not prepared.
GiveUp(g) ==
    /\ born[g] # None /\ mem[g][born[g]] = "active"
    /\ Set(g, born[g], "dead")
    /\ UNCHANGED <<late, ready, stray, due, term, changes, log, pts, cts, out, born, hlc, served, asked, told, msgs, snap, seen>>

---------------------------------------------------------------------------
\* Deciding, at K.

Yes(g) == {m \in msgs : m.type = "yes" /\ m.g = g}
AllYes == \A g \in Others : Yes(g) # {}
SomeNo == \E g \in Others : [type |-> "no", g |-> g] \in msgs
CommitTs ==
    IF UseMax THEN Max(pts[K], MaxOf({m.ts : m \in UNION {Yes(g) : g \in Others}})) ELSE pts[K]

\* The coordinator learns that its own prepare is durable, perhaps after it was deposed.
OwnPrepared == log[K] = "prepared" \/ out[K] # "none"
TellCommitted ==
    /\ told = "none" /\ asked /\ OwnPrepared /\ AllYes
    /\ (mem[K][Coordinator] \in {"dead", "aborting"} => out[K] = "commit")   \* it has not decided to abort
    /\ told' = "commit"
    /\ UNCHANGED <<late, ready, stray, due, term, changes, mem, log, pts, cts, out, born, hlc, served, asked, msgs, snap, seen>>

TellAborted ==
    /\ told = "none" /\ asked
    /\ \/ mem[K][Coordinator] = "dead"
       \/ out[K] = "abort"
       \/ ~AbortDurable
    /\ told' = "abort"
    /\ UNCHANGED <<late, ready, stray, due, term, changes, mem, log, pts, cts, out, born, hlc, served, asked, msgs, snap, seen>>

\* A leader of K that did not coordinate T asks every group.
AskAll ==
    /\ mem[K][term[K]] = "prepared" /\ term[K] # Coordinator
    /\ msgs' = msgs \union {[type |-> "status", g |-> g] : g \in Others}
    /\ UNCHANGED <<late, ready, stray, due, term, changes, mem, log, pts, cts, out, born, hlc, served, asked, told, snap, seen>>

Tell(ts) == {[type |-> "commit", g |-> g, ts |-> ts] : g \in Others}

\* Any leader of K, a deposed one included; only the newest one's record can become durable.
DecideCommit == \E t \in 1..term[K] :
    /\ mem[K][t] = "prepared" /\ AllYes
    /\ Set(K, t, "committing")
    /\ due' = IF t = term[K] THEN [due EXCEPT ![K] = CommitTs] ELSE due
    /\ hlc' = IF t = term[K] THEN [hlc EXCEPT ![K] = Max(@, CommitTs)] ELSE hlc
    /\ UNCHANGED <<late, ready, stray, term, changes, log, out, cts, pts, born, served, asked, told, msgs, snap, seen>>

DecideAbort == \E t \in 1..term[K] :
    /\ mem[K][t] = "prepared"
    /\ (SomeNo \/ (t = Coordinator /\ told = "none"))
    /\ Set(K, t, "aborting")
    /\ msgs' = IF LogAbortFirst THEN msgs ELSE msgs \union {[type |-> "abort", g |-> g] : g \in Others}
    /\ UNCHANGED <<late, ready, stray, due, term, changes, log, out, pts, cts, born, hlc, served, asked, told, snap, seen>>

SendCommit ==
    /\ \/ /\ mem[K][term[K]] = "committed"
          /\ msgs' = msgs \union Tell(cts[K])
       \/ /\ ~LogFirst /\ mem[K][term[K]] = "prepared" /\ AllYes
          /\ msgs' = msgs \union Tell(CommitTs)
    /\ UNCHANGED <<late, ready, stray, due, term, changes, mem, log, pts, cts, out, born, hlc, served, asked, told, snap, seen>>

Acked(g) == \E m \in msgs : m.type = "ack" /\ m.g = g
Forget ==
    /\ mem[K][term[K]] = "committed"
    /\ (KeepUntilAcked => \A g \in Others : Acked(g))
    /\ Set(K, term[K], "none")
    /\ log' = [log EXCEPT ![K] = "none"]
    /\ UNCHANGED <<late, ready, stray, due, term, changes, pts, cts, out, born, hlc, served, asked, told, msgs, snap, seen>>

\* A group in doubt asks K; K without a record says abort.
Inquire(g) ==
    /\ g # K /\ mem[g][term[g]] = "prepared"
    /\ msgs' = msgs \union {[type |-> "inquire", g |-> g]}
    /\ UNCHANGED <<late, ready, stray, due, term, changes, mem, log, pts, cts, out, born, hlc, served, asked, told, snap, seen>>

AnswerInquiry(g, t) ==
    /\ [type |-> "inquire", g |-> g] \in msgs
    /\ t <= term[K] /\ (InquireTerm => Knows(K, t))
    /\ Settled(K, t)
    /\ mem[K][t] \in {"none", "dead"} \union (IF SilentK THEN {} ELSE {"active", "logging"})
    /\ msgs' = msgs \union {[type |-> "abort", g |-> g]}
    /\ UNCHANGED <<late, ready, stray, due, term, changes, mem, log, pts, cts, out, born, hlc, served, asked, told, snap, seen>>

---------------------------------------------------------------------------
\* Resolving, in the other groups.

Commit(g) ==
    \E m \in msgs, t \in 1..term[g] :
        /\ m.type = "commit" /\ m.g = g /\ mem[g][t] = "prepared"
        /\ due' = IF t = term[g] THEN [due EXCEPT ![g] = m.ts] ELSE due
        /\ hlc' = IF t = term[g] THEN [hlc EXCEPT ![g] = Max(@, m.ts)] ELSE hlc
        /\ Set(g, t, "committing")
        /\ UNCHANGED <<late, ready, stray, term, changes, log, out, cts, pts, born, served, asked, told, msgs, snap, seen>>

Abort(g) == \E t \in 1..term[g] :
    /\ [type |-> "abort", g |-> g] \in msgs
    /\ mem[g][t] = "prepared"
    /\ Set(g, t, "aborting")
    /\ UNCHANGED <<late, ready, stray, due, term, changes, log, out, pts, cts, born, hlc, served, asked, told, msgs, snap, seen>>

\* Told to commit with no record of T: it has committed it before.
Ack(g, t) ==
    \E m \in msgs :
        /\ m.type = "commit" /\ m.g = g
        /\ t <= term[g] /\ (AckTerm => Knows(g, t))
        /\ Settled(g, t)
        /\ mem[g][t] \in {"none", "dead"} \union (IF AckLogged THEN {} ELSE {"committing"})
        /\ msgs' = msgs \union {[type |-> "ack", g |-> g, ts |-> m.ts]}
        /\ UNCHANGED <<late, ready, stray, due, term, changes, mem, log, pts, cts, out, born, hlc, served, asked, told, snap, seen>>

---------------------------------------------------------------------------
\* The reader. A group serves reads only at its newest leader (OQ-7, OQ-50).

TakeSnapshot ==
    /\ snap = None
    /\ snap' \in 1..MaxSnap
    /\ UNCHANGED <<late, ready, stray, due, term, changes, mem, log, pts, cts, out, born, hlc, served, asked, told, msgs, seen>>

InDoubt(g) == mem[g][term[g]] \in {"logging", "prepared", "committing", "aborting"} /\ pts[g] <= snap

Read(g) ==
    /\ snap # None /\ seen[g] = "no" /\ ready[g][term[g]]
    /\ (WaitPrepared => ~InDoubt(g))
    /\ seen' = [seen EXCEPT ![g] =
           IF out[g] = "commit" /\ cts[g] <= snap THEN "new" ELSE "old"]
    /\ hlc' = [hlc EXCEPT ![g] = IF ObserveRead THEN Max(@, snap) ELSE @]
    /\ served' = [served EXCEPT ![g] = snap]
    /\ UNCHANGED <<late, ready, stray, due, term, changes, mem, log, pts, cts, out, born, asked, told, msgs, snap>>

---------------------------------------------------------------------------
Next ==
    \/ BeginCommit \/ TellCommitted \/ TellAborted \/ AskAll
    \/ DecideCommit \/ DecideAbort \/ SendCommit \/ Forget \/ TakeSnapshot
    \/ \E g \in Groups :
        \/ BecomeReady(g) \/ DurableOut(g) \/ ChangeLeader(g) \/ Open(g) \/ Prepare(g) \/ Durable(g) \/ GiveUp(g) \/ Read(g)
    \/ \E g \in Others :
        \/ Arrive(g)
        \/ Inquire(g) \/ Commit(g) \/ Abort(g)
        \/ \E t \in Terms : Vote(g, t) \/ Ack(g, t)
        \/ \E t \in Terms : AnswerInquiry(g, t)

Spec == Init /\ [][Next]_vars

---------------------------------------------------------------------------
TypeOK ==
    /\ term \in [Groups -> Terms]
    /\ mem \in [Groups -> [Terms -> States]]
    /\ log \in [Groups -> {"none", "prepared", "committed"}]
    /\ out \in [Groups -> {"none", "commit", "abort"}]
    /\ told \in {"none", "commit", "abort"}
    /\ msgs \subseteq Msg
    /\ seen \in [Groups -> {"no", "old", "new"}]

\* No group commits what another aborts, and all commit at one timestamp.
Atomic ==
    \A g, h \in Groups :
        /\ ~(out[g] = "commit" /\ out[h] = "abort")
        /\ (out[g] = "commit" /\ out[h] = "commit" => cts[g] = cts[h])

\* What the client was told is what happens: told committed, every group has the writes or a
\* durable prepare, and none aborts; told aborted, none commits.
ToldTruth ==
    /\ (told = "commit" => \A g \in Groups :
            out[g] = "commit" \/ (out[g] = "none" /\ log[g] = "prepared"))
    /\ (told = "abort" => \A g \in Groups : out[g] # "commit")

\* What commits has every write.
Whole == \A g \in Groups : out[g] = "commit" => g \notin late

\* R sees all of T or nothing, by T's one timestamp.
SnapshotReads ==
    \A g, h \in Groups :
        ~(seen[g] = "old" /\ out[h] = "commit" /\ cts[h] <= snap)
===============================================================================
