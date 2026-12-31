-------------------------- MODULE LockInstalledReferences --------------------------
EXTENDS FiniteSets

CONSTANT PreserveInstalled
VARIABLES selected, installed, refs, cached

Generations == {"v1", "v2", "v3"}
vars == <<selected, installed, refs, cached>>

Init ==
    /\ selected = "v1"
    /\ installed = "v1"
    /\ refs = {"v1"}
    /\ cached = {"v1"}

\* A lock-only operation resolves and registers a new selected release.
\* It does not materialize packages or replace the installed receipt.
LockOnly(generation) ==
    /\ generation \in Generations
    /\ generation # selected
    /\ selected' = generation
    /\ UNCHANGED installed
    /\ refs' = IF PreserveInstalled THEN {generation, installed} ELSE {generation}
    /\ cached' = cached \cup {generation}

\* Installation replaces the receipt and materialized links with the selected release.
Install ==
    /\ installed # selected
    /\ installed' = selected
    /\ refs' = {selected}
    /\ cached' = cached \cup {selected}
    /\ UNCHANGED selected

\* The global store operation lock excludes interleaving inside these operations.
Prune ==
    /\ cached' = cached \cap refs
    /\ UNCHANGED <<selected, installed, refs>>

Next == (\E generation \in Generations: LockOnly(generation)) \/ Install \/ Prune
Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ selected \in Generations
    /\ installed \in Generations
    /\ refs \subseteq Generations
    /\ cached \subseteq Generations

SelectedGenerationPresent == selected \in cached
InstalledGenerationPresent == installed \in cached
ExactLiveRefs == refs = {selected, installed}
=============================================================================
