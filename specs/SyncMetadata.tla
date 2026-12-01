---- MODULE SyncMetadata ----
EXTENDS TLC
CONSTANT ReplaceMissingFields
VARIABLES phase, tag, digest, targetDigest
vars == <<phase, tag, digest, targetDigest>>

(* A valid existing sha256 belongs to release 1. For release 2 the winner
   either provides its own digest, or omits it in favor of SHA256SUMS. *)
Init == /\ phase = "loaded"
        /\ tag = "old"
        /\ digest = "oldSha"
        /\ targetDigest \in {"newSha", "absent"}

Plan == /\ phase = "loaded"
        /\ phase' = "planned"
        /\ UNCHANGED <<tag, digest, targetDigest>>

CheckOnly == /\ phase = "planned"
             /\ phase' = "checked"
             /\ UNCHANGED <<tag, digest, targetDigest>>

Apply == /\ phase = "planned"
         /\ phase' = "written"
         /\ tag' = "new"
         /\ digest' = IF targetDigest # "absent" \/ ReplaceMissingFields
                       THEN targetDigest ELSE digest
         /\ UNCHANGED targetDigest

Next == Plan \/ CheckOnly \/ Apply
Spec == Init /\ [][Next]_vars

TypeOK == /\ phase \in {"loaded", "planned", "checked", "written"}
          /\ tag \in {"old", "new"}
          /\ digest \in {"oldSha", "newSha", "absent"}
          /\ targetDigest \in {"newSha", "absent"}

CheckIsReadOnly == phase = "checked" => (tag = "old" /\ digest = "oldSha")
MetadataMatchesRelease == tag = "new" => digest = targetDigest
====
