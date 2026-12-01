---- MODULE StoreOperationProtocol ----
EXTENDS Naturals, TLC, FiniteSets
CONSTANT RetainLock
Actors == {"producer", "prune", "nuke"}
VARIABLES generation, state, file, wiped
vars == <<generation, state, file, wiped>>

(* Each process opens the lock path before waiting to acquire the resulting
   file handle. A handle to a deleted generation may still be usable on Unix. *)
Init == /\ generation = "one"
        /\ state = [a \in Actors |-> "new"]
        /\ file = [a \in Actors |-> "none"]
        /\ wiped = FALSE

Open(a) == /\ state[a] = "new"
           /\ state' = [state EXCEPT ![a] = "waiting"]
           /\ file' = [file EXCEPT ![a] = generation]
           /\ UNCHANGED <<generation, wiped>>

Acquire(a) == /\ state[a] = "waiting"
              /\ \A b \in Actors : state[b] = "running" => file[b] # file[a]
              /\ state' = [state EXCEPT ![a] = "running"]
              /\ UNCHANGED <<generation, file, wiped>>

Wipe == /\ state["nuke"] = "running"
        /\ ~wiped
        /\ generation' = IF RetainLock THEN generation ELSE "two"
        /\ wiped' = TRUE
        /\ UNCHANGED <<state, file>>

Finish(a) == /\ state[a] = "running"
             /\ (a # "nuke" \/ wiped)
             /\ state' = [state EXCEPT ![a] = "done"]
             /\ UNCHANGED <<generation, file, wiped>>

Next == Wipe \/ (\E a \in Actors : Open(a) \/ Acquire(a) \/ Finish(a))
Spec == Init /\ [][Next]_vars
SingleActiveOperation == Cardinality({a \in Actors : state[a] = "running"}) <= 1
====
