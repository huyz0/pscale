----------------------------- MODULE WireExtended -----------------------------
(***************************************************************************)
(* A pipelined extended-query exchange with errors, as pscale-wire runs it *)
(* and Postgres 17's PostgresMain defines it (OQ-51). The client sends     *)
(* Parse, Bind and Execute messages, any of which may fail, and Sync, ahead *)
(* of the replies; the server handles them one at a time. An Execute's     *)
(* effect joins the implicit transaction, which a Sync ends.               *)
(*                                                                         *)
(* The rules, each a flag so scripts/model-check.sh can turn it off:       *)
(*   InOrder        the server takes messages in the order sent;           *)
(*   SkipUntilSync  after an error every message up to Sync is discarded;  *)
(*   ReadyOnlyAtSync an extended-protocol error sends no ReadyForQuery;    *)
(*                  only Sync does;                                        *)
(*   AbortOnError   an error aborts the implicit transaction, so the Sync  *)
(*                  that ends it commits nothing.                          *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    MaxMsgs,
    InOrder,          \* design: TRUE
    SkipUntilSync,    \* design: TRUE
    ReadyOnlyAtSync,  \* design: TRUE
    AbortOnError      \* design: TRUE

Kinds == {"Parse", "Bind", "Execute", "Sync"}
Msgs == [kind : {"Parse", "Bind", "Execute"}, fails : BOOLEAN] \cup [kind : {"Sync"}, fails : {FALSE}]

VARIABLES
    sent,       \* the client's messages, in the order sent
    processed,  \* indexes of messages the server has handled
    skip,       \* discarding until Sync
    segErr,     \* an error since the last Sync
    pending,    \* Executes in the open implicit transaction
    committed,  \* Executes whose transaction committed
    executed,   \* messages the server acted on (not discarded)
    errored,    \* messages that failed
    replies     \* [idx, what] in the order sent back

vars == <<sent, processed, skip, segErr, pending, committed, executed, errored, replies>>

TypeOK ==
    /\ sent \in Seq(Msgs) /\ Len(sent) <= MaxMsgs
    /\ processed \subseteq 1..Len(sent)
    /\ skip \in BOOLEAN /\ segErr \in BOOLEAN
    /\ pending \subseteq executed /\ committed \subseteq executed
    /\ errored \subseteq executed /\ executed \subseteq processed

Init ==
    /\ sent = <<>>
    /\ processed = {}
    /\ skip = FALSE /\ segErr = FALSE
    /\ pending = {} /\ committed = {} /\ executed = {} /\ errored = {}
    /\ replies = <<>>

Send(m) ==
    /\ Len(sent) < MaxMsgs
    /\ sent' = Append(sent, m)
    /\ UNCHANGED <<processed, skip, segErr, pending, committed, executed, errored, replies>>

Unprocessed == (1..Len(sent)) \ processed
Min(S) == CHOOSE i \in S : \A j \in S : i <= j

Handle(i) ==
    LET m == sent[i] IN
    /\ processed' = processed \cup {i}
    /\ IF m.kind = "Sync" THEN
          /\ replies' = Append(replies, [idx |-> i, what |-> "ReadyForQuery"])
          /\ committed' = IF segErr /\ AbortOnError THEN committed ELSE committed \cup pending
          /\ pending' = {}
          /\ skip' = FALSE /\ segErr' = FALSE
          /\ executed' = executed \cup {i}
          /\ UNCHANGED errored
       ELSE IF skip /\ SkipUntilSync THEN
          UNCHANGED <<replies, committed, pending, skip, segErr, executed, errored>>
       ELSE IF m.fails THEN
          /\ replies' = IF ReadyOnlyAtSync
                        THEN Append(replies, [idx |-> i, what |-> "Error"])
                        ELSE replies \o << [idx |-> i, what |-> "Error"], [idx |-> i, what |-> "ReadyForQuery"] >>
          /\ pending' = IF AbortOnError THEN {} ELSE pending
          /\ skip' = TRUE /\ segErr' = TRUE
          /\ executed' = executed \cup {i}
          /\ errored' = errored \cup {i}
          /\ UNCHANGED committed
       ELSE
          /\ replies' = Append(replies, [idx |-> i, what |-> m.kind])
          /\ pending' = IF m.kind = "Execute" THEN pending \cup {i} ELSE pending
          /\ executed' = executed \cup {i}
          /\ UNCHANGED <<committed, skip, segErr, errored>>
    /\ UNCHANGED sent

Process ==
    /\ Unprocessed # {}
    /\ IF InOrder THEN Handle(Min(Unprocessed)) ELSE \E i \in Unprocessed : Handle(i)

Next == (\E m \in Msgs : Send(m)) \/ Process

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------
IsSync(i) == sent[i].kind = "Sync"
SyncsIn(S) == {i \in S : IsSync(i)}
Readies == {k \in 1..Len(replies) : replies[k].what = "ReadyForQuery"}

\* Replies come back in the order their messages were sent.
ReplyOrder == \A a, b \in 1..Len(replies) : a < b => replies[a].idx <= replies[b].idx

\* Each Sync handled gets exactly one ReadyForQuery, and nothing else does.
OneReadyPerSync == Cardinality(Readies) = Cardinality(SyncsIn(processed))

\* Nothing is acted on between an error and the next Sync.
NothingAfterError ==
    \A j \in executed, i \in errored :
        i < j => \E s \in SyncsIn(processed) : i < s /\ s <= j

\* The implicit transaction a message belongs to: how many Syncs precede it.
Segment(k) == Cardinality({j \in 1..(k - 1) : IsSync(j)})

\* An Execute commits only at the Sync that ends its implicit transaction,
\* and only if nothing in that transaction failed.
CommitAtCleanSync ==
    \A e \in committed :
        /\ \E s \in SyncsIn(processed) : s > e /\ Segment(s) = Segment(e)
        /\ \A i \in errored : Segment(i) # Segment(e)
=============================================================================
