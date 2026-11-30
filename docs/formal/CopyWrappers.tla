----------------------------- MODULE CopyWrappers -----------------------------
EXTENDS FiniteSets

CONSTANTS PreserveGenerated, ChildFirst
Packages == {"mid", "inner_leaf", "tail"}
Child(p) == CASE p = "mid" -> "inner_leaf" [] p = "inner_leaf" -> "tail"
Chain(p) == CASE p = "mid" -> {"inner_leaf", "tail"}
              [] p = "inner_leaf" -> {"tail"}
              [] OTHER -> {}
Wrapped == {"mid", "inner_leaf"}
VARIABLES wired, contents, published, top
vars == <<wired, contents, published, top>>

\* Pass 1 has already copied all raw package trees.
Init ==
    /\ wired = {"tail"}
    /\ contents = [p \in Packages |-> {}]
    /\ published = FALSE
    /\ top = {}

\* Pass 2 copies the child's currently available tree and emits the parent's alias.
Wire(p) ==
    /\ p \in Wrapped \ wired
    /\ ~published
    /\ (ChildFirst => Child(p) \in wired)
    /\ wired' = wired \cup {p}
    /\ contents' = [contents EXCEPT ![p] =
           {Child(p)} \cup (IF PreserveGenerated THEN contents[Child(p)] ELSE {})]
    /\ UNCHANGED <<published, top>>

\* Pass 3 copies the direct package wrapper and install may report success.
Publish ==
    /\ wired = Packages
    /\ ~published
    /\ published' = TRUE
    /\ top' = IF PreserveGenerated THEN contents["mid"] ELSE {}
    /\ UNCHANGED <<wired, contents>>

Next == (\E p \in Wrapped : Wire(p)) \/ Publish
Spec == Init /\ [][Next]_vars
PublishedAliasesResolve == published => top = Chain("mid")
=============================================================================
