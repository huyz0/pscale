---------------------------- MODULE BucketHandover ----------------------------
(***************************************************************************)
(* A bucket moving from txlog group X to group Y: the close/open handshake *)
(* of decision OQ-2. Each group is abstracted as one totally ordered log   *)
(* whose appends are its commits, which TxlogRecovery justifies: within a  *)
(* group a deposed leader cannot commit, so the group acts as one writer.  *)
(*                                                                         *)
(* The manifest on S3 names the owner group and the epoch, and lists the   *)
(* commits folded into SSTs. It changes only by CAS. Clocks are per group  *)
(* and may disagree: Y's clock may run behind X's.                         *)
(*                                                                         *)
(* The handover, step by step:                                             *)
(*   1. X stops admitting transactions on the bucket (here: in-flight ones *)
(*      are the commits already in X's log);                               *)
(*   2. X appends close(e, floor): the highest timestamp X served a read   *)
(*      at or acknowledged a commit at;                                    *)
(*   3. X folds the bucket up to the close;                                *)
(*   4. the manifest is CAS'd to owner Y, epoch e+1, that floor;           *)
(*   5. Y appends open(e+1), raises its timestamp floor, and serves.       *)
(*                                                                         *)
(* Four flags each remove one rule, to prove the invariants can fail       *)
(* (scripts/model-check.sh): RejectAfterClose (step 2's apply-time         *)
(* rejection), FoldBeforeMove (step 3), UseTsFloor (step 5's floor) and    *)
(* FloorCoversWrites (step 2's floor counts X's commits, not only reads).  *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    MaxVal, MaxClock,
    RejectAfterClose,  \* design: TRUE
    FoldBeforeMove,    \* design: TRUE
    UseTsFloor,        \* design: TRUE
    FloorCoversWrites  \* design: TRUE

Groups == {"X", "Y"}

VARIABLES
    glog,      \* group -> sequence of records
    clock,     \* group -> its clock
    manifest,  \* [owner, epoch, folded, floor]
    acked,     \* set of [val, ts, group]
    reads,     \* timestamps X served a read of the bucket at
    nextVal

vars == <<glog, clock, manifest, acked, reads, nextVal>>

Kinds(g) == {glog[g][i].kind : i \in 1..Len(glog[g])}
\* The epoch a group writes under: that of its latest open, if it has one.
OpenEpoch(g) ==
    LET opens == {i \in 1..Len(glog[g]) : glog[g][i].kind = "open"}
    IN IF opens = {} THEN 0
       ELSE glog[g][CHOOSE i \in opens : \A j \in opens : i >= j].epoch
Closed(g) == \E i \in 1..Len(glog[g]) : glog[g][i].kind = "close" /\ glog[g][i].epoch = OpenEpoch(g)
\* Commits a group's log holds for the bucket, valid under the apply rule:
\* after an open of the group's epoch, and before a close of it.
Valid(g) ==
    { glog[g][i].val : i \in { i \in 1..Len(glog[g]) :
        /\ glog[g][i].kind = "commit"
        /\ glog[g][i].epoch = OpenEpoch(g)
        /\ (RejectAfterClose =>
              ~\E j \in 1..(i - 1) : glog[g][j].kind = "close" /\ glog[g][j].epoch = glog[g][i].epoch) } }
MaxOf(S) == IF S = {} THEN 0 ELSE CHOOSE r \in S : \A t \in S : r >= t
\* Timestamps of the commits X acknowledged on the bucket.
WriteTs == {a.ts : a \in {b \in acked : b.group = "X"}}
CloseFloor == IF FloorCoversWrites THEN MaxOf(reads \cup WriteTs) ELSE MaxOf(reads)

Init ==
    /\ glog = [g \in Groups |-> IF g = "X" THEN <<[kind |-> "open", epoch |-> 1]>> ELSE <<>>]
    /\ clock = [g \in Groups |-> 1]
    /\ manifest = [owner |-> "X", epoch |-> 1, folded |-> {}, floor |-> 0]
    /\ acked = {}
    /\ reads = {}
    /\ nextVal = 1

Tick(g) ==
    /\ clock[g] < MaxClock
    /\ clock' = [clock EXCEPT ![g] = @ + 1]
    /\ UNCHANGED <<glog, manifest, acked, reads, nextVal>>

\* A commit: appended to the group's log, acknowledged once it is valid
\* there. The commit timestamp is the group's clock, raised above the floor
\* the group took over with the bucket.
Commit(g) ==
    /\ OpenEpoch(g) >= 1 /\ nextVal <= MaxVal
    /\ ~(RejectAfterClose /\ Closed(g))
    /\ LET floor == IF UseTsFloor /\ g = manifest.owner THEN manifest.floor ELSE 0
           ts == IF clock[g] > floor THEN clock[g] ELSE floor + 1
           rec == [kind |-> "commit", epoch |-> OpenEpoch(g), val |-> nextVal, ts |-> ts]
       IN /\ glog' = [glog EXCEPT ![g] = Append(@, rec)]
          /\ acked' = acked \cup {[val |-> nextVal, ts |-> ts, group |-> g]}
    /\ nextVal' = nextVal + 1
    /\ UNCHANGED <<clock, manifest, reads>>

\* X serves a read of the bucket at its clock while it still owns it.
ReadX ==
    /\ OpenEpoch("X") = manifest.epoch /\ ~Closed("X")
    /\ reads' = reads \cup {clock["X"]}
    /\ UNCHANGED <<glog, clock, manifest, acked, nextVal>>

Close ==
    /\ manifest.owner = "X" /\ OpenEpoch("X") = manifest.epoch /\ ~Closed("X")
    /\ glog' = [glog EXCEPT !["X"] = Append(@, [kind |-> "close", epoch |-> manifest.epoch, floor |-> CloseFloor])]
    /\ UNCHANGED <<clock, manifest, acked, reads, nextVal>>

\* A fold publishes the group's valid commits; the CAS requires that the
\* group still owns the bucket at its epoch.
Fold(g) ==
    /\ manifest.owner = g /\ manifest.epoch = OpenEpoch(g)
    /\ ~(Valid(g) \subseteq manifest.folded)
    /\ manifest' = [manifest EXCEPT !.folded = @ \cup Valid(g)]
    /\ UNCHANGED <<glog, clock, acked, reads, nextVal>>

Move ==
    /\ manifest.owner = "X" /\ Closed("X")
    /\ FoldBeforeMove => Valid("X") \subseteq manifest.folded
    /\ LET closeRec == CHOOSE r \in {glog["X"][i] : i \in 1..Len(glog["X"])} :
                          r.kind = "close" /\ r.epoch = manifest.epoch
       IN manifest' = [owner |-> "Y", epoch |-> manifest.epoch + 1,
                       folded |-> manifest.folded, floor |-> closeRec.floor]
    /\ UNCHANGED <<glog, clock, acked, reads, nextVal>>

Open ==
    /\ manifest.owner = "Y" /\ OpenEpoch("Y") < manifest.epoch
    /\ glog' = [glog EXCEPT !["Y"] = Append(@, [kind |-> "open", epoch |-> manifest.epoch])]
    /\ UNCHANGED <<clock, manifest, acked, reads, nextVal>>

Next ==
    \/ \E g \in Groups : Tick(g) \/ Commit(g) \/ Fold(g)
    \/ ReadX \/ Close \/ Move \/ Open

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------
Vals(S) == {a.val : a \in S}

\* Every acknowledged commit is folded, or is a valid unfolded commit of the
\* group that owns the bucket now, which will fold it.
NoLostAck ==
    \A a \in acked :
        a.val \in manifest.folded \/ (a.group = manifest.owner /\ a.val \in Valid(a.group))

\* Y never commits at or below a timestamp X already served a read at.
NoWriteBelowRead ==
    \A a \in acked : a.group = "Y" => \A r \in reads : a.ts > r

\* Y commits above every commit X acknowledged: one real-time order across
\* the handover, so a snapshot never sees Y's later write without X's
\* earlier one.
WriteOrder ==
    \A a, b \in acked : (a.group = "X" /\ b.group = "Y") => b.ts > a.ts

Safe == NoLostAck /\ NoWriteBelowRead /\ WriteOrder

TypeOK == manifest.owner \in Groups /\ manifest.epoch \in 1..2
=============================================================================
