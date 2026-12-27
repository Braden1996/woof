------------------------ MODULE ProjectLockPreflight ------------------------
CONSTANTS Preflight, WritePreflight
Kinds == {"absent", "valid", "malformed", "directory", "dangling", "inaccessible",
          "readonly unchanged", "readonly changed"}
Unusable == {"directory", "dangling", "inaccessible"}
VARIABLES kind, phase, packageTree, receipt, aliases, targetCreated
vars == <<kind, phase, packageTree, receipt, aliases, targetCreated>>

Init ==
    /\ kind \in Kinds
    /\ phase = "inspect"
    /\ packageTree = "old"
    /\ receipt = "old"
    /\ aliases = "old"
    /\ targetCreated = FALSE

RejectExisting ==
    /\ phase = "inspect"
    /\ (kind = "malformed" \/ (Preflight /\ kind \in Unusable)
        \/ (WritePreflight /\ kind = "readonly changed"))
    /\ phase' = "failed"
    /\ UNCHANGED <<kind, packageTree, receipt, aliases, targetCreated>>

Accept ==
    /\ phase = "inspect"
    /\ kind # "malformed"
    /\ (~Preflight \/ kind \notin Unusable)
    /\ (~WritePreflight \/ kind # "readonly changed")
    /\ phase' = "materialize"
    /\ UNCHANGED <<kind, packageTree, receipt, aliases, targetCreated>>

ReplacePackages ==
    /\ phase = "materialize"
    /\ phase' = "write lock"
    /\ packageTree' = "new"
    /\ receipt' = "absent"
    /\ UNCHANGED <<kind, aliases, targetCreated>>

WriteLock ==
    /\ phase = "write lock"
    /\ phase' = IF kind \in {"directory", "inaccessible", "readonly changed"} THEN "failed" ELSE "write receipt"
    /\ targetCreated' = (kind = "dangling")
    /\ UNCHANGED <<kind, packageTree, receipt, aliases>>

WriteReceipt ==
    /\ phase = "write receipt"
    /\ phase' = "write aliases"
    /\ receipt' = "new"
    /\ UNCHANGED <<kind, packageTree, aliases, targetCreated>>

WriteAliases ==
    /\ phase = "write aliases"
    /\ phase' = "done"
    /\ aliases' = "new"
    /\ UNCHANGED <<kind, packageTree, receipt, targetCreated>>

Next == RejectExisting \/ Accept \/ ReplacePackages \/ WriteLock \/ WriteReceipt \/ WriteAliases
Spec == Init /\ [][Next]_vars
FailurePreservesInstall ==
    phase = "failed" => <<packageTree, receipt, aliases>> = <<"old", "old", "old">>
NoWriteThroughDanglingLink == ~targetCreated
=============================================================================
