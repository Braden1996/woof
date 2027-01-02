------------------------- MODULE WorkspaceLocalAliasLint -------------------------
EXTENDS Naturals, Sequences
CONSTANT CanonicalizeLocalPaths
Spellings == {"shared", "../shared"}
Targets == {"A", "B"}
Declaration == [spelling : Spellings, target : Targets]

VARIABLES declarations, keys, phase, lint, resolution
vars == <<declarations, keys, phase, lint, resolution>>

Init ==
    /\ declarations \in [1..2 -> Declaration]
    /\ keys = <<>>
    /\ phase = "loaded"
    /\ lint = "pending"
    /\ resolution = "pending"

\* Both declarations use exactly the same alias in different manifests.
\* A target names its resolved canonical directory, not its path spelling.
Normalize ==
    /\ phase = "loaded"
    /\ keys' = [i \in 1..2 |->
         IF CanonicalizeLocalPaths THEN declarations[i].target
         ELSE declarations[i].spelling]
    /\ phase' = "normalized"
    /\ UNCHANGED <<declarations, lint, resolution>>

Lint ==
    /\ phase = "normalized"
    /\ lint' = IF keys[1] = keys[2] THEN "accept" ELSE "conflict"
    /\ phase' = "linted"
    /\ UNCHANGED <<declarations, keys, resolution>>

Resolve ==
    /\ phase = "linted"
    /\ resolution' = IF declarations[1].target = declarations[2].target
                       THEN "accept" ELSE "conflict"
    /\ phase' = "resolved"
    /\ UNCHANGED <<declarations, keys, lint>>

Next == Normalize \/ Lint \/ Resolve
Spec == Init /\ [][Next]_vars

LintAgreesWithResolution == phase = "resolved" => lint = resolution
=============================================================================
