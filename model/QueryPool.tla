----------------------------- MODULE QueryPool -----------------------------
(* What one query takes of the memory that all queries share (OQ-95),      *)
(* while its threads reserve and free at the same time. A thread counts    *)
(* what it reserves first and looks at what the query took after; whoever  *)
(* gives back says what stays first and looks at what is used after.       *)
(*                                                                         *)
(* Covered: what operators were told they have is taken from the pool.     *)
(* Exact: with nobody at it, the query knows what it took.                 *)
(* Used: with nobody at it, what is used is what the operators have.       *)
EXTENDS Naturals, FiniteSets

CONSTANTS Threads, Pool, Limit, Most,
          LookAfter,   \* who gives back looks again at what is used
          CountFirst   \* who reserves counts before it looks

VARIABLES
    left,     \* bytes of the pool that nobody holds: others take some too
    others,   \* what the other queries hold
    used,     \* bytes that the query's threads counted
    bytes,    \* bytes that the query says it took
    lock,     \* the thread that changes bytes, or none
    has,      \* thread -> bytes it was told it has
    wants,    \* thread -> bytes it asks for
    saw,      \* thread -> what it read last
    was,      \* thread -> bytes before it gives back
    pc

vars == <<left, others, used, bytes, lock, has, wants, saw, was, pc>>
Nobody == "nobody"
Go(t, to) == pc' = [pc EXCEPT ![t] = to]
RECURSIVE Sum(_, _)
Sum(f, S) == IF S = {} THEN 0 ELSE LET t == CHOOSE t \in S : TRUE IN f[t] + Sum(f, S \ {t})
Least(a, b) == IF a < b THEN a ELSE b
Greatest(a, b) == IF a > b THEN a ELSE b
Spare(n) == n + 1

Init ==
    /\ left = Pool /\ others = 0 /\ used = 0 /\ bytes = 0 /\ lock = Nobody
    /\ has = [t \in Threads |-> 0] /\ wants = has /\ saw = has /\ was = has
    /\ pc = [t \in Threads |-> "idle"]

Others ==
    /\ \/ left > 0 /\ left' = left - 1 /\ others' = others + 1
       \/ others > 0 /\ left' = left + 1 /\ others' = others - 1
    /\ UNCHANGED <<used, bytes, lock, has, wants, saw, was, pc>>

Reserve(t) ==
    /\ pc[t] = "idle"
    /\ \E n \in 1..Most :
        /\ used + n <= Limit
        /\ wants' = [wants EXCEPT ![t] = n]
        /\ saw' = [saw EXCEPT ![t] = used + n]
        /\ used' = IF CountFirst THEN used + n ELSE used
    /\ Go(t, "look")
    /\ UNCHANGED <<left, others, bytes, lock, has, was>>

Told(t) ==
    /\ has' = [has EXCEPT ![t] = @ + wants[t]]
    /\ wants' = [wants EXCEPT ![t] = 0]
    /\ used' = IF CountFirst THEN used ELSE used + wants[t]

Look(t) ==
    /\ pc[t] = "look"
    /\ IF saw[t] <= bytes
       THEN Told(t) /\ Go(t, "idle")
       ELSE Go(t, "more") /\ UNCHANGED <<has, wants, used>>
    /\ UNCHANGED <<left, others, bytes, lock, saw, was>>

\* Under the lock. What the pool gives is one step, and so is `bytes`, which
\* nobody else changes.
More(t) ==
    /\ pc[t] = "more" /\ lock = Nobody
    /\ LET upto == IF CountFirst THEN Least(saw[t], used) ELSE saw[t]
           need == IF upto > bytes THEN upto - bytes ELSE 0
       IN  \/ /\ need <= left
              /\ \E n \in {need, Least(need + 1, left)} :
                    /\ left' = left - (IF need = 0 THEN 0 ELSE n)
                    /\ bytes' = bytes + (IF need = 0 THEN 0 ELSE n)
              /\ Told(t) /\ Go(t, "idle")
              /\ UNCHANGED was
           \/ /\ need > left
              /\ wants' = [wants EXCEPT ![t] = 0]
              /\ used' = IF CountFirst THEN used - wants[t] ELSE used
              /\ Go(t, "trim")
              /\ UNCHANGED <<left, bytes, has, was>>
    /\ UNCHANGED <<others, lock, saw>>

Free(t) ==
    /\ pc[t] = "idle"
    /\ \E n \in 1..has[t] :
        /\ has' = [has EXCEPT ![t] = @ - n]
        /\ used' = used - n
    /\ Go(t, "trim")
    /\ UNCHANGED <<left, others, bytes, lock, wants, saw, was>>

\* It may have read any `used` before it took the lock: it reads it again.
Trim(t) ==
    /\ pc[t] = "trim"
    /\ \/ Go(t, "idle") /\ UNCHANGED <<lock, saw, was>>
       \/ /\ lock = Nobody
          /\ lock' = t
          /\ saw' = [saw EXCEPT ![t] = used]
          /\ was' = [was EXCEPT ![t] = bytes]
          /\ Go(t, "say")
    /\ UNCHANGED <<left, others, used, bytes, has, wants>>

\* What stays: all or a little more than what was used.
Say(t) ==
    /\ pc[t] = "say"
    /\ \E keep \in {saw[t], Spare(saw[t])} :
        IF keep >= was[t]
        THEN lock' = Nobody /\ Go(t, "idle") /\ UNCHANGED bytes
        ELSE bytes' = keep /\ Go(t, "again") /\ UNCHANGED lock
    /\ UNCHANGED <<left, others, used, has, wants, saw, was>>

Again(t) ==
    /\ pc[t] = "again"
    /\ bytes' = IF LookAfter THEN Greatest(bytes, Least(used, was[t])) ELSE bytes
    /\ Go(t, "give")
    /\ UNCHANGED <<left, others, used, lock, has, wants, saw, was>>

Give(t) ==
    /\ pc[t] = "give"
    /\ left' = left + (was[t] - bytes)
    /\ lock' = Nobody
    /\ Go(t, "idle")
    /\ UNCHANGED <<others, used, bytes, has, wants, saw, was>>

Next == Others \/ \E t \in Threads :
    Reserve(t) \/ Look(t) \/ More(t) \/ Free(t) \/ Trim(t) \/ Say(t) \/ Again(t) \/ Give(t)
Spec == Init /\ [][Next]_vars

Taken == Pool - left - others
AllIdle == \A t \in Threads : pc[t] = "idle"
Covered == Sum(has, Threads) <= Taken
Exact == AllIdle => bytes = Taken
Used == AllIdle => used = Sum(has, Threads)
=============================================================================
