---- MODULE StorePruneInterleave ----
EXTENDS TLC
CONSTANT ProtectInFlight
VARIABLES phase, present, referenced, seen
vars == <<phase, present, referenced, seen>>
Subject == {"none", "temp", "cached"}

(* A single store artifact, producer and collector. Prune captures a
   reference snapshot before it sweeps; the producer can advance between
   the two. "Protected" abstracts coordination for the whole lifetime,
   not a particular locking primitive. *)
Init == /\ phase = "idle"
        /\ present = "none"
        /\ referenced = FALSE
        /\ seen = "none"

Begin == /\ phase = "idle"
         /\ phase' = "staging"
         /\ present' = "temp"
         /\ UNCHANGED <<referenced, seen>>

Commit == /\ phase = "staging"
          /\ present = "temp"
          /\ phase' = "committed"
          /\ present' = "cached"
          /\ UNCHANGED <<referenced, seen>>

Register == /\ phase = "committed"
            /\ phase' = "registered"
            /\ referenced' = TRUE
            /\ UNCHANGED <<present, seen>>

Mark == /\ seen = "none"
        /\ seen' = IF referenced THEN "live" ELSE "unreferenced"
        /\ UNCHANGED <<phase, present, referenced>>

Sweep == /\ seen # "none"
         /\ present' = IF ProtectInFlight /\ phase # "idle"
                       THEN present
                       ELSE IF present = "cached" /\ seen = "live"
                            THEN present ELSE "none"
         /\ seen' = "none"
         /\ UNCHANGED <<phase, referenced>>

Next == Begin \/ Commit \/ Register \/ Mark \/ Sweep
Spec == Init /\ [][Next]_vars
TypeOK == /\ phase \in {"idle", "staging", "committed", "registered"}
          /\ present \in Subject
          /\ referenced \in BOOLEAN
          /\ seen \in {"none", "live", "unreferenced"}

StagingSurvivesPrune == phase = "staging" => present = "temp"
CachedArtifactSurvivesPrune == phase \in {"committed", "registered"} => present = "cached"
====
