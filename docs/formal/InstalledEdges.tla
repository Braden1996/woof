----------------------------- MODULE InstalledEdges --------------------------
CONSTANT CheckEdges
Modes == {"link", "copy"}
Statuses == {"current", "alias-drift", "missing-edge", "payload-drift"}
VARIABLES mode, state, verdict
vars == <<mode, state, verdict>>

\* The canonical locked payloads and receipts remain valid in every state.
Init == /\ mode \in Modes
        /\ state = "current"
        /\ verdict = "unchecked"

Drift(s) ==
    /\ verdict = "unchecked"
    /\ state = "current"
    /\ s \in Statuses \ {"current"}
    /\ (s = "payload-drift" => mode = "copy")
    /\ state' = s
    /\ UNCHANGED <<mode, verdict>>

Check ==
    /\ verdict = "unchecked"
    /\ verdict' = IF CheckEdges /\ state # "current" THEN "rejected" ELSE "accepted"
    /\ UNCHANGED <<mode, state>>

Next == (\E s \in Statuses : Drift(s)) \/ Check
Spec == Init /\ [][Next]_vars
AcceptanceRequiresLiveEdge == verdict = "accepted" => state = "current"
=============================================================================
