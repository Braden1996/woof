------------------- MODULE ResolverRuntimeReachability -------------------
EXTENDS TLC
CONSTANT Corrected
VARIABLES runtimeRequested, pending, labels, published
vars == <<runtimeRequested, pending, labels, published>>
Shared == "shared"
Middle == "middle"
Leaf == "leaf"
Tool == "isolated dev tool"
RuntimeClosure == {Shared, Middle, Leaf}
Nodes == RuntimeClosure \cup {Tool}

Init ==
    /\ runtimeRequested \in BOOLEAN
    /\ pending = IF runtimeRequested THEN {"dev", "runtime"} ELSE {"dev"}
    /\ labels = [node \in Nodes |-> "unseen"]
    /\ published = FALSE

VisitDev ==
    /\ "dev" \in pending
    /\ pending' = pending \ {"dev"}
    /\ labels' = [node \in Nodes |-> IF labels[node] = "unseen" THEN "dev" ELSE labels[node]]
    /\ UNCHANGED <<runtimeRequested, published>>

VisitRuntime ==
    /\ "runtime" \in pending
    /\ pending' = pending \ {"runtime"}
    /\ labels' = IF labels[Shared] = "unseen"
                 THEN [node \in Nodes |-> IF node \in RuntimeClosure THEN "runtime" ELSE labels[node]]
                 ELSE [labels EXCEPT ![Shared] = "runtime"]
    /\ UNCHANGED <<runtimeRequested, published>>

Publish ==
    /\ pending = {}
    /\ ~published
    /\ published' = TRUE
    /\ labels' = IF Corrected /\ labels[Shared] = "runtime"
                 THEN [node \in Nodes |-> IF node \in RuntimeClosure THEN "runtime" ELSE labels[node]]
                 ELSE labels
    /\ UNCHANGED <<runtimeRequested, pending>>

Done == published /\ UNCHANGED vars
Next == VisitDev \/ VisitRuntime \/ Publish \/ Done
Spec == Init /\ [][Next]_vars

RuntimeTransitiveClosure ==
    (published /\ runtimeRequested) => \A node \in RuntimeClosure : labels[node] = "runtime"

DevOnlyPreserved ==
    published => (labels[Tool] = "dev" /\
                  (~runtimeRequested => \A node \in RuntimeClosure : labels[node] = "dev"))

=============================================================================
