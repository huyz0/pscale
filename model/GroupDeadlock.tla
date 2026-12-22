----------------------------- MODULE GroupDeadlock -----------------------------
(***************************************************************************)
(* Deadlocks across groups (decision OQ-68). Each transaction waits for at *)
(* most one other, at some group's leader. One whose wait has lasted looks *)
(* along the waits, group by group, each at a time of its own. When that   *)
(* leads back to itself it asks every other member once more: only if each *)
(* is still in the wait it was seen in, and grants it, is it the victim.   *)
(* Who granted does not begin to ask: with one wait each nobody is in two  *)
(* cycles, so all that this shows of it is that deadlocks still end.       *)
(*                                                                         *)
(* A wait may end by itself (lock_timeout), by its holder letting go, or   *)
(* go on behind another holder. Every step on a remote member is one       *)
(* message and its answer; a search that loses one starts again.           *)
(*                                                                         *)
(* Each flag removes one rule (scripts/model-check.sh).                    *)
(***************************************************************************)
EXTENDS Integers, FiniteSets

CONSTANTS
    N,          \* transactions 1..N
    Waits,      \* how often each may begin to wait
    AllWaits,   \* and all together
    LookTwice,  \* the members are asked once more
    OwnToo,     \* its own wait is looked at again before the others are asked
    InOrder,    \* and those in the order of the cycle, each once the one before has granted
    SameWait,   \* the wait must be the one seen, not a later one
    Grants,     \* a member that asks for grants itself gives none, unless it yields
    Yields      \* it yields to a lower name, giving up its own attempt

VARIABLES
    st,     \* "live", "done", or "victim"
    on,     \* whom t waits for, 0 if it runs
    num,    \* the number of its wait
    see,    \* see[t][u]: the wait of u that t's search saw, or None
    asks,   \* t found a cycle and asks its members
    got,    \* who granted
    whole,  \* the cycle was there when it began to ask
    bad     \* names of what went wrong

vars == <<st, on, num, see, asks, got, whole, bad>>

T == 1..N
None == [on |-> 0, num |-> 0]
Now(u) == [on |-> on[u], num |-> num[u]]
Nothing == [u \in T |-> None]

Init ==
    /\ st = [t \in T |-> "live"] /\ on = [t \in T |-> 0] /\ num = [t \in T |-> 0]
    /\ see = [t \in T |-> Nothing] /\ asks = [t \in T |-> FALSE]
    /\ got = [t \in T |-> {}] /\ whole = [t \in T |-> FALSE] /\ bad = {}

\* Whom one reaches from t in at most k steps of f.
RECURSIVE Reach(_, _, _)
Reach(f, t, k) ==
    IF k = 0 \/ t = 0 THEN {} ELSE LET u == f[t].on IN ({u} \ {0}) \cup Reach(f, u, k - 1)

Seen(t) == Reach(see[t], t, N)
Real == [u \in T |-> Now(u)]
InCycle(t) == t \in Reach(Real, t, N)

\* Those who waited for t get what they want, or wait on behind one that runs.
LetGo(t) ==
    \E f \in [{x \in T : on[x] = t} -> 0..N] :
        /\ \A x \in DOMAIN f : f[x] # 0 => f[x] \notin {t, x} /\ st[f[x]] = "live" /\ on[f[x]] = 0
        /\ on' = [x \in T |-> IF x \in DOMAIN f THEN f[x] ELSE IF x = t THEN 0 ELSE on[x]]

Stop(t) == [see EXCEPT ![t] = Nothing]

RECURSIVE Sum(_)
Sum(k) == IF k = 0 THEN 0 ELSE num[k] + Sum(k - 1)
Begun == Sum(N)

Wait(t, u) ==
    /\ st[t] = "live" /\ on[t] = 0 /\ num[t] < Waits /\ Begun < AllWaits /\ u # t /\ st[u] = "live"
    /\ on' = [on EXCEPT ![t] = u] /\ num' = [num EXCEPT ![t] = @ + 1]
    /\ UNCHANGED <<st, see, asks, got, whole, bad>>

GiveUp(t) ==
    /\ on[t] # 0 /\ on' = [on EXCEPT ![t] = 0]
    /\ UNCHANGED <<st, num, see, asks, got, whole, bad>>

\* It ends, or takes back a savepoint.
Release(t) ==
    /\ st[t] = "live" /\ on[t] = 0
    /\ \E e \in {"live", "done"} : st' = [st EXCEPT ![t] = e]
    /\ LetGo(t)
    /\ UNCHANGED <<num, see, asks, got, whole, bad>>

Look(t, u) ==
    /\ st[t] = "live" /\ on[t] # 0 /\ ~asks[t]
    /\ u \in {t} \cup Seen(t) /\ see[t][u] = None /\ on[u] # 0
    /\ see' = [see EXCEPT ![t][u] = Now(u)]
    /\ UNCHANGED <<st, on, num, asks, got, whole, bad>>

Still(t, u) == on[u] = see[t][u].on /\ (SameWait => num[u] = see[t][u].num)

Found(t) ==
    /\ st[t] = "live" /\ ~asks[t] /\ t \in Seen(t) /\ (OwnToo => Still(t, t))
    /\ \A x \in T : asks[x] => t \notin got[x]   \* it promised to stay
    /\ asks' = [asks EXCEPT ![t] = TRUE] /\ got' = [got EXCEPT ![t] = {}]
    /\ whole' = [whole EXCEPT ![t] = \A u \in Seen(t) : see[t][u] = Now(u)]
    /\ UNCHANGED <<st, on, num, see, bad>>

Grant(t, u) ==
    /\ asks[t] /\ u \in Seen(t) \ ({t} \cup got[t]) /\ Still(t, u)
    /\ InOrder => \E p \in {t} \cup got[t] : see[t][p].on = u
    /\ (Grants /\ asks[u]) => (Yields /\ t < u)
    /\ got' = [got EXCEPT ![t] = @ \cup {u}, ![u] = IF Grants THEN {} ELSE @]
    /\ whole' = [whole EXCEPT ![u] = @ /\ ~Grants]
    /\ asks' = [asks EXCEPT ![u] = @ /\ ~Grants]
    /\ see' = IF Grants /\ asks[u] THEN Stop(u) ELSE see
    /\ UNCHANGED <<st, on, num, bad>>

Decide(t) ==
    /\ asks[t] /\ st[t] = "live" /\ Still(t, t)
    /\ LookTwice => Seen(t) \ {t} \subseteq got[t]
    /\ st' = [st EXCEPT ![t] = "victim"]
    /\ bad' = bad
        \cup (IF whole[t] THEN {} ELSE {"phantom"})
        \cup (IF \E u \in Seen(t) : st[u] = "victim" /\ num[u] = see[t][u].num
                THEN {"two"} ELSE {})
    /\ LetGo(t)
    /\ see' = Stop(t) /\ asks' = [asks EXCEPT ![t] = FALSE]
    /\ got' = [got EXCEPT ![t] = {}] /\ whole' = [whole EXCEPT ![t] = FALSE]
    /\ UNCHANGED num

Step(t) == Found(t) \/ Decide(t) \/ \E u \in T : Look(t, u) \/ Grant(t, u)

\* The next round: only once this one leads nowhere.
Again(t) ==
    /\ see[t] # Nothing /\ ~ENABLED Step(t)
    /\ see' = Stop(t) /\ asks' = [asks EXCEPT ![t] = FALSE] /\ got' = [got EXCEPT ![t] = {}]
    /\ whole' = [whole EXCEPT ![t] = FALSE]
    /\ UNCHANGED <<st, on, num, bad>>

Next == \E t \in T : \/ GiveUp(t) \/ Release(t) \/ Step(t) \/ Again(t)
                     \/ \E u \in T : Wait(t, u)

Spec == Init /\ [][Next]_vars /\ \A t \in T : WF_vars(Step(t)) /\ WF_vars(Again(t))

TypeOK ==
    /\ st \in [T -> {"live", "done", "victim"}] /\ on \in [T -> 0..N] /\ num \in [T -> 0..Waits]
    /\ \A t \in T : on[t] # 0 => st[t] = "live"

\* Nobody fails for a cycle that was never there.
NoPhantom == "phantom" \notin bad
\* One member of a cycle is enough: none fails after another did in the wait it was seen in.
OneVictim == "two" \notin bad
\* Every deadlock ends, though nobody gives up.
Ends == \A t \in T : []<>(~InCycle(t))
=============================================================================
