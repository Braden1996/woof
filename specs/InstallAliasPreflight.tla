---- MODULE InstallAliasPreflight ----
EXTENDS TLC
CONSTANT ValidateEarly
VARIABLES phase, badAliases, generation
vars == <<phase, badAliases, generation>>

(* A previously installed generation exists. The next dependency resolution
   succeeds, but local alias configuration may be invalid. Phase tracks only
   this deterministic validation error, not IO errors or process crashes. *)
Init == /\ phase = "resolved"
        /\ badAliases \in BOOLEAN
        /\ generation = "old"

Preflight == /\ ValidateEarly
             /\ phase = "resolved"
             /\ phase' = IF badAliases THEN "rejected" ELSE "prepared"
             /\ UNCHANGED <<badAliases, generation>>

Materialize == /\ phase = IF ValidateEarly THEN "prepared" ELSE "resolved"
               /\ phase' = "materialized"
               /\ generation' = "new"
               /\ UNCHANGED badAliases

Finish == /\ phase = "materialized"
          /\ phase' = IF badAliases THEN "rejected" ELSE "succeeded"
          /\ UNCHANGED <<badAliases, generation>>

Next == Preflight \/ Materialize \/ Finish
Spec == Init /\ [][Next]_vars
TypeOK == /\ phase \in {"resolved", "prepared", "materialized", "rejected", "succeeded"}
          /\ badAliases \in BOOLEAN
          /\ generation \in {"old", "new"}

RejectedPreservesExistingInstall == phase = "rejected" => generation = "old"
SucceededMaterializesNewInstall == phase = "succeeded" => generation = "new"
====
