------------------------------- MODULE Flush -------------------------------
(***************************************************************************)
(* One bucket's storage path (decision OQ-58): commits applied from the    *)
(* group's log into memory, frozen by a logged record, folded into an SST, *)
(* installed in the manifest by compare-and-swap, dropped from memory,     *)
(* purged from the log, compacted, and their objects deleted, under leader *)
(* changes, restarts, and a deposed leader that goes on writing to the     *)
(* object store.                                                           *)
(*                                                                         *)
(* `log` holds the committed entries only: Raft itself is                  *)
(* TxlogRecovery.tla's, and only the current leader appends. A fold's SST  *)
(* id is <<log index of its freeze, term>>. A read takes its memory part   *)
(* and the file set in one step (`readers`) and may finish at any later    *)
(* state; it reads a newer manifest when an object of its own is gone.     *)
(*                                                                         *)
(* The rules, each a flag turned off by scripts/model-check.sh:            *)
(*   DropInstalled    memory is dropped only once the manifest holds it    *)
(*   DropOldest       ... the oldest frozen part first: a read stops at the *)
(*                    newest commit memory holds                           *)
(*   DropUnseen       ... and no open snapshot is below its newest commit  *)
(*   LoadFirst        a leader reads a bucket's files only once it holds    *)
(*                    the manifest; until then its reads wait              *)
(*   TermFence        a manifest carries its writer's term, and a node of  *)
(*                    a lower term never takes or replaces it              *)
(*   StopAtTerm       a node that applied an entry of a later term writes  *)
(*                    nothing more: it folds and compacts only what its    *)
(*                    own term, or an earlier one, logged                  *)
(*   PurgeInstalled   the log is purged only up to what the manifest holds *)
(*   FloorLogged      an install record carries the newest commit         *)
(*                    timestamp, so a leader whose log was purged starts   *)
(*                    its clock above it before it reads any manifest      *)
(*   HorizonOpen      a compaction's horizon is at most the oldest open    *)
(*                    snapshot                                             *)
(*   CheckHorizon     a read that reloads the manifest is refused when    *)
(*                    the timestamp it reads the files at is below the     *)
(*                    manifest's horizon                                   *)
(*   CheckReadTs      ... that timestamp, not the snapshot                 *)
(*   ReadAtFolded     the files are read no higher than the newest commit  *)
(*                    of the file set the read began with                  *)
(*   ForgetFiles      an elected node reads through no file set it held in  *)
(*                    an earlier term: it loads the manifest again         *)
(*   JobTerm          a fold or compaction ends with the term it began in  *)
(*   DeleteUnread     a leader deletes no object a read of its own holds   *)
(*   UseCas           the manifest is written only over the version read   *)
(*   RetireFirst      an SST no manifest names is deleted only after a     *)
(*                    manifest write that lists it as retired              *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, Sequences

CONSTANTS
    Nodes, MaxTs, MaxFreezes, MaxElections, MaxRestarts, MaxCompactions,
    DropInstalled, DropOldest, DropUnseen, LoadFirst, TermFence, StopAtTerm, PurgeInstalled, FloorLogged,
    HorizonOpen, CheckHorizon, CheckReadTs, ReadAtFolded, ForgetFiles, JobTerm, DeleteUnread, UseCas, RetireFirst,
    ReadOnly   \* whether a snapshot may also be read-only: it pins no memory

Ts == 1..MaxTs
Commits == [t : {"commit"}, ts : Ts, kind : {"put", "del"}]

VARIABLES
    log,       \* committed records: commits, freezes, installs
    man,       \* the manifest object
    objects,   \* SST ids that exist: a function would name their contents,
               \* which the manifest's entries carry
    node,      \* per node: applied, purged, active, frozen, view, floor, snaps
    leader,    \* the current leader, or "none"
    serving,   \* the leader has applied the log up to its election and may serve
    readers,   \* reads past their first step: [by, s, view, exp]
    puts,      \* folds and compactions whose SST is written, not yet named
    count      \* bounds on elections, restarts, compactions

vars == <<log, man, objects, node, leader, serving, readers, puts, count>>

Max(S) == IF S = {} THEN 0 ELSE CHOOSE x \in S : \A y \in S : y <= x
Min(S) == CHOOSE x \in S : \A y \in S : x <= y
TsOf(V) == {v.ts : v \in V}

EmptyMan == [ver |-> 0, ssts |-> {}, f |-> 0, idx |-> 0, h |-> 0, term |-> 0, retired |-> {}]
NoView == [ver |-> 99, ssts |-> {}, f |-> 0, idx |-> 0, h |-> 0, term |-> 0, retired |-> {}]
Fresh == [applied |-> 0, purged |-> 0, active |-> {}, frozen |-> {},
          view |-> NoView, floor |-> 0, snaps |-> {}, ro |-> {}, inst |-> 0, term |-> 0]

\* What a snapshot `s` sees in the commits `V` of the one key: the visible
\* put's timestamp, or 0.
Read(V, s) ==
    LET c == {v \in V : v.ts <= s}
    IN IF c = {} THEN 0
       ELSE LET n == CHOOSE v \in c : v.ts = Max(TsOf(c))
            IN IF n.kind = "put" THEN n.ts ELSE 0

LogCommits(n) == {log[i] : i \in {i \in 1..n : log[i].t = "commit"}}
Files(m) == UNION {e.vers : e \in m.ssts}
Mem(n) == node[n].active \cup UNION {fr.vers : fr \in node[n].frozen}

Init ==
    /\ log = <<>>
    /\ man = EmptyMan
    /\ objects = {}
    /\ node = [n \in Nodes |-> Fresh]
    /\ leader = "none"
    /\ serving = FALSE
    /\ readers = {}
    /\ puts = {}
    /\ count = [elections |-> 0, restarts |-> 0, compactions |-> 0]

------------------------------------------------------------------------------
\* The leader and its log.

Elect(n) ==
    /\ count.elections < MaxElections
    /\ leader # n
    /\ leader' = n
    /\ serving' = FALSE
    /\ count' = [count EXCEPT !.elections = @ + 1]
    \* The deposed leader's transactions end; its reads in flight and its
    \* folder go on.
    /\ node' = [m \in Nodes |-> [node[m] EXCEPT !.snaps = {}, !.ro = {},
                    !.view = IF m = n /\ ForgetFiles THEN NoView ELSE @,
                    !.term = IF m = n THEN count.elections + 1 ELSE @]]
    /\ UNCHANGED <<log, man, objects, readers, puts>>

Serve(n) ==
    /\ leader = n /\ ~serving
    /\ node[n].applied = Len(log)
    /\ serving' = TRUE
    /\ UNCHANGED <<log, man, objects, node, leader, readers, puts, count>>

Floor(n) == node[n].floor

\* Node state `me` after applying record `r` at index `i`.
Applied(me, i, r) ==
    LET next == CASE r.t = "commit" ->
                       [me EXCEPT !.active = @ \cup {r}, !.floor = Max({@, r.ts})]
                  [] r.t = "freeze" ->
                       [me EXCEPT !.active = {},
                                  !.frozen = @ \cup {[idx |-> i, vers |-> me.active]}]
                  [] r.t = "install" -> [me EXCEPT !.inst = Max({@, r.idx}),
                                  !.floor = IF FloorLogged THEN Max({@, r.floor}) ELSE @]
    IN [next EXCEPT !.applied = i]

\* A serving leader applies what it appends in the same step: a reader waits
\* for a commit in flight at or below its snapshot, so the gap shows nothing.
AppendApply(n, r) ==
    /\ leader = n /\ serving
    /\ log' = Append(log, r)
    /\ node' = [node EXCEPT ![n] = Applied(@, Len(log) + 1, r)]
    /\ UNCHANGED <<man, objects, leader, serving, readers, puts, count>>

Freezes == {i \in 1..Len(log) : log[i].t = "freeze"}
Installs == {i \in 1..Len(log) : log[i].t = "install"}

Commit(n, c) == c.ts > Floor(n) /\ AppendApply(n, c)

LogFreeze(n) ==
    /\ Cardinality(Freezes) < MaxFreezes
    /\ node[n].active # {}
    /\ AppendApply(n, [t |-> "freeze"])

LogInstall(n) ==
    /\ node[n].view.idx > Max({log[i].idx : i \in Installs})
    /\ AppendApply(n, [t |-> "install", idx |-> node[n].view.idx, floor |-> node[n].floor])

\* A new leader catches up, and a deposed one goes on applying the log. A
\* follower that never led is left at the start until it is elected: its
\* memory is not read before that.
Apply(n) ==
    /\ node[n].term > 0 /\ ~(leader = n /\ serving)
    /\ node[n].applied < Len(log)
    /\ LET i == node[n].applied + 1
           next == Applied(node[n], i, log[i])
       IN node' = [node EXCEPT ![n] =
            IF StopAtTerm /\ leader # n THEN [next EXCEPT !.term = 0] ELSE next]
    /\ UNCHANGED <<log, man, objects, leader, serving, readers, puts, count>>

\* The node forgets a frozen part.
Drop(n, fr) ==
    /\ fr \in node[n].frozen
    /\ DropInstalled => fr.idx <= Max({node[n].inst, node[n].view.idx})
    \* A leader's own file set must hold it too: its reads go there.
    /\ DropInstalled /\ leader = n /\ serving => fr.idx <= node[n].view.idx
    /\ DropOldest => \A o \in node[n].frozen : fr.idx <= o.idx
    /\ DropUnseen => \A s \in node[n].snaps : s >= Max(TsOf(fr.vers))
    /\ node' = [node EXCEPT ![n].frozen = @ \ {fr}]
    /\ UNCHANGED <<log, man, objects, leader, serving, readers, puts, count>>

\* A freeze record at index i covers the entries below it.
Purge(n) ==
    LET to == IF PurgeInstalled THEN node[n].inst - 1 ELSE node[n].applied
    IN
    /\ leader = n
    /\ node[n].inst > 0 \/ ~PurgeInstalled
    /\ to > node[n].purged
    /\ node' = [node EXCEPT ![n].purged = to]
    /\ UNCHANGED <<log, man, objects, leader, serving, readers, puts, count>>

\* A crash loses memory; the node replays its log from its purge point.
Restart(n) ==
    /\ count.restarts < MaxRestarts
    /\ node' = [node EXCEPT ![n] = [Fresh EXCEPT !.applied = node[n].purged,
                                                 !.purged = node[n].purged]]
    /\ leader' = IF leader = n THEN "none" ELSE leader
    /\ serving' = IF leader = n THEN FALSE ELSE serving
    /\ count' = [count EXCEPT !.restarts = @ + 1]
    /\ UNCHANGED <<log, man, objects, readers, puts>>

------------------------------------------------------------------------------
\* The object store. Any node that led may act here: a deposed leader does not
\* know it.

Load(n) ==
    /\ node[n].view # man
    /\ leader = n \/ node[n].view # NoView
    /\ node[n].term > 0
    /\ TermFence => man.term <= node[n].term
    /\ node' = [node EXCEPT ![n].view = man,
                            ![n].frozen = {fr \in @ : fr.idx > man.idx \/ node[n].snaps # {}}]
    /\ UNCHANGED <<log, man, objects, leader, serving, readers, puts, count>>

\* PUT one frozen part's SST, oldest first.
PutFold(n, fr) ==
    /\ node[n].term > 0 /\ node[n].view # NoView
    /\ fr \in node[n].frozen /\ fr.idx > node[n].view.idx
    /\ \A o \in node[n].frozen : o.idx > node[n].view.idx => fr.idx <= o.idx
    /\ LET id == <<fr.idx, node[n].term>>
       IN /\ id \notin {p.id : p \in puts}
          /\ puts' = puts \cup {[by |-> n, id |-> id, vers |-> fr.vers, inputs |-> {}, h |-> 0]}
          /\ objects' = objects \cup {id}
    /\ UNCHANGED <<log, man, node, leader, serving, readers, count>>

\* The conditional write: `m` replaces the version `n` read.
Write(n, m) ==
    /\ node[n].term > 0
    /\ UseCas => node[n].view.ver = man.ver
    /\ TermFence => man.term <= node[n].term
    /\ LET w == [m EXCEPT !.ver = man.ver + 1, !.term = node[n].term]
       IN /\ man' = w
          /\ node' = [node EXCEPT ![n].view = w]

\* A job this node began, in the term it is in now.
Mine(n, p) == p.by = n /\ (JobTerm => p.id[2] = node[n].term)

CasFold(n, p) ==
    /\ p \in puts /\ p.id[1] < 50 /\ Mine(n, p)
    /\ node[n].view # NoView /\ p.id[1] > node[n].view.idx
    /\ LET v == node[n].view
       IN Write(n, [v EXCEPT !.ssts = @ \cup {[id |-> p.id, vers |-> p.vers]}, !.idx = p.id[1],
                             !.f = Max({@} \cup TsOf(p.vers))])
    /\ UNCHANGED <<log, objects, leader, serving, readers, puts, count>>

\* The oldest commit of `V` newer than `v`.
Shadow(V, v) ==
    LET n == {w \in TsOf(V) : w > v.ts} IN IF n = {} THEN MaxTs + 1 ELSE Min(n)

Gc(V, h) == {v \in V : Shadow(V, v) > h /\ ~(v.kind = "del" /\ v.ts <= h)}

\* Every SST into one, at a horizon no higher than the folded commits and, by
\* HorizonOpen, the node's open snapshots: the output is written first. The
\* rules inside are OQ-54's.
PutCompact(n) ==
    LET v == node[n].view
        h == IF HorizonOpen THEN Min({v.f} \cup node[n].snaps \cup node[n].ro) ELSE v.f
        id == <<50 + count.compactions, node[n].term>>
    IN
    /\ node[n].term > 0 /\ v # NoView /\ v.ssts # {}
    /\ count.compactions < MaxCompactions
    /\ puts' = puts \cup {[by |-> n, id |-> id, vers |-> Gc(Files(v), h), h |-> h,
                          inputs |-> {e.id : e \in v.ssts}]}
    /\ objects' = objects \cup {id}
    /\ count' = [count EXCEPT !.compactions = @ + 1]
    /\ UNCHANGED <<log, man, node, leader, serving, readers>>

\* The edit applies to the manifest as it is now, if its inputs are all there.
CasCompact(n, p) ==
    LET v == node[n].view IN
    /\ p.id[1] >= 50 /\ Mine(n, p)
    /\ v # NoView /\ p.inputs \subseteq {e.id : e \in v.ssts}
    /\ Write(n, [v EXCEPT !.ssts = {e \in @ : e.id \notin p.inputs}
                                      \cup {[id |-> p.id, vers |-> p.vers]},
                          !.h = Max({@, p.h}), !.retired = @ \cup p.inputs])
    /\ UNCHANGED <<log, objects, leader, serving, readers, puts, count>>

\* An SST of an earlier term that no manifest names.
Orphans(n) == {p.id : p \in {p \in puts : p.id[2] # node[n].term /\ p.id \in objects
                  /\ p.id \notin {e.id : e \in node[n].view.ssts}}} \ node[n].view.retired

RetireOrphan(n, id) ==
    /\ leader = n /\ serving /\ RetireFirst
    /\ node[n].view # NoView /\ id \in Orphans(n)
    /\ Write(n, [node[n].view EXCEPT !.retired = @ \cup {id}])
    /\ UNCHANGED <<log, objects, leader, serving, readers, puts, count>>

\* No waiting period: safety must not rest on one.
Delete(n, id) ==
    /\ id \in objects
    /\ DeleteUnread => \A r \in readers : r.by = n => id \notin {e.id : e \in r.view.ssts}
    /\ \/ id \in node[n].view.retired
       \/ ~RetireFirst /\ leader = n /\ serving /\ node[n].view # NoView
          /\ id \in Orphans(n)
    /\ objects' = objects \ {id}
    /\ UNCHANGED <<log, man, node, leader, serving, readers, puts, count>>

------------------------------------------------------------------------------
\* Transactions and reads on the leader.

\* A snapshot is the clock now: at or above every commit applied, and the
\* leader has none in flight below it (a reader waits for those).
Snapshot(n, s) ==
    /\ leader = n /\ serving
    /\ node[n].applied = Len(log)
    /\ s >= Floor(n)
    /\ node[n].snaps \cup node[n].ro = {}
    /\ \/ node' = [node EXCEPT ![n].snaps = {s}, ![n].floor = Max({@, s})]
       \/ ReadOnly /\ node' = [node EXCEPT ![n].ro = {s}, ![n].floor = Max({@, s})]
    /\ UNCHANGED <<log, man, objects, leader, serving, readers, puts, count>>

Finish(n, s) ==
    /\ s \in node[n].snaps \cup node[n].ro
    /\ readers = {}               \* a statement in flight keeps its transaction
    /\ node' = [node EXCEPT ![n].snaps = @ \ {s}, ![n].ro = @ \ {s}]
    /\ UNCHANGED <<log, man, objects, leader, serving, readers, puts, count>>

\* A read's first step found nothing in memory: it keeps the file set.
StartRead(n, s) ==
    /\ leader = n /\ serving /\ s \in node[n].snaps \cup node[n].ro
    /\ {v \in Mem(n) : v.ts <= s} = {}
    /\ LoadFirst => node[n].view # NoView
    /\ readers = {}
    /\ readers' = {[by |-> n, s |-> s, view |-> node[n].view, exp |-> Read(LogCommits(node[n].applied), s)]}
    /\ UNCHANGED <<log, man, objects, node, leader, serving, puts, count>>

EndRead ==
    /\ readers # {}
    /\ readers' = {}
    /\ UNCHANGED <<log, man, objects, node, leader, serving, puts, count>>

Next ==
    \/ \E n \in Nodes :
        \/ Elect(n) \/ Serve(n) \/ LogFreeze(n) \/ LogInstall(n) \/ Apply(n)
        \/ Purge(n) \/ Restart(n) \/ Load(n) \/ PutCompact(n)
        \/ \E c \in Commits : Commit(n, c)
        \/ \E fr \in node[n].frozen : Drop(n, fr) \/ PutFold(n, fr)
        \/ \E p \in puts : CasFold(n, p) \/ CasCompact(n, p)
        \/ \E id \in objects : RetireOrphan(n, id) \/ Delete(n, id)
        \/ \E s \in Ts : Snapshot(n, s) \/ Finish(n, s) \/ StartRead(n, s)
    \/ EndRead

Spec == Init /\ [][Next]_vars

------------------------------------------------------------------------------
\* What the file part of a read returns: from its own file set if its objects
\* are all there, else from the manifest as it is now, which refuses a
\* snapshot below its horizon (the statement fails and may be retried). Memory
\* answered for every commit above the file set's own newest, so the files are
\* read no higher than that: a newer manifest may hold a later leader's commit
\* at or below the snapshot.
FileRead(view, s, exp) ==
    LET at == IF ReadAtFolded THEN Min({s, view.f}) ELSE s
    IN IF \A e \in view.ssts : e.id \in objects THEN Read(Files(view), at) = exp
       ELSE (CheckHorizon /\ (IF CheckReadTs THEN at ELSE s) < man.h) \/ Read(Files(man), at) = exp

\* Every open snapshot reads what the log says, whichever step its read is at.
SnapshotReads ==
    /\ \A r \in readers : FileRead(r.view, r.s, r.exp)
    /\ \A n \in Nodes : leader = n /\ serving =>
         \A s \in node[n].snaps \cup node[n].ro :
            LET exp == Read(LogCommits(node[n].applied), s)
            IN IF {v \in Mem(n) : v.ts <= s} # {} THEN Read(Mem(n), s) = exp
               ELSE \/ LoadFirst /\ node[n].view = NoView    \* the read waits
                    \/ FileRead(node[n].view, s, exp)

\* With one leader, no read ever finds an object gone: a refusal needs a
\* leader change. For the configuration with one election.
NeverRefused == \A r \in readers : \A e \in r.view.ssts : e.id \in objects

\* A serving leader sees in memory every commit above an open snapshot of a
\* transaction that may write or is serializable: what
\* write conflicts and SSI are decided on.
NewerInMemory ==
    \A n \in Nodes : leader = n /\ serving =>
        \A s \in node[n].snaps : \A c \in LogCommits(node[n].applied) :
            c.ts > s => c \in Mem(n)

\* No committed record is lost: its newest state is in the manifest's files,
\* or its log entry is still on every node (replayed after a crash).
NothingLost ==
    /\ \A n \in Nodes : \A i \in 1..node[n].purged :
         log[i].t = "commit" => i <= man.idx
    /\ LET upto == LogCommits(man.idx) IN \A s \in man.h..MaxTs :
         Read(Files(man), s) = Read(upto, s)

\* The manifest never names an object that is gone.
NoDangling == \A e \in man.ssts : e.id \in objects

\* Commit timestamps grow along the log, so a freeze cuts them at one point.
Ordered ==
    \A i, j \in 1..Len(log) :
        i < j /\ log[i].t = "commit" /\ log[j].t = "commit" => log[i].ts < log[j].ts
=============================================================================
