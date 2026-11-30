---- MODULE ProjectRefPublication ----
EXTENDS TLC
CONSTANTS AtomicPublish, StopOnUnknown, StartUnreadable
VARIABLES writer, visible, blob, scan
vars == <<writer, visible, blob, scan>>

(* A live project still needs one cached object. Its new reference still
   includes that object. Prune only runs after a writer finishes or exits. *)
Init == /\ writer = "idle"
        /\ visible = IF StartUnreadable THEN "unknown" ELSE "valid"
        /\ blob = TRUE
        /\ scan = "not-run"

Begin == /\ writer = "idle"
         /\ scan = "not-run"
         /\ writer' = "staged"
         /\ visible' = IF AtomicPublish THEN visible ELSE "unknown"
         /\ UNCHANGED <<blob, scan>>

Finish == /\ writer = "staged"
          /\ writer' = "done"
          /\ visible' = "valid"
          /\ UNCHANGED <<blob, scan>>

Interrupt == /\ writer = "staged"
             /\ writer' = "done"
             /\ UNCHANGED <<visible, blob, scan>>

Prune == /\ writer # "staged"
         /\ scan = "not-run"
         /\ scan' = IF visible = "unknown" /\ StopOnUnknown THEN "stopped" ELSE "swept"
         /\ blob' = IF visible = "unknown" /\ ~StopOnUnknown THEN FALSE ELSE blob
         /\ UNCHANGED <<writer, visible>>

Spec == Init /\ [][Begin \/ Finish \/ Interrupt \/ Prune]_vars
LiveCacheSurvives == blob
====
