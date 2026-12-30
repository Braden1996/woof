------------------------- MODULE PackDependencyClosure -------------------------
EXTENDS FiniteSets
CONSTANT FollowLocalChildren
VARIABLES phase, pending, visited, present, replaced
vars == <<phase, pending, visited, present, replaced>>
LocalDirs == {"parent", "child", "dev"}
ProdChildren(p) == CASE p = "root" -> {"parent"}
                    [] p = "parent" -> {"child"}
                    [] OTHER -> {}
Init == /\ phase = "staged"
        /\ pending = ProdChildren("root")
        /\ visited = {}
        /\ present \in SUBSET LocalDirs
        /\ replaced = FALSE
Validate == /\ phase = "staged"
            /\ \E p \in pending:
                IF p \notin present THEN
                    /\ phase' = "rejected"
                    /\ UNCHANGED <<pending, visited, present, replaced>>
                ELSE
                    /\ phase' = "staged"
                    /\ visited' = visited \cup {p}
                    /\ pending' = (pending \ {p}) \cup
                        (IF FollowLocalChildren THEN ProdChildren(p) \ visited' ELSE {})
                    /\ UNCHANGED <<present, replaced>>
Publish == /\ phase = "staged"
           /\ pending = {}
           /\ phase' = "published"
           /\ replaced' = TRUE
           /\ UNCHANGED <<pending, visited, present>>
Terminal == /\ phase \in {"published", "rejected"}
            /\ UNCHANGED vars
Next == Validate \/ Publish \/ Terminal
Spec == Init /\ [][Next]_vars
PublishedLocalClosure == phase = "published" => {"parent", "child"} \subseteq present
RejectedPreservesPrevious == phase = "rejected" => ~replaced
=============================================================================
