----------------------------- MODULE DirectAliases --------------------------
EXTENDS Naturals, Sequences
CONSTANT CaseFold
Spellings == {"Lib", "lib", "Other"}
Ids == {"A", "B"}
Edges == [alias : Spellings, id : Ids]
Fold(alias) == IF alias = "Lib" THEN "lib" ELSE alias
Key(alias) == IF CaseFold THEN Fold(alias) ELSE alias
VARIABLES pending, chosen, phase, installation
vars == <<pending, chosen, phase, installation>>

Init ==
    /\ pending \in [1..2 -> Edges]
    /\ chosen = {}
    /\ phase = "resolve"
    /\ installation = "old"

\* Same source under a different direct alias or same direct alias for a
\* different source was already rejected; the new guard uses Luau's key.
Conflicts(edge) ==
    \E old \in chosen :
        \/ /\ Key(old.alias) = Key(edge.alias)
           /\ old # edge
        \/ /\ old.id = edge.id
           /\ old.alias # edge.alias

Resolve ==
    /\ phase = "resolve"
    /\ Len(pending) > 0
    /\ LET edge == Head(pending) IN
        IF Conflicts(edge)
        THEN /\ phase' = "rejected"
             /\ UNCHANGED <<pending, chosen>>
        ELSE /\ chosen' = chosen \cup {edge}
             /\ pending' = Tail(pending)
             /\ UNCHANGED phase
    /\ UNCHANGED installation

Publish ==
    /\ phase = "resolve"
    /\ Len(pending) = 0
    /\ phase' = "published"
    /\ installation' = "new"
    /\ UNCHANGED <<pending, chosen>>

Next == Resolve \/ Publish
Spec == Init /\ [][Next]_vars
PublishedAliasesUnique ==
    phase = "published" =>
        \A a, b \in chosen : Fold(a.alias) = Fold(b.alias) => a = b
RejectionPreservesInstall == phase = "rejected" => installation = "old"
=============================================================================
