------------------------- MODULE ResolverArtifactUrl -------------------------
EXTENDS TLC

CONSTANT Corrected
VARIABLES phase, requestedUrl, cache, frozen, candidateUrl, verdict
vars == <<phase, requestedUrl, cache, frozen, candidateUrl, verdict>>

Old == "old-mirror"
New == "new-mirror"
None == "none"
Caches == {"tree", "blob", "empty"}

(* One already-pinned asset. Its filename, SHA-256 and extraction settings
   are constant. The requested mirror and available verified cache can vary. *)
Init ==
    /\ phase = "ready"
    /\ requestedUrl = Old
    /\ cache = "tree"
    /\ frozen = FALSE
    /\ candidateUrl = None
    /\ verdict = None

Resolve(url, available, isFrozen) ==
    /\ phase = "ready"
    /\ requestedUrl' = url
    /\ cache' = available
    /\ frozen' = isFrozen
    /\ IF Corrected /\ isFrozen /\ url # Old
       THEN /\ phase' = "done"
            /\ verdict' = "drift"
            /\ candidateUrl' = None
       ELSE IF available = "empty"
            THEN /\ phase' = "done"
                 /\ verdict' = "offline-miss"
                 /\ candidateUrl' = None
            ELSE /\ phase' = "compare"
                 /\ verdict' = None
                 /\ candidateUrl' = IF ~Corrected /\ available = "tree" THEN Old ELSE url

Compare ==
    /\ phase = "compare"
    /\ phase' = "done"
    /\ verdict' = IF frozen /\ candidateUrl # Old THEN "drift" ELSE "accepted"
    /\ UNCHANGED <<requestedUrl, cache, frozen, candidateUrl>>

Done == phase = "done" /\ UNCHANGED vars

Next ==
    \/ \E url \in {Old, New}, available \in Caches, isFrozen \in BOOLEAN :
         Resolve(url, available, isFrozen)
    \/ Compare
    \/ Done

Spec == Init /\ [][Next]_vars

FrozenRejectsMirrorDrift ==
    (phase = "done" /\ frozen /\ requestedUrl # Old /\ cache # "empty") => verdict = "drift"

OutputsRequestedProvenance ==
    (phase = "done" /\ verdict = "accepted") => candidateUrl = requestedUrl

DriftBeforeOfflineMiss ==
    (phase = "done" /\ frozen /\ requestedUrl # Old /\ cache = "empty") => verdict = "drift"

UnchangedWarmOrBlobSucceeds ==
    (phase = "done" /\ requestedUrl = Old /\ cache # "empty") => verdict = "accepted"

=============================================================================
