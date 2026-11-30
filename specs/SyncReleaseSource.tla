---- MODULE SyncReleaseSource ----
EXTENDS Naturals
CONSTANT HostScoped
VARIABLES phase, winner, tag, digestHost

\* Three declarations of owner/repo. Two use the same release origin.
Decls == {"earlyA", "lateA", "latestB"}
Origin == [d \in Decls |-> IF d = "latestB" THEN "B" ELSE "A"]
OriginalTag == [d \in Decls |-> CASE d = "earlyA" -> 1 [] d = "lateA" -> 2 [] OTHER -> 3]
Key(d) == IF HostScoped THEN Origin[d] ELSE "owner/repo"
Best(d) == CHOOSE w \in Decls :
    /\ Key(w) = Key(d)
    /\ \A other \in Decls : Key(other) = Key(d) => OriginalTag[other] <= OriginalTag[w]
State == <<phase, winner, tag, digestHost>>

Init ==
    /\ phase = "loaded"
    /\ winner = [d \in Decls |-> d]
    /\ tag = OriginalTag
    /\ digestHost = Origin

Select ==
    /\ phase = "loaded"
    /\ phase' = "planned"
    /\ winner' = [d \in Decls |-> Best(d)]
    /\ UNCHANGED <<tag, digestHost>>

Publish ==
    /\ phase = "planned"
    /\ phase' = "written"
    /\ tag' = [d \in Decls |-> OriginalTag[winner[d]]]
    /\ digestHost' = [d \in Decls |-> Origin[winner[d]]]
    /\ UNCHANGED winner

Spec == Init /\ [][Select \/ Publish]_State
ReleaseFromSameHost == \A d \in Decls : digestHost[d] = Origin[d]
LocalVersionsAligned == phase = "written" => tag["earlyA"] = tag["lateA"]
====
