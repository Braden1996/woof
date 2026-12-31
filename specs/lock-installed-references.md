# Lock-only updates and installed references

A packed release can contain a local `path` dependency. In auto/hardlink mode the
nested dependency link targets the extracted release in the global store rather
than a physical copy of the child's files. The parent release's reference must
remain live until the installed generation changes, even when the project lock
selects a newer version.

| Operation | Implementation                                                                                                                                            |
| --------- | --------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Install   | `ops::install` calls `materialize_project`; `wire_nested_deps` links to the local child source. The installed receipt and project reference are replaced. |
| Lock only | `ops::lock` resolves and writes `woof.lock` without changing `luau_packages` or its receipt. Register the selected and installed release digests.         |
| Prune     | `Store::prune` marks the registered digests, then sweeps unreferenced trees and blobs.                                                                    |

The current model registers only the new selected release on a lock-only
transition. Starting from an installation of v1, locking v2 and pruning removes
v1 even though the installed receipt still identifies it. The preserved model
registers the union of the selected lock and installed receipt; after a successful
installation, the obsolete generation is no longer registered. The invariant
`ExactLiveRefs` also rules out retaining all previous lock-only selections.

TLC 1.8.0 finds the current three-state counterexample; the preserved
configuration checks 24 distinct states (85 generated, depth six) with no
invariant violation.

The model contains three abstract release generations and one project. Operations
are atomic model steps, as the store operation lock serializes them. It does not
model filesystem failures, crashes, other projects, missing/invalid receipts,
legacy installs without receipts, or concurrent operations using different
stores. It is not a general transactional install guarantee.

Run from this directory with `TLC_JAR` pointing to a local `tla2tools.jar`:

```sh
java -cp "$TLC_JAR" tlc2.TLC -config LockInstalledReferences_current.cfg LockInstalledReferences.tla
java -cp "$TLC_JAR" tlc2.TLC -config LockInstalledReferences_preserved.cfg LockInstalledReferences.tla
```
