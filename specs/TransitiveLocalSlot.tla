--------------------------- MODULE TransitiveLocalSlot ---------------------------
EXTENDS TLC
CONSTANT Corrected
VARIABLES phase, mode, slot, sourcePresent, verdict
vars == <<phase, mode, slot, sourcePresent, verdict>>

Init ==
    /\ phase = "ready"
    /\ mode \in {"copy", "linked"}
    /\ slot = "absent"
    /\ sourcePresent = TRUE
    /\ verdict = "none"

Install ==
    /\ phase = "ready"
    /\ phase' = "installed"
    /\ slot' = CASE mode = "copy" -> "copy"
                 [] Corrected -> "link"
                 [] OTHER -> "absent"
    /\ UNCHANGED <<mode, sourcePresent, verdict>>

Check ==
    /\ phase = "installed"
    /\ phase' = "checked"
    /\ verdict' = IF sourcePresent /\ slot # "absent" THEN "verified" ELSE "missing"
    /\ UNCHANGED <<mode, slot, sourcePresent>>

Clean ==
    /\ phase = "checked"
    /\ phase' = "cleaned"
    /\ slot' = "absent"
    /\ UNCHANGED <<mode, sourcePresent, verdict>>

Done == phase = "cleaned" /\ UNCHANGED vars
Next == Install \/ Check \/ Clean \/ Done
Spec == Init /\ [][Next]_vars

FreshInstallVerifies == phase = "checked" => verdict = "verified"
CleanPreservesLocalSource == phase = "cleaned" => (sourcePresent /\ slot = "absent")

=============================================================================
