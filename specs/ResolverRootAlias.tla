-------------------------- MODULE ResolverRootAlias --------------------------
EXTENDS FiniteSets, TLC
CONSTANT Corrected
VARIABLES scenario, pending, selected, direct, verdict
vars == <<scenario, pending, selected, direct, verdict>>

Primary == "root-alias"
Other == "second-root-alias"
Nested == "nested-alias"
None == "none"
DirectAliases == {Primary, Other}

Init ==
    /\ scenario \in {"single", "duplicate"}
    /\ pending = IF scenario = "single" THEN {Primary, Nested} ELSE {Primary, Other, Nested}
    /\ selected = None
    /\ direct = FALSE
    /\ verdict = "resolving"

Visit(edge) ==
    /\ verdict = "resolving"
    /\ edge \in pending
    /\ pending' = pending \ {edge}
    /\ IF Corrected /\ edge \in DirectAliases /\ direct /\ selected # edge
          THEN /\ UNCHANGED <<selected, direct>>
               /\ verdict' = "conflict"
          ELSE /\ direct' = (direct \/ (edge \in DirectAliases))
               /\ selected' = IF selected = None \/ (Corrected /\ ~direct /\ edge \in DirectAliases)
                                THEN edge ELSE selected
               /\ verdict' = "resolving"
    /\ UNCHANGED scenario

Finish ==
    /\ verdict = "resolving"
    /\ pending = {}
    /\ verdict' = "accepted"
    /\ UNCHANGED <<scenario, pending, selected, direct>>

Done == verdict # "resolving" /\ UNCHANGED vars
Next == (\E edge \in pending : Visit(edge)) \/ Finish \/ Done
Spec == Init /\ [][Next]_vars

RequestedRootAlias ==
    (scenario = "single" /\ verdict = "accepted") => (selected = Primary /\ direct)

NoSilentAliasLoss ==
    (scenario = "duplicate" /\ verdict # "resolving") => verdict = "conflict"

=============================================================================
